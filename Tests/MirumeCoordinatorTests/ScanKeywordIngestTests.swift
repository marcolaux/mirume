import Testing
import Foundation
import CoreGraphics
import ImageIO
import UniformTypeIdentifiers
import MirumeCore
import MirumeDB
@testable import MirumeCoordinator

/// Pass B's tag half: sidecar `dc:subject` keywords land as the file's
/// sidecar-sourced tags, in every naming form, for provider-covered files
/// too, and a sidecar rewritten without its media is re-read by the sibling
/// lane — the Lightroom-changed-the-.xmp case Pass B would otherwise skip.

private func writeJPEG(to url: URL, seed: Int) throws {
    let w = 64 + seed, h = 48 + seed
    let ctx = try #require(CGContext(
        data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: 0,
        space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue
    ))
    ctx.setFillColor(CGColor(red: Double(seed) / 10.0, green: 0.4, blue: 0.7, alpha: 1))
    ctx.fill(CGRect(x: 0, y: 0, width: w, height: h))
    let image = try #require(ctx.makeImage())
    let dest = try #require(CGImageDestinationCreateWithURL(
        url as CFURL, UTType.jpeg.identifier as CFString, 1, nil
    ))
    CGImageDestinationAddImage(dest, image, nil)
    _ = CGImageDestinationFinalize(dest)
}

/// A sidecar as Lightroom might leave it: keywords in a foreign bag beside
/// properties in namespaces we must not disturb.
private func sidecar(_ keywords: [String]) -> String {
    let items = keywords.map { "<rdf:li>\($0)</rdf:li>" }.joined()
    return """
    <x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
    <rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:dc="http://purl.org/dc/elements/1.1/"
      xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" xmp:Rating="3" crs:Exposure2012="+0.35">
    <dc:subject><rdf:Bag>\(items)</rdf:Bag></dc:subject>
    </rdf:Description></rdf:RDF></x:xmpmeta>
    """
}

/// A disposable tree plus a disposable library directory, ingested to
/// completion. The caller removes `base` when it is done.
private struct ScannedTree {
    let base: URL
    let root: URL
    let library: LibraryDatabase

    static func make(files: [String], sidecars: [String: [String]] = [:]) async throws -> ScannedTree {
        let base = URL(fileURLWithPath: NSTemporaryDirectory())
            .appendingPathComponent("mirume-kw-\(UUID().uuidString)")
        let root = base.appendingPathComponent("Shoot")
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)

        for (i, name) in files.enumerated() {
            try writeJPEG(to: root.appendingPathComponent(name), seed: i)
        }
        for (name, keywords) in sidecars {
            try Data(sidecar(keywords).utf8).write(to: root.appendingPathComponent(name))
        }

        let location = DatabaseLocation(directory: base.appendingPathComponent("Library"))
        try location.prepare()
        let library = try LibraryDatabase(location: location)
        for await _ in await ScanCoordinator(library: library).ingest([root]) {}
        return ScannedTree(base: base, root: root, library: library)
    }

    /// The file with the given name, one of a kind in every fixture here.
    func fileID(named filename: String) async throws -> FileID {
        let items = try await library.items(GridQuery())
        return try #require(items.first { $0.filename == filename }).fileID
    }

    func tagNames(of filename: String) async throws -> Set<String> {
        let tags = try await library.tags(for: fileID(named: filename))
        return Set(tags.map(\.tag.name))
    }
}

@Suite("Scan keyword ingestion")
struct ScanKeywordIngestTests {
    @Test("A Lightroom-ish sidecar's dc:subject lands as sidecar-sourced tags, in both naming forms")
    func keywordsIngestFromSidecars() async throws {
        let tree = try await ScannedTree.make(
            files: ["IMG_1000.jpg", "IMG_1001.jpg", "IMG_1002.jpg"],
            sidecars: [
                "IMG_1000.xmp": ["harbour", "dusk"],       // Adobe-short
                "IMG_1002.jpg.xmp": ["solo"],              // full form
            ]
        )
        defer { try? FileManager.default.removeItem(at: tree.base) }

        let tagged = try await tree.library.tags(for: tree.fileID(named: "IMG_1000.jpg"))
        #expect(Set(tagged.map(\.tag.name)) == ["harbour", "dusk"])
        #expect(tagged.allSatisfy { $0.source == .sidecar })

        // No sidecar, no tags — absent is not empty, and nothing else answers.
        #expect(try await tree.tagNames(of: "IMG_1001.jpg").isEmpty)
        // The full-form sidecar is read when the short one does not exist.
        #expect(try await tree.tagNames(of: "IMG_1002.jpg") == ["solo"])
    }

    @Test("A RAW+JPEG pair shares one sidecar, and both halves carry its keywords")
    func pairSharesOneRead() async throws {
        let tree = try await ScannedTree.make(
            files: ["IMG_2000.jpg", "IMG_2000.cr3"],
            sidecars: ["IMG_2000.xmp": ["harbour", "dusk"]]
        )
        defer { try? FileManager.default.removeItem(at: tree.base) }

        // One read, two rows: the pair's halves are separate files that
        // Adobe's naming gives the same sidecar.
        #expect(try await tree.tagNames(of: "IMG_2000.jpg") == ["harbour", "dusk"])
        #expect(try await tree.tagNames(of: "IMG_2000.cr3") == ["harbour", "dusk"])
    }

    @Test("A rewritten sidecar whose media is untouched is re-read by the sibling lane")
    func siblingLaneReReadsChangedSidecars() async throws {
        let tree = try await ScannedTree.make(
            files: ["IMG_3000.jpg"],
            sidecars: ["IMG_3000.xmp": ["harbour", "dusk"]]
        )
        defer { try? FileManager.default.removeItem(at: tree.base) }
        #expect(try await tree.tagNames(of: "IMG_3000.jpg") == ["harbour", "dusk"])

        // Lightroom rewrites the sidecar — harbour stays, dusk goes — and
        // touches none of the media beside it. Pass B skips unchanged media,
        // so the sibling lane is the only thing that reads this.
        try Data(sidecar(["harbour"]).utf8).write(to: tree.root.appendingPathComponent("IMG_3000.xmp"))
        try FileManager.default.setAttributes(
            [.modificationDate: Date(timeIntervalSinceNow: 5)],
            ofItemAtPath: tree.root.appendingPathComponent("IMG_3000.xmp").path
        )
        for await _ in await ScanCoordinator(library: tree.library).ingest([tree.root]) {}

        #expect(try await tree.tagNames(of: "IMG_3000.jpg") == ["harbour"])
    }
}

/// Provider-covered files ingest their sidecar's keywords too: Immich's
/// metadata carries no keywords, so the provider's answer must not count as
/// the sidecar's duplicate.
@Suite struct ScanKeywordProviderTests {
    struct KnowsEverything: ExternalMetadataProvider {
        func metadata(for urls: [URL]) async -> [URL: FileMetadata] {
            var out: [URL: FileMetadata] = [:]
            for url in urls {
                var metadata = FileMetadata()
                metadata.cameraMake = "Immich"
                metadata.cameraModel = "Mirror"
                out[url] = metadata
            }
            return out
        }
    }

    @Test func providerCoveredFilesStillIngestTags() async throws {
        let base = URL(fileURLWithPath: NSTemporaryDirectory())
            .appendingPathComponent("mirume-kwp-\(UUID().uuidString)")
        let root = base.appendingPathComponent("Shoot")
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(
            at: base.appendingPathComponent("Library"), withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: base) }

        try writeJPEG(to: root.appendingPathComponent("IMG_4000.jpg"), seed: 1)
        try Data(sidecar(["harbour"]).utf8).write(to: root.appendingPathComponent("IMG_4000.xmp"))

        let location = DatabaseLocation(directory: base.appendingPathComponent("Library"))
        try location.prepare()
        let library = try LibraryDatabase(location: location)
        let coordinator = ScanCoordinator(library: library, externalMetadata: KnowsEverything())
        for await _ in await coordinator.ingest([root]) {}

        let items = try await library.items(GridQuery())
        let id = try #require(items.first { $0.filename == "IMG_4000.jpg" }).fileID
        // The provider's metadata won the metadata row (its camera model is
        // the file's) and the sidecar still won the tags.
        #expect(try await library.tags(for: id).map(\.tag.name) == ["harbour"])
        #expect(items.first { $0.filename == "IMG_4000.jpg" }?.cameraModel == "Mirror")
    }
}