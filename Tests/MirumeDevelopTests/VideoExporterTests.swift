import AVFoundation
import CryptoKit
import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

@Suite("Video export")
struct VideoExporterTests {
    func digest(_ url: URL) throws -> String {
        let data = try Data(contentsOf: url)
        let date = try url.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate
        return SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined() + "@\(date?.timeIntervalSince1970 ?? 0)"
    }

    /// Mean brightness of the first frame's left half, 0…255.
    func leftBrightness(_ url: URL) async throws -> (size: CGSize, level: Double) {
        let generator = AVAssetImageGenerator(asset: AVURLAsset(url: url))
        generator.appliesPreferredTrackTransform = true
        let (image, _) = try await generator.image(at: .zero)
        let (w, h) = (image.width, image.height)
        var pixels = [UInt8](repeating: 0, count: w * h * 4)
        let ctx = try #require(CGContext(data: &pixels, width: w, height: h, bitsPerComponent: 8, bytesPerRow: w * 4,
                                         space: CGColorSpaceCreateDeviceRGB(),
                                         bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue))
        ctx.draw(image, in: CGRect(x: 0, y: 0, width: w, height: h))
        var sum = 0.0
        for y in 0..<h { for x in 0..<(w / 2) { let p = (y * w + x) * 4; sum += Double(pixels[p]) + Double(pixels[p + 1]) + Double(pixels[p + 2]) } }
        return (CGSize(width: w, height: h), sum / Double(3 * h * (w / 2)))
    }

    @Test("An edited clip exports framed and brighter; the source is untouched")
    func exports() async throws {
        let source = try await VideoDevelopTests.makeClip(frames: 15)
        let output = FileManager.default.temporaryDirectory.appendingPathComponent("export-\(UUID().uuidString).mov")
        defer {
            try? FileManager.default.removeItem(at: source)
            try? FileManager.default.removeItem(at: output)
        }
        let before = try digest(source)

        var recipe = EditRecipe()
        recipe.exposure = .init()
        recipe.exposure?.exposure = 1
        recipe.geometry = .init()
        recipe.geometry?.crop = NormalizedRect(x: 0, y: 0, width: 0.5, height: 1)
        try await VideoExporter.export(source, recipe: recipe, log: nil, viewerCorrects: true, format: .hevc, to: output)

        let original = try await leftBrightness(source)
        let exported = try await leftBrightness(output)
        #expect(abs(exported.size.width - 320) <= 2 && abs(exported.size.height - 360) <= 2, "\(exported.size)")
        #expect(exported.level > original.level * 1.3, "original \(original.level), exported \(exported.level)")
        #expect(try digest(source) == before)
    }

    static func item(_ identifier: AVMetadataIdentifier, _ value: String) -> AVMetadataItem {
        let item = AVMutableMetadataItem()
        item.identifier = identifier
        item.value = value as NSString
        item.dataType = kCMMetadataBaseDataType_UTF8 as String
        return item
    }

    func identifiers(_ url: URL) async throws -> Set<String> {
        let items = try await AVURLAsset(url: url).load(.metadata)
        return Set(items.compactMap { $0.identifier?.rawValue })
    }

    /// The export session copies a clip's metadata unless told otherwise,
    /// which put a phone clip's location into "All Except Location" exports.
    @Test("Clip metadata follows the choice: all, all but location, none", arguments: [
        ExportOptions.Metadata.all, .noGPS, .none,
    ])
    func clipMetadata(choice: ExportOptions.Metadata) async throws {
        let location = AVMetadataIdentifier.quickTimeMetadataLocationISO6709
        let title = AVMetadataIdentifier.quickTimeMetadataTitle
        let source = try await VideoDevelopTests.makeClip(frames: 3, metadata: [
            Self.item(location, "+48.1374+011.5755+520.000/"), Self.item(title, "Test clip"),
        ])
        let output = FileManager.default.temporaryDirectory.appendingPathComponent("export-\(UUID().uuidString).mov")
        defer {
            try? FileManager.default.removeItem(at: source)
            try? FileManager.default.removeItem(at: output)
        }
        let written = try await identifiers(source)
        try #require(written.contains(location.rawValue), "the fixture carries a location: \(written)")

        try await VideoExporter.export(source, recipe: EditRecipe(), log: nil, viewerCorrects: true, format: .hevc,
                                       metadata: choice, to: output)
        let kept = try await identifiers(output)
        switch choice {
        case .all:
            #expect(kept.contains(location.rawValue) && kept.contains(title.rawValue), "\(kept)")
        case .noGPS:
            #expect(!kept.contains(location.rawValue) && kept.contains(title.rawValue), "\(kept)")
        case .none:
            #expect(!kept.contains(location.rawValue) && !kept.contains(title.rawValue), "\(kept)")
        }
    }

    /// The preset's size reaches the clip through the composition's render
    /// size, edited or not, for both encoders.
    @Test("Clips export at the preset's size", arguments: [VideoExporter.Format.hevc, .prores422])
    func clipSize(format: VideoExporter.Format) async throws {
        let source = try await VideoDevelopTests.makeClip(frames: 3)
        defer { try? FileManager.default.removeItem(at: source) }
        var cropped = EditRecipe()
        cropped.geometry = .init()
        cropped.geometry?.crop = NormalizedRect(x: 0, y: 0, width: 0.5, height: 1)
        let cases: [(EditRecipe, ExportOptions.Size, CGSize)] = [
            (EditRecipe(), .longEdge(320), CGSize(width: 320, height: 180)),   // unedited, downscaled
            (EditRecipe(), .longEdge(1280), CGSize(width: 640, height: 360)),  // never enlarged
            (cropped, .longEdge(180), CGSize(width: 160, height: 180)),        // framed 320 × 360, scaled to 180 tall
            (EditRecipe(), .fit(width: 320, height: 320), CGSize(width: 320, height: 180)),
        ]
        for (recipe, size, expected) in cases {
            let output = FileManager.default.temporaryDirectory.appendingPathComponent("export-\(UUID().uuidString).mov")
            defer { try? FileManager.default.removeItem(at: output) }
            try await VideoExporter.export(source, recipe: recipe, log: nil, viewerCorrects: true, format: format,
                                           size: size, to: output)
            let track = try #require(try await AVURLAsset(url: output).loadTracks(withMediaType: .video).first)
            let natural = try await track.load(.naturalSize)
            #expect(abs(natural.width - expected.width) <= 2 && abs(natural.height - expected.height) <= 2,
                    "\(format) \(size): \(natural), expected \(expected)")
        }
    }

    @Test("The render limit is the clip's long edge scaled by the framed picture's rule")
    func renderLimit() {
        let natural = CGSize(width: 3840, height: 2160)
        #expect(VideoExporter.renderLimit(natural: natural, recipe: EditRecipe(), size: .original) == 3840)
        #expect(VideoExporter.renderLimit(natural: natural, recipe: EditRecipe(), size: .longEdge(1920)) == 1920)
        #expect(VideoExporter.renderLimit(natural: natural, recipe: EditRecipe(), size: .longEdge(8000)) == 3840)
        #expect(VideoExporter.renderLimit(natural: natural, recipe: EditRecipe(), size: .shortEdge(720)) == 1280)
    }
}
