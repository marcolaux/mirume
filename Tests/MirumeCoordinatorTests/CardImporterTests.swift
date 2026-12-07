import CryptoKit
import Foundation
import MirumeCore
import MirumeDB
import MirumeIngest
import Testing
@testable import MirumeCoordinator

/// A fake card and a real library. The card sits on the test machine's own disk,
/// so a request names that disk's volume as the card's.
private final class Fixture {
    let base: URL
    let card: URL
    let destination: URL
    let library: LibraryDatabase
    let volume: VolumeTraits
    let rootID: RootID
    let importer: CardImporter

    init(appDataFolders: [URL] = []) async throws {
        base = URL(fileURLWithPath: NSTemporaryDirectory())
            .appendingPathComponent("mirume-import-\(UUID().uuidString)")
        card = base.appendingPathComponent("Card")
        destination = base.appendingPathComponent("Imported")
        let libraryDir = base.appendingPathComponent("Library")
        try FileManager.default.createDirectory(
            at: card.appendingPathComponent("DCIM/100"), withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: libraryDir, withIntermediateDirectories: true)

        library = try LibraryDatabase(location: DatabaseLocation(directory: libraryDir))
        volume = try #require(VolumeProbe.traits(for: card))
        try await library.registerVolume(volume, name: "Card")
        rootID = try await library.registerRoot(volumeID: volume.id, path: card.path, displayName: "Card")

        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = try #require(TimeZone(identifier: "UTC"))
        importer = CardImporter(library: library, calendar: calendar, appDataFolders: appDataFolders)
    }

    deinit { try? FileManager.default.removeItem(at: base) }

    /// Writes a file to the card and tells the library about it, as a scan would.
    @discardableResult
    func add(_ path: String, bytes: String = "payload", modified: Date = Fixture.shot) async throws -> FileID {
        let url = card.appendingPathComponent(path)
        try Data((bytes + path).utf8).write(to: url)
        try FileManager.default.setAttributes([.modificationDate: modified], ofItemAtPath: url.path)
        let values = try url.resourceValues(forKeys: [
            .nameKey, .fileSizeKey, .contentModificationDateKey, .creationDateKey,
        ])
        let observed = ObservedFileBuilder.make(
            url: url, relativePath: path, rootID: rootID, volumeID: volume.id, values: values)
        let key = try ContentHasher().contentKey(for: url, size: observed.size).key
        switch try await FileIdentityMatcher(database: library).resolve([observed], withContentKeys: [key])[0] {
        case .new(let id), .existing(let id), .changed(let id), .moved(let id, _, _): return id
        case .needsContentHash: throw CancellationError()
        }
    }

    func request(
        files: Set<FileID>? = nil, preset: ImportPreset = ImportPreset(folders: .none), destination: URL? = nil
    ) -> CardImporter.Request {
        CardImporter.Request(
            rootID: rootID, cardVolumeID: volume.id, cardURL: card, files: files,
            destination: destination ?? self.destination, preset: preset)
    }

    /// Every file on the card: its bytes and its modification date.
    func snapshot() throws -> [String: String] {
        var result: [String: String] = [:]
        let enumerator = try #require(FileManager.default.enumerator(atPath: card.path))
        for case let path as String in enumerator {
            let url = card.appendingPathComponent(path)
            var isDirectory: ObjCBool = false
            guard FileManager.default.fileExists(atPath: url.path, isDirectory: &isDirectory),
                  !isDirectory.boolValue else { continue }
            let digest = SHA256.hash(data: try Data(contentsOf: url))
            let date = try url.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate
            result[path] = "\(digest) \(date?.timeIntervalSince1970 ?? 0)"
        }
        return result
    }

    static let shot = Date(timeIntervalSince1970: 1_700_000_000)  // 2023-11-14 UTC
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

@Suite struct CardImporterTests {
    @Test("INVARIANT: importing leaves every file on the card byte-identical, with its mtime")
    func theCardIsUntouched() async throws {
        let fixture = try await Fixture()
        try await fixture.add("DCIM/100/P1.JPG")
        try await fixture.add("DCIM/100/P1.RW2")
        try await fixture.add("DCIM/100/P1.xmp")
        let before = try fixture.snapshot()

        let result = await run(fixture.importer, fixture.request())

        #expect(result.summary?.framesCopied == 1)
        #expect(try fixture.snapshot() == before)
    }

    @Test func aCopyIsIdenticalAndKeepsItsDate() async throws {
        let fixture = try await Fixture()
        try await fixture.add("DCIM/100/P1.JPG", bytes: "the actual shot")
        _ = await run(fixture.importer, fixture.request())

        let source = fixture.card.appendingPathComponent("DCIM/100/P1.JPG")
        let copy = fixture.destination.appendingPathComponent("P1.JPG")
        #expect(try Data(contentsOf: copy) == Data(contentsOf: source))
        let date = try copy.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate
        #expect(date == Fixture.shot)
    }

    @Test func nothingIsLeftBehindButTheCopies() async throws {
        let fixture = try await Fixture()
        try await fixture.add("DCIM/100/P1.JPG")
        _ = await run(fixture.importer, fixture.request())
        let names = try FileManager.default.contentsOfDirectory(atPath: fixture.destination.path)
        #expect(names == ["P1.JPG"])
    }

    @Test func anExistingFileIsNeverReplaced() async throws {
        let fixture = try await Fixture()
        try await fixture.add("DCIM/100/P1.JPG", bytes: "from the card")
        try FileManager.default.createDirectory(at: fixture.destination, withIntermediateDirectories: true)
        let existing = fixture.destination.appendingPathComponent("P1.JPG")
        try Data("somebody else's photo".utf8).write(to: existing)

        _ = await run(fixture.importer, fixture.request())

        #expect(try Data(contentsOf: existing) == Data("somebody else's photo".utf8))
        #expect(FileManager.default.fileExists(
            atPath: fixture.destination.appendingPathComponent("P1-2.JPG").path))
    }

    @Test func aPairAndItsCompanionsTravelTogetherUnderOneName() async throws {
        let fixture = try await Fixture()
        let jpeg = try await fixture.add("DCIM/100/P1.JPG")
        try await fixture.add("DCIM/100/P1.RW2")
        try await fixture.add("DCIM/100/P1.RW2.xmp")
        try await fixture.add("DCIM/100/P2.JPG")
        try FileManager.default.createDirectory(at: fixture.destination, withIntermediateDirectories: true)
        // Only the RAW's name is taken, and the pair must still share one name.
        try Data("x".utf8).write(to: fixture.destination.appendingPathComponent("P1.RW2"))

        let result = await run(fixture.importer, fixture.request(files: [jpeg]))

        #expect(result.summary?.framesCopied == 1)
        let names = Set(try FileManager.default.contentsOfDirectory(atPath: fixture.destination.path))
        #expect(names == ["P1.RW2", "P1-2.JPG", "P1-2.RW2", "P1-2.RW2.xmp"])
    }

    @Test func presetsShapeTheCopyOnly() async throws {
        let fixture = try await Fixture()
        try await fixture.add("DCIM/100/P1.JPG")
        let before = try fixture.snapshot()

        _ = await run(
            fixture.importer,
            fixture.request(preset: ImportPreset(folders: .yearAndDay, names: .datePrefix)))

        #expect(FileManager.default.fileExists(
            atPath: fixture.destination.appendingPathComponent("2023/2023-11-14/20231114_P1.JPG").path))
        #expect(try fixture.snapshot() == before)
    }

    @Test func everythingSaidAboutACardFileCarriesOver() async throws {
        let fixture = try await Fixture()
        let cardFile = try await fixture.add("DCIM/100/P1.JPG")
        try await fixture.library.setRating(Rating(stars: 4), for: cardFile)
        try await fixture.library.setNote("the good one", for: cardFile)

        let result = await run(fixture.importer, fixture.request())

        let copy = try #require(result.ids.first)
        #expect(copy != cardFile)
        #expect(try await fixture.library.ratings(for: [copy])[copy]?.stars == 4)
        #expect(try await fixture.library.note(for: copy)?.body == "the good one")
        // The card's own row is still its own.
        #expect(try await fixture.library.ratings(for: [cardFile])[cardFile]?.stars == 4)
    }

    @Test func editsTagsAndVirtualCopiesCarryOverToo() async throws {
        let fixture = try await Fixture()
        let cardFile = try await fixture.add("DCIM/100/P1.JPG")
        let copy = try #require(try await fixture.library.createVirtualCopy(of: AssetID(cardFile)))
        try await fixture.library.setNote("the alternate", for: copy.assetID)

        let result = await run(fixture.importer, fixture.request())

        let imported = try #require(result.ids.first)
        let copies = try await fixture.library.virtualCopies(of: imported)
        #expect(copies.count == 1)
        #expect(copies.first?.id != copy.id)
        #expect(copies.first?.number == copy.number)
        let carried = try #require(copies.first)
        #expect(try await fixture.library.note(for: carried.assetID)?.body == "the alternate")
        // The card's stays where it was.
        #expect(try await fixture.library.virtualCopies(of: cardFile).count == 1)
    }

    @Test func aCopyIsAnIdentityOfItsOwnAndRescansFindIt() async throws {
        let fixture = try await Fixture()
        try await fixture.add("DCIM/100/P1.JPG")
        let result = await run(fixture.importer, fixture.request())
        let copy = try #require(result.ids.first)

        let location = try #require(try await fixture.library.fileLocation(copy))
        #expect(location.url.standardizedFileURL.path
            == fixture.destination.appendingPathComponent("P1.JPG").standardizedFileURL.path)
    }

    @Test func aFileNotYetReadIsNamedForAFollowUp() async throws {
        let fixture = try await Fixture()
        try await fixture.add("DCIM/100/P1.JPG")
        let result = await run(fixture.importer, fixture.request())
        #expect(result.summary?.needsMetadata == ["P1.JPG"])
    }

    @Test func anImportedFrameIsNotCopiedAgain() async throws {
        let fixture = try await Fixture()
        let file = try await fixture.add("DCIM/100/P1.JPG")
        // The temp folder's disk stands in for both card and destination here,
        // so the card's volume has to stay unmarked for the copy to count.
        _ = await run(fixture.importer, fixture.request())
        #expect(try await fixture.library.importedCardFiles(in: fixture.rootID) == [file])

        let again = await run(fixture.importer, fixture.request())

        #expect(again.summary?.framesCopied == 0)
        #expect(again.summary?.framesSkipped == 1)
        let names = try FileManager.default.contentsOfDirectory(atPath: fixture.destination.path)
        #expect(names == ["P1.JPG"])
    }

    @Test func aDestinationInsideALibraryFolderJoinsIt() async throws {
        let fixture = try await Fixture()
        try await fixture.add("DCIM/100/P1.JPG")
        let shoots = fixture.destination.appendingPathComponent("Shoots")
        try FileManager.default.createDirectory(at: shoots, withIntermediateDirectories: true)
        let existing = try await fixture.library.registerRoot(
            volumeID: fixture.volume.id, path: fixture.destination.path, displayName: "Imported")
        let before = try await fixture.library.sources().count

        let result = await run(fixture.importer, fixture.request(destination: shoots))

        #expect(try await fixture.library.sources().count == before)
        let copy = try #require(result.ids.first)
        let location = try #require(try await fixture.library.fileLocation(copy))
        #expect(location.rootID == existing)
        #expect(location.relativePath == "Shoots/P1.JPG")
    }

    @Test func aDifferentCardInTheSlotIsRefused() async throws {
        let fixture = try await Fixture()
        try await fixture.add("DCIM/100/P1.JPG")
        var request = fixture.request()
        request.cardVolumeID = VolumeID(rawValue: "some-other-card")

        let result = await run(fixture.importer, request)

        #expect(result.refusal == .wrongCard)
        #expect(!FileManager.default.fileExists(atPath: fixture.destination.path))
    }

    @Test func anExportFolderIsRefusedAsADestination() {
        let exports = ["/Volumes/NAS/Photos/Shoot/export"]
        #expect(ImportDestinationProblem.check(
            URL(filePath: "/Volumes/NAS/Photos/Shoot/export/more"), cardMountPoints: [], immichMediaRoots: [],
            appDataFolders: [], exportFolders: exports) == .insideExportFolder)
        #expect(ImportDestinationProblem.check(
            URL(filePath: "/Volumes/NAS/Photos/Shoot"), cardMountPoints: [], immichMediaRoots: [],
            appDataFolders: [], exportFolders: exports) == nil)
    }

    @Test func aCardIsRefusedAsADestination() async throws {
        let problem = ImportDestinationProblem.check(
            URL(filePath: "/Volumes/LUMIX/Backup"), cardMountPoints: ["/Volumes/LUMIX"],
            immichMediaRoots: [], appDataFolders: [])
        #expect(problem == .onCard)
    }

    @Test func immichMediaIsRefusedButAnExternalLibraryIsNot() {
        let roots = ["/Volumes/NAS/immich"]
        #expect(ImportDestinationProblem.check(
            URL(filePath: "/Volumes/NAS/immich/upload/me"), cardMountPoints: [],
            immichMediaRoots: roots, appDataFolders: []) == .insideImmichMedia)
        #expect(ImportDestinationProblem.check(
            URL(filePath: "/Volumes/NAS/photos"), cardMountPoints: [],
            immichMediaRoots: roots, appDataFolders: []) == nil)
        // A shared prefix is not containment.
        #expect(ImportDestinationProblem.check(
            URL(filePath: "/Volumes/NAS/immich-old"), cardMountPoints: [],
            immichMediaRoots: roots, appDataFolders: []) == nil)
    }

    @Test func anUndatedFileGoesToItsOwnFolder() throws {
        let calendar = Calendar(identifier: .gregorian)
        #expect(ImportPreset(folders: .day).subfolder(for: nil, in: calendar) == "Undated")
        #expect(ImportPreset(folders: .none).subfolder(for: nil, in: calendar) == "")
        #expect(ImportPreset(names: .datePrefix).baseName(stem: "P1", date: nil, in: calendar) == "P1")
    }

    @Test func aCustomPatternBuildsTheFolders() throws {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: "UTC") ?? .gmt
        let date = try #require(calendar.date(from: DateComponents(year: 2026, month: 3, day: 7)))
        func folder(_ pattern: String, _ when: Date? = date) -> String {
            ImportPreset(folders: .custom, folderPattern: pattern).subfolder(for: when, in: calendar)
        }

        #expect(folder("{year}/{month}/{day}") == "2026/03/2026-03-07", "a day is always the whole date")
        #expect(folder("{day} Hochzeit") == "2026-03-07 Hochzeit")
        #expect(folder("Kunden/{year}-{month} Hochzeit/RAW") == "Kunden/2026-03 Hochzeit/RAW")
        #expect(folder("Hochzeit") == "Hochzeit", "text alone needs no date")
        #expect(folder("") == "", "nothing typed is straight into the folder")
        #expect(folder("{year}/x", nil) == "Undated")
        #expect(folder("Hochzeit", nil) == "Hochzeit")
        #expect(folder("{foo}") == "{foo}", "an unknown word is only text")
        // The fixed choices are the same machinery and must not have moved.
        #expect(ImportPreset(folders: .day).subfolder(for: date, in: calendar) == "2026-03-07")
        #expect(ImportPreset(folders: .yearAndDay).subfolder(for: date, in: calendar) == "2026/2026-03-07")
        #expect(ImportPreset(folders: .yearMonthDay).subfolder(for: date, in: calendar) == "2026/03/2026-03-07")
    }

    @Test func aPatternCannotLeaveTheChosenFolder() throws {
        let calendar = Calendar(identifier: .gregorian)
        func folder(_ pattern: String) -> String {
            ImportPreset(folders: .custom, folderPattern: pattern).subfolder(for: Date(), in: calendar)
        }

        #expect(folder("../../etc") == "etc")
        #expect(folder("..") == "")
        #expect(folder("a/../b") == "a/b")
        #expect(folder("/Volumes/LUMIX/DCIM") == "Volumes/LUMIX/DCIM", "a leading slash stays relative")
        #expect(folder("a/./b//c/") == "a/b/c")
        #expect(folder(" ... /.hidden/ trailing. ") == "hidden/trailing", "no hidden shoots, no names a share refuses")
        #expect(folder("a:b*c?") == "a-b-c-")

        let root = URL(filePath: "/dest", directoryHint: .isDirectory)
        for pattern in ["../x", "../../x", "a/../../x", "/x", "./../x", "..\\x", " ../x"] {
            let resolved = root.appending(path: folder(pattern)).standardizedFileURL.path(percentEncoded: false)
            #expect(resolved.hasPrefix("/dest/"), "\(pattern) went to \(resolved)")
        }
    }

    @Test func aCustomPatternShapesARealImport() async throws {
        let fixture = try await Fixture()
        try await fixture.add("DCIM/100/P1.JPG")
        let before = try fixture.snapshot()

        _ = await run(
            fixture.importer,
            fixture.request(preset: ImportPreset(folders: .custom, folderPattern: "{year}/Hochzeit {month}/{day}")))

        #expect(FileManager.default.fileExists(
            atPath: fixture.destination.appendingPathComponent("2023/Hochzeit 11/2023-11-14/P1.JPG").path))
        #expect(try fixture.snapshot() == before)
    }

    @Test func aStoppedRunStillSaysHowItEnded() async throws {
        let fixture = try await Fixture()
        for number in 1...20 { try await fixture.add("DCIM/100/P\(number).JPG") }

        let run = fixture.importer.run(fixture.request())
        var summary: CardImporter.Summary?
        for await event in run.events {
            switch event {
            case .ingested: run.stop()
            case .finished(let result): summary = result
            default: break
            }
        }

        let result = try #require(summary)
        #expect(result.wasCancelled)
        #expect(result.framesCopied < 20)
        // What it finished is whole, and all of it is real.
        let names = try FileManager.default.contentsOfDirectory(atPath: fixture.destination.path)
        #expect(names.count == result.framesCopied)
        #expect(names.allSatisfy { !$0.hasSuffix(ImportCopier.temporarySuffix) })
    }

    @Test func aCancelledImportLeavesNoPartialFile() async throws {
        let fixture = try await Fixture()
        try await fixture.add("DCIM/100/P1.JPG")
        let source = fixture.card.appendingPathComponent("DCIM/100/P1.JPG")
        let target = fixture.base.appendingPathComponent("P1.JPG")
        let task = Task { try ImportCopier.copy(from: source, to: target) }
        task.cancel()
        _ = await task.result
        let leftovers = try FileManager.default.contentsOfDirectory(atPath: fixture.base.path)
            .filter { $0.hasSuffix(ImportCopier.temporarySuffix) }
        #expect(leftovers.isEmpty)
    }
}
