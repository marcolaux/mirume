import Foundation
import GRDB
import MirumeCore

/// One render Mirume wrote under an Immich edits root.
///
/// The ledger is the whole safety story of publishing: a file under the
/// edits root is overwritten or removed only if its path is a row here.
public struct PublishedRenderRecord: Sendable, Hashable {
    public enum StackState: String, Sendable, Hashable {
        /// Written; the server has not indexed it, or not stacked it, yet.
        case pending
        case stacked
        /// The original is already in someone else's stack: left alone.
        case notStacked
    }

    /// Absolute local path of the render.
    public var path: String
    public var accountID: String
    public var fileID: FileID
    /// Nil for the original's own render.
    public var copyID: VirtualCopyID?
    /// The render's own asset on the server, once it is indexed.
    public var assetID: String?
    public var stackID: String?
    public var stackState: StackState
    public var recipeHash: String
    /// File extension: "heic" or "jpg".
    public var format: String
    public var writtenAt: Date
    public var lastError: String?

    public init(path: String, accountID: String, fileID: FileID, copyID: VirtualCopyID? = nil,
                assetID: String? = nil, stackID: String? = nil, stackState: StackState = .pending,
                recipeHash: String, format: String, writtenAt: Date, lastError: String? = nil) {
        self.path = path
        self.accountID = accountID
        self.fileID = fileID
        self.copyID = copyID
        self.assetID = assetID
        self.stackID = stackID
        self.stackState = stackState
        self.recipeHash = recipeHash
        self.format = format
        self.writtenAt = writtenAt
        self.lastError = lastError
    }

    public var assetIDOfVersion: AssetID { AssetID(fileID, copy: copyID) }
}

/// An edited version of a library file, with what publishing needs to place
/// its render and stack it.
public struct PublishCandidate: Sendable, Hashable {
    public var version: AssetID
    /// 0 for the original.
    public var copyNumber: Int
    public var recipeHash: String
    public var editedAt: Date
    /// The library source's folder and the file's path inside it.
    public var rootPath: String
    public var relativePath: String
    public var kind: String
    public var isMissing: Bool
    /// The original's Immich asset, when the mirror has linked it.
    public var immichAssetID: String?

    public init(version: AssetID, copyNumber: Int = 0, recipeHash: String, editedAt: Date, rootPath: String,
                relativePath: String, kind: String, isMissing: Bool = false, immichAssetID: String? = nil) {
        self.version = version
        self.copyNumber = copyNumber
        self.recipeHash = recipeHash
        self.editedAt = editedAt
        self.rootPath = rootPath
        self.relativePath = relativePath
        self.kind = kind
        self.isMissing = isMissing
        self.immichAssetID = immichAssetID
    }

    public var originalPath: String { rootPath + "/" + relativePath }
}

extension LibraryDatabase {
    // MARK: Ledger

    public func publishedRenders(accountID: String) async throws -> [PublishedRenderRecord] {
        try await pool.read { db in
            try Row.fetchAll(db, sql: "SELECT * FROM published_render WHERE account_id = ? ORDER BY path",
                             arguments: [accountID]).compactMap(Self.publishedRender)
        }
    }

    public func publishedRender(atPath path: String) async throws -> PublishedRenderRecord? {
        try await pool.read { db in
            try Row.fetchOne(db, sql: "SELECT * FROM published_render WHERE path = ?", arguments: [path])
                .flatMap(Self.publishedRender)
        }
    }

    /// Inserts a render, or updates the row of the same path or the same
    /// (account, version): a version has one render.
    public func upsertPublishedRender(_ record: PublishedRenderRecord) async throws {
        try await pool.write { db in
            // A version's render moved to another path (its original moved):
            // the ledger keeps one row per version.
            try db.execute(
                sql: "DELETE FROM published_render WHERE account_id = ? AND file_id = ? AND copy_id = ? AND path <> ?",
                arguments: [record.accountID, record.fileID, record.copyID?.description ?? "", record.path])
            try db.execute(
                sql: """
                    INSERT INTO published_render
                        (path, account_id, file_id, copy_id, asset_id, stack_id, stack_state, recipe_hash,
                         format, written_at, last_error)
                    VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                    ON CONFLICT(path) DO UPDATE SET
                        account_id = excluded.account_id, file_id = excluded.file_id, copy_id = excluded.copy_id,
                        asset_id = excluded.asset_id, stack_id = excluded.stack_id,
                        stack_state = excluded.stack_state, recipe_hash = excluded.recipe_hash,
                        format = excluded.format, written_at = excluded.written_at,
                        last_error = excluded.last_error
                    """,
                arguments: [record.path, record.accountID, record.fileID, record.copyID?.description ?? "",
                            record.assetID, record.stackID, record.stackState.rawValue, record.recipeHash,
                            record.format, record.writtenAt.timeIntervalSince1970, record.lastError])
        }
    }

    public func removePublishedRender(atPath path: String) async throws {
        try await pool.write { db in
            try db.execute(sql: "DELETE FROM published_render WHERE path = ?", arguments: [path])
        }
    }

    static func publishedRender(_ row: Row) -> PublishedRenderRecord? {
        guard let path: String = row["path"], let account: String = row["account_id"],
              let file: FileID = row["file_id"], let recipeHash: String = row["recipe_hash"],
              let format: String = row["format"], let written: Double = row["written_at"],
              let state = PublishedRenderRecord.StackState(rawValue: row["stack_state"] ?? "pending")
        else { return nil }
        let copyText: String = row["copy_id"] ?? ""
        return PublishedRenderRecord(
            path: path, accountID: account, fileID: file,
            copyID: UUID(uuidString: copyText).map(VirtualCopyID.init),
            assetID: row["asset_id"], stackID: row["stack_id"], stackState: state,
            recipeHash: recipeHash, format: format,
            writtenAt: Date(timeIntervalSince1970: written), lastError: row["last_error"])
    }

    // MARK: Candidates

    /// Every edited version of a file in the library, with its place and the
    /// original's linked, non-trashed Immich asset of this account.
    public func publishCandidates(accountID: String) async throws -> [PublishCandidate] {
        try await pool.read { db in
            let asset = """
                (SELECT a.asset_id FROM immich_asset a
                 WHERE a.file_key = f.key AND a.account_id = ? AND a.is_trashed = 0 LIMIT 1)
                """
            let rows = try Row.fetchAll(
                db,
                sql: """
                    SELECT f.id AS file_id, NULL AS copy_id, 0 AS copy_number, e.recipe_hash AS recipe_hash,
                           e.updated_at AS edited_at, r.path AS root_path, f.relative_path AS relative_path,
                           f.kind AS kind, f.missing_since AS missing_since, \(asset) AS asset_id
                    FROM file_edit e JOIN file f ON f.key = e.file_key JOIN root r ON r.key = f.root_key
                    UNION ALL
                    SELECT f.id, c.id, c.number, c.edit_recipe_hash, COALESCE(c.edit_updated_at, 0),
                           r.path, f.relative_path, f.kind, f.missing_since, \(asset)
                    FROM virtual_copy c JOIN file f ON f.key = c.file_key JOIN root r ON r.key = f.root_key
                    WHERE c.edit_recipe_hash IS NOT NULL
                    """,
                arguments: [accountID, accountID])
            return rows.compactMap { row -> PublishCandidate? in
                guard let file: FileID = row["file_id"], let hash: String = row["recipe_hash"],
                      let root: String = row["root_path"], let relative: String = row["relative_path"],
                      let kind: String = row["kind"] else { return nil }
                let copyText: String? = row["copy_id"]
                let copy = copyText.flatMap { UUID(uuidString: $0) }.map(VirtualCopyID.init)
                let missing: Double? = row["missing_since"]
                return PublishCandidate(
                    version: AssetID(file, copy: copy), copyNumber: row["copy_number"] ?? 0, recipeHash: hash,
                    editedAt: Date(timeIntervalSince1970: row["edited_at"] ?? 0), rootPath: root,
                    relativePath: relative, kind: kind, isMissing: missing != nil, immichAssetID: row["asset_id"])
            }
        }
    }

    /// The mirrored Immich asset at this local path (a published render
    /// the server has indexed), when there is one.
    public func immichAssetID(atLocalPath path: String, accountID: String) async throws -> String? {
        try await pool.read { db in
            try String.fetchOne(
                db,
                sql: """
                    SELECT asset_id FROM immich_asset
                    WHERE account_id = ? AND local_path = ? AND is_trashed = 0 LIMIT 1
                    """,
                arguments: [accountID, path])
        }
    }

    /// Which of these versions still exist in the library (the file row, and
    /// for a copy its copy row). Tells "edit reset to identity" apart from
    /// "photo removed from the library".
    public func versionsPresent(_ versions: [AssetID]) async throws -> Set<AssetID> {
        try await pool.read { db in
            var present = Set<AssetID>()
            for version in versions {
                let exists: Bool
                if let copy = version.copyID {
                    exists = try Bool.fetchOne(
                        db, sql: "SELECT EXISTS (SELECT 1 FROM virtual_copy WHERE id = ?)", arguments: [copy]) ?? false
                } else {
                    exists = try Bool.fetchOne(
                        db, sql: "SELECT EXISTS (SELECT 1 FROM file WHERE id = ?)", arguments: [version.fileID]) ?? false
                }
                if exists { present.insert(version) }
            }
            return present
        }
    }

    /// The recorded libraries of an account: server import paths, for the
    /// edits-root check.
    public func immichLibraryImportPaths(accountID: String) async throws -> [String] {
        try await pool.read { db in
            let blobs = try String.fetchAll(
                db, sql: "SELECT import_paths_json FROM immich_library WHERE account_id = ?", arguments: [accountID])
            return blobs.flatMap { text -> [String] in
                (try? JSONDecoder().decode([String].self, from: Data(text.utf8))) ?? []
            }
        }
    }
}
