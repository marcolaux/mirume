import CoreImage
import CoreImage.CIFilterBuiltins
import Foundation
import MirumeCore
import Synchronization

/// Compiles a source and a recipe into a Core Image graph.
///
/// Building the graph is cheap CPU work (no pixels move); the caller renders
/// it, into the live canvas, a thumbnail or an export. Stage order follows
/// docs/DEVELOP.md: decoder tools → HDR (scene-linear, local) → one fused
/// display-tone pass (exposure for stills, contrast, saturation, brightness,
/// levels, curves) → geometry. Radii are fixed fractions of the picture, so a
/// render at fit and one at 100% agree.
public struct DevelopEngine: Sendable {
    public let kernels: KernelLibrary
    /// Supplies pre-adapted cubes for the recipe's LUT tool. Nil (the
    /// default, and what developbench builds) means the stage is skipped —
    /// a LUT-less engine renders a LUT recipe without its look, which is
    /// what a nil resolver says to do, not a failure.
    private let luts: (any LUTResolving)?
    /// Resolved cubes as immutable `NSData`, shared across all `DevelopEngine`
    /// instances (one per digest + input domain): Core Image caches the cube's
    /// uploaded 3D texture by data-object identity, so temporary engines
    /// (`DevelopEngine(luts:)`) reuse the same `NSData` and GPU texture instead
    /// of re-uploading megabytes per render (`LogCorrection.CubeBox`'s measured
    /// lesson).
    private static let sharedLUTBoxes = LUTBoxCache()

    public init(kernels: KernelLibrary = .shared, luts: (any LUTResolving)? = nil) {
        self.kernels = kernels
        self.luts = luts
    }

    /// The local-tone base is computed on a proxy this many pixels on its long
    /// edge, whatever the render scale, so the look is the same at every zoom.
    static let proxyLongEdge = 768.0

    /// Develops `source` at about `scale` of its oriented size. The result has
    /// its origin at zero and `scale` set to the exact scale used.
    ///
    /// - Parameters:
    ///   - grainSeed: moves the film grain's noise: 0 (the default) is a
    ///     still's, anything else is another frame's, which is how video gets
    ///     grain that moves (`VideoDevelop` passes the frame's presentation time).
    ///   - cacheIntermediates: when false (video playback, one-off probes),
    ///     skips explicit cache cuts so unique frames do not churn VRAM.
    ///   - preferLoadedScale: when true, a RAW reuses an already-loaded
    ///     decoder scale (or matching proxy) and Lanczos-downscales instead of
    ///     opening a new `CIRAWFilter`.
    public func render(_ source: DevelopSource, recipe: EditRecipe, scale: Double,
                       grainSeed: Double = 0, cacheIntermediates: Bool = true,
                       preferLoadedScale: Bool = false) -> DevelopedImage {
        let recipe = recipe.normalized
        let (image, applied) = source.image(scale: scale, recipe: recipe,
                                            preferLoadedScale: preferLoadedScale)
        // Above fit (a render at 100% of a 24 MP frame), the local stages'
        // twins, guide and airlight come from the half-scale decode that
        // the fit view already holds, not from reductions over this frame:
        // a reduction over the full decode makes Core Image plan the whole
        // 24 MP pipeline at once (680–730 MB, two decoder-sized working sets,
        // and the whole local chain again for every white-balance or lens
        // step). Their look is the same: they are blurs of ~768 px.
        var reference: CIImage?
        if applied >= Self.referenceAbove {
            // Its noise reduction and moiré are left at the decoder's own:
            // the reference only feeds blurs of ~768 px, and a slider on
            // either would otherwise re-decode this scale as well as the
            // viewport's (the peak of an NR drag at 100%).
            var forBases = recipe
            forBases.noiseReduction = nil
            forBases.moire = nil
            reference = source.image(scale: Self.referenceScale, recipe: forBases,
                                     preferLoadedScale: preferLoadedScale).image
        }
        let shaped = graph(image, recipe: recipe, source: source, scale: applied,
                           lightFrom: source.latestProxy, reference: reference,
                           grainSeed: grainSeed, cacheIntermediates: cacheIntermediates)
        return DevelopedImage(image: shaped, scale: applied)
    }

    /// The whole developed picture, small: the source's proxy through the
    /// same stages. What the histogram measures, every frame, for well under
    /// a millisecond of GPU time.
    ///
    /// `isCurrent` is false while the proxy still carries an earlier white
    /// balance (see `DevelopSource.proxy`): ask again shortly.
    public func renderProxy(_ source: DevelopSource, recipe: EditRecipe,
                            context: CIContext) -> (image: CIImage, isCurrent: Bool)? {
        let recipe = recipe.normalized
        let proxy = source.proxy(recipe: recipe, context: context)
        guard let image = proxy.image else { return nil }
        let scale = Double(max(image.extent.width, image.extent.height))
            / Double(max(source.orientedSize.width, source.orientedSize.height, 1))
        return (graph(image, recipe: recipe, source: source, scale: scale), proxy.isCurrent)
    }

    /// A layer's mask as rendered: grey (white = full effect), in the
    /// picture's output space (geometry and keystone applied, so it lines up
    /// with the developed picture as shown), at about `scale`. For Show Mask.
    /// Colour and luminance ranges are measured on the picture as the
    /// layers see it (after the base edit).
    public func maskImage(for layer: EditRecipe.Layer, source: DevelopSource, recipe: EditRecipe,
                          scale: Double) -> DevelopedImage {
        let recipe = recipe.normalized
        let (image, applied) = source.image(scale: scale, recipe: recipe)
        var picture: CIImage?, original: CIImage?
        if layer.mask.components.contains(where: { $0.shape.readsPicture }) {
            let staged = baseStages(image, recipe: recipe, source: source, scale: applied,
                                    lightFrom: source.latestProxy, reference: nil)
            picture = staged.image
            original = staged.chain.origin
        }
        let mask = MaskBuilder.image(layer.mask, source: source, lens: recipe.lens, scale: applied, picture: picture,
                                     original: original)
        return DevelopedImage(image: GeometryMath.apply(recipe.geometry, keystone: recipe.keystone, to: mask),
                              scale: applied)
    }

    // MARK: The graph

    /// A picture and, once a local stage has needed one, its small twin
    /// (`proxyLongEdge` on the long edge, kept as a cached intermediate).
    ///
    /// The local stages (HDR, dehaze, clarity) each need a blurred, small
    /// view of what they are about to change. Re-deriving it from the full
    /// image per stage costs a full-frame read each; instead the twin is made
    /// once and every stage that changes the picture changes the twin the same
    /// way, a few hundred thousand pixels instead of millions.
    struct Chain {
        var image: CIImage
        var small: CIImage?
        /// The pre-HDR, pre-dehaze small twin of `basis`, reused by adaptive
        /// tone, extremes and layers so `makeSmall(basis)` runs at most once.
        var originSmall: CIImage?
        /// `originSmall` after the base HDR stage when carried, reused by
        /// Tonality Protection's `extremes`.
        var hdrSmall: CIImage?
        /// The 1 × 1 atmospheric light, from the picture before HDR; see
        /// `airlight(of:)`.
        var light: CIImage?
        /// The pre-HDR picture at `guideLongEdge`, cached: what the guided
        /// upsamples follow. See `guided(_:in:)`.
        var guide: CIImage?
        /// The picture as it left the optics, before any local stage: whose
        /// detail the structure family adds (`structure`).
        var origin: CIImage?
        /// The same picture through the same optics at a smaller decoded
        /// scale, when the image itself is too big to reduce: the twin, the
        /// guide and the light are made from this one instead.
        var reference: CIImage?
        var cacheIntermediates: Bool = true

        /// What the twin, guide and light are derived from.
        var basis: CIImage { reference ?? image }
    }

    /// The guided upsamples run on a guide this size on its long edge, then
    /// the base is scaled the rest of the way (bilinear, in the kernel's
    /// sampler). A base is a smooth field of ~768 px; following the picture's
    /// edges at twice that resolution is all it can use, and it is a quarter
    /// of the pixels of a 7.5 MP frame.
    static let guideLongEdge = 1536.0

    /// The source is cached as its own cut only up to this many pixels.
    static let sourceCutPixels = 12_000_000.0

    /// Renders at or above this scale take their local bases from a decode at
    /// `referenceScale` (see `render`).
    static let referenceAbove = 0.75
    static let referenceScale = 0.5

    /// Stage order (docs/DEVELOP.md §Render graph): source-level noise
    /// reduction (non-RAW), lens optics, HDR, dehaze, local contrast, the
    /// pointwise develop, the recipe's LUT (the look, on the fully toned
    /// picture), sharpening and fringe, geometry with keystone, then
    /// the finish (vignette, grain) on the output frame.
    func graph(_ input: CIImage, recipe: EditRecipe, source: DevelopSource, scale: Double,
               lightFrom proxy: CIImage? = nil, reference: CIImage? = nil, grainSeed: Double = 0,
               cacheIntermediates: Bool = true) -> CIImage {
        var staged = baseStages(input, recipe: recipe, source: source, scale: scale,
                                lightFrom: proxy, reference: reference,
                                cacheIntermediates: cacheIntermediates)
        layerStages(&staged, recipe: recipe, source: source, scale: scale, lightFrom: proxy)
        var picture = staged.image
        if let protection = recipe.protection, !protection.isIdentity,
           let extremes = extremes(of: staged.chain, recipe: recipe, source: source) {
            picture = protect(picture, protection, extremes: extremes)
        }
        return finalStages(picture, recipe: recipe, scale: scale, grainSeed: grainSeed,
                           cacheIntermediates: cacheIntermediates, lastCut: staged.lastCut)
    }

    /// The graph up to and including the base develop pass, with the chain
    /// the layers continue from.
    struct Staged {
        var image: CIImage
        var chain: Chain
        /// What the base stages put on the small twin, for layers.
        var twinCarried: Bool
        /// Most recent cached intermediate cut, so `finalStages` avoids
        /// adding an empty passthrough cut when nothing ran since.
        var lastCut: CIImage?
        /// True when no base local stage ran between `chain.origin` and
        /// `pointwise`, so `image` already holds `pointwise(chain.origin)`.
        var originIsPrePointwise: Bool
    }

    /// Layers need the twin as it stands after the base stages; this says
    /// whether any effective layer has a local stage of its own.
    static func layersNeedLocal(_ recipe: EditRecipe) -> (hdr: Bool, dehaze: Bool, clarity: Bool) {
        var out = (hdr: false, dehaze: false, clarity: false)
        for layer in recipe.layers ?? [] where layer.isEffective {
            let a = layer.adjustments
            if let h = a.highDynamicRange, h.highlights != 0 || h.shadows != 0 { out.hdr = true }
            if let d = a.dehaze, d.amount != 0 { out.dehaze = true }
            if let c = a.clarity, c.clarity != 0 { out.clarity = true }
        }
        return out
    }

    func baseStages(_ input: CIImage, recipe: EditRecipe, source: DevelopSource, scale: Double,
                    lightFrom proxy: CIImage?, reference input2: CIImage?,
                    cacheIntermediates: Bool = true) -> Staged {
        // Cache cut 0: the decoded source. Without it a lens or noise slider,
        // which changes what comes next, would re-run the decoder (a RAW
        // demosaic is 400 ms) whenever automatic caching is off.
        //
        // Not on a frame bigger than `sourceCutPixels`: the global stages
        // (airlight, the small twins) ask for the whole frame, so at 100% on
        // 24 MP this cut was a 192 MB buffer more, which took the full recipe
        // over the 512 MB target. There the decoder's own cache stands in.
        //
        // Neither cut when a RAW's highlights or shadows are on and no lens
        // stage follows: `RAWLinearTone` keeps its own input, so all that is
        // left above here is one kernel pass, and a cut would be a whole-frame
        // buffer rewritten on every tick of those sliders (8.7 → 5.4 GB peak
        // at 100% on 24 MP, 8.3 → 4.1 GB at fit, no slower; developbench
        // --drag, 2026-11-05).
        let cutIsInDecoder = source.kind == .raw && recipe.lens == nil
            && (recipe.highDynamicRange.map { $0.highlights != 0 || $0.shadows != 0 } ?? false)
        let optics = (recipe.lens != nil || recipe.noiseReduction != nil) && !cutIsInDecoder
        let pixels = Double(input.extent.width) * Double(input.extent.height)
        var image = cacheIntermediates && optics && pixels <= Self.sourceCutPixels
            ? input.insertingIntermediate(cache: true) : input
        func throughOptics(_ picture: CIImage, scale: Double) -> CIImage {
            var out = picture
            // A RAW's noise reduction is the decoder's, where it has one.
            if source.kind != .raw {
                out = reduceNoise(out, recipe.noiseReduction, scale: scale)
            } else if !source.decoderReducesNoise {
                out = reduceNoise(out, recipe.noiseReduction, scale: scale, sharpens: false)
            }
            return lensCorrection(out, recipe.lens)
        }
        image = throughOptics(image, scale: scale)
        let reference = input2.map { throughOptics($0, scale: Self.referenceScale) }
        // Cache cut 1: source, noise reduction and optics. Static while any
        // later slider drags, and the most expensive thing to lose. (With no
        // optics the source itself is this cut.)
        var lastCut: CIImage?
        if cacheIntermediates {
            if !cutIsInDecoder {
                image = image.insertingIntermediate(cache: true)
            }
            lastCut = image
        }

        let layerLocal = Self.layersNeedLocal(recipe)
        let wantsTwin = layerLocal.hdr || layerLocal.dehaze || layerLocal.clarity
        let dehazing = recipe.dehaze.map { $0.amount != 0 } ?? false
        let clarifying = recipe.clarity.map { $0.clarity != 0 } ?? false
        let light = lightImage(needed: dehazing || layerLocal.dehaze, proxy: proxy, input: input,
                               picture: reference ?? image, source: source)
        var chain = Chain(image: image, small: nil, light: light, reference: reference,
                          cacheIntermediates: cacheIntermediates)
        chain.origin = image
        let hdr = Self.hdrAfterSource(recipe, source: source)
        let hdrBase = hdr.map { $0.highlights != 0 || $0.shadows != 0 } ?? false
        let guiding = dehazing || clarifying || hdrBase || layerLocal.hdr || layerLocal.dehaze || layerLocal.clarity
        if guiding { chain.guide = makeGuide(chain.basis, cache: cacheIntermediates) }
        let carry = wantsTwin
        if let hdr {
            highDynamicRange(&chain, hdr: hdr, carry: dehazing || clarifying || carry)
        }
        if let dehaze = recipe.dehaze, dehaze.amount != 0 {
            if chain.small == nil {
                chain.small = originSmall(for: &chain, cache: cacheIntermediates)
            }
            self.dehaze(&chain, amount: dehaze.amount / 100, carry: clarifying || carry)
        }
        image = chain.image
        if let clarity = recipe.clarity, !clarity.isIdentity {
            if clarity.clarity != 0, chain.small == nil {
                chain.small = originSmall(for: &chain, cache: cacheIntermediates)
            }
            image = localContrast(chain, clarity, scale: scale)
        }
        let adapting = recipe.adaptiveTone.map { !$0.isIdentity } ?? false
        if let tone = recipe.adaptiveTone, adapting {
            let small = originSmall(for: &chain, cache: cacheIntermediates)
            image = adaptiveTone(image, tone, origin: chain.origin, basis: chain.reference,
                                 small: small, cacheIntermediates: cacheIntermediates)
        }
        let structuring = recipe.monochrome?.hasStructure ?? false
        if let monochrome = recipe.monochrome, structuring {
            image = structure(image, monochrome, origin: chain.origin, basis: chain.reference,
                              scale: scale, cacheIntermediates: cacheIntermediates)
        }

        let originIsPrePointwise = (image === chain.origin)
        // Cache cut 2: after the local stages, whose guided bases are the
        // costliest per frame; only worth a buffer if there are any.
        if cacheIntermediates && (chain.small != nil || dehazing || clarifying || structuring || adapting || hdr != nil) {
            image = image.insertingIntermediate(cache: true)
            lastCut = image
        }
        image = pointwise(image, recipe: recipe, source: source)
        // Cache cut 2b: with layers, the base's result, so a layer slider
        // re-runs the layer and not the base.
        if cacheIntermediates && recipe.layers?.contains(where: \.isEffective) == true {
            image = image.insertingIntermediate(cache: true)
            lastCut = image
        }
        return Staged(image: image, chain: chain, twinCarried: carry,
                      lastCut: lastCut, originIsPrePointwise: originIsPrePointwise)
    }

    /// What the base's HDR stage still has to do once the source is decoded.
    /// A RAW's highlights and shadows already happened in the decoder
    /// (`RAWLinearTone`); a layer's cannot, and stay in the layer's stage.
    static func hdrAfterSource(_ recipe: EditRecipe, source: DevelopSource) -> EditRecipe.HighDynamicRange? {
        guard var hdr = recipe.highDynamicRange else { return nil }
        guard source.kind == .raw else { return hdr }
        hdr.highlights = 0
        hdr.shadows = 0
        return hdr.whites != 0 || hdr.blacks != 0 ? hdr : nil
    }

    /// The atmospheric light for dehaze, base or layer: the RAW's from the
    /// proxy (see `airlight(of:)`); a still's reduced directly.
    func lightImage(needed: Bool, proxy: CIImage?, input: CIImage, picture: CIImage,
                    source: DevelopSource) -> CIImage? {
        guard needed else { return nil }
        if let proxy { return airlight(of: proxy) }
        if source.kind == .raw && input.extent.width > Self.proxyLongEdge * 1.5 { return Self.fallbackLight }
        return airlight(of: picture)
    }

    /// Sharpening and fringe, geometry with keystone, vignette and grain.
    func finalStages(_ picture: CIImage, recipe: EditRecipe, scale: Double, grainSeed: Double = 0,
                     cacheIntermediates: Bool = true, lastCut: CIImage? = nil) -> CIImage {
        var image = lutStage(picture, recipe: recipe)
        image = lookMatchStage(image, recipe: recipe)
        if let toning = recipe.monochrome?.toning, !toning.isIdentity {
            image = tone(image, toning)
        }
        let sharpening = recipe.sharpening.flatMap { $0.isIdentity ? nil : $0 }
        let fringe = (recipe.purpleFringe?.amount ?? 0) / 100
        if let sharpening, fringe != 0 {
            image = detail(image, sharpening, fringe: fringe, scale: scale)
        } else if let sharpening {
            image = sharpen(image, sharpening, scale: scale)
        } else if fringe != 0 {
            image = defringe(image, amount: fringe, scale: scale)
        }
        // Cache cut 3: everything before geometry and finish, so a straighten,
        // crop, keystone, vignette, grain or burn-edges drag only re-runs the
        // warp and finish — skipped on passthrough so an already-cached cut is
        // not wrapped in an empty intermediate.
        let hasFinalWork = recipe.keystone != nil || recipe.geometry != nil
            || recipe.vignette != nil || recipe.grain != nil || recipe.burnEdges != nil
        let ranSinceCut = lastCut.map { image !== $0 } ?? (image !== picture)
        if cacheIntermediates && hasFinalWork && ranSinceCut {
            image = image.insertingIntermediate(cache: true)
        }
        image = GeometryMath.apply(recipe.geometry, keystone: recipe.keystone, to: image)
        return finish(image, vignette: recipe.vignette, grain: recipe.grain, burn: recipe.burnEdges,
                      scale: scale, grainSeed: grainSeed)
    }

    /// The recipe's LUT: the look stage, first of the final stages. The cube
    /// arrives **pre-adapted** to the working space (`LUTAdapter.bake`), so
    /// runtime is one `CIColorCube` lookup — never a second graph, never a
    /// kernel — followed by the output convention `LogCorrection.apply`
    /// established: the table's output is tagged with the encoding the LUT
    /// itself ends in (Rec.709 for the camera-log domains, sRGB for
    /// display-sRGB LUTs) and matched back into the working space, so detail,
    /// geometry and the finish see linear data and the display transform
    /// happens once, downstream, where it belongs.
    ///
    /// A digest the resolver doesn't know skips the stage silently — tiles
    /// and exports keep working while a LUT is missing; the panel says so.
    /// Intensity blends the graded picture with the passthrough, in the
    /// working space, at 100 leaving the full table.
    ///
    /// A stack runs its entries in recipe order, each on the previous one's
    /// blended result — the plain loop (2026-11-08), measured before any
    /// pre-composition into one cube: `CIColorCube` is one texture read per
    /// entry, and the agreed cap of `LUT.maxStack` keeps the chain short.
    /// An entry that is disabled, at zero, or unresolved is skipped the way
    /// a lone one is, so a missing second LUT never silences the first.
    func lutStage(_ picture: CIImage, recipe: EditRecipe) -> CIImage {
        guard let stack = recipe.luts, !stack.isEmpty else { return picture }
        var image = picture
        for lut in stack.prefix(EditRecipe.LUT.maxStack) {
            image = lutEntry(image, lut)
        }
        return image
    }

    /// One entry of the stack over `picture`.
    private func lutEntry(_ picture: CIImage, _ lut: EditRecipe.LUT) -> CIImage {
        guard lut.isEnabled, lut.intensity > 0,
              let cube = resolvedCube(lut) else { return picture }
        var graded = picture.applyingFilter("CIColorCube", parameters: [
            "inputCubeDimension": cube.dimension,
            "inputCubeData": lutBox(for: lut, cube: cube),
        ])
        let encoded = lut.inputDomain == .displaySRGB
            ? CGColorSpace(name: CGColorSpace.sRGB)
            : CGColorSpace(name: CGColorSpace.itur_709)
        if let encoded, let matched = graded.matchedToWorkingSpace(from: encoded) {
            graded = matched
        }
        let t = min(max(lut.intensity / 100, 0), 1)
        guard t < 1 else { return graded }
        // The dissolve runs from its receiver (time 0) to `inputTargetImage`
        // (time 1); the receiver is the graded picture and the target is the
        // passthrough, so the fraction of the *table* is 1 − t.
        return graded.applyingFilter("CIDissolveTransition", parameters: [
            "inputTargetImage": picture,
            "inputTime": 1 - t,
        ])
    }

    /// The entry's cube: the bake for its own input domain when the resolver
    /// keeps one per domain (the app's catalog), the digest's only answer
    /// otherwise.
    private func resolvedCube(_ lut: EditRecipe.LUT) -> LUTCube? {
        if let byDomain = luts as? any LUTDomainResolving {
            return byDomain.lutCube(for: lut.digest, domain: lut.inputDomain)
        }
        return luts?.lutCube(for: lut.digest)
    }

    /// The cube's bytes as one shared immutable `NSData`, bridged once per
    /// digest and domain and then reused across every `DevelopEngine` instance.
    /// The domain is in the key because the same table baked for another input
    /// domain is another cube: keyed by digest alone, a long-lived engine
    /// (canvas, tiles, video) kept the first bake after a domain change while a
    /// fresh export engine showed the new one.
    private func lutBox(for lut: EditRecipe.LUT, cube: LUTCube) -> NSData {
        Self.sharedLUTBoxes.box(for: LUTBoxKey(digest: lut.digest, domain: lut.inputDomain), data: cube.data).data
    }

    private struct LUTBoxKey: Hashable, Sendable {
        let digest: String
        let domain: EditRecipe.LUTDomain
    }

    /// `NSData` is mutable in theory; sharing it with Core Image from several
    /// threads is safe only because nothing writes after init.
    private final class LUTBox: @unchecked Sendable {
        let data: NSData
        init(_ data: Data) { self.data = data as NSData }
    }

    /// Process-wide resolved cube cache (bounded LRU) shared across all
    /// `DevelopEngine` instances.
    private final class LUTBoxCache: Sendable {
        private struct Entry: Sendable {
            let box: LUTBox
            var lastUse: UInt64
        }

        private struct State: Sendable {
            var entries: [LUTBoxKey: Entry] = [:]
            var clock: UInt64 = 0
        }

        private static let capacity = 64
        private let state = Mutex(State())

        func box(for key: LUTBoxKey, data: Data) -> LUTBox {
            state.withLock { state in
                state.clock &+= 1
                if var existing = state.entries[key] {
                    existing.lastUse = state.clock
                    state.entries[key] = existing
                    return existing.box
                }
                let box = LUTBox(data)
                state.entries[key] = Entry(box: box, lastUse: state.clock)
                while state.entries.count > Self.capacity,
                      let oldest = state.entries.min(by: { $0.value.lastUse < $1.value.lastUse })?.key {
                    state.entries[oldest] = nil
                }
                return box
            }
        }
    }

    // MARK: Stages

    /// `carry`: a later local stage will want the small twin as it is after
    /// this one, so it is changed in step.
    func highDynamicRange(_ chain: inout Chain, hdr: EditRecipe.HighDynamicRange, carry: Bool) {
        let parameters = CIVector(x: hdr.highlights / 100, y: hdr.shadows / 100,
                                  z: hdr.whites / 100, w: hdr.blacks / 100)
        let image = chain.image
        // The light is tone-mapped like any pixel of the picture.
        if let light = chain.light {
            chain.light = kernels.hdrTone.apply(extent: light.extent, arguments: [light, light, parameters, 0.0]) ?? light
        }
        guard hdr.highlights != 0 || hdr.shadows != 0 else {
            // Whites and blacks are global: the "base" is never consulted.
            chain.image = kernels.hdrTone.apply(extent: image.extent, arguments: [image, image, parameters, 0.0]) ?? image
            if carry, let small = chain.small {
                let updated = kernels.hdrTone.apply(extent: small.extent, arguments: [small, small, parameters, 0.0]) ?? small
                chain.small = updated
                chain.hdrSmall = updated
            }
            return
        }
        let small = chain.small ?? originSmall(for: &chain, cache: chain.cacheIntermediates)
        let blurred = Self.blur(small, sigma: Double(max(small.extent.width, small.extent.height)) * 0.012)
        let base = guided(blurred, in: chain, lumaSigma: 0.15)
        chain.image = kernels.hdrTone.apply(extent: image.extent, arguments: [image, base, parameters, 0.0]) ?? image
        if carry {
            let updated = kernels.hdrTone.apply(extent: small.extent, arguments: [small, blurred, parameters, 0.0]) ?? small
            chain.small = updated
            chain.hdrSmall = updated
        } else {
            chain.small = small
        }
    }

    /// Reuses or creates the pre-HDR small twin of `chain.basis` once per graph.
    func originSmall(for chain: inout Chain, cache: Bool = true) -> CIImage {
        if let existing = chain.originSmall { return existing }
        let made = makeSmall(chain.basis, cache: cache)
        chain.originSmall = made
        return made
    }

    /// The picture, scaled to `proxyLongEdge` on the long edge, and kept.
    ///
    /// The rendered image scaled down, not a second decode: a RAW decoder
    /// holds about 1.5 GB for a 24 MP frame whatever its scale factor
    /// (developbench), so one decoder per picture is the budget.
    func makeSmall(_ image: CIImage, cache: Bool = true) -> CIImage {
        let long = Double(max(image.extent.width, image.extent.height))
        let factor = min(Self.proxyLongEdge / max(long, 1), 1)
        let small = factor < 0.999 ? Self.reduced(image, by: factor) : image
        return cache ? small.insertingIntermediate(cache: true) : small
    }

    /// The pre-HDR picture reduced to `guideLongEdge`, kept: it depends only
    /// on the source, noise reduction and optics, so every drag after those
    /// reuses it. Edges do not move with tone, so one guide serves HDR,
    /// dehaze and clarity alike.
    func makeGuide(_ image: CIImage, cache: Bool = true) -> CIImage {
        let long = Double(max(image.extent.width, image.extent.height))
        let factor = Self.guideLongEdge / max(long, 1)
        guard factor < 0.75 else { return image }
        let guide = Self.reduced(image, by: factor)
        return cache ? guide.insertingIntermediate(cache: true) : guide
    }

    /// `image` Lanczos-reduced by `factor`, with the picture extended past
    /// its border first and the result cut to whole pixels. Reduced bare,
    /// the outermost pixels come out part picture, part nothing, and every
    /// blur made from the twin carries that darkness inwards.
    static func reduced(_ image: CIImage, by factor: Double) -> CIImage {
        let filter = CIFilter.lanczosScaleTransform()
        filter.inputImage = image.clampedToExtent()
        filter.scale = Float(factor)
        filter.aspectRatio = 1
        let e = image.extent.applying(CGAffineTransform(scaleX: factor, y: factor))
        return (filter.outputImage ?? image).cropped(to: CGRect(
            x: e.minX.rounded(.up), y: e.minY.rounded(.up),
            width: max(e.width.rounded(.down), 1), height: max(e.height.rounded(.down), 1)))
    }

    /// `small` (a blurred, scaled-down copy of the picture) as a base the
    /// size of the chain's image: guided upsampled at the guide's size, then
    /// scaled up the rest of the way.
    func guided(_ small: CIImage, in chain: Chain, lumaSigma: Double) -> CIImage {
        let full = chain.image.extent
        let guide = chain.guide ?? chain.image
        let up = Self.upsample(small, guide: guide, lumaSigma: lumaSigma)
        guard guide.extent.width < full.width - 0.5 else { return up }
        let scaled = up.transformed(by: CGAffineTransform(
            scaleX: full.width / guide.extent.width, y: full.height / guide.extent.height))
        return scaled.cropped(to: full)
    }

    static func blur(_ image: CIImage, sigma: Double) -> CIImage {
        guard sigma > 0.01 else { return image }
        return image.clampedToExtent().applyingGaussianBlur(sigma: sigma).cropped(to: image.extent)
    }

    /// `small` (a blurred copy of a scaled-down `guide`) back to the guide's
    /// size, following the guide's edges instead of smearing across them.
    static func upsample(_ small: CIImage, guide: CIImage, lumaSigma: Double) -> CIImage {
        let upsample = CIFilter.edgePreserveUpsample()
        upsample.inputImage = guide
        upsample.smallImage = small
        upsample.spatialSigma = 3
        upsample.lumaSigma = Float(lumaSigma)
        return upsample.outputImage?.cropped(to: guide.extent) ?? guide
    }

    /// Tone and colour in one kernel pass; see `KernelLibrary.develop`.
    /// `exposureInKernel`: a layer's exposure is applied here even for a RAW
    /// (the decoder's belongs to the base).
    func pointwise(_ image: CIImage, recipe: EditRecipe, source: DevelopSource,
                   exposureInKernel: Bool = false) -> CIImage {
        let exposure = recipe.exposure ?? .init()
        // RAW exposure happens inside the decoder, before its tone curve.
        let ev = source.kind == .raw && !exposureInKernel ? 0 : exposure.exposure
        let toneLUT = ToneLUT.image(levels: recipe.levels, curves: recipe.curves,
                                    beyond: ((recipe.protection?.shadows ?? 0) > 0, (recipe.protection?.highlights ?? 0) > 0))
        let hasTone = ev != 0 || exposure.contrast != 0 || exposure.brightness != 0
            || exposure.saturation != 0 || toneLUT != nil

        let editor = recipe.colorEditor.flatMap { $0.isIdentity ? nil : $0 }
        let balance = recipe.colorBalance.flatMap { $0.isIdentity ? nil : $0 }
        let mono = recipe.blackAndWhite.flatMap { $0.isEnabled ? $0 : nil }
        let skin = editor?.skinTone
        let hasColor = editor != nil || balance != nil || mono != nil
        guard hasTone || hasColor else { return image }

        let tones = toneLUT ?? Self.identityLUT
        let hues = (hasColor ? ColorLUT.image(editor: editor, blackAndWhite: mono) : nil) ?? Self.identityColorLUT
        let tone = CIVector(x: ev, y: exposure.contrast / 100,
                            z: exposure.brightness / 100 * 0.8, w: exposure.saturation / 100)
        let toneFlags = CIVector(x: toneLUT == nil ? 0 : 1, y: hasTone ? 1 : 0, z: 0, w: 0)
        let zones = balance ?? .init()
        let skinVector = CIVector(
            x: (skin?.range.hue ?? 0) * .pi / 180,
            y: (skin?.uniformityHue ?? 0) / 100,
            z: (skin?.uniformitySaturation ?? 0) / 100,
            w: (skin?.uniformityLightness ?? 0) / 100)
        let skinTarget = CIVector(x: skin?.targetChroma ?? 0, y: skin?.targetLightness ?? 0, z: 0, w: 0)
        let colorFlags = CIVector(x: editor == nil ? 0 : 1, y: balance == nil ? 0 : 1,
                                  z: skin.map { $0.isIdentity ? 0 : 1 } ?? 0, w: mono == nil ? 0 : 1)
        return kernels.develop.apply(
            extent: image.extent,
            roiCallback: { index, rect in index == 1 ? tones.extent : index == 2 ? hues.extent : rect },
            arguments: [image, tones, hues, tone, toneFlags,
                        ColorBalanceParameters.vector(zones.master), ColorBalanceParameters.vector(zones.shadows),
                        ColorBalanceParameters.vector(zones.midtones), ColorBalanceParameters.vector(zones.highlights),
                        skinVector, skinTarget,
                        mono.map(ColorBalanceParameters.splitTone) ?? CIVector(x: 0, y: 0, z: 0, w: 0),
                        colorFlags]) ?? image
    }

    /// Never sampled with effect (its flags are off), but the sampler needs an image.
    private static let identityColorLUT = CIImage(color: CIColor(red: 0.5, green: 0.5, blue: 0.5, alpha: 1))
        .cropped(to: CGRect(x: 0, y: 0, width: ColorLUT.width, height: 2))

    /// Never sampled (the kernel's flag skips it), but a sampler argument
    /// needs an image.
    private static let identityLUT = CIImage(color: .black).cropped(to: CGRect(x: 0, y: 0, width: ToneLUT.size, height: 1))
}

/// A developed picture: origin at zero, at `scale` of the oriented source.
public struct DevelopedImage: Sendable {
    public let image: CIImage
    /// Pixels of `image` per oriented source pixel (before crop).
    public let scale: Double
}

// MARK: - Encoded renders

/// An encoded still: a grid tile or a preview of the developed picture.
public struct EncodedRender: Sendable {
    public let data: Data
    public let pixelWidth: Int
    public let pixelHeight: Int
}

extension DevelopEngine {
    /// For renders that are encoded and cached rather than shown live: grid
    /// tiles and previews. Never caches intermediates, so a background tile
    /// render cannot evict the live canvas's demosaic.
    public static let encodeContext = CIContext(options: [
        .cacheIntermediates: false,
        .memoryTarget: 512,
        .name: "mirume.develop.encode",
    ])

    private static let sRGB = CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB()

    /// The developed picture, its long edge at most `longEdge` pixels, as a
    /// JPEG in sRGB (what grid tiles are).
    public func renderJPEG(_ source: DevelopSource, recipe: EditRecipe, longEdge: Int,
                           quality: Double = 0.8, preferLoadedScale: Bool = true) -> EncodedRender? {
        let output = GeometryMath.outputSize(recipe.normalized.geometry, input: source.orientedSize)
        let long = max(output.width, output.height)
        guard long > 0 else { return nil }
        let scale = min(Double(longEdge) / Double(long), 1)
        let developed = render(source, recipe: recipe, scale: scale,
                               cacheIntermediates: false, preferLoadedScale: preferLoadedScale)

        // The source scale snaps up for RAW; the remainder is a resample.
        var image = developed.image
        let remainder = scale / developed.scale
        if remainder < 0.999 {
            let filter = CIFilter.lanczosScaleTransform()
            filter.inputImage = image
            filter.scale = Float(remainder)
            filter.aspectRatio = 1
            image = filter.outputImage ?? image
            image = image.cropped(to: image.extent.integral)
        }
        let options: [CIImageRepresentationOption: Any] = [
            CIImageRepresentationOption(rawValue: kCGImageDestinationLossyCompressionQuality as String): quality,
        ]
        guard let data = Self.encodeContext.jpegRepresentation(of: image, colorSpace: Self.sRGB, options: options)
        else { return nil }
        return EncodedRender(data: data, pixelWidth: Int(image.extent.width), pixelHeight: Int(image.extent.height))
    }
}

/// A resolver that keeps one bake per digest *and input domain* — the app's
/// `LUTCatalog`. The engine asks it with the entry's own domain, so the cube
/// and the colour-space match after it always agree, and two recipes that
/// read one table in two domains each get their own. A plain `LUTResolving`
/// still works, on the contract that its answer for a digest never changes.
public protocol LUTDomainResolving: LUTResolving {
    func lutCube(for digest: String, domain: EditRecipe.LUTDomain) -> LUTCube?
}
