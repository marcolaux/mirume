import CoreGraphics
import CryptoKit
import Foundation
import ImageIO
import MirumeCore
import MirumeMedia
import Testing
import UniformTypeIdentifiers
@testable import MirumeDevelop

/// CLAUDE.md's invariants 1–3 for developing: a session that opens, edits,
/// renders, exports and writes sidecars leaves every source file
/// byte-identical with an unchanged mtime. The only permitted change in the
/// source folder is the appearance of `.xmp` sidecars.
@Suite("Develop invariant")
struct DevelopInvariantTests {
    func digest(_ root: URL) throws -> [String: String] {
        var out: [String: String] = [:]
        for name in try FileManager.default.contentsOfDirectory(atPath: root.path) {
            let url = root.appendingPathComponent(name)
            let data = try Data(contentsOf: url)
            let mtime = try url.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate
            out[name] = SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
                + "@" + String(mtime?.timeIntervalSince1970 ?? 0)
        }
        return out
    }

    func writeJPEG(to url: URL, seed: Int) throws {
        let (w, h) = (96 + seed, 64 + seed)
        let ctx = try #require(CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: 0,
                                         space: CGColorSpaceCreateDeviceRGB(),
                                         bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue))
        ctx.setFillColor(CGColor(red: Double(seed) / 6, green: 0.45, blue: 0.6, alpha: 1))
        ctx.fill(CGRect(x: 0, y: 0, width: w, height: h))
        let dest = try #require(CGImageDestinationCreateWithURL(url as CFURL, UTType.jpeg.identifier as CFString, 1, nil))
        CGImageDestinationAddImage(dest, try #require(ctx.makeImage()), nil)
        #expect(CGImageDestinationFinalize(dest))
    }

    @Test("INVARIANT: editing, exporting and sidecars leave every source byte-identical")
    func developNeverModifiesSources() async throws {
        let base = FileManager.default.temporaryDirectory.appendingPathComponent("develop-invariant-\(UUID().uuidString)")
        let sources = base.appendingPathComponent("shoot")
        let exports = base.appendingPathComponent("exports")
        try FileManager.default.createDirectory(at: sources, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: exports, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: base) }
        for i in 0..<4 { try writeJPEG(to: sources.appendingPathComponent("IMG_\(i).JPG"), seed: i) }
        // Let the mtimes settle into the past, so a write would show.
        try await Task.sleep(for: .milliseconds(20))
        let before = try digest(sources)

        var recipe = EditRecipe()
        recipe.exposure = .init()
        recipe.exposure?.exposure = 0.7
        recipe.clarity = .init()
        recipe.clarity?.clarity = 30
        recipe.vignette = .init()
        recipe.vignette?.amount = -40
        recipe.geometry = .init()
        recipe.geometry?.crop = NormalizedRect(x: 0.1, y: 0.1, width: 0.8, height: 0.8)

        for name in before.keys.sorted() {
            let url = sources.appendingPathComponent(name)
            let source = try DevelopSource(stillURL: url)
            _ = DevelopEngine().renderJPEG(source, recipe: recipe, longEdge: 64)
            let exported = try ExportRenderer.render(source: source, recipe: recipe,
                                                     options: ExportOptions(format: .jpeg(quality: 0.8)),
                                                     metadataFrom: url)
            try exported.data.write(to: exports.appendingPathComponent(name), options: .withoutOverwriting)
            let values = CRSMapping.values(for: recipe, isRAW: false, orientation: 1)
            #expect(try XMPSidecar.writeDevelopSettings(values, for: url) == .written)
            #expect(try XMPSidecar.writeDevelopSettings([:], for: url) == .written)
        }

        let after = try digest(sources)
        let added = Set(after.keys).subtracting(before.keys)
        #expect(added.allSatisfy { $0.hasSuffix(".xmp") }, "only sidecars may appear: \(added)")
        #expect(added.count == before.count)
        for (name, value) in before { #expect(after[name] == value, "\(name) changed") }
    }
}
