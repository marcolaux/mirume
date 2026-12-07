import CoreImage
import CoreImage.CIFilterBuiltins
import Foundation

// On-screen aids the canvas composes after the picture. Never part of a
// render, an export or a tile. (The exposure warning is in
// DevelopEngine+Detail.swift.)

extension DevelopEngine {
    /// The picture with its in-focus edges marked, in one colour.
    ///
    /// - What it measures: the energy of display luminance in a fine band
    ///   (σ) against a coarse one (σ to 3σ). A sharp edge has as much
    ///   energy in the fine band as in the coarse, a defocused one a third
    ///   of it; that ratio is what is thresholded, so it does not depend on
    ///   how contrasty the edge is, and a floor on the fine band keeps noise
    ///   in flat areas unmarked. Display luminance (perceptual) makes dark and bright
    ///   areas weigh alike.
    /// - Scale: σ is one *source* pixel × `scale`, but never under half an
    ///   output pixel. At 100% that is 1 px; at fit (~0.5) 0.5 px, the
    ///   smallest a blur can usefully be, so the same edges are marked, as
    ///   far as a half-size render keeps them apart: an edge softened by
    ///   under ~1.5 source pixels stops being told from a sharp one at fit,
    ///   and under 0.25 scale nothing but the sharpest is. It measures the
    ///   render's own pixels, so what it marks is what the viewer sees.
    ///
    /// - Parameters:
    ///   - scale: output pixels per source pixel (`DevelopedImage.scale`
    ///     times any transform the canvas puts on it).
    ///   - strength: 0…1; more marks as it grows (a lower fine-band floor
    ///     and fine-share threshold).
    public func focusPeaking(_ image: CIImage, scale: Double, strength: Double,
                             color: CIColor = CIColor(red: 0.1, green: 1, blue: 0.2, alpha: 0.9)) -> CIImage {
        let strength = min(max(strength, 0), 1)
        let sigma = max(scale, 0.5)
        let fine = Self.blur(image, sigma: sigma)
        let coarse = Self.blur(image, sigma: sigma * 3)
        guard let energy = kernels.focusEnergy.apply(extent: image.extent, arguments: [image, fine, coarse]) else {
            return image
        }
        // Run the energy together over a couple of pixels: runs, not specks.
        let smoothed = Self.blur(energy, sigma: sigma)
        // The floor only keeps flat areas and fine noise unmarked (a hard
        // edge of modest contrast peaks near 0.02–0.06 of the display range
        // in the smoothed fine band, a defocused one under 0.01); the
        // fine-to-coarse ratio (~1 against ~0.3) tells sharp from soft.
        let floor = 0.020 - 0.014 * strength         // 0.020 … 0.006
        let ratio = 0.70 - 0.40 * strength           // 0.70 … 0.30
        return kernels.focusMark.apply(
            extent: image.extent,
            arguments: [image, smoothed, CIVector(x: floor, y: ratio, z: 0, w: 0),
                        CIVector(x: color.red, y: color.green, z: color.blue, w: color.alpha)]) ?? image
    }
}
