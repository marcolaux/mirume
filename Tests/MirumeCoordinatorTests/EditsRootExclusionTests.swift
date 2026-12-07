import CoreGraphics
import Foundation
import ImageIO
import MirumeCore
import MirumeDB
import Testing
import UniformTypeIdentifiers
@testable import MirumeCoordinator

/// Renders written for Immich must never come back in as photos: the
/// coordinator enforces it for every ingest once told where they are.
@Suite("Edits root exclusion")
struct EditsRootExclusionTests {
    static func writeJPEG(_ url: URL, seed: Int) throws {
        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        let w = 40 + seed, h = 30 + seed
        let ctx = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: 0,
                            space: CGColorSpaceCreateDeviceRGB(),
                            bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
        ctx.setFillColor(CGColor(red: Double(seed) / 10, green: 0.3, blue: 0.6, alpha: 1))
        ctx.fill(CGRect(x: 0, y: 0, width: w, height: h))
        let dest = CGImageDestinationCreateWithURL(url as CFURL, UTType.jpeg.identifier as CFString, 1, nil)!
        CGImageDestinationAddImage(dest, ctx.makeImage()!, nil)
        _ = CGImageDestinationFinalize(dest)
    }

    @Test("With the edits root excluded, a library folder that holds it ingests only the originals")
    func excludedRootIsNotIngested() async throws {
        let base = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("edits-excl-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: base) }
        let library = base.appendingPathComponent("Library")
        try FileManager.default.createDirectory(at: library, withIntermediateDirectories: true)
        let photos = base.appendingPathComponent("Photos")
        try Self.writeJPEG(photos.appendingPathComponent("A.jpg"), seed: 1)
        try Self.writeJPEG(photos.appendingPathComponent("Day2/B.jpg"), seed: 2)
        let edits = photos.appendingPathComponent("Edits")
        try Self.writeJPEG(edits.appendingPathComponent("Photos/A__edit.jpg"), seed: 3)

        let location = DatabaseLocation(directory: library)
        try location.prepare()
        let database = try LibraryDatabase(location: location)
        let coordinator = ScanCoordinator(library: database)
        await coordinator.setExcludedFolders([edits.path])

        var final: ScanCoordinator.Progress?
        for await event in await coordinator.ingest([photos]) {
            if case .finished(let p) = event { final = p }
        }
        #expect(try #require(final).new == 2)

        // And the edits root itself, dropped on its own, is nothing.
        var again: ScanCoordinator.Progress?
        for await event in await coordinator.ingest([edits]) {
            if case .finished(let p) = event { again = p }
        }
        #expect(try #require(again).new == 0)
    }
}
