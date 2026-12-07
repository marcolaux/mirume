import CoreImage
import CoreImage.CIFilterBuiltins
import Foundation
import MirumeCore

// Phase 3's local and detail stages. Every kernel here is a colour kernel:
// the one sampler kernel the engine may have is `develop`
// (docs/DEVELOP.md, "Kernel cache hazard").
//
// Sizes are source pixels × render scale, or fractions of the picture, so a
// render at fit and one at 100% agree wherever the operator is not
// resolution-bound.

extension DevelopEngine {
    // MARK: Noise reduction (non-RAW)

    /// RAW noise reduction lives in the decoder (`DevelopSource`). For a
    /// still: luminance through `CINoiseReduction`, colour through a
    /// chroma-only blur.
    ///
    /// `sharpens: false` is for a RAW whose decoder has no noise reduction (a
    /// monochrome DNG): `CINoiseReduction` sharpens what it keeps unless told
    /// not to (luminance 50 raised mid and highlight texture ×1.2–1.6 on three
    /// Ricoh frames), and such a file is never sharpened unless asked. There
    /// Detail starts at 0 and is the user's to raise.
    func reduceNoise(_ image: CIImage, _ noise: EditRecipe.NoiseReduction?, scale: Double,
                     sharpens: Bool = true) -> CIImage {
        guard let noise else { return image }
        var out = image
        if let luminance = noise.luminance, luminance > 0 {
            let filter = CIFilter.noiseReduction()
            filter.inputImage = out
            filter.noiseLevel = Float(luminance / 100 * 0.08)
            filter.sharpness = Float((noise.detail ?? (sharpens ? 50 : 0)) / 100 * 0.8)
            out = filter.outputImage?.cropped(to: image.extent) ?? out
        }
        if let color = noise.color, color > 0 {
            let sigma = (1.5 + 4 * color / 100) * scale
            if sigma >= 0.4 {
                // Chroma is low-frequency: blurring a quarter-size copy and
                // scaling it back costs a sixteenth of the pixels.
                let blurred = Self.coarseBlur(out, sigma: sigma)
                out = kernels.chromaDenoise.apply(
                    extent: out.extent, arguments: [out, blurred, min(color / 100 * 1.25, 1)]) ?? out
            }
        }
        return out
    }

    /// A Gaussian blur of `sigma` pixels done on a reduced copy when sigma is
    /// big enough to afford it, then scaled back up (bilinear). For things
    /// that only need a smooth field: chroma, never luminance detail.
    static func coarseBlur(_ image: CIImage, sigma: Double) -> CIImage {
        let factor: Double = sigma >= 6 ? 0.25 : sigma >= 3 ? 0.5 : 1
        guard factor < 1, image.extent.width >= 16, image.extent.height >= 16 else {
            return blur(image, sigma: sigma)
        }
        let extent = image.extent
        let down = CIFilter.lanczosScaleTransform()
        down.inputImage = image
        down.scale = Float(factor)
        down.aspectRatio = 1
        guard let reduced = down.outputImage else { return blur(image, sigma: sigma) }
        let soft = blur(reduced, sigma: sigma * factor)
        let back = soft.clampedToExtent().transformed(by: CGAffineTransform(
            scaleX: extent.width / reduced.extent.width, y: extent.height / reduced.extent.height))
        return back.cropped(to: extent)
    }

    // MARK: Dehaze

    /// Dark-channel haze removal (positive) or veil (negative), on the small
    /// twin; the transmission comes back to full size guided by the picture.
    /// The atmospheric light is a 1 × 1 `CIAreaMaximum` of the blurred twin
    /// that never leaves the GPU.
    func dehaze(_ chain: inout Chain, amount: Double, carry: Bool) {
        let image = chain.image
        let small = chain.small ?? makeSmall(chain.basis)
        let long = Double(max(small.extent.width, small.extent.height))

        let light = Self.stretch(chain.light ?? airlight(of: chain.basis), to: image.extent)

        var darkSmall = small
        var darkFull = image
        if amount > 0 {
            let dark = kernels.darkChannel.apply(extent: small.extent, arguments: [small]) ?? small
            let minimum = CIFilter.morphologyMinimum()
            minimum.inputImage = dark.clampedToExtent()
            minimum.radius = Float(max(long * 0.007, 1))
            let eroded = minimum.outputImage?.cropped(to: small.extent) ?? dark
            darkSmall = Self.blur(eroded, sigma: long * 0.01)
            darkFull = guided(darkSmall, in: chain, lumaSigma: 0.1)
        }
        let strength = NSNumber(value: amount)
        chain.image = kernels.dehaze.apply(extent: image.extent, arguments: [image, darkFull, light, strength]) ?? image
        chain.small = carry
            ? kernels.dehaze.apply(extent: small.extent, arguments: [small, darkSmall, light, strength]) ?? small
            : small
    }

    /// The atmospheric light: a 1 × 1 image, the per-channel maximum of the
    /// softened picture, never read back.
    ///
    /// It is a statistic of the whole picture, so unlike the other bases it
    /// cannot be limited to the viewport, and a reduction over a RAW
    /// decoder's output makes Core Image plan the whole pipeline at once
    /// (680–730 MB at fit on a 24 MP RW2; 575 MB at 100% from the small
    /// twin). So for a RAW it is taken from the source's materialised proxy
    /// (a bitmap, nothing behind it), and until that exists a fixed light is
    /// used. `highDynamicRange` pushes the pixel through the same tone kernel
    /// the picture gets.
    func airlight(of image: CIImage) -> CIImage {
        let long = Double(max(image.extent.width, image.extent.height))
        let k = min(Self.proxyLongEdge / max(long, 1), 1)
        let reduced = image.transformed(by: CGAffineTransform(scaleX: k, y: k))
        let softened = Self.blur(reduced, sigma: Self.proxyLongEdge * 0.01)
        let maximum = CIFilter.areaMaximum()
        maximum.inputImage = softened
        maximum.extent = softened.extent
        // Kept: while only something downstream moves, the whole-frame
        // reduction must not run again.
        return (maximum.outputImage ?? softened).insertingIntermediate(cache: true)
    }

    /// The light used before a proxy exists: a bright, slightly warm grey.
    static let fallbackLight = CIImage(color: CIColor(red: 0.75, green: 0.75, blue: 0.75))
        .cropped(to: CGRect(x: 0, y: 0, width: 1, height: 1))

    /// A 1 × 1 image stretched over `extent` with a nearest-sampled
    /// transform, which fuses into a kernel's sampler (`clampedToExtent` was
    /// a pass of its own).
    static func stretch(_ pixel: CIImage, to extent: CGRect) -> CIImage {
        let one = pixel.samplingNearest()
        return one
            .transformed(by: CGAffineTransform(translationX: -one.extent.minX, y: -one.extent.minY))
            .transformed(by: CGAffineTransform(scaleX: extent.width / max(one.extent.width, 1),
                                               y: extent.height / max(one.extent.height, 1)))
            .transformed(by: CGAffineTransform(translationX: extent.minX, y: extent.minY))
    }

    // MARK: Clarity and structure

    /// Clarity: an edge-aware blur at 2% of the long edge, from the small
    /// twin. Structure: a plain Gaussian of about 3 source pixels on the
    /// render itself, fading out as that drops below a pixel (a render at fit
    /// has too few pixels to carry it, as in Capture One).
    func localContrast(_ chain: Chain, _ clarity: EditRecipe.Clarity, scale: Double) -> CIImage {
        let image = chain.image
        var large = image
        if clarity.clarity != 0 {
            let small = chain.small ?? makeSmall(chain.basis)
            let long = Double(max(small.extent.width, small.extent.height))
            large = guided(Self.blur(small, sigma: long * 0.02), in: chain, lumaSigma: 0.25)
        }
        var fine = image
        var fade = 0.0
        if clarity.structure != 0 {
            let sigma = 3 * scale
            fade = min(sigma / 0.7, 1)
            fine = Self.blur(image, sigma: max(sigma, 0.35))
        }
        let method: Double = switch clarity.method { case .natural: 0; case .punch: 1; case .neutral: 2 }
        let parameters = CIVector(x: clarity.clarity / 100, y: clarity.structure / 100, z: method, w: fade)
        return kernels.localContrast.apply(extent: image.extent, arguments: [image, large, fine, parameters]) ?? image
    }

    // MARK: Sharpening and fringe

    /// Luminance unsharp mask. Below a blur of 0.35 px the amount is scaled
    /// down with it: a render at fit cannot show a 0.5 px radius, so it shows
    /// less, as Capture One does below 50% zoom.
    func sharpen(_ image: CIImage, _ sharpening: EditRecipe.Sharpening, scale: Double) -> CIImage {
        guard let (sigma, parameters) = sharpeningParameters(sharpening, scale: scale) else { return image }
        let blurred = Self.blur(image, sigma: sigma)
        return kernels.sharpen.apply(extent: image.extent, arguments: [image, blurred, parameters]) ?? image
    }

    /// The blur's sigma and the kernel's vector, or nil when sharpening
    /// would do nothing at this scale.
    func sharpeningParameters(_ sharpening: EditRecipe.Sharpening, scale: Double) -> (Double, CIVector)? {
        let radius = min(max(sharpening.radius, EditRecipe.Sharpening.radiusRange.lowerBound),
                         EditRecipe.Sharpening.radiusRange.upperBound)
        let sigma = radius * scale
        let fade = min(sigma / 0.35, 1)
        guard fade > 0.02, sharpening.amount > 0 else { return nil }
        let halo = min(max(sharpening.haloSuppression, 0), 100) / 100
        return (max(sigma, 0.35), CIVector(
            x: sharpening.amount / 100 * 0.6 * fade,
            y: sharpening.threshold / 255,
            z: halo > 0 ? 0.25 - 0.22 * halo : 0,
            w: 0))
    }

    /// Wide enough that the fringe's pixels, a few off the edge, still see it.
    private func fringeSigma(scale: Double) -> Double { max(4 * scale, 0.5) }

    func defringe(_ image: CIImage, amount: Double, scale: Double) -> CIImage {
        let blurred = Self.blur(image, sigma: fringeSigma(scale: scale))
        return kernels.purpleFringe.apply(extent: image.extent, arguments: [image, blurred, NSNumber(value: amount)]) ?? image
    }

    /// Sharpening and fringe removal in one pass over the picture (two blurs,
    /// one read and one write), when both are on.
    func detail(_ image: CIImage, _ sharpening: EditRecipe.Sharpening, fringe: Double, scale: Double) -> CIImage {
        guard let (sigma, parameters) = sharpeningParameters(sharpening, scale: scale) else {
            return defringe(image, amount: fringe, scale: scale)
        }
        return kernels.detail.apply(
            extent: image.extent,
            arguments: [image, Self.blur(image, sigma: sigma), Self.blur(image, sigma: fringeSigma(scale: scale)),
                        parameters, NSNumber(value: fringe)]) ?? image
    }

    // MARK: Finish

    /// Vignette and grain on the output frame, in one pass. The grain is
    /// seeded by the output coordinate over the render scale, so it stays put
    /// while panning and grows with zoom like the picture.
    func finish(_ image: CIImage, vignette: EditRecipe.Vignette?, grain: EditRecipe.Grain?,
                burn: EditRecipe.BurnEdges? = nil, scale: Double, grainSeed: Double = 0) -> CIImage {
        let vignette = vignette.flatMap { $0.amount == 0 ? nil : $0 }
        let grain = grain.flatMap { $0.amount == 0 ? nil : $0 }
        let burn = burn.flatMap { $0.isIdentity ? nil : $0 }
        guard vignette != nil || grain != nil || burn != nil else { return image }
        let extent = image.extent
        let shift = Self.grainShift(seed: grainSeed)
        let frame = CIVector(x: extent.width, y: extent.height, z: scale, w: shift.x)
        let v = vignette ?? .init()
        let vector = CIVector(
            x: v.amount / 100 * Self.vignetteReach,
            y: min(max(v.midpoint, 0), 100) / 100,
            z: (min(max(v.roundness, -100), 100) + 100) / 200,
            w: min(max(v.feather, 0), 100) / 100)
        let g = grain ?? .init()
        let kind: Double = switch g.kind { case .fine: 0; case .soft: 1; case .harsh: 2; case .film: 3 }
        // The film kind's size is in pixels of the file, like the other
        // kinds'; the kernel takes it to this render's scale.
        let size = min(max(g.granularity, 0), 100) / 100
        let cell = Self.filmGrainCell.lowerBound + size * (Self.filmGrainCell.upperBound - Self.filmGrainCell.lowerBound)
        let film = CIVector(x: min(max(g.hardness, -100), 100) / 100, y: cell)
        let grainVector = CIVector(
            x: g.amount / 100,
            y: 1 + 3 * min(max(g.granularity, 0), 100) / 100,
            z: kind, w: shift.y)
        let centre = CIVector(x: min(max(v.centerX, -100), 100) / 100, y: min(max(v.centerY, -100), 100) / 100)
        // Left, right, top, bottom, as the kernel reads them.
        let edges = burn.map { [$0.left, $0.right, $0.top, $0.bottom] } ?? []
        let ramps = edges.map(Self.burnRamp)
        func four(_ value: (Int) -> Double) -> CIVector {
            edges.isEmpty ? CIVector(x: 0, y: 0, z: 0, w: 0) : CIVector(x: value(0), y: value(1), z: value(2), w: value(3))
        }
        return kernels.finish.apply(extent: extent, arguments: [
            image, frame, vector, grainVector, film, centre,
            four { ramps[$0].strength }, four { ramps[$0].low }, four { ramps[$0].high },
        ]) ?? image
    }

    /// One border's burn as the kernel takes it: its strength 0…1 and where
    /// its ramp starts and ends, as a distance from the border in shares of
    /// the frame. The half-way line lies at 0.54 × size (so size 50 puts it
    /// 27% in, and 100 a little past the middle); the ramp is that distance
    /// × transition wide on either side of it. Fitted to the one Silver Efex
    /// render there is (strength 100, size 50, transition 50: 0.00 at 7%,
    /// 0.02 at 14%, 0.40 at 25%, 1.00 at 50% of the width).
    static func burnRamp(_ edge: EditRecipe.BurnEdges.Edge) -> (strength: Double, low: Double, high: Double) {
        func unit(_ value: Double) -> Double { min(max(value, 0), 100) / 100 }
        let half = Self.burnReach * unit(edge.size)
        let spread = half * unit(edge.transition)
        return (half > 0 ? unit(edge.strength) : 0, half - spread, half + spread)
    }

    /// How far in a burn of size 100 has fallen to half, in shares of the frame.
    static let burnReach = 0.54

    /// The film grain's middle octave, in pixels of the file, at granularity
    /// 0 and 100. (Until 2026-11-30 this was a share of the output frame, so
    /// a 26 MP file's grain was 4.4 times coarser at 100% than Silver Efex's;
    /// the user chose the file's pixels.)
    static let filmGrainCell = 0.4...2.0

    /// Where the grain's noise lattice is moved to for `seed`: nothing for 0
    /// (a still), otherwise a pair of offsets in 0…4096 from a hash of the
    /// seed, so each frame of a clip gets its own grain, the same one every
    /// time that frame is drawn (paused, scrubbed, exported).
    static func grainShift(seed: Double) -> (x: Double, y: Double) {
        guard seed != 0 else { return (0, 0) }
        var z = seed.bitPattern &+ 0x9E37_79B9_7F4A_7C15
        func next() -> Double {
            z = (z ^ (z >> 30)) &* 0xBF58_476D_1CE4_E5B9
            z = (z ^ (z >> 27)) &* 0x94D0_49BB_1331_11EB
            z ^= z >> 31
            return Double(z >> 11) / Double(1 << 53) * 4096
        }
        return (next() + 0.5, next() + 0.5)
    }

    // MARK: Exposure warning

    /// The picture with its clipped pixels marked: red where any channel is
    /// at display white (or above it), blue where every channel is at black.
    /// For the canvas to compose as its last step while the warning is on;
    /// it is never part of a render, an export or a tile.
    ///
    /// The thresholds are display-encoded: 0.998 is two levels of 8-bit
    /// below white, 0.002 is half a level above black.
    public func clippingWarning(_ image: CIImage, highlights: Double = 0.998, shadows: Double = 0.002) -> CIImage {
        kernels.clipWarning.apply(extent: image.extent,
                                  arguments: [image, CIVector(x: highlights, y: shadows)]) ?? image
    }

    // MARK: Zone display

    /// The eleven tonal zones, 0 (black) to X (white): equal bands of
    /// display luminance, which is how Silver Efex's zone display cuts them.
    public static let zoneCount = 11

    /// The zone a display luminance (0…1) falls in.
    public static func zone(forDisplayLuminance y: Double) -> Int {
        min(max(Int((min(max(y, 0), 1) * Double(zoneCount)).rounded(.down)), 0), zoneCount - 1)
    }

    /// The display luminance in the middle of `zone`: its chip's grey.
    public static func displayLuminance(ofZone zone: Int) -> Double {
        (Double(min(max(zone, 0), zoneCount - 1)) + 0.5) / Double(zoneCount)
    }

    /// A zone's name as the zone system writes it: 0, I, II … X.
    public static func zoneName(_ zone: Int) -> String {
        ["0", "I", "II", "III", "IV", "V", "VI", "VII", "VIII", "IX", "X"][min(max(zone, 0), zoneCount - 1)]
    }

    /// The picture with the chosen zones hatched. For the canvas to compose
    /// as a last step, like the exposure warning; never part of a render,
    /// an export or a tile. `stripe` is the hatching's period in pixels.
    public func zoneDisplay(_ image: CIImage, zones: Set<Int>, stripe: Double = 8) -> CIImage {
        let mask = zones.filter { (0..<Self.zoneCount).contains($0) }.reduce(0.0) { $0 + pow(2, Double($1)) }
        guard mask > 0 else { return image }
        return kernels.zoneMark.apply(extent: image.extent, arguments: [image, mask, max(stripe, 2)]) ?? image
    }

    /// Stops at the corners for a vignette amount of 100.
    static let vignetteReach = 1.5
}
