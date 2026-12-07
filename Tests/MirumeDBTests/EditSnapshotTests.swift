import Foundation
import Testing
import MirumeCore
@testable import MirumeDB

/// Snapshots: named recipes a version goes back to, routed like recipes and
/// carried by removal and its undo.
@Suite("Edit snapshots")
struct EditSnapshotTests {
    private func addFile(_ library: TestLibrary, _ path: String, inode: UInt64) async throws -> FileID {
        let file = observedFile(root: library.rootA, volume: library.local, path: path, inode: inode)
        return try #require(try await library.matcher.resolve([file])[0].fileID)
    }

    private func warmer(_ ev: Double) -> EditRecipe {
        var recipe = EditRecipe()
        recipe.exposure = .init()
        recipe.exposure?.exposure = ev
        return recipe
    }

    @Test("Saved, listed oldest first, renamed, updated and deleted")
    func lifecycle() async throws {
        try await withLibrary { library in
            let db = library.database
            let id = AssetID(try await addFile(library, "A.RAF", inode: 1))
            let first = try #require(try await db.addSnapshot(named: "  Warm  ", recipe: warmer(0.5), for: id))
            try await db.addSnapshot(named: "", recipe: nil, for: id)
            var listed = try await db.snapshots(for: id)
            #expect(listed.map(\.name) == ["Warm", "Snapshot"])
            #expect(listed[0].recipe == warmer(0.5).normalized)
            #expect(listed[1].recipe == nil)
            #expect(listed[0] == first)

            try await db.renameSnapshot(first.id, to: "Warmer")
            try await db.renameSnapshot(first.id, to: "   ")
            try await db.updateSnapshot(first.id, recipe: warmer(1))
            listed = try await db.snapshots(for: id)
            #expect(listed[0].name == "Warmer", "a blank rename is ignored")
            #expect(listed[0].recipe?.exposure?.exposure == 1)

            try await db.deleteSnapshot(first.id)
            #expect(try await db.snapshots(for: id).map(\.name) == ["Snapshot"])
        }
    }

    @Test("An identity recipe is stored as the unedited picture")
    func identityIsUnedited() async throws {
        try await withLibrary { library in
            let id = AssetID(try await addFile(library, "A.RAF", inode: 1))
            var reset = EditRecipe()
            reset.exposure = .init()
            let made = try #require(try await library.database.addSnapshot(named: "Reset", recipe: reset, for: id))
            #expect(made.recipe == nil)
            #expect(try await library.database.snapshots(for: id).first?.recipe == nil)
        }
    }

    @Test("A copy's snapshots are its own; a version not in the library gets none")
    func routing() async throws {
        try await withLibrary { library in
            let db = library.database
            let file = try await addFile(library, "A.RAF", inode: 1)
            let copy = try #require(try await db.createVirtualCopy(of: AssetID(file)))
            try await db.addSnapshot(named: "Original's", recipe: warmer(0.5), for: AssetID(file))
            try await db.addSnapshot(named: "Copy's", recipe: warmer(1), for: copy.assetID)
            #expect(try await db.snapshots(for: AssetID(file)).map(\.name) == ["Original's"])
            #expect(try await db.snapshots(for: copy.assetID).map(\.name) == ["Copy's"])

            let gone = AssetID(file, copy: VirtualCopyID())
            #expect(try await db.addSnapshot(named: "Nowhere", recipe: nil, for: gone) == nil)
        }
    }

    @Test("Removing a file takes its and its copies' snapshots; undo brings them all back")
    func fileRemovalRoundTrip() async throws {
        try await withLibrary { library in
            let db = library.database
            let file = try await addFile(library, "A.RAF", inode: 1)
            let copy = try #require(try await db.createVirtualCopy(of: AssetID(file)))
            try await db.addSnapshot(named: "Original's", recipe: warmer(0.5), for: AssetID(file))
            try await db.addSnapshot(named: "Copy's", recipe: warmer(1), for: copy.assetID)

            let removed = try await db.removeFiles([file])
            #expect(try await db.snapshots(for: AssetID(file)).isEmpty)
            try await db.restore(removed)
            #expect(try await db.snapshots(for: AssetID(file)).map(\.name) == ["Original's"])
            #expect(try await db.snapshots(for: copy.assetID).map(\.name) == ["Copy's"])
        }
    }

    @Test("Removing a copy takes its snapshots and leaves the original's; undo brings them back")
    func copyRemovalRoundTrip() async throws {
        try await withLibrary { library in
            let db = library.database
            let file = try await addFile(library, "A.RAF", inode: 1)
            let copy = try #require(try await db.createVirtualCopy(of: AssetID(file)))
            let copyID = try #require(copy.assetID.copyID)
            try await db.addSnapshot(named: "Original's", recipe: warmer(0.5), for: AssetID(file))
            try await db.addSnapshot(named: "Copy's", recipe: warmer(1), for: copy.assetID)

            // Snapshot rows first, then the copy: the order a combined
            // removal's records can come back in. The deferred references
            // make that legal inside the one transaction.
            var removed = try await db.removeVirtualCopies([copyID])
            removed.tables.reverse()
            #expect(try await db.snapshots(for: copy.assetID).isEmpty)
            #expect(try await db.snapshots(for: AssetID(file)).count == 1)
            try await db.restore(removed)
            #expect(try await db.snapshots(for: copy.assetID).map(\.name) == ["Copy's"])
        }
    }

    @Test("An import carries the card file's snapshots, a copy's to the new copy")
    func carryOver() async throws {
        try await withLibrary { library in
            let db = library.database
            let card = try await addFile(library, "A.RAF", inode: 1)
            let imported = try await addFile(library, "B.RAF", inode: 2)
            let copy = try #require(try await db.createVirtualCopy(of: AssetID(card)))
            try await db.addSnapshot(named: "Original's", recipe: warmer(0.5), for: AssetID(card))
            try await db.addSnapshot(named: "Copy's", recipe: warmer(1), for: copy.assetID)

            try await db.carryOver(from: card, to: imported)
            let carried = try await db.snapshots(for: AssetID(imported))
            #expect(carried.map(\.name) == ["Original's"])
            #expect(carried[0].recipe == warmer(0.5).normalized)
            let newCopy = try #require(try await db.virtualCopies(of: imported).first)
            #expect(try await db.snapshots(for: newCopy.assetID).map(\.name) == ["Copy's"])
            #expect(try await db.snapshots(for: AssetID(card)).count == 1, "the card file keeps its own")
        }
    }
}
