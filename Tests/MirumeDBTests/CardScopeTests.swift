import Foundation
import MirumeCore
import Testing
@testable import MirumeDB

/// A mounted card is browsed from its own sidebar row. All Media and the
/// camera rows — any scope that names no root or folder — leave its files
/// out, in the grid and in every badge but the card root's own.
@Suite struct CardScopeTests {
    private func cardLibrary(_ library: TestLibrary) async throws -> (root: RootID, home: FileID, onCard: FileID) {
        let traits = VolumeTraits(
            id: VolumeID(rawValue: "card-a"),
            mountPoint: URL(filePath: "/Volumes/LUMIX", directoryHint: .isDirectory),
            isLocal: true,
            supportsPersistentIDs: true)
        try await library.database.registerVolume(traits, name: "LUMIX")
        let root = try await library.database.registerRoot(volumeID: traits.id, path: "/Volumes/LUMIX")
        try await library.database.noteCardMounted(traits)
        let home = try #require(try await library.matcher.resolve([
            observedFile(root: library.rootA, volume: library.local, path: "A.JPG", inode: 1),
        ])[0].fileID)
        let onCard = try #require(try await library.matcher.resolve([
            observedFile(root: root, volume: traits.id, path: "DCIM/P1.RW2", inode: 2),
        ])[0].fileID)
        return (root, home, onCard)
    }

    @Test func allMediaLeavesTheCardOut() async throws {
        try await withLibrary { library in
            let card = try await cardLibrary(library)
            let everywhere = GridScope(excludesCardVolumes: true)
            let items = try await library.database.items(GridQuery(scope: everywhere))
            #expect(items.map(\.id) == [AssetID(card.home)])
            // Without the flag the scope is the whole library, card included.
            #expect(try await library.database.items(GridQuery(scope: .all)).count == 2)
        }
    }

    @Test func theCardsOwnRowShowsItsFiles() async throws {
        try await withLibrary { library in
            let card = try await cardLibrary(library)
            let items = try await library.database.items(GridQuery(scope: GridScope(roots: [card.root])))
            #expect(items.map(\.id) == [AssetID(card.onCard)])
        }
    }

    @Test func badgesAgreeWithTheGrid() async throws {
        try await withLibrary { library in
            let card = try await cardLibrary(library)
            let counts = try await library.database.counts(for: GridQuery(scope: GridScope(excludesCardVolumes: true)))
            #expect(counts.total == 1)
            #expect(counts.unscoped == 1)
            #expect(counts.unknownCamera == 1, "the camera rows leave the card out too")
            // The card root's own badge is the one place its files are counted.
            #expect(counts.byRoot[card.root] == 1)
            #expect(counts.byRoot[library.rootA] == 1)
        }
    }
}
