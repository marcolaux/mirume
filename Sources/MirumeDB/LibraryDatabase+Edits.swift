import Foundation
import GRDB
import MirumeCore

/// Non-destructive edits: every write here is to `file_edit`, `virtual_copy`
/// or `edit_style`, our own tables. A recipe describes how to *display* a
/// version; the media file is never touched (invariant 1).
///
/// Routing follows ratings and notes: an original's recipe is the file's
/// (`file_edit`), a copy's is its own (`virtual_copy.edit_recipe`). An
/// identity recipe is stored as no recipe, so "edited" always means "looks
/// different".
extension LibraryDatabase {

    /// The recipe of one version; nil when it is unedited.
    public func recipe(for asset: AssetID) async throws -> EditRecipe? {
        try await pool.read { db in try Self.recipe(for: asset, in: db) }
    }

    /// Recipes of many versions at once, for paste and sync. Unedited
    /// versions are absent.
    public func recipes(for assets: [AssetID]) async throws -> [AssetID: EditRecipe] {
        try await pool.read { db in
            var result: [AssetID: EditRecipe] = [:]
            for asset in assets {
                if let recipe = try Self.recipe(for: asset, in: db) { result[asset] = recipe }
            }
            return result
        }
    }

    /// Stores, or clears, one version's recipe.
    public func setRecipe(_ recipe: EditRecipe?, for asset: AssetID) async throws {
        try await setRecipes([asset: recipe])
    }

    /// Stores many recipes in one transaction: paste, sync, and undoing either.
    /// Nil or an identity recipe clears.
    public func setRecipes(_ recipes: [AssetID: EditRecipe?]) async throws {
        let now = clock().timeIntervalSince1970
        let encoded = try recipes.mapValues { recipe -> (Data, String)? in
            guard let recipe, !recipe.isIdentity else { return nil }
            return (try recipe.encoded(), recipe.contentHash)
        }
        try await pool.write { db in
            for (asset, stored) in encoded {
                if let copy = asset.copyID {
                    try db.execute(
                        sql: """
                            UPDATE virtual_copy SET edit_recipe = ?, edit_recipe_hash = ?, edit_updated_at = ?
                            WHERE id = ?
                            """,
                        arguments: [stored?.0, stored?.1, stored == nil ? nil : now, copy]
                    )
                } else if let (data, hash) = stored {
                    // Only for a file still in the library; a recipe for a
                    // removed file would be an orphan the cascade never sees.
                    try db.execute(
                        sql: """
                            INSERT INTO file_edit (file_key, recipe, recipe_hash, updated_at)
                            SELECT key, ?, ?, ? FROM file WHERE id = ?
                            ON CONFLICT(file_key) DO UPDATE SET
                                recipe = excluded.recipe, recipe_hash = excluded.recipe_hash,
                                updated_at = excluded.updated_at
                            """,
                        arguments: [data, hash, now, asset.fileID]
                    )
                } else {
                    try db.execute(
                        sql: "DELETE FROM file_edit WHERE file_key = (SELECT key FROM file WHERE id = ?)",
                        arguments: [asset.fileID]
                    )
                }
            }
        }
    }

    /// One version's recipe, now and after every change from anywhere: the
    /// inspector follows an undo, a paste or a sync it did not make.
    public func observeRecipe(for asset: AssetID) -> AsyncValueObservation<EditRecipe?> {
        ValueObservation
            .trackingConstantRegion { db in try Self.recipe(for: asset, in: db) }
            .removeDuplicates()
            .values(in: pool)
    }

    /// Every edited version and its recipe hash: the grid's "edited" badge,
    /// and the key its tiles are cached under.
    public func observeEditedAssets() -> AsyncValueObservation<[AssetID: String]> {
        ValueObservation
            .trackingConstantRegion { db in
                var result: [AssetID: String] = [:]
                for row in try Row.fetchAll(
                    db, sql: "SELECT f.id AS file_id, e.recipe_hash FROM file_edit e JOIN file f ON f.key = e.file_key"
                ) {
                    guard let file: FileID = row["file_id"], let hash: String = row["recipe_hash"] else { continue }
                    result[AssetID(file)] = hash
                }
                for row in try Row.fetchAll(
                    db,
                    sql: """
                        SELECT c.id, f.id AS file_id, c.edit_recipe_hash
                        FROM virtual_copy c JOIN file f ON f.key = c.file_key
                        WHERE c.edit_recipe_hash IS NOT NULL
                        """
                ) {
                    guard let file: FileID = row["file_id"], let copy: VirtualCopyID = row["id"],
                          let hash: String = row["edit_recipe_hash"] else { continue }
                    result[AssetID(file, copy: copy)] = hash
                }
                return result
            }
            .removeDuplicates()
            .values(in: pool)
    }

    /// Who applies a LUT: every version whose recipe names `digest` in its
    /// stack, and how many saved styles do. The panel's remove asks before
    /// choosing between deleting the table and retiring it (2026-11-09).
    ///
    /// The recipe is stored as JSON, so a substring match on the digest (64
    /// hex characters; nothing else in a recipe looks like one) narrows the
    /// rows cheaply and only the hits are decoded and checked properly.
    public func lutUsage(digest: String) async throws -> LUTUsage {
        guard !digest.isEmpty else { return LUTUsage(assets: [], styles: 0) }
        let needle = "%\(digest)%"
        return try await pool.read { db in
            func uses(_ data: Data?) -> Bool {
                guard let data, let recipe = try? EditRecipe.decode(data) else { return false }
                return recipe.luts?.contains { $0.digest == digest } ?? false
            }
            var assets: [AssetID] = []
            for row in try Row.fetchAll(
                db,
                sql: """
                    SELECT f.id AS file_id, e.recipe FROM file_edit e JOIN file f ON f.key = e.file_key
                    WHERE CAST(e.recipe AS TEXT) LIKE ?
                    """,
                arguments: [needle]
            ) {
                guard let file: FileID = row["file_id"], uses(row["recipe"]) else { continue }
                assets.append(AssetID(file))
            }
            for row in try Row.fetchAll(
                db,
                sql: """
                    SELECT c.id, f.id AS file_id, c.edit_recipe FROM virtual_copy c JOIN file f ON f.key = c.file_key
                    WHERE CAST(c.edit_recipe AS TEXT) LIKE ?
                    """,
                arguments: [needle]
            ) {
                guard let file: FileID = row["file_id"], let copy: VirtualCopyID = row["id"],
                      uses(row["edit_recipe"]) else { continue }
                assets.append(AssetID(file, copy: copy))
            }
            let styles = try Row.fetchAll(
                db, sql: "SELECT recipe FROM edit_style WHERE CAST(recipe AS TEXT) LIKE ?", arguments: [needle]
            ).filter { uses($0["recipe"]) }.count
            return LUTUsage(assets: assets, styles: styles)
        }
    }

    /// Minimal file details needed by app-scoped services (such as develop
    /// `.xmp` sidecars) without consulting any window's loaded grid contents.
    public struct FileInfo: Sendable, Equatable {
        public var url: URL
        public var filename: String
        public var kind: MediaKind
        public var orientation: Int?
        public var isMissing: Bool

        public init(url: URL, filename: String, kind: MediaKind, orientation: Int?, isMissing: Bool) {
            self.url = url
            self.filename = filename
            self.kind = kind
            self.orientation = orientation
            self.isMissing = isMissing
        }
    }

    public func fileInfo(for id: FileID) async throws -> FileInfo? {
        try await pool.read { db in
            guard
                let row = try Row.fetchOne(
                    db,
                    sql: """
                        SELECT rt.path AS root_path, f.relative_path, f.filename, f.kind, f.missing_since,
                               m.orientation
                        FROM file f
                        JOIN root rt ON rt.key = f.root_key
                        LEFT JOIN file_metadata m
                            ON m.file_key = f.key
                            AND m.source_size = f.size
                            AND m.source_modification_date IS f.modification_date
                        WHERE f.id = ?
                        """,
                    arguments: [id]
                ),
                let rootPath: String = row["root_path"],
                let relativePath: String = row["relative_path"],
                let filename: String = row["filename"],
                let kind: MediaKind = row["kind"]
            else { return nil }
            let url = URL(filePath: rootPath, directoryHint: .isDirectory)
                .appending(path: relativePath, directoryHint: .notDirectory)
            let missingSince: Double? = row["missing_since"]
            let orientation: Int? = row["orientation"]
            return FileInfo(
                url: url,
                filename: filename,
                kind: kind,
                orientation: orientation,
                isMissing: missingSince != nil
            )
        }
    }

    static func recipe(for asset: AssetID, in db: Database) throws -> EditRecipe? {
        let data: Data?
        if let copy = asset.copyID {
            data = try Data.fetchOne(db, sql: "SELECT edit_recipe FROM virtual_copy WHERE id = ?", arguments: [copy])
        } else {
            data = try Data.fetchOne(
                db,
                sql: "SELECT recipe FROM file_edit WHERE file_key = (SELECT key FROM file WHERE id = ?)",
                arguments: [asset.fileID]
            )
        }
        // A recipe this build cannot read shows the picture unedited rather
        // than failing the viewer; the stored bytes stay as they are.
        return data.flatMap { try? EditRecipe.decode($0) }
    }
}

/// Where a LUT is applied: the versions whose stack names it, and the number
/// of saved styles that do.
public struct LUTUsage: Sendable, Equatable {
    public var assets: [AssetID]
    public var styles: Int

    public init(assets: [AssetID], styles: Int) {
        self.assets = assets
        self.styles = styles
    }
}

// MARK: - Styles and presets

/// A saved partial recipe. A *style* is applied on top of a version's recipe
/// (its groups replace those groups); a *preset* holds one tool's settings.
public struct EditStyle: Sendable, Hashable, Identifiable {
    public enum Kind: String, Sendable, Hashable, CaseIterable { case style, preset }

    public var id: UUID
    public var name: String
    public var kind: Kind
    public var recipe: EditRecipe
    public var sortIndex: Int

    public init(id: UUID = UUID(), name: String, kind: Kind, recipe: EditRecipe, sortIndex: Int = 0) {
        self.id = id
        self.name = name
        self.kind = kind
        self.recipe = recipe
        self.sortIndex = sortIndex
    }
}

extension LibraryDatabase {
    public func saveStyle(_ style: EditStyle) async throws {
        let data = try style.recipe.encoded()
        let now = clock().timeIntervalSince1970
        try await pool.write { db in
            try db.execute(
                sql: """
                    INSERT INTO edit_style (id, name, kind, recipe, sort_index, created_at)
                    VALUES (?, ?, ?, ?, ?, ?)
                    ON CONFLICT(id) DO UPDATE SET
                        name = excluded.name, kind = excluded.kind,
                        recipe = excluded.recipe, sort_index = excluded.sort_index
                    """,
                arguments: [style.id.uuidString, style.name, style.kind.rawValue, data, style.sortIndex, now]
            )
        }
    }

    public func deleteStyle(_ id: UUID) async throws {
        try await pool.write { db in
            try db.execute(sql: "DELETE FROM edit_style WHERE id = ?", arguments: [id.uuidString])
        }
    }

    public func observeStyles() -> AsyncValueObservation<[EditStyle]> {
        ValueObservation
            .trackingConstantRegion { db in
                try Row.fetchAll(
                    db, sql: "SELECT id, name, kind, recipe, sort_index FROM edit_style ORDER BY kind, sort_index, name"
                ).compactMap { row -> EditStyle? in
                    guard let idString: String = row["id"], let id = UUID(uuidString: idString),
                          let kindString: String = row["kind"], let kind = EditStyle.Kind(rawValue: kindString),
                          let data: Data = row["recipe"], let recipe = try? EditRecipe.decode(data)
                    else { return nil }
                    return EditStyle(id: id, name: row["name"], kind: kind, recipe: recipe, sortIndex: row["sort_index"])
                }
            }
            .values(in: pool)
    }
}
