import CoreGraphics
import Foundation

/// Tier 2: what the poster frame's histogram says, measured on a frame the grid
/// was decoding anyway.
///
/// Log footage has essentially nothing below ~5% or above ~85% — that compressed
/// range is the whole point of the format. The measurement is free, but the
/// inference is weak in one direction only: log is reliably flat, while flat is
/// not reliably log. Fog, a white wall, an underexposed interior and a
/// deliberately low-contrast grade all read flat. That asymmetry is why
/// `LogDetector.refine` lets this tier move a confidence and never start one.
public struct LumaFlatness: Sendable, Equatable {
    /// Fraction of pixels below 5% luma.
    public let shadowFraction: Double
    /// Fraction of pixels above 85% luma.
    public let highlightFraction: Double
    /// Mean luma, for the degenerate cases — a frame of pure black has no
    /// shadows *or* highlights outside the range and would otherwise read as
    /// textbook log.
    public let meanLuma: Double

    public init(shadowFraction: Double, highlightFraction: Double, meanLuma: Double) {
        self.shadowFraction = shadowFraction
        self.highlightFraction = highlightFraction
        self.meanLuma = meanLuma
    }

    /// Consistent with log: both tails essentially empty, and the picture
    /// actually sitting in the middle rather than being a black or white frame.
    public var looksLog: Bool {
        shadowFraction < 0.01 && highlightFraction < 0.01 && (0.15...0.75).contains(meanLuma)
    }

    /// Measures a decoded frame.
    ///
    /// Sampled at up to 128×128 — a histogram this coarse needs no more, and a
    /// 4K poster frame would otherwise cost more than the decode did.
    ///
    /// Note the frame is drawn through Core Graphics colour management into
    /// sRGB, so what is measured is close to but not exactly the camera's code
    /// values. For thresholds this coarse that is fine; anything finer would
    /// need the raw buffer rather than a `CGImage`.
    public static func measure(_ image: CGImage) -> LumaFlatness? {
        let scale = min(1.0, 128.0 / Double(max(image.width, image.height, 1)))
        let width = max(Int(Double(image.width) * scale), 1)
        let height = max(Int(Double(image.height) * scale), 1)

        var pixels = [UInt8](repeating: 0, count: width * height * 4)
        guard let space = CGColorSpace(name: CGColorSpace.sRGB),
              let context = CGContext(
                  data: &pixels,
                  width: width, height: height,
                  bitsPerComponent: 8, bytesPerRow: width * 4,
                  space: space,
                  bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
              )
        else { return nil }
        context.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))

        var shadows = 0
        var highlights = 0
        var total = 0.0
        let count = width * height
        for index in 0..<count {
            let offset = index * 4
            let luma = (0.2126 * Double(pixels[offset])
                + 0.7152 * Double(pixels[offset + 1])
                + 0.0722 * Double(pixels[offset + 2])) / 255
            if luma < 0.05 { shadows += 1 }
            if luma > 0.85 { highlights += 1 }
            total += luma
        }

        return LumaFlatness(
            shadowFraction: Double(shadows) / Double(count),
            highlightFraction: Double(highlights) / Double(count),
            meanLuma: total / Double(count)
        )
    }
}
