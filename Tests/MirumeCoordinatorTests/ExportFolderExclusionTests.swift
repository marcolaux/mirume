import Foundation
import MirumeCore
import MirumeDB
import MirumeIngest
import Testing
@testable import MirumeCoordinator

/// Exports next to the original (the user, 2026-11-16) must never come back
/// in as photos: once their folder is registered, no scan reads it — not the
/// next one, not one after a relaunch, not one already running.
@Suite("Export folder exclusion")
struct ExportFolderExclusionTests {
    struct Fixture {
        let base: URL
        let photos: URL
        let database: LibraryDatabase

        init() throws {
            base = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("export-excl-\(UUID().uuidString)")
            let library = base.appendingPathComponent("Library")
            try FileManager.default.createDirectory(at: library, withIntermediateDirectories: true)
            photos = base.appendingPathComponent("Photos")
            try EditsRootExclusionTests.writeJPEG(photos.appendingPathComponent("Day1/A.jpg"), seed: 1)
            try EditsRootExclusionTests.writeJPEG(photos.appendingPathComponent("Day2/B.jpg"), seed: 2)
            let location = DatabaseLocation(directory: library)
            try location.prepare()
            database = try LibraryDatabase(location: location)
        }

        func cleanUp() { try? FileManager.default.removeItem(at: base) }

        /// The exports a preset would write next to the originals.
        func writeExports() throws {
            try EditsRootExclusionTests.writeJPEG(photos.appendingPathComponent("Day1/export/A-web.jpg"), seed: 3)
            try EditsRootExclusionTests.writeJPEG(photos.appendingPathComponent("Day1/export/2026-11-16/A-full-85.jpg"), seed: 4)
            try EditsRootExclusionTests.writeJPEG(photos.appendingPathComponent("Day2/export/B-web.jpg"), seed: 5)
        }

        var placements: [ExportFolderPlacement] {
            [ExportFolderPlacement(rootPath: photos.path, relativePath: "Day1/export"),
             ExportFolderPlacement(rootPath: photos.path, relativePath: "Day2/export")]
        }
    }

    static func scan(_ coordinator: ScanCoordinator, _ url: URL) async throws -> ScanCoordinator.Progress {
        var final: ScanCoordinator.Progress?
        for await event in await coordinator.ingest([url]) {
            if case .finished(let progress) = event { final = progress }
        }
        return try #require(final)
    }

    @Test("A rescan skips registered export folders, and finds nothing missing")
    func rescanSkipsExports() async throws {
        let fixture = try Fixture()
        defer { fixture.cleanUp() }
        let coordinator = ScanCoordinator(library: fixture.database)
        #expect(try await Self.scan(coordinator, fixture.photos).new == 2)

        try await coordinator.registerExportFolders(fixture.placements)
        try fixture.writeExports()
        let again = try await Self.scan(coordinator, fixture.photos)
        #expect(again.new == 0 && again.discovered == 2, "\(again)")
        #expect(try await fixture.database.items(GridQuery()).count == 2)
    }

    @Test("After a relaunch the library's list is used before the first scan")
    func relaunchKeepsExclusions() async throws {
        let fixture = try Fixture()
        defer { fixture.cleanUp() }
        let first = ScanCoordinator(library: fixture.database)
        _ = try await Self.scan(first, fixture.photos)
        try await first.registerExportFolders(fixture.placements)
        try fixture.writeExports()

        let relaunched = ScanCoordinator(library: fixture.database)
        // The Immich edits root, set the old way, is kept beside them.
        let edits = fixture.photos.appendingPathComponent("Edits")
        try EditsRootExclusionTests.writeJPEG(edits.appendingPathComponent("A__edit.jpg"), seed: 6)
        await relaunched.setExcludedFolders([edits.path])
        let again = try await Self.scan(relaunched, fixture.photos)
        #expect(again.new == 0 && again.discovered == 2, "\(again)")
        #expect(await relaunched.excludedExportFolderKeys.count == 2)
        #expect(await relaunched.excludedFolders == [edits.path])
    }

    @Test("A scan already running drops files under a folder registered after it began")
    func runningScanFiltersBatches() async throws {
        let fixture = try Fixture()
        defer { fixture.cleanUp() }
        let coordinator = ScanCoordinator(library: fixture.database)
        _ = try await Self.scan(coordinator, fixture.photos)
        try await coordinator.registerExportFolders([fixture.placements[0]])

        // What the walk would hand over for files it found before it knew.
        let rootID = try #require(try await fixture.database.sources().first).id
        func file(_ path: String) -> ObservedFile {
            ObservedFile(rootID: rootID, relativePath: path, filename: (path as NSString).lastPathComponent,
                         fileExtension: "jpg", kind: .photo, volumeID: VolumeID(rawValue: "v"), size: 1,
                         modificationDate: Date(), creationDate: Date())
        }
        let batch = ScanBatch(rootID: rootID, volumeID: VolumeID(rawValue: "v"), files: [
            file("Day1/A.jpg"), file("Day1/export/A-web.jpg"), file("Day1/EXPORT/2026/A.jpg"),
            file("Day1/exports/A.jpg"), file("Day2/export/B-web.jpg"),
        ])
        let kept = await coordinator.withoutExportFolders(batch).files.map(\.relativePath)
        #expect(kept == ["Day1/A.jpg", "Day1/exports/A.jpg", "Day2/export/B-web.jpg"])
    }
}
