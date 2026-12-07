import Foundation
import Testing
import MirumeCore
@testable import MirumeDB

// Local albums: CRUD, membership, and what removal + undo do to them.

@Test func albumCRUDAndBlankNames() async throws {
    try await withLibrary { library in
        let first = try await library.database.createAlbum(name: "  Trip 2026  ")
        #expect(first.name == "Trip 2026", "trimmed at the edges")
        #expect(first.memberCount == 0)

        // Duplicate names are allowed; the row, not the spelling, disambiguates.
        _ = try await library.database.createAlbum(name: "Trip 2026")
    }
}

@Test func aBlankNameIsNotAnAlbum() async throws {
    try await withLibrary { library in
        await #expect(throws: AlbumError.emptyName) {
            _ = try await library.database.createAlbum(name: "   ")
        }
        // Same verdict on the rename path.
        let album = try await library.database.createAlbum(name: "Trip")
        await #expect(throws: AlbumError.emptyName) {
            try await library.database.renameAlbum(album.id, to: " \n")
        }
        // The refused rename changed nothing.
        let albums = try await library.database.albums()
        #expect(albums == [LibraryAlbum(id: album.id, name: "Trip", createdAt: album.createdAt, memberCount: 0)])
    }
}

@Test func renamingKeepsTheAlbumAndItsMembership() async throws {
    try await withLibrary { library in
        let ids = try await resolveFiles(inLibrary: library, root: library.rootA, paths: ["IMG_1.JPG", "IMG_2.JPG"])
        let album = try await library.database.createAlbum(name: "Trip")
        try await library.database.addFiles(ids, toAlbum: album.id)

        try await library.database.renameAlbum(album.id, to: "Retrospective")

        let albums = try await library.database.albums()
        #expect(albums.map(\.name) == ["Retrospective"])
        #expect(albums.map(\.id) == [album.id], "identity survives the rename")
        #expect(albums.map(\.memberCount) == [2])
        #expect(try await library.database.fileIDs(inAlbum: album.id) == Set(ids))
    }
}

@Test func deletingAnAlbumLeavesItsFilesAlone() async throws {
    try await withLibrary { library in
        let ids = try await resolveFiles(inLibrary: library, root: library.rootA, paths: ["IMG_1.JPG"])
        let album = try await library.database.createAlbum(name: "Trip")
        try await library.database.addFiles(ids, toAlbum: album.id)

        try await library.database.deleteAlbum(album.id)

        #expect(try await library.database.albums().isEmpty)
        // Container only: the file is exactly as present as it was.
        let items = try await library.database.items(GridQuery())
        #expect(Set(items.map(\.id.fileID)) == Set(ids))
    }
}

@Test func membershipIsIdempotentAndCountsHonestMoves() async throws {
    try await withLibrary { library in
        let ids = try await resolveFiles(inLibrary: library, root: library.rootA, paths: ["IMG_1.JPG", "IMG_2.JPG", "IMG_3.JPG"])
        let album = try await library.database.createAlbum(name: "Trip")

        var added = try await library.database.addFiles([ids[0], ids[1]], toAlbum: album.id)
        #expect(added == 2)

        // Re-adding a member is not a change — and a foreign id is not either.
        added = try await library.database.addFiles([ids[0], ids[1]], toAlbum: album.id)
        #expect(added == 0)

        var removed = try await library.database.removeFiles([ids[1], ids[2]], fromAlbum: album.id)
        #expect(removed == 1, "IMG_3 was never a member")

        removed = try await library.database.removeFiles([ids[1]], fromAlbum: album.id)
        #expect(removed == 0)

        let albums = try await library.database.albums()
        #expect(albums.map(\.memberCount) == [1])
    }
}

@Test func anEmptyAlbumIsASelectionThatShowsNothing() async throws {
    try await withLibrary { library in
        _ = try await resolveFiles(inLibrary: library, root: library.rootA, paths: ["IMG_1.JPG"])
        let album = try await library.database.createAlbum(name: "Empty")

        // No album selected is no constraint at all: everything shows.
        let all = try await library.database.items(GridQuery(scope: GridScope(roots: [library.rootA])))
        #expect(all.count == 1)

        // An empty album is a real answer: it holds nothing, and so the scope
        // resolves to nothing, not everything.
        #expect(try await library.database.fileIDs(inAlbum: album.id).isEmpty)
        let query = GridQuery(scope: GridScope(albums: [album.id]))
        let items = try await library.database.items(query)
        #expect(items.isEmpty)
    }
}

@Test func albumAndImmichAlbumSelectionsIntersect() async throws {
    try await withLibrary { library in
        let names = (1...3).map { "IMG_\($0).JPG" }
        let ids = try await resolveFiles(inLibrary: library, root: library.rootA, paths: names)
        let album = try await library.database.createAlbum(name: "Local")
        try await library.database.addFiles([ids[0], ids[1]], toAlbum: album.id)

        let query = GridQuery(scope: GridScope(
            collectionMembers: Set([ids[1], ids[2]]),
            albums: [album.id]
        ))
        let items = try await library.database.items(query)
        #expect(items.map(\.id.fileID) == [ids[1]], "sections intersect")
    }
}

@Test func removalAndUndoRoundTripAlbumMembership() async throws {
    try await withLibrary { library in
        let ids = try await resolveFiles(inLibrary: library, root: library.rootA, paths: ["IMG_1.JPG", "IMG_2.JPG"])
        let album = try await library.database.createAlbum(name: "Trip")
        try await library.database.addFiles(ids, toAlbum: album.id)

        let removed = try await library.database.removeFiles([ids[0]])
        #expect(try await library.database.fileIDs(inAlbum: album.id) == Set([ids[1]]))

        try await library.database.restore(removed)
        // The captured membership comes back, pointing at the file that came
        // back with it.
        #expect(try await library.database.fileIDs(inAlbum: album.id) == Set(ids))
    }
}

/// Resolves file rows in the library, in the order the paths are given.
private func resolveFiles(
    inLibrary library: TestLibrary, root: RootID, paths: [String]
) async throws -> [FileID] {
    let observed = paths.enumerated().map { index, path in
        observedFile(root: root, volume: library.local, path: path, inode: UInt64(index + 1))
    }
    return try await library.matcher.resolve(observed).compactMap(\.fileID)
}