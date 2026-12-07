import CoreGraphics
import CoreImage
import Foundation
import ImageIO
import MirumeCore
import Testing
@testable import MirumeDevelop

/// The finishing pieces that are not a kernel: a toning preset's swatch and
/// the plain frame of an export.
@Suite("Finishing: swatches and export frame")
struct FinishingTests {
    func pixels(_ image: CGImage) -> [UInt8] {
        var bytes = [UInt8](repeating: 0, count: image.width * image.height * 4)
        let space = CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB()
        bytes.withUnsafeMutableBytes { buffer in
            let context = CGContext(data: buffer.baseAddress, width: image.width, height: image.height, bitsPerComponent: 8,
                                    bytesPerRow: image.width * 4, space: space,
                                    bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)
            context?.draw(image, in: CGRect(x: 0, y: 0, width: image.width, height: image.height))
        }
        return bytes
    }

    @Test("A swatch is the grey scale with the toning on it")
    func swatches() throws {
        let engine = DevelopEngine()
        let neutral = try #require(engine.toningSwatch(.init(), width: 64, height: 4))
        #expect(neutral.width == 64 && neutral.height == 4)
        let n = pixels(neutral)
        for x in [0, 16, 32, 48, 63] {
            let i = x * 4
            #expect(abs(Int(n[i]) - Int(n[i + 2])) <= 1, "neutral has colour at \(x)")
            #expect(abs(Int(n[i]) - Int((Double(x) / 63 * 255).rounded())) <= 2, "neutral moved the tone at \(x)")
        }
        // Sepia: warm in the middle, black stays black.
        let sepia = pixels(try #require(engine.toningSwatch(EditRecipe.Toning.Preset.sepia.toning, width: 64, height: 4)))
        #expect(Int(sepia[32 * 4]) > Int(sepia[32 * 4 + 2]) + 15)
        #expect(sepia[0] < 6 && sepia[2] < 6)
        // Cyanotype: blue in the middle.
        let cyan = pixels(try #require(engine.toningSwatch(EditRecipe.Toning.Preset.cyanotype.toning, width: 64, height: 4)))
        #expect(Int(cyan[32 * 4 + 2]) > Int(cyan[32 * 4]) + 15)
        // Every preset but neutral is told apart from neutral.
        for preset in EditRecipe.Toning.Preset.allCases where preset != .neutral {
            let p = pixels(try #require(engine.toningSwatch(preset.toning, width: 64, height: 4)))
            let apart = (0..<64).map { abs(Int(p[$0 * 4]) - Int(p[$0 * 4 + 2])) }.max() ?? 0
            #expect(apart >= 6, "\(preset) looks neutral")
        }
    }

    @Test("A frame is added outside the sized picture, in its shade")
    func frame() throws {
        let helper = DetailOpticsTests()
        let image = helper.make(400, 200) { _, _ in SIMD3(0.2, 0.2, 0.2) }
        let source = DevelopSource(stillImage: image)
        var options = ExportOptions(format: .png)
        let plain = try ExportRenderer.render(source: source, recipe: .init(), options: options)
        #expect(plain.pixelWidth == 400 && plain.pixelHeight == 200)
        #expect(ExportRenderer.outputSize(source: source, recipe: .init(), options: options) == CGSize(width: 400, height: 200))

        for (shade, level) in [(ExportOptions.Frame.Shade.white, 255), (.black, 0)] {
            options.frame = .init(width: 5, shade: shade)
            // 5% of the long edge: 20 px a side.
            #expect(ExportRenderer.outputSize(source: source, recipe: .init(), options: options) == CGSize(width: 440, height: 240))
            let framed = try ExportRenderer.render(source: source, recipe: .init(), options: options)
            #expect(framed.pixelWidth == 440 && framed.pixelHeight == 240)
            let decoded = try #require(CGImageSourceCreateWithData(framed.data as CFData, nil)
                .flatMap { CGImageSourceCreateImageAtIndex($0, 0, nil) })
            #expect(decoded.width == 440 && decoded.height == 240)
            let p = pixels(decoded)
            func at(_ x: Int, _ y: Int) -> Int { Int(p[(y * 440 + x) * 4]) }
            for (x, y) in [(2, 2), (437, 237), (10, 120), (220, 18), (220, 221), (421, 120)] {
                #expect(abs(at(x, y) - level) <= 1, "\(shade) frame at \(x),\(y): \(at(x, y))")
            }
            // Inside the frame, the picture as it was.
            for (x, y) in [(21, 21), (220, 120), (418, 218)] {
                #expect(abs(at(x, y) - 124) <= 3, "picture at \(x),\(y): \(at(x, y))")
            }
        }
        // With a size: the frame goes around the sized picture.
        options.size = .longEdge(200)
        options.frame = .init(width: 10, shade: .white)
        #expect(ExportRenderer.outputSize(source: source, recipe: .init(), options: options) == CGSize(width: 240, height: 140))
    }

    @Test("Export settings from before the frame have none; the frame round-trips")
    func coding() throws {
        let old = try JSONDecoder().decode(ExportOptions.self, from: Data(#"{"naming":"{name}"}"#.utf8))
        #expect(old.frame == nil)
        var options = ExportOptions()
        options.frame = .init(width: 7, shade: .black)
        let back = try JSONDecoder().decode(ExportOptions.self, from: JSONEncoder().encode(options))
        #expect(back.frame == options.frame)
        // Widths outside the range are held to it.
        #expect(ExportOptions.Frame(width: 0).pixels(for: CGSize(width: 1000, height: 500)) == 5)
        #expect(ExportOptions.Frame(width: 90).pixels(for: CGSize(width: 1000, height: 500)) == 250)
    }
}
