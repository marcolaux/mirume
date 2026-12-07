import Foundation
import Testing
import MirumeCore
@testable import MirumeDB

/// Mirume's own bin: a row, never a file operation. A binned file leaves
/// every scope but the bin's, and comes back exactly as it was.
@Suite("Local bin")
struct LocalBinTests {

    @Test("A binned file leaves every scope but the bin's, and its badges")
    func binnedFileIsHidden() async throws {
        try await withLibrary { library in
            let a = observedFile(root: library.rootA, volume: library.local, path: "IMG_0001.jpg", inode: 7001)
            let b = observedFile(root: library.rootA, volume: library.local, path: "IMG_0002.jpg", inode: 7002)
            let ids = try await library.matcher.resolve([a, b]).compactMap(\.fileID)
            let binned = try #require(ids.first)

            try await library.database.moveToBin([binned])

            let everywhere = try await library.database.items(GridQuery())
            #expect(everywhere.map(\.fileID) == [ids[1]])
            let bin = try await library.database.items(GridQuery(scope: GridScope(localBin: true)))
            #expect(bin.map(\.fileID) == [binned])
            #expect(try await library.database.counts(for: GridQuery()).unscoped == 1)
            #expect(try await library.database.binCount(in: nil) == 1)
        }
    }

    @Test("Restoring puts the file back with its rating")
    func restoreBringsItBack() async throws {
        try await withLibrary { library in
            let file = observedFile(root: library.rootA, volume: library.local, path: "IMG_0003.jpg", inode: 7003)
            let id = try #require(try await library.matcher.resolve([file])[0].fileID)
            try await library.database.setRating(Rating(stars: 3), for: id)

            try await library.database.moveToBin([id])
            try await library.database.moveToBin([id])
            try await library.database.restoreFromBin([id])

            #expect(try await library.database.items(GridQuery()).map(\.fileID) == [id])
            #expect(try await library.database.binCount(in: nil) == 0)
            #expect(try await library.database.ratings(for: [id])[id]?.stars == 3)
        }
    }

    @Test("Undoing a removal puts a binned file back in the bin")
    func removalRoundTripsTheBin() async throws {
        try await withLibrary { library in
            let file = observedFile(root: library.rootA, volume: library.local, path: "IMG_0004.jpg", inode: 7004)
            let id = try #require(try await library.matcher.resolve([file])[0].fileID)
            try await library.database.moveToBin([id])

            let removed = try await library.database.removeFiles([id])
            #expect(try await library.database.binCount(in: nil) == 0)
            try await library.database.restore(removed)
            #expect(try await library.database.binCount(in: nil) == 1)
        }
    }

    @Test("Binned files list with their path, and a plain folder is local")
    func binnedFilesHaveTheirURL() async throws {
        try await withLibrary { library in
            let file = observedFile(root: library.rootA, volume: library.local, path: "Day 1/IMG_0005.jpg", inode: 7005)
            let id = try #require(try await library.matcher.resolve([file])[0].fileID)

            #expect(try await library.database.binPlacements([id])[id] == .local)
            try await library.database.moveToBin([id])

            let files = try await library.database.binnedFiles(in: nil)
            #expect(files.map(\.id) == [id])
            #expect(files.first?.url.path(percentEncoded: false).hasSuffix("/Day 1/IMG_0005.jpg") == true)
            #expect(try await library.database.binnedFiles(in: nil, only: []).isEmpty)
        }
    }

    @Test("A binned file carries the disk it was on")
    func binnedFilesCarryTheirVolume() async throws {
        try await withLibrary { library in
            let file = observedFile(root: library.rootC, volume: library.secondLocal, path: "IMG_0006.jpg", inode: 7006)
            let id = try #require(try await library.matcher.resolve([file])[0].fileID)
            try await library.database.moveToBin([id])

            #expect(try await library.database.binnedFiles(in: nil).map(\.volumeID) == [library.secondLocal])
        }
    }

    // A source the user added around Immich's media folder has rows of its own
    // for the server's files. They are no more this bin's than the rows under
    // the media root itself.
    @Test("A file under Immich's media folder is Immich's, whichever source it was scanned through")
    func mediaRootIsRecognizedByPath() async throws {
        try await withLibrary { library in
            try await library.database.upsertImmichAccount(
                ImmichAccountRecord(id: "acct", serverURL: "https://immich.example", userID: "u1", displayName: "Me")
            )
            try await library.database.replaceImmichPathMappings(accountID: "acct", [
                ImmichPathMappingRecord(
                    accountID: "acct", serverPrefix: "/data",
                    localPrefix: "/Users/example/Trip/CamA/immich/", kind: .mediaRoot
                ),
            ])
            let inside = observedFile(root: library.rootA, volume: library.local, path: "immich/upload/u1/IMG_1.jpg", inode: 7101)
            // The folder's name is a prefix of this one's, and nothing more.
            let beside = observedFile(root: library.rootA, volume: library.local, path: "immich-export/IMG_2.jpg", inode: 7102)
            let ids = try await library.matcher.resolve([inside, beside]).compactMap(\.fileID)

            let placements = try await library.database.binPlacements(Set(ids))
            #expect(placements[ids[0]] == .immichMediaRoot)
            #expect(placements[ids[1]] == .local)

            try await library.database.moveToBin(Set(ids))
            let binned = try await library.database.binnedFiles(in: nil)
            #expect(binned.first { $0.id == ids[0] }?.placement == .immichMediaRoot)
            #expect(binned.first { $0.id == ids[1] }?.placement == .local)
        }
    }

    // Project membership is built from this read. A binned file is hidden,
    // not gone from its project: left out here it would stay a member of a
    // source that was removed, and be missing from a project after Put Back.
    @Test("Membership reads see binned files; the grid's do not")
    func membershipIncludesBinnedFiles() async throws {
        try await withLibrary { library in
            let a = observedFile(root: library.rootA, volume: library.local, path: "IMG_0010.jpg", inode: 7010)
            let b = observedFile(root: library.rootA, volume: library.local, path: "IMG_0011.jpg", inode: 7011)
            let ids = try await library.matcher.resolve([a, b]).compactMap(\.fileID)
            try await library.database.moveToBin([ids[0]])
            let query = GridQuery(scope: GridScope(roots: [library.rootA]))

            #expect(try await library.database.itemIDs(query) == [ids[1]])
            #expect(Set(try await library.database.itemIDs(query, includingBinned: true)) == Set(ids))
        }
    }

    @Test("A binned virtual copy leaves normal scopes, appears in the Bin, and restores cleanly")
    func binnedVirtualCopyLivesInBin() async throws {
        try await withLibrary { library in
            let file = observedFile(root: library.rootA, volume: library.local, path: "IMG_0020.jpg", inode: 7020)
            let fileID = try #require(try await library.matcher.resolve([file])[0].fileID)
            let copy = try #require(try await library.database.createVirtualCopy(of: AssetID(fileID)))

            try await library.database.moveVirtualCopiesToBin([copy.id])

            let active = try await library.database.items(GridQuery())
            #expect(active.map(\.id) == [AssetID(fileID)])
            let bin = try await library.database.items(GridQuery(scope: GridScope(localBin: true)))
            #expect(bin.map(\.id) == [copy.assetID])
            #expect(try await library.database.binCount(in: nil) == 1)
            #expect(try await library.database.binnedVirtualCopies(in: nil) == [copy.id])

            // Removing from the bin and undoing puts the copy back into the bin.
            let removed = try await library.database.removeVirtualCopies([copy.id])
            #expect(try await library.database.binCount(in: nil) == 0)
            try await library.database.restore(removed)
            #expect(try await library.database.binCount(in: nil) == 1)

            // Putting it back returns it to normal scopes and empties the bin.
            try await library.database.restoreVirtualCopiesFromBin([copy.id])
            #expect(try await library.database.items(GridQuery()).map(\.id) == [AssetID(fileID), copy.assetID])
            #expect(try await library.database.binCount(in: nil) == 0)
        }
    }
}
