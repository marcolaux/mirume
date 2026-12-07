import CoreImage
import CoreImage.CIFilterBuiltins
import Foundation
import MirumeCore

// Layers (Phase 5): local adjustments through masks, run after the base
// develop pass and before sharpening (docs/DEVELOP.md, "Phase 5 design").
//
// A layer's tools run through the same stages as the base: the HDR, dehaze
// and clarity stages on the shared twin (carried through the base develop
// pass, so a layer's bases see the picture as the base left it), then the
// fused `develop` kernel with the layer's parameters, then a blend through
// mask × opacity. Layers apply in order, each over the one before.

extension DevelopEngine {
    func layerStages(_ staged: inout Staged, recipe: EditRecipe, source: DevelopSource, scale: Double,
                     lightFrom proxy: CIImage?) {
        let layers = (recipe.layers ?? []).filter(\.isEffective)
        guard !layers.isEmpty else { return }

        let needs = Self.layersNeedLocal(recipe)
        var twin: CIImage?
        if needs.hdr || needs.dehaze || needs.clarity {
            // The twin through the base develop pass, as the picture went.
            let small = staged.chain.small
                ?? originSmall(for: &staged.chain, cache: staged.chain.cacheIntermediates)
            twin = pointwise(small, recipe: recipe, source: source)
        }
        // When no base local stage ran between `chain.origin` and `pointwise`,
        // `staged.image` already holds the cached full-res `pointwise` output,
        // so layer `structure` can reuse it without re-running `pointwise`.
        let baseDetailed = staged.originIsPrePointwise ? staged.image : nil
        var image = staged.image
        for layer in layers {
            let adjustments = layer.adjustments.layerAdjustments
            let mask = MaskBuilder.image(layer.mask, source: source, lens: recipe.lens, scale: scale, picture: image,
                                         original: staged.chain.origin)
            let fitted = mask.extent == image.extent ? mask : mask.clampedToExtent().cropped(to: image.extent)
            // Heal and clone first: the layer's adjustments apply to the
            // retouched picture, through the same mask.
            let content = layer.retouch.map { retouched(image, $0, mask: fitted) } ?? image
            var chain = Chain(image: content, small: twin, light: staged.chain.light,
                              guide: staged.chain.guide, reference: staged.chain.reference,
                              cacheIntermediates: staged.chain.cacheIntermediates)

            if let balance = adjustments.whiteBalance, balance.temperature != nil || balance.tint != nil {
                chain.image = shiftWhiteBalance(chain.image, balance)
            }
            if let smoothing = adjustments.smoothing, smoothing.amount > 0 {
                chain.image = smooth(chain.image, smoothing)
            }
            let hdr = adjustments.highDynamicRange.flatMap { $0.highlights != 0 || $0.shadows != 0 || $0.whites != 0 || $0.blacks != 0 ? $0 : nil }
            let dehazing = (adjustments.dehaze?.amount ?? 0) != 0
            let clarifying = (adjustments.clarity?.clarity ?? 0) != 0
            if let hdr { highDynamicRange(&chain, hdr: hdr, carry: dehazing || clarifying) }
            if dehazing, let dehaze = adjustments.dehaze {
                if chain.light == nil {
                    chain.light = lightImage(needed: true, proxy: proxy, input: image,
                                             picture: chain.basis, source: source)
                }
                self.dehaze(&chain, amount: dehaze.amount / 100, carry: clarifying)
            }
            var layered = chain.image
            if let clarity = adjustments.clarity, !clarity.isIdentity {
                layered = localContrast(chain, clarity, scale: scale)
            }
            if let tone = adjustments.adaptiveTone, !tone.isIdentity {
                let small = originSmall(for: &staged.chain, cache: staged.chain.cacheIntermediates)
                layered = adaptiveTone(layered, tone, origin: staged.chain.origin, basis: staged.chain.reference,
                                       small: small, cacheIntermediates: staged.chain.cacheIntermediates) {
                    self.pointwise($0, recipe: recipe, source: source)
                }
            }
            // Structure inside a layer: what a control point's Structure is.
            if let monochrome = adjustments.monochrome, monochrome.hasStructure {
                layered = structure(layered, monochrome, origin: staged.chain.origin, basis: staged.chain.reference,
                                    detailed: baseDetailed, scale: scale,
                                    cacheIntermediates: staged.chain.cacheIntermediates) {
                    self.pointwise($0, recipe: recipe, source: source)
                }
            }
            layered = pointwise(layered, recipe: adjustments, source: source, exposureInKernel: true)

            // A mask that is a small spot only needs its box. The blend is
            // done there, on inputs cropped to it, so the layer's develop,
            // local stages and mask are evaluated for that box and nothing
            // else (Core Image pulls only what is asked). Built-in
            // `CIBlendWithMask` rather than `layerBlend`: that colour kernel,
            // composited over the picture, was evaluated outside its extent
            // (Core Image fuses the two and loses the clip).
            let opacity = min(max(layer.opacity, 0), 100) / 100
            let box = MaskBuilder.bounds(layer.mask, extent: image.extent, source: source, lens: recipe.lens).map { $0.integral.intersection(image.extent) }
            if let box, box.width * box.height < image.extent.width * image.extent.height * 0.6 {
                guard !box.isEmpty else { continue }
                let scaled = CIFilter.colorMatrix()
                scaled.inputImage = fitted
                scaled.rVector = CIVector(x: opacity, y: 0, z: 0, w: 0)
                scaled.gVector = CIVector(x: 0, y: opacity, z: 0, w: 0)
                scaled.bVector = CIVector(x: 0, y: 0, z: opacity, w: 0)
                scaled.aVector = CIVector(x: 0, y: 0, z: 0, w: 1)
                let blend = CIFilter.blendWithMask()
                blend.inputImage = layered.cropped(to: box)
                blend.backgroundImage = image
                blend.maskImage = (scaled.outputImage ?? fitted).cropped(to: box)
                image = blend.outputImage?.cropped(to: image.extent) ?? image
            } else {
                image = kernels.layerBlend.apply(extent: image.extent,
                                                 arguments: [layered, image, fitted, NSNumber(value: opacity)]) ?? image
            }
        }
        staged.image = image
    }

    /// Clone: the picture moved so the source lands on the target. Heal: that,
    /// with the source's low frequencies replaced by the target's own
    /// surroundings (see `healCompose`). `offset` runs from the target to the
    /// source in mask space; y is down there and up in Core Image.
    func retouched(_ image: CIImage, _ retouch: EditRecipe.Retouch, mask: CIImage) -> CIImage {
        let extent = image.extent
        let dx = retouch.offset.x * Double(extent.width)
        let dy = retouch.offset.y * Double(extent.height)
        let shifted = image.clampedToExtent()
            .transformed(by: CGAffineTransform(translationX: -dx, y: dy))
            .cropped(to: extent)
        guard retouch.mode == .heal else { return shifted }
        // Wide enough that a spot's border reaches its middle: a blemish is
        // a percent or two of the long edge; anything bigger is a clone.
        let sigma = max(Double(max(extent.width, extent.height)) * 0.02, 1)
        let low = Self.coarseBlur(shifted, sigma: sigma)
        let outside = MaskBuilder.invert(mask, extent: extent)
        let weighted = MaskBuilder.composite(CIFilter.multiplyCompositing(), image, outside, extent)
        return kernels.healCompose.apply(
            extent: extent,
            arguments: [shifted, low, Self.coarseBlur(weighted, sigma: sigma),
                        Self.coarseBlur(outside, sigma: sigma)]) ?? shifted
    }

    /// A relative shift: the layer's temperature and tint say which light the
    /// area is lit by, and it is neutralised to the reference 6500 K / 0
    /// (so 6500 K / 0 is "no change", lower is cooler, higher warmer).
    func shiftWhiteBalance(_ image: CIImage, _ balance: EditRecipe.WhiteBalance) -> CIImage {
        let filter = CIFilter.temperatureAndTint()
        filter.inputImage = image
        filter.neutral = CIVector(x: balance.temperature ?? 6500, y: balance.tint ?? 0)
        filter.targetNeutral = CIVector(x: 6500, y: 0)
        return filter.outputImage?.cropped(to: image.extent) ?? image
    }

    /// Frequency-separation smoothing; the radii are fractions of the long
    /// edge, so fit and 100% agree.
    func smooth(_ image: CIImage, _ smoothing: EditRecipe.Smoothing) -> CIImage {
        let long = Double(max(image.extent.width, image.extent.height))
        let fine = Self.blur(image, sigma: max(long * 0.0007, 0.4))
        let coarse = Self.coarseBlur(image, sigma: max(long * 0.0045, 1))
        let parameters = CIVector(x: min(max(smoothing.amount, 0), 100) / 100,
                                  y: min(max(smoothing.texture, 0), 100) / 100)
        return kernels.smoothing.apply(extent: image.extent, arguments: [image, fine, coarse, parameters]) ?? image
    }
}
