import CoreImage
import CoreImage.CIFilterBuiltins
import Foundation
import MirumeCore

// Manual lens correction: radial distortion, lateral chromatic aberration and
// light falloff. Runs on the decoded picture before any tone work, so the
// local stages see the straightened frame.
//
// Radii are normalised to the half-diagonal, so a picture looks the same at
// fit and at 100%. Distortion samples from the clamped picture and the output
// keeps the input's extent: no empty corners, at the price of an edge smear
// where a pincushion correction reaches outside the frame.

extension DevelopEngine {
    /// Largest radial scale difference between red or blue and green at ±100:
    /// 0.2%, a couple of pixels at the corner of a 24 MP frame.
    static let chromaticAberrationReach = 0.002
    /// Largest distortion coefficient at ±100 (source radius = r·(1 − k·r²)).
    static let distortionReach = 0.15
    /// Corner brightening at +100, in stops.
    static let falloffReach = 1.0

    func lensCorrection(_ image: CIImage, _ lens: EditRecipe.LensCorrection?) -> CIImage {
        guard let lens, lens.distortion != 0 || lens.redCyan != 0 || lens.blueYellow != 0
                || lens.lightFalloff != 0 else { return image }
        var out = image
        let extent = image.extent
        let k = lens.distortion / 100 * Self.distortionReach
        let falloff = CIVector(x: extent.midX, y: extent.midY, z: 1 / max(Self.halfDiagonal(extent), 1),
                               w: lens.lightFalloff / 100 * Self.falloffReach)
        if lens.redCyan != 0 || lens.blueYellow != 0 {
            // Red and blue are scaled copies; green only needs a warp of its
            // own when there is distortion to take out. The falloff rides
            // along in the merge.
            let red = lens.redCyan != 0 || lens.distortion != 0
                ? warp(image, k: k, channelScale: 1 + lens.redCyan / 100 * Self.chromaticAberrationReach) : image
            let green = lens.distortion != 0 ? warp(image, k: k, channelScale: 1) : image
            let blue = lens.blueYellow != 0 || lens.distortion != 0
                ? warp(image, k: k, channelScale: 1 + lens.blueYellow / 100 * Self.chromaticAberrationReach) : image
            out = kernels.mergeChannels.apply(extent: extent, arguments: [red, green, blue, falloff]) ?? image
        } else {
            if lens.distortion != 0 { out = warp(image, k: k, channelScale: 1) }
            if lens.lightFalloff != 0 {
                out = kernels.lightFalloff.apply(extent: extent, arguments: [out, falloff]) ?? out
            }
        }
        return out
    }

    static func halfDiagonal(_ extent: CGRect) -> Double {
        hypot(Double(extent.width), Double(extent.height)) / 2
    }

    /// One channel-scaled, distortion-corrected copy of the whole picture.
    private func warp(_ image: CIImage, k: Double, channelScale: Double) -> CIImage {
        let extent = image.extent
        let centre = CGPoint(x: extent.midX, y: extent.midY)
        let norm = max(Self.halfDiagonal(extent), 1)
        let parameters = CIVector(x: centre.x, y: centre.y, z: 1 / norm, w: k)
        let bounds = CIVector(x: extent.minX, y: extent.minY, z: extent.maxX, w: extent.maxY)
        // Where a destination rect samples from, kept inside the picture (the
        // kernel clamps the sample point itself): the map is radial and
        // monotonic, so its image's bounds come from a grid over the rect.
        let roi: CIKernelROICallback = { _, rect in
            // Asked for most of the picture (fit): ask upstream for all of it,
            // the same rect every frame, so its cache is hit while the
            // distortion slider moves (a box that differs by a pixel per
            // frame is a miss, and the whole upstream ran again).
            if rect.width >= extent.width * 0.9, rect.height >= extent.height * 0.9 { return extent }
            // A crop (100%): the exact box. Quantising it outward looked
            // harmless but pushed the full recipe over the memory target
            // on 24 MP.
            return Self.sourceBounds(of: rect, centre: centre, norm: norm, k: k, channelScale: channelScale)
                .intersection(extent)
        }
        return kernels.lensWarp.apply(extent: extent, roiCallback: roi, image: image,
                                      arguments: [parameters, channelScale, bounds]) ?? image
    }

    /// The same map as the `lensWarp` kernel, on the CPU.
    static func sourcePoint(_ p: CGPoint, centre: CGPoint, norm: Double, k: Double, channelScale: Double) -> CGPoint {
        let dx = Double(p.x - centre.x), dy = Double(p.y - centre.y)
        let r2 = (dx * dx + dy * dy) / (norm * norm)
        let f = (1 - k * r2) * channelScale
        return CGPoint(x: Double(centre.x) + dx * f, y: Double(centre.y) + dy * f)
    }

    static func sourceBounds(of rect: CGRect, centre: CGPoint, norm: Double, k: Double,
                             channelScale: Double) -> CGRect {
        guard !rect.isInfinite, !rect.isNull else { return rect }
        var minX = Double.infinity, minY = Double.infinity
        var maxX = -Double.infinity, maxY = -Double.infinity
        let steps = 4
        for i in 0...steps {
            for j in 0...steps {
                let p = CGPoint(x: rect.minX + rect.width * Double(i) / Double(steps),
                                y: rect.minY + rect.height * Double(j) / Double(steps))
                let q = sourcePoint(p, centre: centre, norm: norm, k: k, channelScale: channelScale)
                minX = min(minX, Double(q.x)); maxX = max(maxX, Double(q.x))
                minY = min(minY, Double(q.y)); maxY = max(maxY, Double(q.y))
            }
        }
        return CGRect(x: minX - 2, y: minY - 2, width: maxX - minX + 4, height: maxY - minY + 4)
    }
}
