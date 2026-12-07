import Foundation
import GRDB
import Testing
import MirumeCore
@testable import MirumeDB

private func addFile(_ library: TestLibrary, _ path: String, inode: UInt64) async throws -> FileID {
    let file = observedFile(root: library.rootA, volume: library.local, path: path, inode: inode)
    return try #require(try await library.matcher.resolve([file])[0].fileID)
}

private func warmer(_ ev: Double = 0.5) -> EditRecipe {
    var recipe = EditRecipe()
    recipe.whiteBalance = .init(temperature: 6200, tint: 4)
    recipe.exposure = .init()
    recipe.exposure?.exposure = ev
    return recipe
}

@Test func anOriginalsRecipeRoundTrips() async throws {
    try await withLibrary { library in
        let id = AssetID(try await addFile(library, "A.RAF", inode: 1))
        #expect(try await library.database.recipe(for: id) == nil)

        try await library.database.setRecipe(warmer(), for: id)
        #expect(try await library.database.recipe(for: id) == warmer().normalized)
        #expect(try await library.database.observeEditedAssetsOnce() == [id: warmer().contentHash])
    }
}

@Test func anIdentityRecipeIsStoredAsUnedited() async throws {
    try await withLibrary { library in
        let id = AssetID(try await addFile(library, "A.RAF", inode: 1))
        try await library.database.setRecipe(warmer(), for: id)

        var reset = EditRecipe()
        reset.exposure = .init()
        try await library.database.setRecipe(reset, for: id)
        #expect(try await library.database.recipe(for: id) == nil)
        #expect(try await library.database.observeEditedAssetsOnce().isEmpty)
    }
}

@Test func aCopysRecipeIsItsOwn() async throws {
    try await withLibrary { library in
        let file = try await addFile(library, "A.RAF", inode: 1)
        let copy = try #require(try await library.database.createVirtualCopy(of: AssetID(file)))

        try await library.database.setRecipe(warmer(1), for: copy.assetID)
        #expect(try await library.database.recipe(for: AssetID(file)) == nil, "the original is untouched")
        #expect(try await library.database.recipe(for: copy.assetID)?.exposure?.exposure == 1)
    }
}

@Test func aNewCopyStartsFromTheEditsOfItsSource() async throws {
    try await withLibrary { library in
        let file = try await addFile(library, "A.RAF", inode: 1)
        try await library.database.setRecipe(warmer(0.3), for: AssetID(file))

        let fromOriginal = try #require(try await library.database.createVirtualCopy(of: AssetID(file)))
        #expect(try await library.database.recipe(for: fromOriginal.assetID) == warmer(0.3).normalized)

        try await library.database.setRecipe(warmer(2), for: fromOriginal.assetID)
        let fromCopy = try #require(try await library.database.createVirtualCopy(of: fromOriginal.assetID))
        #expect(try await library.database.recipe(for: fromCopy.assetID)?.exposure?.exposure == 2)

        let edited = try await library.database.observeEditedAssetsOnce()
        #expect(edited.count == 3)
        #expect(edited[fromCopy.assetID] == warmer(2).contentHash)
    }
}

@Test func setRecipesWritesAndClearsInOneGo() async throws {
    try await withLibrary { library in
        let a = AssetID(try await addFile(library, "A.RAF", inode: 1))
        let b = AssetID(try await addFile(library, "B.RAF", inode: 2))
        try await library.database.setRecipes([a: warmer(), b: warmer(1)])
        #expect(try await library.database.recipes(for: [a, b]).count == 2)

        try await library.database.setRecipes([a: nil, b: warmer(1)])
        #expect(try await library.database.recipes(for: [a, b]).keys.sorted { $0.description < $1.description } == [b])
    }
}

@Test func removingAFileTakesItsRecipeAndUndoBringsItBack() async throws {
    try await withLibrary { library in
        let file = try await addFile(library, "A.RAF", inode: 1)
        try await library.database.setRecipe(warmer(), for: AssetID(file))

        let removed = try await library.database.removeFiles([file])
        #expect(try await library.database.recipe(for: AssetID(file)) == nil)

        try await library.database.restore(removed)
        #expect(try await library.database.recipe(for: AssetID(file)) == warmer().normalized)
    }
}

@Test func stylesAreSavedListedAndDeleted() async throws {
    try await withLibrary { library in
        let style = EditStyle(name: "Warm", kind: .style, recipe: warmer())
        try await library.database.saveStyle(style)
        var renamed = style
        renamed.name = "Warmer"
        try await library.database.saveStyle(renamed)

        var listed = try await library.database.observeStylesOnce()
        #expect(listed.map(\.name) == ["Warmer"])
        #expect(listed.first?.recipe == warmer().normalized)

        try await library.database.deleteStyle(style.id)
        listed = try await library.database.observeStylesOnce()
        #expect(listed.isEmpty)
    }
}

@Test func v19UndoesTheLookReferencesAndKeepsASavedLookAsAStyle() async throws {
    let queue = try DatabaseQueue()
    let migrator = LibrarySchema.migrator()
    try migrator.migrate(queue, upTo: "v18.look-references")
    let recipe = try warmer().encoded()
    try await queue.write { db in
        try db.execute(
            sql: """
                INSERT INTO look_reference (digest, name, samples, thumbnail, created_at, used_at)
                VALUES ('feedface', 'Reference', x'00', x'00', 1.0, 1.0)
                """)
        try db.execute(
            sql: """
                INSERT INTO edit_style (id, name, kind, recipe, sort_index, created_at, reference)
                VALUES ('L1', 'Matched', 'look', ?, 2, 3.0, 'feedface'),
                       ('S1', 'Warm', 'style', ?, 0, 1.0, NULL),
                       ('P1', 'Curve', 'preset', ?, 1, 2.0, NULL)
                """,
            arguments: [recipe, recipe, recipe])
    }

    try migrator.migrate(queue)

    try await queue.read { db in
        #expect(try db.tableExists("look_reference") == false)
        #expect(try db.columns(in: "edit_style").map(\.name)
            == ["id", "name", "kind", "recipe", "sort_index", "created_at"])
        let rows = try Row.fetchAll(db, sql: "SELECT id, name, kind, recipe, sort_index, created_at FROM edit_style ORDER BY id")
        #expect(rows.map { $0["id"] as String } == ["L1", "P1", "S1"])
        #expect(rows.map { $0["kind"] as String } == ["style", "preset", "style"])
        #expect(rows[0]["name"] as String == "Matched")
        #expect(rows[0]["sort_index"] as Int == 2)
        #expect(rows[0]["created_at"] as Double == 3.0)
        #expect(rows.allSatisfy { $0["recipe"] as Data == recipe })
    }
    // The v8 constraint is back: a look is no kind of style any more.
    await #expect(throws: (any Error).self) {
        try await queue.write { db in
            try db.execute(sql: """
                INSERT INTO edit_style (id, name, kind, recipe, sort_index, created_at)
                VALUES ('L2', 'Look', 'look', x'00', 0, 1.0)
                """)
        }
    }
}

extension LibraryDatabase {
    fileprivate func observeEditedAssetsOnce() async throws -> [AssetID: String] {
        for try await value in observeEditedAssets() { return value }
        return [:]
    }

    fileprivate func observeStylesOnce() async throws -> [EditStyle] {
        for try await value in observeStyles() { return value }
        return []
    }
}

/// A recipe a match was written into, as a build with Match a look stored it:
/// re-stored without the match by v19, under the hash of what renders now.
@Test func v19RestoresAMatchedRecipeWithoutItsMatch() async throws {
    try await withLibrary { library in
        let id = AssetID(try await addFile(library, "A.RAF", inode: 1))
        try await library.database.setRecipe(warmer(), for: id)
        try await library.database.pool.write { db in
            let stored = try #require(try Data.fetchOne(db, sql: "SELECT recipe FROM file_edit"))
            var json = try #require(try JSONSerialization.jsonObject(with: stored) as? [String: Any])
            json["match"] = ["reference": "abc", "name": "Tanks", "strength": 100, "isEnabled": true, "basis": [:]]
            let matched = try JSONSerialization.data(withJSONObject: json, options: [.sortedKeys])
            try db.execute(sql: "UPDATE file_edit SET recipe = ?, recipe_hash = 'old'", arguments: [matched])
            try LibrarySchema.restoreRecipesWithoutMatch(db)
            let after = try #require(try Row.fetchOne(db, sql: "SELECT recipe, recipe_hash FROM file_edit"))
            let data: Data = after["recipe"]
            #expect(!(String(data: data, encoding: .utf8) ?? "").contains("\"match\""))
            #expect(try EditRecipe.decode(data) == warmer().normalized)
            #expect(after["recipe_hash"] as String == warmer().contentHash)
        }
    }
}
