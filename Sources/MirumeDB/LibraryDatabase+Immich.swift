import Foundation
import GRDB
import MirumeCore

// The Immich read overlay's storage API. Nothing here talks to a server or
// writes outside `library.sqlite`; the mirror is derived, disposable data.

// MARK: - Accounts and path mappings

extension LibraryDatabase {
    public func upsertImmichAccount(_ account: ImmichAccountRecord) async throws {
        try await pool.write { db in try account.upsert(db) }
    }

    public func immichAccounts() async throws -> [ImmichAccountRecord] {
        try await pool.read { db in
            try ImmichAccountRecord.order(Column("display_name"), Column("id")).fetchAll(db)
        }
    }

    /// Deletes the account and, through the schema's cascades, its mappings,
    /// libraries, assets, albums, album membership and sources. Foreign keys
    /// are on for every connection (`LibraryDatabase.configuration`), which is
    /// what the cascades rest on.
    ///
    /// Two things stay, on purpose (docs/PROJECTS-AND-ACCOUNT-PLAN.md, D7):
    /// - `file_metadata` rows with `origin = 1`, taken from Immich instead of
    ///   Pass B. They describe files on this Mac and are still true without
    ///   the server, so the grid keeps its dates. **The scanner will not
    ///   refresh them**: `filesNeedingMetadata` treats any row whose
    ///   `source_*` columns match the file as current, whatever its origin —
    ///   so no NAS-wide Pass B follows a removal. Deleting those rows is the
    ///   whole implementation if a later feature wants Pass B's evidence.
    /// - The published-render ledger (`published_render`), which has no
    ///   foreign keys on purpose: it records files this app wrote.
    ///
    /// With the account's `immich_source` rows gone, the grid's media-root
    /// rule stops applying, and every scanned file under that root — Locked
    /// Folder files included — becomes visible as an ordinary file.
    ///
    /// Nothing on disk and nothing on the server is touched.
    public func deleteImmichAccount(id: String) async throws {
        try await pool.write { db in
            _ = try ImmichAccountRecord.deleteOne(db, key: id)
        }
    }

    /// Replaces an account's mappings wholesale: the settings table is edited
    /// as a unit, and a removed row must actually go.
    public func replaceImmichPathMappings(
        accountID: String,
        _ mappings: [ImmichPathMappingRecord]
    ) async throws {
        try await pool.write { db in
            try db.execute(sql: "DELETE FROM immich_path_mapping WHERE account_id = ?", arguments: [accountID])
            for var mapping in mappings {
                mapping.accountID = accountID
                try mapping.upsert(db)
            }
        }
    }

    public func immichPathMappings(accountID: String) async throws -> [ImmichPathMappingRecord] {
        try await pool.read { db in
            try ImmichPathMappingRecord
                .filter(Column("account_id") == accountID)
                .order(Column("server_prefix"))
                .fetchAll(db)
        }
    }
}

// MARK: - Assets

extension LibraryDatabase {
    /// Inserts or updates mirrored assets in one transaction.
    ///
    /// `file_key` is *not* taken from the record: it is owned by
    /// `linkImmichAssets()`. An existing link survives an update unless the
    /// asset's `local_path` changed, in which case it no longer describes the
    /// same file and is cleared for the next link pass to settle.
    public func upsertImmichAssets(_ assets: [ImmichAssetRecord]) async throws {
        guard !assets.isEmpty else { return }
        try await pool.write { db in
            let statement = try db.cachedStatement(sql: """
                INSERT INTO immich_asset (
                    asset_id, account_id, owner_id, library_id, original_path, local_path, checksum,
                    type, is_trashed, is_favorite, visibility, rating, description, width, height,
                    make, model, lens_model, date_time_original, time_zone,
                    iso, f_number, exposure_time_s, focal_length_mm, duration_ms,
                    file_created_at, file_modified_at, updated_at, file_key
                )
                VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)
                ON CONFLICT(asset_id) DO UPDATE SET
                    account_id = excluded.account_id,
                    owner_id = excluded.owner_id,
                    library_id = excluded.library_id,
                    original_path = excluded.original_path,
                    checksum = excluded.checksum,
                    type = excluded.type,
                    is_trashed = excluded.is_trashed,
                    is_favorite = excluded.is_favorite,
                    visibility = excluded.visibility,
                    rating = excluded.rating,
                    description = excluded.description,
                    width = excluded.width,
                    height = excluded.height,
                    make = excluded.make,
                    model = excluded.model,
                    lens_model = excluded.lens_model,
                    date_time_original = excluded.date_time_original,
                    time_zone = excluded.time_zone,
                    iso = excluded.iso,
                    f_number = excluded.f_number,
                    exposure_time_s = excluded.exposure_time_s,
                    focal_length_mm = excluded.focal_length_mm,
                    duration_ms = excluded.duration_ms,
                    file_created_at = excluded.file_created_at,
                    file_modified_at = excluded.file_modified_at,
                    updated_at = excluded.updated_at,
                    file_key = CASE WHEN immich_asset.local_path IS excluded.local_path
                                    THEN immich_asset.file_key ELSE NULL END,
                    local_path = excluded.local_path
                """)
            for asset in assets {
                try statement.execute(arguments: [
                    asset.assetID, asset.accountID, asset.ownerID, asset.libraryID,
                    asset.originalPath, asset.localPath, asset.checksum,
                    asset.type, asset.isTrashed, asset.isFavorite, asset.visibility, asset.rating, asset.description,
                    asset.width, asset.height,
                    asset.make, asset.model, asset.lensModel,
                    asset.dateTimeOriginal?.timeIntervalSince1970, asset.timeZone,
                    asset.iso, asset.fNumber, asset.exposureTimeSeconds, asset.focalLengthMM,
                    asset.durationMS,
                    asset.fileCreatedAt.timeIntervalSince1970,
                    asset.fileModifiedAt.timeIntervalSince1970,
                    asset.updatedAt.timeIntervalSince1970,
                ])
            }
        }
    }

    /// Links mirrored assets to local files whose absolute path equals the
    /// asset's `local_path`. One statement; returns the number of assets newly
    /// linked.
    ///
    /// Only unlinked assets are considered. A link is cleared by
    /// `upsertImmichAssets` when the asset's path changes, and by the foreign
    /// key when the file row is removed.
    @discardableResult
    public func linkImmichAssets() async throws -> Int {
        try await pool.write { db in
            try db.execute(sql: """
                UPDATE immich_asset SET file_key = f.key
                FROM file f JOIN root r ON r.key = f.root_key
                WHERE immich_asset.file_key IS NULL
                  AND immich_asset.local_path IS NOT NULL
                  AND r.path || '/' || f.relative_path = immich_asset.local_path
                """)
            return db.changesCount
        }
    }

    /// `linkImmichAssets()` for just these files: one indexed lookup each
    /// rather than a pass over every file row.
    ///
    /// For files someone is waiting on — an album's members read ahead of the
    /// folder walk — where a whole-table pass per batch would hold the writer
    /// for most of a second each time, and the walk's own writes with it.
    @discardableResult
    public func linkImmichAssets(fileIDs: [FileID]) async throws -> Int {
        guard !fileIDs.isEmpty else { return 0 }
        return try await pool.write { db in
            var linked = 0
            for chunk in stride(from: 0, to: fileIDs.count, by: 500).map({ fileIDs[$0..<min($0 + 500, fileIDs.count)] }) {
                let marks = Array(repeating: "?", count: chunk.count).joined(separator: ",")
                let rows = try Row.fetchAll(
                    db,
                    sql: """
                        SELECT f.key AS key, r.path || '/' || f.relative_path AS path
                        FROM file f JOIN root r ON r.key = f.root_key
                        WHERE f.id IN (\(marks))
                        """,
                    arguments: StatementArguments(Array(chunk))
                )
                for row in rows {
                    guard let key: Int64 = row["key"], let path: String = row["path"] else { continue }
                    try db.execute(
                        sql: "UPDATE immich_asset SET file_key = ? WHERE local_path = ? AND file_key IS NULL",
                        arguments: [key, path]
                    )
                    linked += db.changesCount
                }
            }
            return linked
        }
    }

    /// Mirrored metadata for these absolute local paths, as Core values, keyed
    /// by the path passed in.
    ///
    /// The capture date is the EXIF original with the server-recorded zone's
    /// UTC offset; failing that, the server's file-created timestamp, marked
    /// `.containerMetadata` so it stays provisional.
    public func immichMetadata(forLocalPaths paths: [String]) async throws -> [String: FileMetadata] {
        guard !paths.isEmpty else { return [:] }
        return try await pool.read { db in
            var result: [String: FileMetadata] = [:]
            for chunk in stride(from: 0, to: paths.count, by: 400).map({ Array(paths[$0..<min($0 + 400, paths.count)]) }) {
                // Oldest first so that, should two mirrored assets claim one
                // path, the most recently updated wins the dictionary slot.
                let records = try ImmichAssetRecord.fetchAll(
                    db,
                    sql: """
                        SELECT * FROM immich_asset
                        WHERE local_path IN (\(databaseQuestionMarks(count: chunk.count)))
                        ORDER BY updated_at ASC
                        """,
                    arguments: StatementArguments(chunk)
                )
                for record in records {
                    guard let path = record.localPath else { continue }
                    result[path] = record.fileMetadata
                }
            }
            return result
        }
    }

    /// Where Immich keeps the pre-rendered preview for a linked file.
    public func immichPreviewLocator(
        for fileID: FileID
    ) async throws -> (accountID: String, ownerID: String, assetID: String)? {
        try await pool.read { db in
            guard let row = try Row.fetchOne(
                db,
                sql: """
                    SELECT account_id, owner_id, asset_id FROM immich_asset
                    WHERE file_key = (SELECT key FROM file WHERE id = ?)
                    ORDER BY updated_at DESC LIMIT 1
                    """,
                arguments: [fileID]
            ) else { return nil }
            guard let account: String = row["account_id"], let owner: String = row["owner_id"],
                  let asset: String = row["asset_id"]
            else { return nil }
            return (account, owner, asset)
        }
    }

    /// The mirrored Immich asset of this account for each of these files,
    /// whichever row was updated most recently should several claim one.
    /// Files with no mirrored asset are absent from the result. Album
    /// membership commands turn a grid selection into server asset ids with
    /// this instead of one `immichPreviewLocator` round trip per file.
    public func immichAssetIDs(
        for fileIDs: [FileID],
        accountID: String
    ) async throws -> [FileID: String] {
        guard !fileIDs.isEmpty else { return [:] }
        return try await pool.read { db in
            var result: [FileID: String] = [:]
            for chunk in stride(from: 0, to: fileIDs.count, by: 400).map({ Array(fileIDs[$0..<min($0 + 400, fileIDs.count)]) }) {
                // Oldest first so that, should two mirrored assets claim one
                // file, the most recently updated wins the dictionary slot.
                let rows = try Row.fetchAll(
                    db,
                    sql: """
                        SELECT f.id AS file_id, a.asset_id FROM file f
                        JOIN immich_asset a ON a.file_key = f.key
                        WHERE a.account_id = ?
                          AND f.id IN (\(databaseQuestionMarks(count: chunk.count)))
                        ORDER BY a.updated_at ASC
                        """,
                    arguments: StatementArguments([accountID]) + StatementArguments(chunk)
                )
                for row in rows {
                    guard let fileID: FileID = row["file_id"], let asset: String = row["asset_id"] else { continue }
                    result[fileID] = asset
                }
            }
            return result
        }
    }

    /// `immichAssetIDs(for:accountID:)` restricted to the account's own files
    /// — the ids a *write* command must send.
    ///
    /// Trash answers 204 or 400 with no per-asset rows, unlike the album
    /// writes, so sending an id the account does not own is a refusal with
    /// nothing learned. The menu is offered only for files the account may
    /// delete, and a mixed selection acts on its own files with the rest
    /// counted as skipped: client-side truth, not a server round trip to be
    /// told. Same chunking, same most-recent-wins ordering as its sibling.
    public func immichOwnAssetIDs(
        for fileIDs: [FileID],
        accountID: String,
        userID: String
    ) async throws -> [FileID: String] {
        guard !fileIDs.isEmpty else { return [:] }
        return try await pool.read { db in
            var result: [FileID: String] = [:]
            for chunk in stride(from: 0, to: fileIDs.count, by: 400).map({ Array(fileIDs[$0..<min($0 + 400, fileIDs.count)]) }) {
                // Oldest first so that, should two mirrored assets claim one
                // file, the most recently updated wins the dictionary slot.
                let rows = try Row.fetchAll(
                    db,
                    sql: """
                        SELECT f.id AS file_id, a.asset_id FROM file f
                        JOIN immich_asset a ON a.file_key = f.key
                        WHERE a.account_id = ? AND a.owner_id = ?
                          AND f.id IN (\(databaseQuestionMarks(count: chunk.count)))
                        ORDER BY a.updated_at ASC
                        """,
                    arguments: StatementArguments([accountID, userID]) + StatementArguments(chunk)
                )
                for row in rows {
                    guard let fileID: FileID = row["file_id"], let asset: String = row["asset_id"] else { continue }
                    result[fileID] = asset
                }
            }
            return result
        }
    }
}

// MARK: - Immich-managed roots

extension LibraryDatabase {
    /// Records that a root is one of Immich's folders. Idempotent.
    public func markImmichSource(_ source: ImmichSourceRecord) async throws {
        try await pool.write { db in
            let rootKey = try Self.requireRootKey(source.rootID, in: db)
            try db.execute(
                sql: """
                    INSERT INTO immich_source (root_key, account_id, owner_id, kind) VALUES (?, ?, ?, ?)
                    ON CONFLICT(root_key) DO UPDATE SET
                        account_id = excluded.account_id, owner_id = excluded.owner_id, kind = excluded.kind
                    """,
                arguments: [rootKey, source.accountID, source.ownerID, source.kind.rawValue]
            )
        }
    }

    public func immichSources(accountID: String) async throws -> [ImmichSourceRecord] {
        try await pool.read { db in
            try ImmichSourceRecord.fetchAll(
                db,
                sql: """
                    SELECT r.id AS root_id, s.account_id, s.owner_id, s.kind
                    FROM immich_source s JOIN root r ON r.key = s.root_key
                    WHERE s.account_id = ?
                    """,
                arguments: [accountID]
            )
        }
    }

    /// Local paths of other users' assets the account can see — partners in
    /// its timeline and albums shared with it — grouped by owner. Visible
    /// ones only: never trashed, never locked. Trashed is deliberate, and
    /// stays trashed on the read side: a partner's file in the trash is not
    /// this account's to restore, so it is managed in Immich's web UI and
    /// vanishes from our scopes; the mirror keeps the row only so an album
    /// drop can drop it from membership.
    ///
    /// - Parameter unlinkedOnly: only assets no scanned file is linked to yet —
    ///   what a sync added since the last scan.
    public func immichForeignAssetPaths(
        accountID: String, userID: String, unlinkedOnly: Bool = false
    ) async throws -> [String: [String]] {
        try await pool.read { db in
            var result: [String: [String]] = [:]
            let rows = try Row.fetchCursor(
                db,
                sql: """
                    SELECT owner_id, local_path FROM immich_asset
                    WHERE account_id = ? AND owner_id != ? AND local_path IS NOT NULL
                      AND is_trashed = 0 AND COALESCE(visibility, 'timeline') IN ('timeline', 'archive')
                      AND (? = 0 OR file_key IS NULL)
                    """,
                arguments: [accountID, userID, unlinkedOnly]
            )
            while let row = try rows.next() {
                guard let owner: String = row["owner_id"], let path: String = row["local_path"] else { continue }
                result[owner, default: []].append(path)
            }
            return result
        }
    }

    /// Assets the account can see whose server path no mapping turns into a
    /// local one — mirrored, and never shown. Grouped by server folder, the
    /// biggest first, because the fix is per folder: map the library it is in.
    ///
    /// Visible, untrashed assets only. A full cursor over the unmapped rows,
    /// so call it off the main actor; it is one indexed read per call.
    public func immichUnmappedFolders(
        accountID: String, limit: Int = 20
    ) async throws -> (total: Int, folders: [(path: String, count: Int)]) {
        try await pool.read { db in
            var counts: [String: Int] = [:]
            var total = 0
            let paths = try String.fetchCursor(
                db,
                sql: """
                    SELECT original_path FROM immich_asset
                    WHERE account_id = ? AND local_path IS NULL AND is_trashed = 0
                      AND COALESCE(visibility, 'timeline') IN ('timeline', 'archive')
                    """,
                arguments: [accountID]
            )
            while let path = try paths.next() {
                total += 1
                counts[(path as NSString).deletingLastPathComponent, default: 0] += 1
            }
            let folders = counts
                .sorted { $0.value != $1.value ? $0.value > $1.value : $0.key < $1.key }
                .prefix(limit)
                .map { (path: $0.key, count: $0.value) }
            return (total, folders)
        }
    }

    /// What Settings says about the account's reach: how many other users'
    /// assets it sees, from how many owners, and how many albums are shared
    /// with it.
    public func immichReach(
        accountID: String, userID: String
    ) async throws -> (otherOwners: Int, otherAssets: Int, sharedAlbums: Int) {
        try await pool.read { db in
            let row = try Row.fetchOne(
                db,
                sql: """
                    SELECT COUNT(DISTINCT owner_id) AS owners, COUNT(*) AS assets FROM immich_asset
                    WHERE account_id = ? AND owner_id != ? AND is_trashed = 0
                      AND COALESCE(visibility, 'timeline') != 'locked'
                    """,
                arguments: [accountID, userID]
            )
            let albums = try Int.fetchOne(
                db,
                sql: "SELECT COUNT(*) FROM immich_album WHERE account_id = ? AND owner_user_id != ?",
                arguments: [accountID, userID]
            ) ?? 0
            return (row?["owners"] ?? 0, row?["assets"] ?? 0, albums)
        }
    }

    /// Server paths of the account's own assets: the internal ones, which
    /// locate the media root, and the external ones grouped by library.
    public func immichOwnPathSamples(
        accountID: String, userID: String, limit: Int = 200
    ) async throws -> (internal: [String], external: [String: [String]]) {
        try await pool.read { db in
            let internalPaths = try String.fetchAll(
                db,
                sql: """
                    SELECT original_path FROM immich_asset
                    WHERE account_id = ? AND owner_id = ? AND library_id IS NULL LIMIT ?
                    """,
                arguments: [accountID, userID, limit]
            )
            var external: [String: [String]] = [:]
            for row in try Row.fetchAll(
                db,
                sql: """
                    SELECT library_id, original_path FROM (
                        SELECT library_id, original_path,
                               ROW_NUMBER() OVER (PARTITION BY library_id) AS n
                        FROM immich_asset
                        WHERE account_id = ? AND owner_id = ? AND library_id IS NOT NULL
                    ) WHERE n <= ?
                    """,
                arguments: [accountID, userID, limit]
            ) {
                guard let library: String = row["library_id"], let path: String = row["original_path"] else { continue }
                external[library, default: []].append(path)
            }
            return (internalPaths, external)
        }
    }
}

// MARK: - Metadata with an origin

extension LibraryDatabase {
    /// `storeMetadata(_:)` with an explicit origin.
    ///
    /// An Immich row never replaces a *valid* scanned row: what the file's own
    /// header said outranks the mirror. A stale scanned row (its source no
    /// longer matches the file) is not valid and is replaced, as is any
    /// existing Immich row. A scanned write goes through the plain
    /// `storeMetadata` and replaces whatever is there.
    public func storeMetadata(
        _ batch: [(fileID: FileID, metadata: FileMetadata)],
        origin: MetadataOrigin
    ) async throws {
        guard !batch.isEmpty else { return }
        let timestamp = clock()
        try await pool.write { db in
            for (fileID, metadata) in batch {
                // By `id`, spelled out: `key: fileID` would bind the UUID against
                // the integer primary key, find nothing, and skip the row silently.
                guard let file = try FileRecord.fetchOne(db, key: ["id": fileID]), let fileKey = file.key
                else { continue }
                if origin == .immich {
                    let validScanned = try Bool.fetchOne(
                        db,
                        sql: """
                            SELECT EXISTS (
                                SELECT 1 FROM file_metadata m
                                WHERE m.file_key = ? AND m.origin = ?
                                  AND m.source_size = ?
                                  AND m.source_modification_date IS ?
                            )
                            """,
                        arguments: [
                            fileKey, MetadataOrigin.scanned.rawValue,
                            file.size, file.modificationDate?.timeIntervalSince1970,
                        ]
                    ) ?? false
                    if validScanned { continue }
                }
                try FileMetadataRecord(
                    fileKey: fileKey,
                    metadata: metadata,
                    source: file,
                    extractedAt: timestamp,
                    origin: origin
                ).upsert(db)
            }
        }
    }
}

// MARK: - Albums

extension LibraryDatabase {
    /// Upserts the account's albums and removes any it no longer lists,
    /// membership included (by cascade).
    public func upsertImmichAlbums(_ albums: [ImmichAlbumRecord], accountID: String) async throws {
        try await pool.write { db in
            for var album in albums {
                album.accountID = accountID
                try album.upsert(db)
            }
            let keep = Set(albums.map(\.id))
            let existing = try String.fetchAll(
                db,
                sql: "SELECT id FROM immich_album WHERE account_id = ?",
                arguments: [accountID]
            )
            for id in existing where !keep.contains(id) {
                try db.execute(sql: "DELETE FROM immich_album WHERE id = ?", arguments: [id])
            }
        }
    }

    public func replaceImmichAlbumMembership(albumID: String, assetIDs: [String]) async throws {
        try await pool.write { db in
            try db.execute(sql: "DELETE FROM immich_album_asset WHERE album_id = ?", arguments: [albumID])
            let statement = try db.cachedStatement(sql: """
                INSERT OR IGNORE INTO immich_album_asset (album_id, asset_id) VALUES (?, ?)
                """)
            for assetID in assetIDs {
                try statement.execute(arguments: [albumID, assetID])
            }
        }
    }

    public func immichAlbums(accountID: String) async throws -> [ImmichAlbumRecord] {
        try await pool.read { db in
            try ImmichAlbumRecord
                .filter(Column("account_id") == accountID)
                .order(Column("name"), Column("id"))
                .fetchAll(db)
        }
    }

    /// Member counts as the mirror last stored them, per album id.
    ///
    /// The changed-album check trusts the server's timestamps, and a
    /// membership read that never happened — a sync that died mid-loop, a
    /// search that came back empty — leaves nothing in those timestamps to
    /// notice: the album row was already written, so every later sync skips
    /// it and the membership stays empty forever. The stored count is what
    /// breaks that tie, which is why `ImmichMirror.refreshAlbums` re-reads an
    /// album whose count disagrees with the server's however unchanged it
    /// looks.
    public func immichAlbumMemberCounts(accountID: String) async throws -> [String: Int] {
        try await pool.read { db in
            var counts: [String: Int] = [:]
            let rows = try Row.fetchAll(
                db,
                sql: """
                    SELECT a.id, COUNT(aa.asset_id) AS members
                    FROM immich_album a
                    LEFT JOIN immich_album_asset aa ON aa.album_id = a.id
                    WHERE a.account_id = ?
                    GROUP BY a.id
                    """,
                arguments: [accountID]
            )
            for row in rows {
                counts[row["id"]] = row["members"]
            }
            return counts
        }
    }

    // Called from the sidebar on every click; both must stay index-driven.
    // Internal so a test can ask SQLite for the plan of exactly these strings.
    static let fileIDsInAlbumSQL = """
        SELECT f.id FROM immich_album_asset aa
        JOIN immich_asset a ON a.asset_id = aa.asset_id
        JOIN file f ON f.key = a.file_key
        WHERE aa.album_id = ? AND a.is_trashed = 0
        """

    static let linkedCountSQL = """
        SELECT COUNT(*) AS total, COUNT(a.file_key) AS linked
        FROM immich_album_asset aa
        LEFT JOIN immich_asset a ON a.asset_id = aa.asset_id
        WHERE aa.album_id = ? AND (a.asset_id IS NULL OR a.is_trashed = 0)
        """

    /// Where on this Mac the album's members are that no scanned file is
    /// linked to yet — what an album shows as empty while the walk of their
    /// folder has not reached them. Newest capture first, so the files read
    /// first are the ones at the top of a date-sorted grid.
    public func unlinkedLocalPaths(inImmichAlbum albumID: String) async throws -> [String] {
        try await pool.read { db in
            try String.fetchAll(
                db,
                sql: """
                    SELECT a.local_path FROM immich_album_asset aa
                    JOIN immich_asset a ON a.asset_id = aa.asset_id
                    WHERE aa.album_id = ? AND a.file_key IS NULL AND a.local_path IS NOT NULL
                      AND a.is_trashed = 0
                    ORDER BY COALESCE(a.date_time_original, a.file_created_at) DESC
                    """,
                arguments: [albumID]
            )
        }
    }

    /// Local files in an album. Assets not yet linked to a file, and trashed
    /// ones (which Immich itself hides from albums), are left out.
    public func fileIDs(inImmichAlbum albumID: String) async throws -> Set<FileID> {
        try await pool.read { db in
            let ids = try FileID.fetchAll(db, sql: Self.fileIDsInAlbumSQL, arguments: [albumID])
            return Set(ids)
        }
    }
    /// How many of an album's assets resolve to a local file, out of how many
    /// the mirror knows about — the "412 of 430 on this Mac" figure. Members
    /// whose asset has not been mirrored yet count towards `total`; trashed
    /// ones do not.
    public func immichLinkedCount(inAlbum albumID: String) async throws -> (linked: Int, total: Int) {
        try await pool.read { db in
            let row = try Row.fetchOne(db, sql: Self.linkedCountSQL, arguments: [albumID])
            return (row?["linked"] ?? 0, row?["total"] ?? 0)
        }
    }
}

// MARK: - Bin

extension LibraryDatabase {
    /// The account's own trashed assets, joined to the files they are on this
    /// Mac: what the sidebar's Bin row selects and the grid shows in that
    /// scope. Everything resolves locally from the mirror, never from the
    /// server, in one indexed read.
    ///
    /// Own only, by owner as well as account: Immich's trash is per-owner,
    /// and `POST /api/trash/restore/assets` as this account can restore only
    /// what the account may restore. A partner's trashed asset stays in
    /// Immich's web UI and deliberately vanishes from our scopes — the grid's
    /// visibility gate keeps it hidden, exactly as before the bin existed.
    /// (The mirror records partner trash only so an album drop can drop it
    /// from albums.)
    static let fileIDsInImmichBinSQL = """
        SELECT f.id FROM immich_asset a
        JOIN file f ON f.key = a.file_key
        WHERE a.account_id = ? AND a.owner_id = ? AND a.is_trashed = 1
        """

    /// Local files in the account's bin — the set the app passes as
    /// `GridScope.collectionMembers` alongside `GridScope.immichBin`.
    public func fileIDs(inImmichBin accountID: String, userID: String) async throws -> Set<FileID> {
        try await pool.read { db in
            let ids = try FileID.fetchAll(
                db, sql: Self.fileIDsInImmichBinSQL,
                arguments: StatementArguments([accountID, userID])
            )
            return Set(ids)
        }
    }

    /// How many of the account's trashed assets resolve to a local file, out
    /// of how many are trashed — the same linked/total shape the album rows
    /// count by. Own assets only; see `fileIDs(inImmichBin:)`. Served by the
    /// `immich_asset_on_account_trash` partial index.
    static let immichBinCountSQL = """
        SELECT COUNT(*) AS total, COUNT(a.file_key) AS linked FROM immich_asset a
        WHERE a.account_id = ? AND a.owner_id = ? AND a.is_trashed = 1
        """

    public func immichBinCount(accountID: String, userID: String) async throws -> (linked: Int, total: Int) {
        try await pool.read { db in
            let row = try Row.fetchOne(db, sql: Self.immichBinCountSQL, arguments: [accountID, userID])
            return (row?["linked"] ?? 0, row?["total"] ?? 0)
        }
    }
}

// MARK: - Command convergence

extension LibraryDatabase {
    /// Flips `is_trashed` on the mirror rows a trash or restore command just
    /// *knows* the state of, and returns how many actually flipped.
    ///
    /// Local, deliberately. The command's own success is the fact, and
    /// whether a network delta would even re-fetch it is the open probe
    /// question: if trashing does not bump the asset's `updatedAt`, a delta
    /// pass right after the command re-reads nothing and the mirror would go
    /// stale around a write we already knew the answer to. This write is
    /// fact-independent, one statement-shaped update, zero round trips; the
    /// server remains the truth, and the next delta that does touch a row
    /// overwrites it wholesale via `upsertImmichAssets`.
    ///
    /// `updated_at` is deliberately left alone too: it is the server's fact
    /// as mirrored, and the cursor lives on `immich_account`
    /// (`lastAssetUpdatedAt`), not on the rows — there is no local
    /// bookkeeping for a row's update stamp, only the server's, and inventing
    /// one could not be corrected until the server touched the row again.
    ///
    /// The flip counts only rows whose state actually moves
    /// (`is_trashed != ?`), so a command that repeats itself reports zero the
    /// second time. Ids the mirror does not know are silently skipped — the
    /// server's answer is authoritative and the next delta will teach the
    /// rest; the return count is for the banner, not for correctness.
    public func setImmichAssetsTrashed(
        _ assetIDs: [String], accountID: String, trashed: Bool
    ) async throws -> Int {
        guard !assetIDs.isEmpty else { return 0 }
        return try await pool.write { db in
            var flipped = 0
            for chunk in stride(from: 0, to: assetIDs.count, by: 400).map({ assetIDs[$0..<min($0 + 400, assetIDs.count)] }) {
                let statement = try db.cachedStatement(sql: """
                    UPDATE immich_asset SET is_trashed = ?
                    WHERE account_id = ? AND is_trashed != ?
                      AND asset_id IN (\(databaseQuestionMarks(count: chunk.count)))
                    """)
                try statement.execute(
                    arguments: StatementArguments(
                        [trashed.databaseValue, accountID.databaseValue, trashed.databaseValue] + chunk.map(\.databaseValue)
                    )
                )
                flipped += db.changesCount
            }
            return flipped
        }
    }
}

// MARK: - Mapping to Core

extension ImmichAssetRecord {
    var fileMetadata: FileMetadata {
        var result = FileMetadata()
        if let dateTimeOriginal {
            result.captureDate = CaptureDate(
                date: dateTimeOriginal,
                source: .exifOriginal,
                utcOffsetSeconds: Self.utcOffsetSeconds(forTimeZone: timeZone, at: dateTimeOriginal)
            )
        } else {
            result.captureDate = CaptureDate(date: fileCreatedAt, source: .containerMetadata)
        }
        result.cameraMake = make
        result.cameraModel = model
        result.lensModel = lensModel
        result.pixelWidth = width
        result.pixelHeight = height
        result.iso = iso
        result.exposureTimeSeconds = exposureTimeSeconds
        result.fNumber = fNumber
        result.focalLengthMM = focalLengthMM
        result.durationSeconds = durationMS.map { Double($0) / 1000 }
        // Immich uses -1 for "rejected" in newer servers; `externalRating` is
        // a star count, so only 0...5 is meaningful here.
        if let rating, (0...5).contains(rating) { result.externalRating = rating }
        return result
    }

    /// Parses the zone strings Immich stores: `UTC`, `UTC+2`, `UTC-03:30`,
    /// `+05:30`, or an IANA identifier (resolved at the capture instant so
    /// daylight saving is right). Nil when the string is absent or
    /// unrecognised — an unknown offset is better left unknown than guessed.
    static func utcOffsetSeconds(forTimeZone zone: String?, at date: Date) -> Int? {
        guard var text = zone?.trimmingCharacters(in: .whitespaces), !text.isEmpty else { return nil }
        if text.uppercased() == "UTC" { return 0 }
        if text.uppercased().hasPrefix("UTC") { text = String(text.dropFirst(3)) }
        if let sign = text.first, sign == "+" || sign == "-" {
            let parts = text.dropFirst().split(separator: ":", omittingEmptySubsequences: false)
            guard (1...2).contains(parts.count), let hours = Int(parts[0]), (0...18).contains(hours) else {
                return nil
            }
            let minutes = parts.count == 2 ? Int(parts[1]) : 0
            guard let minutes, (0..<60).contains(minutes) else { return nil }
            let magnitude = hours * 3600 + minutes * 60
            return sign == "-" ? -magnitude : magnitude
        }
        return TimeZone(identifier: zone ?? "")?.secondsFromGMT(for: date)
    }
}
