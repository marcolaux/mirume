import CoreImage
import CoreImage.CIFilterBuiltins
import Foundation

/// Highlights and shadows for a RAW, run inside the decoder as its
/// `linearSpaceFilter`: before Apple's tone curve and before the output is
/// limited to white. A pull here reaches what the decoder would otherwise
/// flatten, which no stage after it can get back. See docs/DEVELOP.md,
/// "Highlights and shadows on a RAW".
///
/// One instance per decoder scale, attached for the decoder's life and
/// re-assigned when its amounts change (`DevelopSource`'s `RAWState`). It
/// always does one thing: subtract the black point the decoder's own shadow
/// bias would have, which `RAWState` turns off so a lift can reach what the
/// bias clips. At zero that is all it does, and the picture is the decoder's
/// own to within half a display level.
///
/// The input is in the decoder's own orientation, not the file's (a portrait
/// frame arrives landscape), so the local base has to be made here from the
/// input. A base from outside the decoder would not line up.
final class RAWLinearTone: CIFilter {
    /// −1…1 each with the recipe's sign: positive highlights recover,
    /// positive shadows lift.
    struct Amounts: Hashable {
        var highlights = 0.0
        var shadows = 0.0
        /// The black point to subtract, in linear light. Not part of a
        /// proxy's key: it follows from `shadows` and the exposure, which are.
        var blackPoint = 0.0
        var isZero: Bool { highlights == 0 && shadows == 0 }
    }

    /// Set by the decoder through key-value coding.
    @objc dynamic var inputImage: CIImage?
    var amounts = Amounts()

    override var outputImage: CIImage? {
        guard let inputImage else { return nil }
        // At zero: the black point alone, fused into whatever follows. No
        // cached buffer, so a picture with no tone on it costs nothing here.
        guard !amounts.isZero else { return Self.subtractingBlack(amounts.blackPoint, from: inputImage) }
        // Kept across the ticks of a drag, base included: only the numbers
        // change, so a tick is one kernel pass and not a whole-frame plan.
        let picture = inputImage.insertingIntermediate(cache: true)
        return KernelLibrary.shared.hdrTone.apply(
            extent: picture.extent,
            arguments: [Self.subtractingBlack(amounts.blackPoint, from: picture),
                        DevelopEngine.localToneBase(of: picture),
                        CIVector(x: amounts.highlights, y: amounts.shadows, z: 0, w: 0),
                        Self.highlightDesaturation]) ?? picture
    }

    /// What a recovered highlight gives up of its colour per 1.4 stops of
    /// pull (see `hdrTone`). Pulled coloured highlights on two Lumix S9 frames
    /// came out ×1.5–1.8 more saturated than the picture's own tones at the
    /// brightness they landed on; 0.4 puts them back near the colour they
    /// had before the pull. Only here: a JPEG has no shoulder to escape, so
    /// the engine passes 0 for everything after the decoder.
    static let highlightDesaturation = 0.4

    /// The decoder's shadow bias as it applies it: (x − c) / (1 − c), which
    /// keeps white where it was. Measured against the decoder's own, in the
    /// final picture: at most 0.5 of a display level at normal exposure, about
    /// 2 at +2 EV (2026-11-05, Ricoh GR IV Mono and Lumix S9).
    private static func subtractingBlack(_ c: Double, from image: CIImage) -> CIImage {
        guard c != 0 else { return image }
        let gain = 1 / (1 - c)
        return image.applyingFilter("CIColorMatrix", parameters: [
            "inputRVector": CIVector(x: gain, y: 0, z: 0, w: 0),
            "inputGVector": CIVector(x: 0, y: gain, z: 0, w: 0),
            "inputBVector": CIVector(x: 0, y: 0, z: gain, w: 0),
            "inputAVector": CIVector(x: 0, y: 0, z: 0, w: 1),
            "inputBiasVector": CIVector(x: -c * gain, y: -c * gain, z: -c * gain, w: 0),
        ])
    }
}

extension DevelopEngine {
    /// A smooth, edge-aware copy of `picture` at its own size: what picks the
    /// tonal zone of each pixel. The same recipe as the engine's HDR stage
    /// (a blur at `proxyLongEdge`, guided up at `guideLongEdge`, scaled the
    /// rest of the way), without a chain to share it with.
    static func localToneBase(of picture: CIImage) -> CIImage {
        let full = picture.extent
        let long = Double(max(full.width, full.height))
        func reduced(to edge: Double) -> CIImage {
            let factor = edge / max(long, 1)
            guard factor < 0.75 else { return picture }
            let filter = CIFilter.lanczosScaleTransform()
            filter.inputImage = picture
            filter.scale = Float(factor)
            filter.aspectRatio = 1
            return (filter.outputImage ?? picture).insertingIntermediate(cache: true)
        }
        let small = reduced(to: proxyLongEdge)
        let blurred = blur(small, sigma: Double(max(small.extent.width, small.extent.height)) * 0.012)
        let guide = reduced(to: guideLongEdge)
        let up = upsample(blurred, guide: guide, lumaSigma: 0.15)
        guard guide.extent.width < full.width - 0.5 else { return up }
        return up
            .transformed(by: CGAffineTransform(scaleX: full.width / guide.extent.width,
                                               y: full.height / guide.extent.height))
            .cropped(to: full)
    }
}
