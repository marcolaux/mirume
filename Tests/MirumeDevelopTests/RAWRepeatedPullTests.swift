import CoreImage
import CoreImage.CIFilterBuiltins
import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

/// The Ricoh GR IV Monochrome bug: with the v9 DNG decoder, every read of a
/// `CIRAWFilter`'s output at a reduced scale shrank it again unless
/// `scaleFactor` had been written first, so a second pull of the same frame
/// came back half the size and the canvas showed a corner of the picture.
@Suite struct RAWRepeatedPullTests {
    @Test func aRepeatedPullKeepsItsSize() throws {
        let data = SyntheticDNG.make(width: 1024, height: 768)
        let source = try DevelopSource(rawData: data, identifierHint: "dng")
        #expect(source.orientedSize == CGSize(width: 1024, height: 768))

        var sizes: [CGSize] = []
        for _ in 0..<4 {
            sizes.append(source.image(scale: 0.25, recipe: EditRecipe()).image.extent.size)
        }
        #expect(sizes == Array(repeating: CGSize(width: 256, height: 192), count: 4), "\(sizes)")
    }

    @Test func aChangedDecoderSettingKeepsItsSizeToo() throws {
        let data = SyntheticDNG.make(width: 1024, height: 768)
        let source = try DevelopSource(rawData: data, identifierHint: "dng")
        var recipe = EditRecipe()
        var sizes: [CGSize] = []
        for stops in [0.0, 0.5, 0.5, 0.5, 1.0, 1.0] {
            var exposure = EditRecipe.Exposure()
            exposure.exposure = stops
            recipe.exposure = exposure
            sizes.append(source.image(scale: 0.5, recipe: recipe).image.extent.size)
        }
        #expect(sizes == Array(repeating: CGSize(width: 512, height: 384), count: 6), "\(sizes)")
    }
}

/// `CIRAWFilter(imageData:identifierHint:)` wants a UTI, not the file
/// extension the callers naturally have. With a non-UTI hint the RAW plugin
/// stays unengaged — `supportedDecoderVersions` reports `.none` alone and the
/// output image is 0×0 — which every develop path drew as a blank picture
/// and, through the canvas's `Int(...)` trace conversions, crashed the app
/// (Sony A7 III ARW, macOS 27.0.1, 2026-10-13). The DNG here cannot prove
/// the Sony case, but it pins the two contracts the fix rests on: the
/// extension hint yields a filter with a real decoder, and a refused decode
/// throws instead of building an empty source.
@Suite struct RAWHintTests {
    @Test func anExtensionHintEngagesADecoder() throws {
        // 1024×768, not a smaller canvas: Core Image refuses to decode the
        // synthetic DNG below some minimum size (64×64 reports no decoder
        // versions at all), which would test CIRAWFilter's floor, not the
        // hint.
        let data = SyntheticDNG.make(width: 1024, height: 768)
        let filter = DevelopSource.makeFilter(data, hint: "dng")
        #expect(filter?.supportedDecoderVersions.contains(where: { $0 != CIRAWDecoderVersion.none }) == true)
    }

    @Test func anUndecodablePayloadIsRefused() {
        #expect(throws: DevelopSource.DevelopError.unsupported) {
            _ = try DevelopSource(rawData: Data("not a raw".utf8), identifierHint: "arw")
        }
    }

    @Test func anEmptyDecodeIsRefusedNotZeroSized() {
        // A 0×0 DNG decodes to an empty image rather than nil (the shape the
        // Sony ARW's failed open produced); the init must refuse it, not
        // hand the canvas a source with no pixels.
        #expect(throws: DevelopSource.DevelopError.self) {
            _ = try DevelopSource(rawData: SyntheticDNG.make(width: 0, height: 0), identifierHint: "dng")
        }
    }
}

/// Content, not extents: a reduced-scale decode has to show the whole picture.
///
/// Core Image's 9.dng decoder reported the scaled extent but drew a magnified
/// crop of the top-left of the frame whenever `scaleFactor` was below 1 (two
/// Ricoh GR IV Monochrome DNGs: Spearman 0.27 against the camera's own JPEG,
/// best-matching crop a 0.5 window at the origin; 6/7/8.dng 0.987 at every
/// scale). The extent check above cannot see that; this one compares where the
/// frame's corners land against the same decode at scale 1.
@Suite struct RAWReducedScaleContentTests {
    private static let context = CIContext()

    /// Mean of channel 1 over a window given in fractions of the frame
    /// (origin top-left).
    private static func mean(_ image: CIImage, x: ClosedRange<Double>, y: ClosedRange<Double>) -> Float {
        let e = image.extent
        let rect = CGRect(x: e.minX + x.lowerBound * e.width,
                          y: e.minY + (1 - y.upperBound) * e.height,
                          width: (x.upperBound - x.lowerBound) * e.width,
                          height: (y.upperBound - y.lowerBound) * e.height)
        let average = image.cropped(to: rect)
            .applyingFilter("CIAreaAverage", parameters: [kCIInputExtentKey: CIVector(cgRect: rect)])
        var pixel = [Float](repeating: 0, count: 4)
        context.render(average, toBitmap: &pixel, rowBytes: 16,
                       bounds: CGRect(x: 0, y: 0, width: 1, height: 1), format: .RGBAf, colorSpace: nil)
        return pixel[1]
    }

    @Test func aReducedDecodeShowsTheWholeFrame() throws {
        let source = try DevelopSource(rawData: SyntheticDNG.make(width: 1024, height: 768), identifierHint: "dng")
        let full = source.image(scale: 1, recipe: EditRecipe()).image

        for scale in [0.5, 0.25] {
            let small = source.image(scale: scale, recipe: EditRecipe()).image
            #expect(small.extent.size == CGSize(width: 1024 * scale, height: 768 * scale))
            // The bright block, the dark block, and the ramp's two ends must
            // sit where they sit in the full decode.
            for (name, x, y) in [
                ("bottom-right marker", 0.90...0.98, 0.90...0.98),
                ("top-right hole", 0.90...0.98, 0.02...0.10),
                ("left edge", 0.02...0.10, 0.40...0.60),
                ("right edge", 0.80...0.88, 0.40...0.60),
            ] as [(String, ClosedRange<Double>, ClosedRange<Double>)] {
                let reference = Self.mean(full, x: x, y: y)
                let reduced = Self.mean(small, x: x, y: y)
                #expect(abs(reduced - reference) <= 0.12 * max(reference, 0.05),
                        "\(name) at scale \(scale): \(reduced) vs \(reference) at 1.0")
            }
        }
    }
}

@Suite struct RAWDecoderChoiceTests {
    @Test func theDNGLinesV9IsNeverChosen() {
        // A DNG offers 6–9.dng; Core Image's own default (8.dng) is kept.
        #expect(DevelopSource.preferredDecoder(from: [.version6DNG, .version7DNG, .version8DNG, .version9DNG]) == nil)
        // A non-DNG RAW that has v9 still gets it.
        #expect(DevelopSource.preferredDecoder(from: [.version7, .version8, .version9]) == .version9)
        #expect(DevelopSource.preferredDecoder(from: [.version7, .version8]) == nil)
    }
}

/// Against an independent reference, not the decoder against itself: the
/// camera's own JPEG of the same shot. Runs only where a fixture folder holds
/// a RAW and its JPEG (`MIRUME_RAW_FIXTURES`, e.g. a Debug-library
/// folder); read-only.
@Suite struct RAWAgainstCameraJPEGTests {
    @Test func aReducedDNGDecodeAgreesWithTheCameraJPEG() throws {
        guard let folder = ProcessInfo.processInfo.environment["MIRUME_RAW_FIXTURES"] else { return }
        let base = URL(fileURLWithPath: folder)
        let names = try FileManager.default.contentsOfDirectory(atPath: folder)
            .filter { $0.lowercased().hasSuffix(".dng") }
        let context = CIContext()

        func luma(_ image: CIImage, width: Int, height: Int) -> [Float] {
            let e = image.extent
            let scale = CIFilter.lanczosScaleTransform()
            scale.inputImage = image.transformed(by: .init(translationX: -e.minX, y: -e.minY))
            scale.scale = Float(Double(height) / e.height)
            scale.aspectRatio = Float((Double(width) / e.width) / (Double(height) / e.height))
            var pixels = [Float](repeating: 0, count: width * height * 4)
            context.render(scale.outputImage!, toBitmap: &pixels, rowBytes: width * 16,
                           bounds: CGRect(x: 0, y: 0, width: width, height: height), format: .RGBAf,
                           colorSpace: CGColorSpace(name: CGColorSpace.sRGB))
            return (0..<width * height).map { (pixels[$0 * 4] + pixels[$0 * 4 + 1] + pixels[$0 * 4 + 2]) / 3 }
        }
        func spearman(_ a: [Float], _ b: [Float]) -> Float {
            func ranks(_ x: [Float]) -> [Float] {
                var r = [Float](repeating: 0, count: x.count)
                for (rank, i) in x.indices.sorted(by: { x[$0] < x[$1] }).enumerated() { r[i] = Float(rank) }
                return r
            }
            let x = ranks(a), y = ranks(b)
            let n = Float(x.count), mx = x.reduce(0, +) / n, my = y.reduce(0, +) / n
            var num: Float = 0, dx: Float = 0, dy: Float = 0
            for i in 0..<x.count {
                num += (x[i] - mx) * (y[i] - my); dx += (x[i] - mx) * (x[i] - mx); dy += (y[i] - my) * (y[i] - my)
            }
            return num / (dx * dy).squareRoot()
        }

        for name in names {
            let stem = (name as NSString).deletingPathExtension
            let jpegURL = ["JPG", "jpg", "JPEG"].map { base.appending(path: "\(stem).\($0)") }
                .first { FileManager.default.fileExists(atPath: $0.path) }
            guard let jpegURL else { continue }
            let dng = try DevelopSource(rawData: Data(contentsOf: base.appending(path: name)), identifierHint: "DNG")
            let jpeg = try DevelopSource(stillURL: jpegURL)
            let reference = jpeg.image(scale: 0.25, recipe: EditRecipe()).image
            let e = reference.extent
            let w = 64, h = Int((64 * e.height / e.width).rounded())
            let expected = luma(reference, width: w, height: h)
            for scale in [0.5, 0.25] {
                let rho = spearman(luma(dng.image(scale: scale, recipe: EditRecipe()).image, width: w, height: h), expected)
                #expect(rho > 0.9, "\(name) at scale \(scale): rank correlation \(rho) with the camera JPEG")
            }
        }
    }
}
