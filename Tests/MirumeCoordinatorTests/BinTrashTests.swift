import Foundation
import Testing
import MirumeCore
import MirumeDB
@testable import MirumeCoordinator

/// Move to Trash, checked against the disk: the row says where a file was, and
/// only the disk says what is there now. Nothing here reaches the real Trash.
@Suite("Bin trash")
struct BinTrashTests {
    static let disk = VolumeID(rawValue: "disk-a")

    /// A source folder and a stand-in Trash, both under one temporary folder.
    struct Fixture {
        let base: URL
        let root: URL
        let trash: URL

        init() throws {
            base = FileManager.default.temporaryDirectory
                .appending(path: "mirume-bin-trash-\(UUID().uuidString)", directoryHint: .isDirectory)
            root = base.appending(path: "Photos", directoryHint: .isDirectory)
            trash = base.appending(path: "Trash", directoryHint: .isDirectory)
            try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
            try FileManager.default.createDirectory(at: trash, withIntermediateDirectories: true)
        }

        func remove() { try? FileManager.default.removeItem(at: base) }

        @discardableResult
        func make(_ relative: String) throws -> URL {
            let url = root.appending(path: relative, directoryHint: .notDirectory)
            try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
            try Data(relative.utf8).write(to: url)
            return url
        }

        func exists(_ relative: String) -> Bool {
            FileManager.default.fileExists(atPath: root.appending(path: relative).path(percentEncoded: false))
        }

        func binned(_ relative: String, volume: VolumeID = BinTrashTests.disk, placement: BinPlacement = .local) -> BinnedFile {
            BinnedFile(
                id: FileID(), url: root.appending(path: relative, directoryHint: .notDirectory),
                rootURL: root, volumeID: volume, placement: placement
            )
        }

        /// The disk mounted now is `mounted`; the Trash is a folder.
        func probes(mounted: VolumeID? = BinTrashTests.disk, hasTrash: Bool = true) -> BinTrash.Probes {
            let trash = self.trash
            return BinTrash.Probes(
                volumeID: { _ in mounted },
                trash: { url in
                    guard hasTrash else { throw CocoaError(.featureUnsupported) }
                    let target = trash.appending(path: UUID().uuidString + "-" + url.lastPathComponent)
                    try FileManager.default.moveItem(at: url, to: target)
                    return target
                }
            )
        }
    }

    @Test("A local file goes, with its own sidecar and the stem's once nothing shares it")
    func trashesFileAndSidecars() throws {
        let fixture = try Fixture()
        defer { fixture.remove() }
        try fixture.make("IMG_1.RW2")
        try fixture.make("IMG_1.RW2.xmp")
        try fixture.make("IMG_1.xmp")
        try fixture.make("IMG_2.RW2")
        try fixture.make("IMG_2.JPG")
        try fixture.make("IMG_2.xmp")
        let files = [fixture.binned("IMG_1.RW2"), fixture.binned("IMG_2.RW2")]

        let outcome = BinTrash.moveToTrash(files, protectedFolders: [], cardVolumes: [], probes: fixture.probes())

        #expect(outcome.forget == files.map(\.id))
        #expect(outcome.failed == 0 && outcome.refused == 0)
        #expect(!fixture.exists("IMG_1.RW2") && !fixture.exists("IMG_1.RW2.xmp") && !fixture.exists("IMG_1.xmp"))
        // The JPEG still uses IMG_2.xmp.
        #expect(!fixture.exists("IMG_2.RW2") && fixture.exists("IMG_2.JPG") && fixture.exists("IMG_2.xmp"))
        #expect(outcome.moves.count == 4)
    }

    @Test("Another disk at the same path is left alone, and its row is kept")
    func refusesAnotherDisk() throws {
        let fixture = try Fixture()
        defer { fixture.remove() }
        try fixture.make("IMG_1.JPG")
        // Binned on disk A; disk B is what answers now. One file is there, one is not.
        let files = [fixture.binned("IMG_1.JPG"), fixture.binned("IMG_gone.JPG")]

        let outcome = BinTrash.moveToTrash(
            files, protectedFolders: [], cardVolumes: [],
            probes: fixture.probes(mounted: VolumeID(rawValue: "disk-b"))
        )

        #expect(outcome.refused == 2)
        #expect(outcome.forget.isEmpty && outcome.moves.isEmpty)
        #expect(fixture.exists("IMG_1.JPG"))
    }

    @Test("A disk that cannot be identified is not trusted")
    func refusesUnknownDisk() throws {
        let fixture = try Fixture()
        defer { fixture.remove() }
        try fixture.make("IMG_1.JPG")

        let outcome = BinTrash.moveToTrash(
            [fixture.binned("IMG_1.JPG")], protectedFolders: [], cardVolumes: [],
            probes: fixture.probes(mounted: nil)
        )

        #expect(outcome.refused == 1 && fixture.exists("IMG_1.JPG"))
    }

    @Test("Nothing on a card goes, whatever its row says")
    func refusesCards() throws {
        let fixture = try Fixture()
        defer { fixture.remove() }
        try fixture.make("DCIM/100/IMG_1.JPG")
        try fixture.make("DCIM/100/IMG_2.JPG")
        try fixture.make("IMG_3.JPG")

        // By the row, by a mounted card's volume, and by a known card's mount point.
        let byRow = BinTrash.moveToTrash(
            [fixture.binned("DCIM/100/IMG_1.JPG", placement: .card)],
            protectedFolders: [], cardVolumes: [], probes: fixture.probes()
        )
        let byVolume = BinTrash.moveToTrash(
            [fixture.binned("DCIM/100/IMG_2.JPG")],
            protectedFolders: [], cardVolumes: [Self.disk], probes: fixture.probes()
        )
        let byMountPoint = BinTrash.moveToTrash(
            [fixture.binned("IMG_3.JPG")],
            protectedFolders: [fixture.root.path(percentEncoded: false) + "/"], cardVolumes: [],
            probes: fixture.probes()
        )

        #expect(byRow.refused == 1 && byVolume.refused == 1 && byMountPoint.refused == 1)
        #expect(fixture.exists("DCIM/100/IMG_1.JPG") && fixture.exists("DCIM/100/IMG_2.JPG") && fixture.exists("IMG_3.JPG"))
    }

    @Test("Immich's media folder is refused by row, by path, and by its marker once the account is gone")
    func refusesImmichMedia() throws {
        let fixture = try Fixture()
        defer { fixture.remove() }
        try fixture.make("immich/upload/u1/ab/IMG_1.JPG")
        try fixture.make("immich/upload/.immich")
        try fixture.make("immich-export/IMG_2.JPG")
        try fixture.make("server/library/me/2026/IMG_3.JPG")
        let mediaRoot = fixture.root.appending(path: "server").path(percentEncoded: false)

        let outcome = BinTrash.moveToTrash(
            [
                // No row and no mapping says so any more: only the marker does.
                fixture.binned("immich/upload/u1/ab/IMG_1.JPG"),
                fixture.binned("immich-export/IMG_2.JPG"),
                // A mapped media root, in another case than the disk's.
                fixture.binned("server/library/me/2026/IMG_3.JPG"),
                fixture.binned("IMG_4.JPG", placement: .immichMediaRoot),
            ],
            protectedFolders: [mediaRoot.uppercased()], cardVolumes: [], probes: fixture.probes()
        )

        #expect(outcome.refused == 3)
        #expect(outcome.forget.count == 1)
        #expect(fixture.exists("immich/upload/u1/ab/IMG_1.JPG"))
        #expect(!fixture.exists("immich-export/IMG_2.JPG"))
        #expect(fixture.exists("server/library/me/2026/IMG_3.JPG"))
    }

    @Test("A file already gone is forgotten; an offline folder or a disk with no Trash keeps its row")
    func goneOfflineAndNoTrash() throws {
        let fixture = try Fixture()
        defer { fixture.remove() }
        try fixture.make("IMG_1.JPG")
        let gone = fixture.binned("Day 1/IMG_gone.JPG")
        let offline = BinnedFile(
            id: FileID(), url: fixture.base.appending(path: "Unplugged/IMG_9.JPG"),
            rootURL: fixture.base.appending(path: "Unplugged", directoryHint: .isDirectory),
            volumeID: Self.disk, placement: .local
        )

        let first = BinTrash.moveToTrash([gone, offline], protectedFolders: [], cardVolumes: [], probes: fixture.probes())
        #expect(first.forget == [gone.id])
        #expect(first.failed == 1 && first.refused == 0)

        let noTrash = BinTrash.moveToTrash(
            [fixture.binned("IMG_1.JPG")], protectedFolders: [], cardVolumes: [],
            probes: fixture.probes(hasTrash: false)
        )
        #expect(noTrash.failed == 1 && noTrash.forget.isEmpty && fixture.exists("IMG_1.JPG"))
    }

    @Test("Putting back restores what it can and returns what is still in the Trash")
    func putBack() throws {
        let fixture = try Fixture()
        defer { fixture.remove() }
        try fixture.make("IMG_1.JPG")
        try fixture.make("IMG_2.JPG")
        let outcome = BinTrash.moveToTrash(
            [fixture.binned("IMG_1.JPG"), fixture.binned("IMG_2.JPG")],
            protectedFolders: [], cardVolumes: [], probes: fixture.probes()
        )
        // Something has taken IMG_2's place meanwhile.
        try fixture.make("IMG_2.JPG")

        let left = BinTrash.putBack(outcome.moves)

        #expect(left.map(\.original.lastPathComponent) == ["IMG_2.JPG"])
        #expect(fixture.exists("IMG_1.JPG"))
        // A second try does not report the restored file as failed.
        #expect(BinTrash.putBack(left).count == 1)
    }
}
