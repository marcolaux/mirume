import CoreImage
import CoreImage.CIFilterBuiltins
import Foundation
import MirumeCore

// The monochrome toolset's stages (`EditRecipe.Monochrome`). Every kernel is a
// colour kernel, compiled from a Metal string of their own like every other
// (docs/DEVELOP.md, "Kernel cache hazard").

extension DevelopEngine {
    /// The long edge of the copy the structure family's bases are made on,
    /// and so its unit of length: a scale of "8" is 8/1400 of the frame,
    /// whatever size is being rendered. (1400 is the chart the targets were
    /// measured on; `research_notes/Silver Efex hands-on/measurements.md`.)
    static let structureFrame = 1400.0

    /// Structure's levels, in frame units, and where a difference stops
    /// being texture: in full below 13 levels of 255, an edge from 42.
    ///
    /// Fitted to how far Silver Efex moves a flat area 40 px from a step, by
    /// the step's height (2026-11-30): 11 levels beside a 20-level step, 10
    /// beside 30, 7 beside 40, nothing from 60 on. Ours with these: 8, 10, 8,
    /// nothing. The first setting (45 and 85) took a 60-level step for
    /// texture and moved the area by 25. The price is known: fine noise of 24
    /// levels and more gains ×2.0 where it gained ×2.5 (16 levels: ×2.4);
    /// what Silver Efex does with texture that strong was not measured.
    static let structureSteps: [Double] = [1, 2, 4, 8, 16, 32, 48]
    static let structureEdge = (texture: 13.0 / 255, edge: 42.0 / 255)
    /// The base's smoothing (`smoothedBase`), in frame units: the window, the
    /// wide blur everything is measured from, and the difference below which
    /// the picture counts as flat (4 levels).
    static let structureSmoothing = (window: 6.0, centre: 32.0, flat: 4.0 / 255)
    /// Fine Structure's band lies between its first level and its last, and
    /// its edge is much nearer: a 30-level step is already left alone.
    ///
    /// Its levels are pixels of the file, not frame units: Silver Efex's Fine
    /// Structure is the same curve in pixels on a 1.7 and on a 27 megapixel
    /// file (peak ×2.1 at 14 to 19 px; measured 2026-11-30), and in frame
    /// units ours peaked at 54 to 76 px on the large one and did nothing
    /// below 10. The user chose the file's pixels. On a file about the frame
    /// unit's size the two are the same thing.
    static let fineSteps: [Double] = [1, 2, 4, 8]
    static let fineEdge = (texture: 14.0 / 255, edge: 28.0 / 255)
    /// The longest edge Fine Structure's levels are worked out on at full
    /// size; a bigger picture is halved first (its finest level then is the
    /// halving itself).
    static let fineLongEdge = 3200.0

    /// The structure family (Structure, its three tonal ranges, Fine
    /// Structure), on the picture before the pointwise develop: its zones
    /// are the scene's, so a curve drawn afterwards does not move which
    /// texture a slider reaches.
    ///
    /// What is added is the detail of `origin`, the picture as it left the
    /// optics, not of `image` as the stages before this one made it: the
    /// frame-unit copy can then come from `basis` (the half-scale decode a
    /// render above fit already holds) and nothing here reduces the full
    /// frame, which at 100% of 24 MP is what made Core Image plan the whole
    /// pipeline at once (see `render`). Fit and 100% so add the same detail.
    ///
    /// `develop`: inside a layer, the base's pointwise develop, so the detail
    /// is that of the picture the layer works on.
    func structure(_ image: CIImage, _ monochrome: EditRecipe.Monochrome, origin: CIImage? = nil,
                   basis: CIImage? = nil, detailed precomputedDetailed: CIImage? = nil,
                   scale: Double = 1, cacheIntermediates: Bool = true,
                   develop: ((CIImage) -> CIImage)? = nil) -> CIImage {
        let extent = image.extent
        guard max(extent.width, extent.height) >= 16 else { return image }
        let range = EditRecipe.Monochrome.structureRange
        func unit(_ value: Double) -> Double { min(max(value, range.lowerBound), range.upperBound) / 100 }
        let zones = CIVector(x: unit(monochrome.structureShadows), y: unit(monochrome.structureMidtones),
                             z: unit(monochrome.structureHighlights), w: unit(monochrome.structure))
        let fine = unit(monochrome.fineStructure)
        let broad = zones.x != 0 || zones.y != 0 || zones.z != 0 || zones.w != 0
        guard broad || fine != 0 else { return image }

        let before = origin ?? image

        func enlarged(_ small: CIImage) -> CIImage {
            guard small.extent != extent else { return small }
            return small.clampedToExtent().transformed(by: CGAffineTransform(
                scaleX: extent.width / small.extent.width, y: extent.height / small.extent.height))
                .cropped(to: extent)
        }
        // The bases are always worked out over the whole copy, whatever part
        // of the picture is being drawn (`wholeFrame`). The cascade is about
        // a hundred small stages, each reading its input at five places. Asked
        // for a small region (one pixel under the pointer), Core Image
        // followed every one of those reads as a region of its own: a single
        // render made more than the 16,384 surfaces a process may hold, and
        // nothing in the app could draw after that (2026-11-30). Over the
        // whole copy the regions are all the same one.
        func walled(_ a: CIImage, _ b: CIImage, _ c: CIImage) -> CIImage? {
            let whole = a.extent
            guard let packed = kernels.structurePack.apply(extent: whole, arguments: [a, b, c]) else { return nil }
            return kernels.wholeFrame.apply(extent: whole, roiCallback: { _, _ in whole }, image: packed, arguments: [])?
                .insertingIntermediate(cache: cacheIntermediates)
        }

        // Broad structure (frame-unit copy at ≤ 1400 px): skipped completely
        // when only Fine Structure is active (`!broad`).
        var copy: CIImage?
        var packedTop: CIImage?
        var detailed = before
        if broad {
            detailed = precomputedDetailed ?? (develop?(before) ?? before)
            // The frame-unit copy. A picture that is already about that size is
            // its own copy; a smaller one (a grid tile) keeps its pixels and
            // takes fewer, wider levels.
            // The half-scale decode only where it is clearly bigger than the
            // copy (a source of 4200 px or more), so that the reduction below is
            // ours; a smaller picture is reduced itself, a few megapixels.
            var small = before
            if let basis, Double(max(basis.extent.width, basis.extent.height)) >= Self.structureFrame * 1.5 {
                small = basis
            }
            let long = Double(max(small.extent.width, small.extent.height))
            if long > Self.structureFrame * 1.15 {
                // A blur and a plain scale, not Lanczos: its ringing beside a
                // hard edge is small differences, which is what structure
                // amplifies (measured: ±10 levels of ripple beside a 20|235 edge
                // at +100).
                //
                // To a whole number of pixels each way, from the picture
                // continued past its border. A 3:2 frame's copy is 933⅓ high:
                // cut to 934 rows, the last one was a third picture and two
                // thirds nothing, read as dark, and structure lifted a band along
                // the top border by up to 20 levels at +100 (measured on 3000 ×
                // 2000, 2026-11-30; only above about 1600 px, so fit and export
                // differed).
                let ratio = long / Self.structureFrame
                let from = small.extent
                let width = max((from.width / ratio).rounded(), 1), height = max((from.height / ratio).rounded(), 1)
                let sx = width / from.width, sy = height / from.height
                small = small.clampedToExtent().applyingGaussianBlur(sigma: 0.5 * ratio)
                    .transformed(by: CGAffineTransform(scaleX: sx, y: sy))
                    .cropped(to: CGRect(x: (from.minX * sx).rounded(), y: (from.minY * sy).rounded(),
                                        width: width, height: height))
            }
            if small === before, let precomputedDetailed {
                small = precomputedDetailed
            } else {
                small = develop?(small) ?? small
            }
            guard let luma = kernels.structureLuma.apply(extent: small.extent, arguments: [small]) else { return image }
            let unitPixels = Double(max(luma.extent.width, luma.extent.height)) / Self.structureFrame
            var top = edgeAwareBases(luma, steps: Self.structureSteps, unitPixels: unitPixels,
                                     edge: Self.structureEdge).last ?? luma
            top = smoothedBase(top, of: luma, unitPixels: unitPixels)
            guard let topWall = walled(top, top, top) else { return image }
            copy = luma
            packedTop = topWall
        }

        // Fine Structure, in pixels of the file. Its copy is the picture at
        // the size being drawn (so a render at fit keeps of the band what a
        // reduction would), or half the file's size for a big picture at
        // full size: the half-scale decode when the render holds one, the
        // picture halved otherwise.
        var packedFine: CIImage?
        var fineAmount = fine
        if fine != 0 {
            var source = before
            var perFile = max(scale, 1e-3)      // the copy's pixels per pixel of the file
            let drawn = Double(max(before.extent.width, before.extent.height))
            // (A render above fit holds a half-scale decode whatever the
            // picture's size; a small picture keeps its own pixels.)
            let half = basis.map { Double(max($0.extent.width, $0.extent.height)) } ?? 0
            if drawn > Self.fineLongEdge, let basis, half < drawn, half >= drawn * 0.4 {
                source = basis
                perFile *= Double(basis.extent.width / before.extent.width)
            } else if drawn > Self.fineLongEdge {
                let from = before.extent
                let width = max((from.width / 2).rounded(), 1), height = max((from.height / 2).rounded(), 1)
                let sx = width / from.width, sy = height / from.height
                source = before.clampedToExtent().applyingGaussianBlur(sigma: 1)
                    .transformed(by: CGAffineTransform(scaleX: sx, y: sy))
                    .cropped(to: CGRect(x: (from.minX * sx).rounded(), y: (from.minY * sy).rounded(),
                                        width: width, height: height))
                perFile *= 0.5
            }
            if source === before, let precomputedDetailed {
                source = precomputedDetailed
            } else {
                source = develop?(source) ?? source
            }
            if let fineCopy = kernels.structureLuma.apply(extent: source.extent, arguments: [source]) {
                let bases = edgeAwareBases(fineCopy, steps: Self.fineSteps, unitPixels: perFile, edge: Self.fineEdge)
                // Where the first level falls below a pixel of the copy, the
                // copy itself is the band's fine end.
                let whole = Self.fineSteps[0] * perFile >= 0.75
                if let first = whole ? bases.first : fineCopy, let last = bases.last,
                   whole ? bases.count > 1 : !bases.isEmpty, let packed = walled(first, last, last) {
                    packedFine = packed
                } else {
                    fineAmount = 0      // nothing of the band survives at this size (a grid tile)
                }
            } else {
                fineAmount = 0
            }
        }
        if let copy, let packedTop {
            let enlargedTop = enlarged(packedTop)
            let enlargedFine = packedFine.map(enlarged) ?? enlargedTop
            return kernels.structureApply.apply(
                extent: extent,
                arguments: [image, detailed, enlarged(copy), enlargedTop, enlargedFine,
                            zones, CIVector(x: fineAmount, y: 0, z: 0, w: 0)]) ?? image
        }
        guard fineAmount != 0, let packedFine else { return image }
        let enlargedFine = enlarged(packedFine)
        return kernels.structureApply.apply(
            extent: extent,
            arguments: [image, image, enlargedFine, enlargedFine, enlargedFine,
                        zones, CIVector(x: fineAmount, y: 0, z: 0, w: 0)]) ?? image
    }

    /// `base` (an edge-avoiding base of `copy`) with its stair steps taken
    /// out: smoothed where the copy is smooth, left to follow the copy's
    /// edges elsewhere. See the kernels' comment for why and how.
    func smoothedBase(_ base: CIImage, of copy: CIImage, unitPixels: Double) -> CIImage {
        let extent = copy.extent
        let setting = Self.structureSmoothing
        let window = setting.window * unitPixels
        let wide = Self.blur(copy, sigma: setting.centre * unitPixels)
        guard let moments = kernels.structureMoments.apply(extent: extent, arguments: [copy, base, wide, 0.0]),
              let square = kernels.structureMoments.apply(extent: extent, arguments: [copy, base, wide, 1.0]),
              let coefficients = kernels.structureCoefficients.apply(
                extent: extent,
                arguments: [Self.blur(moments, sigma: window), Self.blur(square, sigma: window),
                            setting.flat * setting.flat]),
              let smooth = kernels.structureSmooth.apply(
                extent: extent, arguments: [copy, wide, Self.blur(coefficients, sigma: window)])
        else { return base }
        return smooth
    }

    /// The edge-avoiding bases of `image` after each level. Steps are given
    /// in frame units and taken in whole pixels of `image`; levels that fall
    /// below a pixel, or on the one before, are dropped.
    func edgeAwareBases(_ image: CIImage, steps: [Double], unitPixels: Double,
                        edge: (texture: Double, edge: Double)) -> [CIImage] {
        let extent = image.extent
        let limit = CIVector(x: edge.texture, y: edge.edge)
        var pixels: [Int] = []
        for step in steps {
            let p = Int((step * unitPixels).rounded())
            if p >= 1, p != pixels.last, Double(p) * 4 < Double(min(extent.width, extent.height)) { pixels.append(p) }
        }
        var bases: [CIImage] = []
        var current = image
        for step in pixels {
            for (dx, dy) in [(Double(step), 0.0), (0.0, Double(step))] {
                let source = current.clampedToExtent()
                func moved(_ k: Double) -> CIImage {
                    source.transformed(by: CGAffineTransform(translationX: k * dx, y: k * dy)).cropped(to: extent)
                }
                current = kernels.edgeAwarePass.apply(
                    extent: extent,
                    arguments: [current, moved(-2), moved(-1), moved(1), moved(2), limit]) ?? current
            }
            bases.append(current)
        }
        return bases
    }

    /// How far into the scale a protection slider at 100 starts to bend it.
    static let protectionReach = 0.4

    /// The brightest and the darkest tone of the developed picture, as two
    /// 1 × 1 pictures, for Tonality Protection.
    ///
    /// Measured on the small twin put through the base's tone stages (HDR,
    /// the pointwise develop), softened so one hot pixel is not "the
    /// brightest tone", and never on the full frame (see `render`). Dehaze,
    /// clarity, structure and layers are not in it: what they push further
    /// out than this clips as it would have.
    func extremes(of chain: Chain, recipe: EditRecipe, source: DevelopSource) -> (high: CIImage, low: CIImage)? {
        guard let before = chain.reference ?? chain.origin else { return nil }
        var small: CIImage
        if let hdrSmall = chain.hdrSmall {
            small = hdrSmall
        } else {
            small = chain.originSmall ?? makeSmall(before, cache: chain.cacheIntermediates)
            if let hdr = Self.hdrAfterSource(recipe, source: source) {
                let parameters = CIVector(x: hdr.highlights / 100, y: hdr.shadows / 100,
                                          z: hdr.whites / 100, w: hdr.blacks / 100)
                let base = Self.blur(small, sigma: Double(max(small.extent.width, small.extent.height)) * 0.012)
                small = kernels.hdrTone.apply(extent: small.extent, arguments: [small, base, parameters, 0.0]) ?? small
            }
        }
        let toned = pointwise(small, recipe: recipe, source: source)
        // The tone, not the channels: an area maximum is taken channel by
        // channel, and the brightest red with the brightest green and blue
        // from somewhere else is a pixel no picture holds. On a colour
        // picture with one channel past white (a saturated yellow under
        // Contrast +100) that made Highlights darken paper white from 255 to
        // 241 with no tone beyond it (measured 2026-11-30).
        let weights = CIVector(x: 0.2126, y: 0.7152, z: 0.0722, w: 0)
        let grey = toned.applyingFilter("CIColorMatrix", parameters: [
            "inputRVector": weights, "inputGVector": weights, "inputBVector": weights,
        ])
        let softened = Self.blur(grey, sigma: Double(max(toned.extent.width, toned.extent.height)) * 0.004)
        let maximum = CIFilter.areaMaximum()
        maximum.inputImage = softened
        maximum.extent = softened.extent
        let minimum = CIFilter.areaMinimum()
        minimum.inputImage = softened
        minimum.extent = softened.extent
        guard let high = maximum.outputImage, let low = minimum.outputImage else { return nil }
        if chain.cacheIntermediates {
            return (high.insertingIntermediate(cache: true), low.insertingIntermediate(cache: true))
        }
        return (high, low)
    }

    /// Tonality Protection, after the layers and before the look.
    func protect(_ image: CIImage, _ protection: EditRecipe.TonalityProtection,
                 extremes: (high: CIImage, low: CIImage)) -> CIImage {
        func unit(_ value: Double) -> Double { min(max(value, 0), 100) / 100 }
        let knees = CIVector(x: Self.protectionReach * unit(protection.shadows),
                             y: 1 - Self.protectionReach * unit(protection.highlights))
        return kernels.tonalityProtection.apply(
            extent: image.extent,
            arguments: [image, Self.stretch(extremes.high, to: image.extent),
                        Self.stretch(extremes.low, to: image.extent), knees]) ?? image
    }

    /// The toning, on the fully toned picture and after the look: the last
    /// thing that happens to a print's colour.
    func tone(_ image: CIImage, _ toning: EditRecipe.Toning) -> CIImage {
        let (tint, shape) = Self.toningParameters(toning)
        return kernels.toning.apply(extent: image.extent, arguments: [image, tint, shape]) ?? image
    }

    /// A grey scale from black to white with `toning` on it, for a preset's
    /// swatch: the real kernel, so the swatch is what the print will be.
    public func toningSwatch(_ toning: EditRecipe.Toning, width: Int = 64, height: Int = 8) -> CGImage? {
        let width = max(width, 2), height = max(height, 1)
        var bytes = [UInt8](repeating: 255, count: width * height * 4)
        for y in 0..<height {
            for x in 0..<width {
                let v = UInt8((Double(x) / Double(width - 1) * 255).rounded())
                let i = (y * width + x) * 4
                bytes[i] = v; bytes[i + 1] = v; bytes[i + 2] = v
            }
        }
        guard let space = CGColorSpace(name: CGColorSpace.sRGB) else { return nil }
        let ramp = CIImage(bitmapData: Data(bytes), bytesPerRow: width * 4, size: CGSize(width: width, height: height),
                           format: .RGBA8, colorSpace: space)
        return Self.encodeContext.createCGImage(tone(ramp, toning), from: ramp.extent, format: .RGBA8, colorSpace: space)
    }

    /// OKLab chroma of the silver at strength 100, and of the paper.
    static let silverChroma = 0.10
    static let paperChroma = 0.05

    static func toningParameters(_ toning: EditRecipe.Toning) -> (tint: CIVector, shape: CIVector) {
        func strength(_ value: Double) -> Double { min(max(value, 0), 100) / 100 }
        let silver = strength(toning.silverStrength) * silverChroma
        let paper = strength(toning.paperStrength) * paperChroma
        let sh = toning.silverHue * .pi / 180
        let ph = toning.paperHue * .pi / 180
        let balance = min(max(toning.balance, -100), 100) / 100
        return (CIVector(x: silver * cos(sh), y: silver * sin(sh), z: paper * cos(ph), w: paper * sin(ph)),
                CIVector(x: 0.5 + 0.3 * balance, y: 0.3))
    }
}
