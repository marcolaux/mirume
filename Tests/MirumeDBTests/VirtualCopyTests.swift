import Foundation
import GRDB
import Testing
import MirumeCore
@testable import MirumeDB

private func addFile(_ library: TestLibrary, _ path: String, inode: UInt64, modified: Date = referenceModificationDate) async throws -> FileID {
    let file = observedFile(root: library.rootA, volume: library.local, path: path, modified: modified, inode: inode)
    return try #require(try await library.matcher.resolve([file])[0].fileID)
}

private func makeProjectURL() throws -> URL {
    let directory = FileManager.default.temporaryDirectory
        .appending(path: "mirume-copy-tests-\(UUID().uuidString)", directoryHint: .isDirectory)
    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    return directory.appending(path: "Trip.mirume", directoryHint: .notDirectory)
}

@Test func aCopySitsDirectlyAfterItsOriginal() async throws {
    try await withLibrary { library in
        let early = try await addFile(library, "A.JPG", inode: 1, modified: referenceModificationDate)
        let late = try await addFile(library, "B.JPG", inode: 2, modified: referenceModificationDate + 60)

        let first = try #require(try await library.database.createVirtualCopy(of: AssetID(early)))
        let second = try #require(try await library.database.createVirtualCopy(of: AssetID(early)))

        let items = try await library.database.items(GridQuery())
        #expect(items.map(\.id) == [AssetID(early), first.assetID, second.assetID, AssetID(late)])
        #expect(items.map(\.copyNumber) == [nil, 1, 2, nil])

        // Descending too: copies follow their original whichever way the dates run.
        let descending = try await library.database.items(GridQuery(sort: .captureDate(ascending: false)))
        #expect(descending.map(\.id) == [AssetID(late), AssetID(early), first.assetID, second.assetID])
    }
}

@Test func aCopyHasItsOwnRatingAndTheFilterReadsIt() async throws {
    try await withLibrary { library in
        let id = try await addFile(library, "A.JPG", inode: 1)
        let copy = try #require(try await library.database.createVirtualCopy(of: AssetID(id)))

        try await library.database.setRating(Rating(stars: 4), for: copy.assetID)

        let all = try await library.database.items(GridQuery())
        #expect(all.first { $0.id == AssetID(id) }?.rating.stars == nil, "the original is untouched")
        #expect(all.first { $0.id == copy.assetID }?.rating.stars == 4)
        // The file's own rating row — the one sidecars are written from — never
        // hears about a copy.
        #expect(try await library.database.ratings(for: [id]).isEmpty)

        let starred = try await library.database.items(GridQuery(filter: GridFilter(rating: .atLeast(3))))
        #expect(starred.map(\.id) == [copy.assetID], "a starred copy of an unrated original still matches")
        #expect(try await library.database.itemCount(GridQuery()) == 2)
    }
}

@Test func oneRatingOnASelectionReachesOriginalsAndCopies() async throws {
    try await withLibrary { library in
        let first = try await addFile(library, "A.JPG", inode: 1)
        let second = try await addFile(library, "B.JPG", inode: 2)
        let untouched = try await addFile(library, "C.JPG", inode: 3)
        let copy = try #require(try await library.database.createVirtualCopy(of: AssetID(first)))
        try await library.database.setRating(Rating(stars: 1), for: AssetID(second))

        try await library.database.setRating(Rating(stars: 4), for: [AssetID(first), AssetID(second), copy.assetID])

        var items = try await library.database.items(GridQuery())
        #expect(items.first { $0.id == AssetID(first) }?.rating == Rating(stars: 4))
        #expect(items.first { $0.id == AssetID(second) }?.rating == Rating(stars: 4), "an existing rating is replaced")
        #expect(items.first { $0.id == copy.assetID }?.rating == Rating(stars: 4))
        #expect(items.first { $0.id == AssetID(untouched) }?.rating == Rating())

        // The grid compares what it fetched with what it asked for, so unrating
        // has to read back as exactly `Rating()`.
        try await library.database.setRating(Rating(), for: [AssetID(first), copy.assetID])
        items = try await library.database.items(GridQuery())
        #expect(items.first { $0.id == AssetID(first) }?.rating == Rating())
        #expect(items.first { $0.id == copy.assetID }?.rating == Rating())

        // An empty selection is a no-op rather than an error.
        try await library.database.setRating(Rating(stars: 5), for: [AssetID]())
        #expect(try await library.database.items(GridQuery()).first { $0.id == AssetID(second) }?.rating == Rating(stars: 4))
    }
}

@Test func aCopyHasItsOwnNote() async throws {
    try await withLibrary { library in
        let id = try await addFile(library, "A.JPG", inode: 1)
        let copy = try #require(try await library.database.createVirtualCopy(of: AssetID(id)))

        try await library.database.setNote("warmer grade", for: copy.assetID)
        #expect(try await library.database.note(for: copy.assetID)?.body == "warmer grade")
        #expect(try await library.database.note(for: AssetID(id)) == nil)

        try await library.database.setNote("  ", for: copy.assetID)
        #expect(try await library.database.note(for: copy.assetID) == nil, "blank clears, as for a file")
    }
}

@Test func aCopyTakesTheUsersInterpretationButKeepsItsOwnAfterwards() async throws {
    try await withLibrary { library in
        let id = try await addFile(library, "C0001.MP4", inode: 1)

        // Nothing chosen by hand: the copy follows the file.
        let follower = try #require(try await library.database.createVirtualCopy(of: AssetID(id)))
        #expect(try await library.database.copyLogAssessment(for: follower.id) == .none)

        let vlog = LogAssessment.log(LogDetection(profile: .panasonicVLog, confidence: .high, origin: .userPerClip))
        try await library.database.setLogAssessment(vlog, for: AssetID(id))

        // Chosen by hand: copied at creation, then independent.
        let snapshot = try #require(try await library.database.createVirtualCopy(of: AssetID(id)))
        #expect(try await library.database.copyLogAssessment(for: snapshot.id) == .some(vlog))

        try await library.database.setLogAssessment(.notLog(origin: .userPerClip, confidence: .high), for: snapshot.assetID)
        #expect(try await library.database.logAssessment(for: id) == vlog, "the copy's answer leaves the file's alone")

        try await library.database.clearLogAssessment(for: snapshot.assetID)
        #expect(try await library.database.copyLogAssessment(for: snapshot.id) == .none)
    }
}

@Test func removingACopyIsUndoableAndLeavesTheFile() async throws {
    try await withLibrary { library in
        let id = try await addFile(library, "A.JPG", inode: 1)
        let copy = try #require(try await library.database.createVirtualCopy(of: AssetID(id)))
        try await library.database.setRating(Rating(stars: 5), for: copy.assetID)

        let removed = try await library.database.removeVirtualCopies([copy.id])
        #expect(removed.count == 1)
        #expect(try await library.database.items(GridQuery()).map(\.id) == [AssetID(id)])

        try await library.database.restore(removed)
        let restored = try await library.database.items(GridQuery())
        #expect(restored.map(\.id) == [AssetID(id), copy.assetID])
        #expect(restored.last?.rating.stars == 5)
    }
}

@Test func removingAFileTakesItsCopiesAndUndoBringsThemBack() async throws {
    try await withLibrary { library in
        let id = try await addFile(library, "A.JPG", inode: 1)
        let copy = try #require(try await library.database.createVirtualCopy(of: AssetID(id)))

        let removed = try await library.database.removeFiles([id])
        #expect(try await library.database.items(GridQuery()).isEmpty)

        try await library.database.restore(removed)
        #expect(try await library.database.items(GridQuery()).map(\.id) == [AssetID(id), copy.assetID])
    }
}

@Test func copyNumbersAreNotReusedWhileTheCopyExists() async throws {
    try await withLibrary { library in
        let id = try await addFile(library, "A.JPG", inode: 1)
        let one = try #require(try await library.database.createVirtualCopy(of: AssetID(id)))
        let two = try #require(try await library.database.createVirtualCopy(of: one.assetID))
        try await library.database.removeVirtualCopies([one.id])
        let three = try #require(try await library.database.createVirtualCopy(of: AssetID(id)))
        #expect(two.number == 2)
        #expect(three.number == 3)
    }
}

@Test func sidebarCountsIncludeCopies() async throws {
    try await withLibrary { library in
        let id = try await addFile(library, "A.JPG", inode: 1)
        _ = try await addFile(library, "B.JPG", inode: 2)
        _ = try await library.database.createVirtualCopy(of: AssetID(id))

        let counts = try await library.database.counts(for: GridQuery())
        #expect(counts.total == 3)
        #expect(counts.unscoped == 3)
        #expect(counts.byRoot[library.rootA] == 3)
    }
}

@Test func aProjectCollectionCanHoldACopyWithoutItsOriginal() async throws {
    try await withLibrary { library in
        let url = try makeProjectURL()
        defer { try? FileManager.default.removeItem(at: url.deletingLastPathComponent()) }
        let document = try ProjectDocument(contentsOf: url)

        let id = try await addFile(library, "A.JPG", inode: 1)
        let copy = try #require(try await library.database.createVirtualCopy(of: AssetID(id)))
        try await document.setMembership([id])
        let selects = try await document.createCollection(name: "Selects")
        try await document.addToCollection(selects, assets: [copy.assetID])

        let members = Set(try await document.collectionMembers(selects))
        #expect(members == [copy.assetID])
        let items = try await library.database.items(GridQuery(scope: GridScope(collectionAssets: members)))
        #expect(items.map(\.id) == [copy.assetID])
    }
}

@Test func anAssetIDForAnOriginalDecodesFromAStoredFileID() throws {
    let file = FileID()
    let stored = try JSONEncoder().encode(file)
    #expect(try JSONDecoder().decode(AssetID.self, from: stored) == AssetID(file))

    let copy = AssetID(file, copy: VirtualCopyID())
    #expect(try JSONDecoder().decode(AssetID.self, from: JSONEncoder().encode(copy)) == copy)
}
