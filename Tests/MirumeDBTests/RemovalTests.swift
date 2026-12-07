import Foundation
import Testing
import MirumeCore
@testable import MirumeDB

/// Taking things out of the library.
///
/// The app is a viewer, so "remove" can only ever mean our own records. These
/// tests pin the two halves of that: everything of ours that hangs off a file
/// goes with it, and the source folder can be forgotten as a unit without
/// tripping the foreign key that keeps files pointing at a real root.
@Suite("Removal")
struct RemovalTests {

    @Test("Removing files takes their ratings and metadata with them")
    func removingFilesCascades() async throws {
        try await withLibrary { library in
            let file = observedFile(root: library.rootA, volume: library.local, path: "IMG_0001.arw", inode: 900)
            let id = try #require(try await library.matcher.resolve([file])[0].fileID)
            try await library.database.setRating(Rating(stars: 4), for: id)
            #expect(try await library.database.ratings(for: [id])[id]?.stars == 4)

            let removed = try await library.database.removeFiles([id])
            #expect(removed.fileIDs == [id])
            #expect(try await library.database.items(GridQuery()).isEmpty)
            // Cascaded, not orphaned: a later file reusing this id — they are
            // UUIDs, but the schema is what guarantees it — must not inherit a
            // stranger's four stars.
            #expect(try await library.database.ratings(for: [id]).isEmpty)
        }
    }

    /// Two windows can remove the same selection. The second one is a no-op,
    /// not a failure.
    @Test("Removing a file that is already gone reports nothing removed")
    func removingTwiceIsHarmless() async throws {
        try await withLibrary { library in
            let file = observedFile(root: library.rootA, volume: library.local, path: "IMG_0002.arw", inode: 901)
            let id = try #require(try await library.matcher.resolve([file])[0].fileID)

            #expect(try await library.database.removeFiles([id]).count == 1)
            #expect(try await library.database.removeFiles([id]).isEmpty)
        }
    }

    /// `file.root_key` references `root(key)` with no cascade, so the order is
    /// load-bearing: deleting the root first is a foreign key violation.
    @Test("Removing a source takes its files and leaves every other source alone")
    func removingRootTakesItsFiles() async throws {
        try await withLibrary { library in
            let a = observedFile(root: library.rootA, volume: library.local, path: "CamA/IMG_0001.arw", inode: 902)
            let b = observedFile(root: library.rootA, volume: library.local, path: "CamA/IMG_0002.arw", inode: 903)
            let other = observedFile(root: library.rootB, volume: library.local, path: "CamB/IMG_0003.arw", inode: 904)
            _ = try await library.matcher.resolve([a, b, other])
            #expect(try await library.database.items(GridQuery()).count == 3)

            let removed = try await library.database.removeRoot(library.rootA)
            #expect(removed.count == 2)

            let survivors = try await library.database.items(GridQuery())
            #expect(survivors.count == 1)
            #expect(survivors.first?.filename == "IMG_0003.arw")
            #expect(try await library.database.rootID(
                forPath: "/Users/example/Trip/CamA", volumeID: library.local
            ) == nil)
            // The other source on the same disk keeps working, which is why the
            // volume row is deliberately left behind.
            #expect(try await library.database.rootID(
                forPath: "/Users/example/Trip/CamB", volumeID: library.local
            ) == library.rootB)
        }
    }

    /// Dropping the folder back in has to give a working source again — the
    /// point of "remove" being reversible in the only sense a viewer can offer.
    @Test("A removed source can be added back")
    func removedRootCanBeReadded() async throws {
        try await withLibrary { library in
            let file = observedFile(root: library.rootA, volume: library.local, path: "IMG_0001.arw", inode: 905)
            _ = try await library.matcher.resolve([file])
            _ = try await library.database.removeRoot(library.rootA)

            let readded = try await library.database.registerRoot(
                volumeID: library.local, path: "/Users/example/Trip/CamA"
            )
            let again = observedFile(root: readded, volume: library.local, path: "IMG_0001.arw", inode: 905)
            _ = try await library.matcher.resolve([again])

            let items = try await library.database.items(GridQuery())
            #expect(items.count == 1)
            // Unrated, and this is the honest part of the copy: what a removal
            // discards is our own work, and re-adding does not bring it back.
            #expect(items.first?.rating.stars == nil)
        }
    }

    /// The whole point of undo here: what a removal destroys is the user's own
    /// work, so putting the rows back has to put the ratings back with them.
    @Test("Undoing a removal restores the files and their ratings")
    func restoringFilesBringsBackRatings() async throws {
        try await withLibrary { library in
            let a = observedFile(root: library.rootA, volume: library.local, path: "A.arw", inode: 910)
            let b = observedFile(root: library.rootA, volume: library.local, path: "B.arw", inode: 911)
            let resolved = try await library.matcher.resolve([a, b])
            let idA = try #require(resolved[0].fileID)
            let idB = try #require(resolved[1].fileID)
            try await library.database.setRating(Rating(stars: 5), for: idA)
            try await library.database.setRating(Rating(stars: nil, isRejected: true), for: idB)

            var metadata = FileMetadata()
            metadata.cameraModel = "A7 IV"
            try await library.database.storeMetadata(metadata, for: idA)

            let records = try await library.database.removeFiles([idA, idB])
            #expect(try await library.database.items(GridQuery()).isEmpty)

            try await library.database.restore(records)

            let items = try await library.database.items(GridQuery())
            #expect(items.count == 2)
            #expect(try await library.database.ratings(for: [idA])[idA]?.stars == 5)
            #expect(try await library.database.ratings(for: [idB])[idB]?.isRejected == true)
            #expect(try await library.database.metadata(for: [idA])[idA]?.cameraModel == "A7 IV")
            // And the metadata is still recognised as *current*, not stale:
            // a restored library must not re-run Pass B over the whole card.
            #expect(try await library.database.filesNeedingMetadata(among: [idA]).isEmpty)
        }
    }

    @Test("Undoing a source removal brings the source back")
    func restoringRootBringsBackTheSource() async throws {
        try await withLibrary { library in
            let file = observedFile(root: library.rootA, volume: library.local, path: "A.arw", inode: 912)
            let id = try #require(try await library.matcher.resolve([file])[0].fileID)
            try await library.database.setRating(Rating(stars: 3), for: id)

            let records = try await library.database.removeRoot(library.rootA)
            #expect(try await library.database.rootID(
                forPath: "/Users/example/Trip/CamA", volumeID: library.local
            ) == nil)

            try await library.database.restore(records)

            #expect(try await library.database.rootID(
                forPath: "/Users/example/Trip/CamA", volumeID: library.local
            ) == library.rootA)
            #expect(try await library.database.items(GridQuery()).count == 1)
            #expect(try await library.database.ratings(for: [id])[id]?.stars == 3)
        }
    }

    /// Undo has to survive the folder having been dropped back in meanwhile.
    /// The re-added file owns the location; the restored row must lose rather
    /// than duplicate it or fail the whole restore.
    @Test("Undo after the folder was re-added does not duplicate anything")
    func restoringOverARescanIsSafe() async throws {
        try await withLibrary { library in
            let file = observedFile(root: library.rootA, volume: library.local, path: "A.arw", inode: 913)
            _ = try await library.matcher.resolve([file])
            let records = try await library.database.removeRoot(library.rootA)

            let readded = try await library.database.registerRoot(
                volumeID: library.local, path: "/Users/example/Trip/CamA"
            )
            _ = try await library.matcher.resolve([
                observedFile(root: readded, volume: library.local, path: "A.arw", inode: 913)
            ])

            try await library.database.restore(records)
            #expect(try await library.database.items(GridQuery()).count == 1)
        }
    }

    @Test("Removing nothing does nothing")
    func removingEmptyIsANoOp() async throws {
        try await withLibrary { library in
            let file = observedFile(root: library.rootA, volume: library.local, path: "IMG_0001.arw", inode: 905)
            _ = try await library.matcher.resolve([file])
            #expect(try await library.database.removeFiles([]).isEmpty)
            #expect(try await library.database.items(GridQuery()).count == 1)
        }
    }
}

/// The tile cache has to lose the tiles too, or a file removed and re-added
/// comes back wearing a stale thumbnail.
@Suite("Thumbnail removal")
struct ThumbnailRemovalTests {

    @Test("Discarding a file's entries takes every interpretation of it")
    func discardsAllInterpretations() async throws {
        let directory = FileManager.default.temporaryDirectory
            .appending(path: "mirume-thumb-removal-\(UUID().uuidString)", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: directory) }
        let location = DatabaseLocation(directory: directory)
        try location.prepare()
        let store = try ThumbnailStore(location: location)

        let kept = FileID()
        let removed = FileID()
        let source = ThumbnailSource(size: 1000)
        let corrected = ColorInterpretationID(rawValue: "slog3-to-709")
        func put(_ file: FileID, _ interpretation: ColorInterpretationID, _ blob: String) async throws {
            try await store.store(
                .inline(Data(blob.utf8)),
                for: ThumbnailKey(fileID: file, tier: .grid256, colorInterpretationID: interpretation),
                source: source, pixelWidth: 4, pixelHeight: 4, format: "jpeg", schemaVersion: 1
            )
        }
        // The same clip cached twice: once flat, once log-corrected. A removal
        // that only knew about the current interpretation would leave the other.
        try await put(removed, .none, "a")
        try await put(removed, corrected, "b")
        try await put(kept, .none, "c")

        try await store.discardEntries(forFiles: [removed])

        let requests = [
            ThumbnailRequest(key: ThumbnailKey(fileID: removed, tier: .grid256), source: source),
            ThumbnailRequest(key: ThumbnailKey(fileID: removed, tier: .grid256, colorInterpretationID: corrected), source: source),
            ThumbnailRequest(key: ThumbnailKey(fileID: kept, tier: .grid256), source: source),
        ]
        let found = try await store.fetch(requests)
        #expect(found.count == 1)
        #expect(found.keys.first?.fileID == kept)
    }
}
