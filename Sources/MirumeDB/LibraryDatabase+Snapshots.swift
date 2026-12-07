import Foundation
import GRDB
import MirumeCore

/// A named recipe a version can go back to: Lightroom's snapshots. Kept in
/// the library beside the recipe it was taken from, our own table only
/// (invariant 1). A nil recipe is the unedited picture.
public struct EditSnapshot: Sendable, Hashable, Identifiable {
    public var id: UUID
    public var asset: AssetID
    public var name: String
    public var recipe: EditRecipe?
    public var createdAt: Date

    public init(id: UUID = UUID(), asset: AssetID, name: String, recipe: EditRecipe?, createdAt: Date) {
        self.id = id
        self.asset = asset
        self.name = name
        self.recipe = recipe
        self.createdAt = createdAt
    }
}

/// Snapshots route the way recipes do: an original's are its file's
/// (`copy_id` NULL), a copy's are its own. Removing a version takes them with
/// it, and undoing the removal brings them back (`fileOwnedTables`,
/// `removeVirtualCopies`).
extension LibraryDatabase {

    /// One version's snapshots, oldest first, now and after every change.
    public func observeSnapshots(for asset: AssetID) -> AsyncValueObservation<[EditSnapshot]> {
        ValueObservation
            .trackingConstantRegion { db in try Self.snapshots(for: asset, in: db) }
            .removeDuplicates()
            .values(in: pool)
    }

    public func snapshots(for asset: AssetID) async throws -> [EditSnapshot] {
        try await pool.read { db in try Self.snapshots(for: asset, in: db) }
    }

    /// Saves `recipe` as a new snapshot of `asset`. Nil when the version is
    /// no longer in the library. A blank name is refused by the schema, so it
    /// is given one here.
    @discardableResult
    public func addSnapshot(named name: String, recipe: EditRecipe?, for asset: AssetID) async throws -> EditSnapshot? {
        let now = clock()
        let stored = try Self.storedRecipe(recipe)
        let snapshot = EditSnapshot(asset: asset, name: Self.cleaned(name),
                                    recipe: stored == nil ? nil : recipe?.normalized, createdAt: now)
        return try await pool.write { db -> EditSnapshot? in
            guard let fileKey = try Self.ownerFileKey(asset, in: db) else { return nil }
            try db.execute(
                sql: "INSERT INTO edit_snapshot (id, file_key, copy_id, name, recipe, created_at) VALUES (?, ?, ?, ?, ?, ?)",
                arguments: [snapshot.id.uuidString, fileKey, asset.copyID, snapshot.name, stored,
                            now.timeIntervalSince1970]
            )
            return snapshot
        }
    }

    public func renameSnapshot(_ id: UUID, to name: String) async throws {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        try await pool.write { db in
            try db.execute(sql: "UPDATE edit_snapshot SET name = ? WHERE id = ?", arguments: [trimmed, id.uuidString])
        }
    }

    /// Replaces a snapshot's recipe with `recipe`, keeping its name.
    public func updateSnapshot(_ id: UUID, recipe: EditRecipe?) async throws {
        let stored = try Self.storedRecipe(recipe)
        try await pool.write { db in
            try db.execute(sql: "UPDATE edit_snapshot SET recipe = ? WHERE id = ?", arguments: [stored, id.uuidString])
        }
    }

    public func deleteSnapshot(_ id: UUID) async throws {
        try await pool.write { db in
            try db.execute(sql: "DELETE FROM edit_snapshot WHERE id = ?", arguments: [id.uuidString])
        }
    }

    // MARK: - Internals

    static func snapshots(for asset: AssetID, in db: Database) throws -> [EditSnapshot] {
        let rows: [Row]
        if let copy = asset.copyID {
            rows = try Row.fetchAll(
                db, sql: "SELECT * FROM edit_snapshot WHERE copy_id = ? ORDER BY created_at, rowid", arguments: [copy])
        } else {
            rows = try Row.fetchAll(
                db,
                sql: """
                    SELECT * FROM edit_snapshot
                    WHERE file_key = (SELECT key FROM file WHERE id = ?) AND copy_id IS NULL
                    ORDER BY created_at, rowid
                    """,
                arguments: [asset.fileID])
        }
        return rows.compactMap { row in
            guard let raw: String = row["id"], let id = UUID(uuidString: raw), let name: String = row["name"],
                  let created: Double = row["created_at"] else { return nil }
            // A recipe this build cannot read is shown as unedited, as
            // `recipe(for:)` does; the stored bytes stay as they are.
            let recipe = (row["recipe"] as Data?).flatMap { try? EditRecipe.decode($0) }
            return EditSnapshot(id: id, asset: asset, name: name, recipe: recipe,
                                createdAt: Date(timeIntervalSince1970: created))
        }
    }

    /// The file a version's snapshots hang off: its own, or its copy's.
    private static func ownerFileKey(_ asset: AssetID, in db: Database) throws -> Int64? {
        if let copy = asset.copyID {
            return try Int64.fetchOne(db, sql: "SELECT file_key FROM virtual_copy WHERE id = ?", arguments: [copy])
        }
        return try fileKey(asset.fileID, in: db)
    }

    /// As `setRecipes` stores one: an identity recipe is no recipe.
    private static func storedRecipe(_ recipe: EditRecipe?) throws -> Data? {
        guard let recipe, !recipe.isIdentity else { return nil }
        return try recipe.encoded()
    }

    private static func cleaned(_ name: String) -> String {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? "Snapshot" : trimmed
    }
}
