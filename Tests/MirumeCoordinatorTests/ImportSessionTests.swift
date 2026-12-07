import CryptoKit
import Foundation
import MirumeCore
import MirumeDB
import MirumeIngest
import Testing
@testable import MirumeCoordinator

// The import session (PLAN.md, "Import sessions"): what is dropped on it is
// read like a card and only ever copied out of.

private func entry(_ path: String, directory: Bool) -> ImportSessionEntry {
    ImportSessionEntry(path: path, isDirectory: directory)
}

@Suite struct ImportSessionPlanTests {
    @Test func aFirstDropTakesEverythingInOrder() {
        let result = ImportSessionPlan.adding(
            [entry("/Shoots/A", directory: true), entry("/Desk/x.jpg", directory: false)], to: [])
        #expect(result.entries.map(\.path) == ["/Shoots/A", "/Desk/x.jpg"])
        #expect(result.toScan.map(\.path) == ["/Shoots/A", "/Desk/x.jpg"])
        #expect(result.alreadyIn.isEmpty)
    }

    @Test func somethingAlreadyInTheSessionIsNotAddedTwice() {
        let existing = [entry("/Shoots/A", directory: true), entry("/Desk/x.jpg", directory: false)]
        let result = ImportSessionPlan.adding(
            [entry("/Desk/x.jpg", directory: false), entry("/Shoots/A/100/IMG_1.JPG", directory: false),
             entry("/Shoots/A/100", directory: true)],
            to: existing)
        #expect(result.entries == existing)
        #expect(result.alreadyIn.count == 3)
        // Nothing inside a folder the session holds becomes a root of its own:
        // its files would be two library rows each, and show twice.
        #expect(result.toScan.isEmpty)
    }

    @Test func aFolderDroppedAgainIsReadAgainForNewShots() {
        let existing = [entry("/Shoots/A", directory: true)]
        let result = ImportSessionPlan.adding([entry("/Shoots/A/", directory: true)], to: existing)
        #expect(result.entries == existing)
        #expect(result.toScan.map(\.path) == ["/Shoots/A"])
    }

    @Test func aFolderTakesThePlaceOfWhatItHolds() {
        let existing = [
            entry("/Shoots/A/100", directory: true),
            entry("/Shoots/A/IMG_9.JPG", directory: false),
            entry("/Desk/x.jpg", directory: false),
        ]
        let result = ImportSessionPlan.adding([entry("/Shoots/A", directory: true)], to: existing)
        #expect(result.entries.map(\.path) == ["/Desk/x.jpg", "/Shoots/A"])
        #expect(result.toScan.map(\.path) == ["/Shoots/A"])
    }

    @Test func aParentAndItsChildInOneDropAreReadOnce() {
        let result = ImportSessionPlan.adding(
            [entry("/Shoots/A/100/IMG_1.JPG", directory: false), entry("/Shoots/A", directory: true)], to: [])
        #expect(result.entries.map(\.path) == ["/Shoots/A"])
        #expect(result.toScan.map(\.path) == ["/Shoots/A"])
        #expect(result.alreadyIn.map(\.path) == ["/Shoots/A/100/IMG_1.JPG"])
    }

    @Test func aSimilarNameIsNotInside() {
        let result = ImportSessionPlan.adding(
            [entry("/Trip", directory: true), entry("/TripOther/x.jpg", directory: false)], to: [])
        #expect(result.entries.count == 2)
    }

    @Test func filesFromOneFolderBecomeOnePart() {
        let root = RootID()
        let volume = VolumeID(rawValue: "disk")
        let entries = ImportSessionPlan.assigning(roots: ["/Desk": root], to: [
            ImportSessionEntry(path: "/Desk/x.jpg", isDirectory: false, volumeID: volume),
            ImportSessionEntry(path: "/Desk/y.jpg", isDirectory: false, volumeID: volume),
            // Not yet registered: left out until the scan says where it is.
            ImportSessionEntry(path: "/Other", isDirectory: true, volumeID: volume),
        ])
        let parts = ImportSessionPlan.parts(of: entries)
        #expect(parts.count == 1)
        #expect(parts.first?.rootID == root)
        #expect(parts.first?.names == ["x.jpg", "y.jpg"])
        #expect(parts.first?.url.path(percentEncoded: false) == "/Desk/")
    }

    @Test func aDestinationInsideTheSessionIsRefused() {
        #expect(ImportDestinationProblem.check(
            URL(filePath: "/Users/me/Desktop/Shoot/Imported"), cardMountPoints: [], immichMediaRoots: [],
            appDataFolders: [], importSessionFolders: ["/Users/me/Desktop/Shoot"]) == .insideImportSession)
        #expect(ImportDestinationProblem.check(
            URL(filePath: "/Users/me/Pictures"), cardMountPoints: [], immichMediaRoots: [],
            appDataFolders: [], importSessionFolders: ["/Users/me/Desktop/Shoot"]) == nil)
    }
}

/// Three folders on the test machine's disk, a library, and a destination.
private final class SessionFixture {
    let base: URL
    let folderA: URL
    let folderB: URL
    let folderC: URL
    let destination: URL
    let library: LibraryDatabase
    let coordinator: ScanCoordinator
    let importer: CardImporter

    init() throws {
        base = URL(fileURLWithPath: NSTemporaryDirectory())
            .appendingPathComponent("mirume-session-\(UUID().uuidString)")
        folderA = base.appendingPathComponent("A")
        folderB = base.appendingPathComponent("B")
        folderC = base.appendingPathComponent("C")
        destination = base.appendingPathComponent("Imported")
        let libraryDir = base.appendingPathComponent("Library")
        for folder in [folderA, folderB, folderC, libraryDir] {
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        }
        let location = DatabaseLocation(directory: libraryDir)
        try location.prepare()
        library = try LibraryDatabase(location: location)
        coordinator = ScanCoordinator(library: library)
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = try #require(TimeZone(identifier: "UTC"))
        importer = CardImporter(library: library, calendar: calendar)
    }

    deinit { try? FileManager.default.removeItem(at: base) }

    @discardableResult
    func write(_ name: String, in folder: URL, bytes: String? = nil) throws -> URL {
        let url = folder.appendingPathComponent(name)
        try Data((bytes ?? "\(folder.lastPathComponent)/\(name)").utf8).write(to: url)
        try FileManager.default.setAttributes([.modificationDate: Self.shot], ofItemAtPath: url.path)
        return url
    }

    /// Adds `urls` to an empty session the way the app does: plan, scan, roots.
    func session(_ urls: [URL]) async throws -> [ImportSessionEntry] {
        let plan = ImportSessionPlan.adding(urls.compactMap(ImportSessionEntry.make), to: [])
        var registered: [String: RootID] = [:]
        for await event in await coordinator.ingest(plan.toScan.map(\.url)) {
            if case .rootRegistered(let id, let url) = event {
                registered[ImportSessionEntry.normalized(url.path(percentEncoded: false))] = id
            }
        }
        return ImportSessionPlan.assigning(roots: registered, to: plan.entries)
    }

    /// Every file under the three source folders, with its bytes and date.
    func sources() throws -> [String: String] {
        var result: [String: String] = [:]
        for folder in [folderA, folderB, folderC] {
            for name in try FileManager.default.contentsOfDirectory(atPath: folder.path) {
                let url = folder.appendingPathComponent(name)
                let digest = SHA256.hash(data: try Data(contentsOf: url))
                let date = try url.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate
                result["\(folder.lastPathComponent)/\(name)"] = "\(digest) \(date?.timeIntervalSince1970 ?? 0)"
            }
        }
        return result
    }

    static let shot = Date(timeIntervalSince1970: 1_700_000_000)
}

private func run(_ importer: CardImporter, _ request: CardImporter.Request) async -> (
    summary: CardImporter.Summary?, refusal: CardImporter.Refusal?, ids: [FileID]
) {
    var summary: CardImporter.Summary?
    var refusal: CardImporter.Refusal?
    var ids: [FileID] = []
    for await event in importer.run(request).events {
        switch event {
        case .finished(let result): summary = result
        case .refused(let reason): refusal = reason
        case .ingested(let arrived): ids += arrived
        case .rootReady, .progress: break
        }
    }
    return (summary, refusal, ids)
}

@Suite struct ImportSessionImportTests {
    @Test("INVARIANT: a session of folders and single files imports without touching a source")
    func foldersAndFilesImportAndStayUntouched() async throws {
        let fixture = try SessionFixture()
        try fixture.write("IMG_0001.JPG", in: fixture.folderA)
        try fixture.write("IMG_0002.JPG", in: fixture.folderA)
        // The same name in another folder, different bytes: two photos.
        try fixture.write("IMG_0001.JPG", in: fixture.folderB)
        let picked = try fixture.write("X.JPG", in: fixture.folderC)
        try fixture.write("Y.JPG", in: fixture.folderC)
        let before = try fixture.sources()

        let entries = try await fixture.session([fixture.folderA, fixture.folderB, picked])
        let parts = ImportSessionPlan.parts(of: entries)
        #expect(parts.count == 3)

        // Only the file picked from C, not its neighbour.
        let contents = try await ImportSessionContents.read(parts, from: fixture.library)
        #expect(contents.shown.count == 4)
        #expect(contents.newCount == 4)

        let result = await run(fixture.importer, CardImporter.Request(
            session: parts, files: nil, destination: fixture.destination,
            preset: ImportPreset(folders: .none)))

        #expect(result.refusal == nil)
        #expect(result.summary?.framesCopied == 4)
        #expect(result.summary?.failures.isEmpty == true)
        let names = try FileManager.default.contentsOfDirectory(atPath: fixture.destination.path).sorted()
        #expect(names == ["IMG_0001-2.JPG", "IMG_0001.JPG", "IMG_0002.JPG", "X.JPG"])
        // Each copy came from its own folder.
        let copies = try names.map { try String(contentsOf: fixture.destination.appendingPathComponent($0), encoding: .utf8) }
        #expect(Set(copies) == ["A/IMG_0001.JPG", "A/IMG_0002.JPG", "B/IMG_0001.JPG", "C/X.JPG"])
        #expect(try fixture.sources() == before)

        // Everything is now safe in the library, and a second run copies nothing.
        let after = try await ImportSessionContents.read(parts, from: fixture.library)
        #expect(after.newCount == 0)
        let again = await run(fixture.importer, CardImporter.Request(
            session: parts, files: nil, destination: fixture.destination,
            preset: ImportPreset(folders: .none)))
        #expect(again.summary?.framesCopied == 0)
        #expect(again.summary?.framesSkipped == 4)
    }

    @Test func twoCopiesOfAShotInTheSessionAreBothStillWaiting() async throws {
        let fixture = try SessionFixture()
        try fixture.write("P1.JPG", in: fixture.folderA, bytes: "same shot")
        try fixture.write("P1.JPG", in: fixture.folderB, bytes: "same shot")
        let entries = try await fixture.session([fixture.folderA, fixture.folderB])
        let parts = ImportSessionPlan.parts(of: entries)
        for part in parts {
            await fixture.importer.fingerprint(rootID: part.rootID, cardURL: part.url, volumeID: part.volumeID)
        }
        // A card's rule would call each the other's import.
        let cardRule = try await fixture.library.importedCardFiles(in: try #require(parts.first).rootID)
        #expect(cardRule.count == 1)

        let contents = try await ImportSessionContents.read(parts, from: fixture.library)
        #expect(contents.imported.isEmpty)
        #expect(contents.newCount == 2)
    }

    @Test func aDestinationInsideASessionFolderIsRefused() async throws {
        let fixture = try SessionFixture()
        try fixture.write("P1.JPG", in: fixture.folderA)
        let parts = ImportSessionPlan.parts(of: try await fixture.session([fixture.folderA]))
        let inside = fixture.folderA.appendingPathComponent("Imported")

        let result = await run(fixture.importer, CardImporter.Request(
            session: parts, files: nil, destination: inside, preset: ImportPreset(folders: .none)))

        #expect(result.refusal == .destination(.insideImportSession))
        #expect(!FileManager.default.fileExists(atPath: inside.path))
    }

    @Test func aFolderOnADiskThatIsGoneIsSkippedAndSaidSo() async throws {
        let fixture = try SessionFixture()
        try fixture.write("P1.JPG", in: fixture.folderA)
        try fixture.write("P2.JPG", in: fixture.folderB)
        var parts = ImportSessionPlan.parts(of: try await fixture.session([fixture.folderA, fixture.folderB]))
        parts[1].volumeID = VolumeID(rawValue: "unplugged")

        let result = await run(fixture.importer, CardImporter.Request(
            session: parts, files: nil, destination: fixture.destination,
            preset: ImportPreset(folders: .none)))
        #expect(result.summary?.framesCopied == 1)
        #expect(result.summary?.failures.map(\.filename) == ["B"])

        parts[0].volumeID = VolumeID(rawValue: "unplugged")
        let none = await run(fixture.importer, CardImporter.Request(
            session: parts, files: nil, destination: fixture.destination,
            preset: ImportPreset(folders: .none)))
        #expect(none.refusal == .sourceUnavailable)
    }

    @Test func aCardImportCannotLandInTheSession() async throws {
        let fixture = try SessionFixture()
        let card = try fixture.write("P1.JPG", in: fixture.folderA)
        let volume = try #require(VolumeProbe.traits(for: fixture.folderA))
        try await fixture.library.registerVolume(volume, name: "Disk")
        let root = try await fixture.library.registerRoot(volumeID: volume.id, path: fixture.folderA.path)
        var request = CardImporter.Request(
            rootID: root, cardVolumeID: volume.id, cardURL: card.deletingLastPathComponent(), files: nil,
            destination: fixture.folderB.appendingPathComponent("In"), preset: ImportPreset(folders: .none))
        request.sessionFolders = [fixture.folderB.path]

        let result = await run(fixture.importer, request)

        #expect(result.refusal == .destination(.insideImportSession))
    }
}
