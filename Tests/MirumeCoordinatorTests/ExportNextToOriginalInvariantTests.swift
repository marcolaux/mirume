import CryptoKit
import Foundation
import MirumeCore
import MirumeDB
import MirumeDevelop
import Testing
@testable import MirumeCoordinator

/// INVARIANT, end to end without the UI: an export next to the originals
/// (the user, 2026-11-16) writes only new files into a recorded export
/// folder; every original stays byte-identical with its modification time,
/// and no scan reads an export back in as a photo.
@Suite("Export next to the original: invariant")
struct ExportNextToOriginalInvariantTests {
    func digest(of folder: URL) throws -> [String: String] {
        var out: [String: String] = [:]
        let walker = try #require(FileManager.default.enumerator(at: folder, includingPropertiesForKeys: [.isRegularFileKey]))
        for case let url as URL in walker.allObjects {
            guard (try url.resourceValues(forKeys: [.isRegularFileKey])).isRegularFile == true else { continue }
            let mtime = (try url.resourceValues(forKeys: [.contentModificationDateKey])).contentModificationDate
            out[url.path] = SHA256.hash(data: try Data(contentsOf: url)).map { String(format: "%02x", $0) }.joined()
                + "@\(mtime?.timeIntervalSince1970 ?? 0)"
        }
        return out
    }

    @Test("INVARIANT: originals untouched, exports in export/, never scanned in")
    func exportNextToOriginals() async throws {
        let base = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("export-invariant-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: base) }
        let photos = base.appendingPathComponent("Photos")
        try EditsRootExclusionTests.writeJPEG(photos.appendingPathComponent("Day1/A.jpg"), seed: 1)
        try EditsRootExclusionTests.writeJPEG(photos.appendingPathComponent("Day2/B.jpg"), seed: 2)
        let library = base.appendingPathComponent("Library")
        let location = DatabaseLocation(directory: library)
        try location.prepare()
        let database = try LibraryDatabase(location: location)
        let coordinator = ScanCoordinator(library: database)
        _ = try await ExportFolderExclusionTests.scan(coordinator, photos)
        let before = try digest(of: photos)

        // The plan, against the real file system and library.
        let assets = try await database.items(GridQuery())
        let items = assets.map {
            ExportPlan.Item(id: $0.id, url: $0.url, name: $0.url.deletingPathExtension().lastPathComponent,
                            captureDate: $0.captureDate?.date, isClip: false)
        }
        let presets = [BuiltInExportPreset.web.preset(named: "Web"), BuiltInExportPreset.full85.preset(named: "Full 85%")]
        let draft = ExportPlan.draft(items: items, presets: presets, chosenFolder: nil, today: Date())
        let sources = try await database.sources().map { source in
            var path = source.url.path(percentEncoded: false)
            while path.count > 1, path.hasSuffix("/") { path.removeLast() }
            return path
        }
        let probe = ExportPlan.Probe.fileSystem(
            holdsLibraryFiles: { try? await database.hasLibraryFiles(under: .init(rootPath: $0.rootPath, relativePath: $0.relativePath)) },
            isMarkedImmich: { _ in false })
        let facts = await ExportPlan.facts(for: draft, forbidden: .init(), sources: sources,
                                           registered: try await database.exportFolderPaths(), probe: probe)
        let plan = ExportPlan.finish(draft, facts: facts)
        #expect(plan.skips.isEmpty && plan.outputs.count == 4)
        #expect(Set(plan.registrations.map(\.relativePath)) == ["Day1/export", "Day2/export"])

        // Recorded first, then written, as the app does.
        try await coordinator.registerExportFolders(plan.registrations.map {
            ExportFolderPlacement(rootPath: $0.rootPath, relativePath: $0.relativePath)
        })
        for output in plan.outputs {
            let original = items[output.item].url
            let preset = try #require(presets.first { $0.id == output.preset })
            let data = try Data(contentsOf: original)
            let rendered = try ExportRenderer.render(source: DevelopSource(stillData: data), recipe: EditRecipe(),
                                                     options: preset.options, metadata: ExportMetadata(data: data))
            try FileManager.default.createDirectory(at: output.folder, withIntermediateDirectories: true)
            _ = try ExportFileWriter.writeNew(rendered.data, base: output.base, ext: output.ext, in: output.folder)
        }

        let after = try digest(of: photos)
        for (path, value) in before {
            #expect(after[path] == value, "\(path) changed")
        }
        // The part below Photos/: the walk reports /private/var for /var.
        let written = Set(after.keys).subtracting(before.keys).compactMap { $0.components(separatedBy: "/Photos").last }.sorted()
        #expect(written == ["/Day1/export/A-full-85.jpg", "/Day1/export/A-web.jpg",
                            "/Day2/export/B-full-85.jpg", "/Day2/export/B-web.jpg"])

        // A rescan, and a fresh coordinator as after a relaunch: still two photos.
        let again = try await ExportFolderExclusionTests.scan(coordinator, photos)
        #expect(again.new == 0)
        let relaunched = try await ExportFolderExclusionTests.scan(ScanCoordinator(library: database), photos)
        #expect(relaunched.new == 0)
        #expect(try await database.items(GridQuery()).count == 2)
    }
}
