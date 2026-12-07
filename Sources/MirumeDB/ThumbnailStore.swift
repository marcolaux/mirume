import Foundation
import GRDB
import MirumeCore

/// A thumbnail size, expressed as its long edge in pixels.
///
/// Not an enum: the tier ladder is a rendering decision owned by the media
/// layer, and this module has no business constraining which sizes it may ask
/// for. The named values are the ones `PLAN.md` calls for.
public struct ThumbnailTier: RawRepresentable, Sendable, Hashable, Codable, DatabaseValueConvertible {
    public let rawValue: Int
    public init(rawValue: Int) { self.rawValue = rawValue }

    // Grid tiers, stored as blobs.
    public static let grid128 = ThumbnailTier(rawValue: 128)
    public static let grid256 = ThumbnailTier(rawValue: 256)
    public static let grid512 = ThumbnailTier(rawValue: 512)
    public static let grid1024 = ThumbnailTier(rawValue: 1024)
    // Loupe tiers, stored as sharded files.
    public static let loupe2048 = ThumbnailTier(rawValue: 2048)
    public static let loupe3200 = ThumbnailTier(rawValue: 3200)
}

/// Identifies one cached rendering of one file.
///
/// `colorInterpretationID` is opaque to this module and owned by the media
/// layer. It is part of the key rather than a detail of the payload because a
/// log clip's thumbnail is only correct under the colour interpretation it was
/// rendered with — changing a camera's profile has to leave the old rendering
/// unreachable, or the grid will visibly disagree with the player.
public struct ThumbnailKey: Sendable, Hashable {
    public var fileID: FileID
    public var tier: ThumbnailTier
    /// Opaque here and owned by the media layer. `.none` for ordinary stills.
    public var colorInterpretationID: ColorInterpretationID

    public init(fileID: FileID, tier: ThumbnailTier, colorInterpretationID: ColorInterpretationID = .none) {
        self.fileID = fileID
        self.tier = tier
        self.colorInterpretationID = colorInterpretationID
    }
}

/// The state of the source file a thumbnail was rendered from. A cached entry
/// whose source no longer matches the file on disk is stale and reads as absent.
public struct ThumbnailSource: Sendable, Hashable {
    public var size: Int64
    public var modificationDate: Date?
    /// Preferred invalidator where the volume provides one, because size and
    /// mtime together are not actually sufficient: mtime has one-second
    /// granularity on several filesystems, so a file rewritten within the same
    /// second at the same byte count is invisible to that check and would serve
    /// a stale thumbnail indefinitely. A generation ID changes precisely when
    /// the data fork changes, which is exactly the question being asked.
    ///
    /// Measured to be *present* on our SMB mount (PLAN.md, "MEASURED: real NAS
    /// characteristics"), contrary to the initial research — so this covers the
    /// network case too, which is the one it mattered most for. Size and mtime
    /// still carry the check on volumes that provide no generation ID.
    public var generationID: Data?

    public init(size: Int64, modificationDate: Date? = nil, generationID: Data? = nil) {
        self.size = size
        self.modificationDate = modificationDate
        self.generationID = generationID
    }
}

/// Where a thumbnail's bytes live.
public enum ThumbnailPayload: Sendable, Hashable {
    /// Small grid tiers, held as blobs. 100,000 tiny files would punish APFS and
    /// Time Machine, and SQLite reads a small blob faster than the filesystem
    /// opens a file.
    case inline(Data)
    /// Loupe-tier previews, held as sharded files under
    /// `DatabaseLocation.previewDirectory`. Too large to want in the page cache.
    case file(relativePath: String, byteCount: Int64)
}

public struct ThumbnailEntry: Sendable, Hashable {
    public var key: ThumbnailKey
    public var payload: ThumbnailPayload
    public var pixelWidth: Int
    public var pixelHeight: Int
    /// Free-form, owned by the media layer: `"heic"`, `"jpeg"`.
    public var format: String
}

/// One lookup: what is wanted, and the file state it must still match.
public struct ThumbnailRequest: Sendable, Hashable {
    public var key: ThumbnailKey
    public var source: ThumbnailSource

    public init(key: ThumbnailKey, source: ThumbnailSource) {
        self.key = key
        self.source = source
    }
}

/// `thumbs.sqlite`: the derived, regenerable thumbnail cache.
///
/// Deliberately a separate database from the library. It churns constantly
/// while the user scrolls, and keeping that write traffic away from
/// `library.sqlite` keeps the library small and quick to checkpoint. The two
/// therefore cannot be joined, which is why nothing in the library records
/// whether a thumbnail exists — a second source of truth mutated by eviction
/// would drift, and it would drift toward a permanently blank cell.
///
/// An actor because of the access-time buffer: recording an access per cell per
/// scroll frame would flood the WAL, so accesses accumulate in memory and are
/// written in one transaction by `flushAccessLog()`.
public actor ThumbnailStore {
    private let pool: DatabasePool
    private let clock: @Sendable () -> Date
    private var pendingAccesses: [ThumbnailKey: Date] = [:]

    /// Bumped by the media layer to force a global rebuild when the rendering
    /// pipeline changes in a way that makes every cached tile wrong.
    public static let schemaVersionKey = "thumbnail_schema_version"

    public init(location: DatabaseLocation, now: @escaping @Sendable () -> Date = { Date() }) throws {
        try location.prepare()
        self.clock = now
        self.pool = try DatabasePool(
            path: location.thumbnailDatabaseURL.path(percentEncoded: false),
            // Three readers and a 4 MB cache: tiles are fetched by one
            // pipeline actor and read once each, so the library's eight
            // readers × 20 MB would have been 180 MB of page cache holding
            // blobs nothing asks for twice.
            configuration: MirumeDatabaseConfiguration.make(label: "thumbs", readers: 3, cacheKiB: 4_000)
        )
        try ThumbnailSchema.migrator().migrate(pool)
        // Derived data: regenerable, and large. Keeping it out of Time Machine
        // is the difference between a backup that grows by gigabytes per shoot
        // and one that does not. The WAL and shared-memory files too — the
        // WAL alone reaches tens of megabytes between checkpoints.
        let database = location.thumbnailDatabaseURL
        DatabaseLocation.excludeFromBackup(database)
        for suffix in ["-wal", "-shm"] {
            DatabaseLocation.excludeFromBackup(
                database.deletingLastPathComponent()
                    .appending(path: database.lastPathComponent + suffix, directoryHint: .notDirectory)
            )
        }
    }

    // MARK: - Reading

    /// Fetches cached thumbnails, omitting any whose source no longer matches.
    ///
    /// Accesses are buffered, not written: see `flushAccessLog()`.
    ///
    /// The read runs on one of the pool's reader connections, *awaited*: the
    /// actor is held only for the access-log mutation, so a blob write in
    /// `store` no longer stalls every tile fetch behind it, and a screenful of
    /// concurrent fetches actually uses the readers the pool was configured
    /// with rather than queuing on the actor one at a time.
    public func fetch(_ requests: [ThumbnailRequest]) async throws -> [ThumbnailKey: ThumbnailEntry] {
        guard !requests.isEmpty else { return [:] }
        let sourcesByKey = Dictionary(requests.map { ($0.key, $0.source) }, uniquingKeysWith: { first, _ in first })

        // Rows are mapped to `ThumbnailEntry` inside the closure: `Row` is not
        // `Sendable` and cannot cross the await.
        let entries = try await pool.read { db in
            let statement = try db.cachedStatement(sql: """
                SELECT * FROM thumbnail
                WHERE file_id = ? AND tier = ? AND color_interp_id = ?
                """)
            return try requests.compactMap { request -> ThumbnailEntry? in
                guard
                    let row = try Row.fetchOne(
                        statement,
                        arguments: [request.key.fileID, request.key.tier, request.key.colorInterpretationID.rawValue]
                    ),
                    let entry = Self.entry(from: row),
                    let source = sourcesByKey[entry.key],
                    Self.row(row, matches: source)
                else { return nil }
                return entry
            }
        }

        var result: [ThumbnailKey: ThumbnailEntry] = [:]
        let timestamp = clock()
        for entry in entries {
            result[entry.key] = entry
            pendingAccesses[entry.key] = timestamp
        }
        return result
    }

    // MARK: - Writing

    public func store(
        _ payload: ThumbnailPayload,
        for key: ThumbnailKey,
        source: ThumbnailSource,
        pixelWidth: Int,
        pixelHeight: Int,
        format: String,
        schemaVersion: Int
    ) async throws {
        let timestamp = clock().timeIntervalSince1970
        let data: Data?
        let relativePath: String?
        let byteCount: Int64
        switch payload {
        case let .inline(blob):
            data = blob
            relativePath = nil
            byteCount = Int64(blob.count)
        case let .file(path, bytes):
            data = nil
            relativePath = path
            byteCount = bytes
        }

        try await pool.write { db in
            try db.execute(
                sql: """
                    INSERT INTO thumbnail (
                        file_id, tier, color_interp_id, schema_version,
                        source_size, source_modification_date, source_generation_id,
                        pixel_width, pixel_height, format, data, relative_path, byte_count,
                        created_at, last_access_at
                    )
                    VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                    ON CONFLICT(file_id, tier, color_interp_id) DO UPDATE SET
                        schema_version = excluded.schema_version,
                        source_size = excluded.source_size,
                        source_modification_date = excluded.source_modification_date,
                        source_generation_id = excluded.source_generation_id,
                        pixel_width = excluded.pixel_width,
                        pixel_height = excluded.pixel_height,
                        format = excluded.format,
                        data = excluded.data,
                        relative_path = excluded.relative_path,
                        byte_count = excluded.byte_count,
                        created_at = excluded.created_at,
                        last_access_at = excluded.last_access_at
                    """,
                arguments: [
                    key.fileID, key.tier, key.colorInterpretationID.rawValue, schemaVersion,
                    source.size, source.modificationDate?.timeIntervalSince1970, source.generationID,
                    pixelWidth, pixelHeight, format, data, relativePath, byteCount,
                    timestamp, timestamp,
                ]
            )
        }
    }

    /// Writes the buffered access times in one transaction.
    ///
    /// Call every ~30 seconds and on shutdown. Recording each access as it
    /// happens would mean a write per cell per scroll frame, which is exactly
    /// the WAL churn that makes a fast grid feel slow.
    public func flushAccessLog() async throws {
        guard !pendingAccesses.isEmpty else { return }
        let accesses = pendingAccesses
        pendingAccesses.removeAll(keepingCapacity: true)
        try await pool.write { db in
            let statement = try db.cachedStatement(sql: """
                UPDATE thumbnail SET last_access_at = ?
                WHERE file_id = ? AND tier = ? AND color_interp_id = ?
                """)
            for (key, date) in accesses {
                try statement.execute(arguments: [
                    date.timeIntervalSince1970,
                    key.fileID, key.tier, key.colorInterpretationID.rawValue,
                ])
            }
        }
    }

    /// The access time as actually persisted, ignoring anything still sitting in
    /// the buffer. Internal: it exists to make the buffering observable in tests
    /// and when diagnosing eviction, not as part of the store's contract.
    func lastAccess(of key: ThumbnailKey) throws -> Double? {
        try pool.read { db in
            try Double.fetchOne(
                db,
                sql: """
                    SELECT last_access_at FROM thumbnail
                    WHERE file_id = ? AND tier = ? AND color_interp_id = ?
                    """,
                arguments: [key.fileID, key.tier, key.colorInterpretationID.rawValue]
            )
        }
    }

    // MARK: - Eviction

    /// Evicts least-recently-used file-backed entries until the store is within
    /// `budgetBytes`.
    ///
    /// Returns the relative paths whose files the caller must now unlink. Rows
    /// are deleted first, deliberately: if the process dies between the two, an
    /// orphaned file wastes disk until the next sweep, whereas a surviving row
    /// pointing at a deleted file renders as a permanently blank cell.
    @discardableResult
    public func evictFileBackedEntries(toBudget budgetBytes: Int64) throws -> [String] {
        try pool.write { db in
            let total = try Int64.fetchOne(
                db,
                sql: "SELECT COALESCE(SUM(byte_count), 0) FROM thumbnail WHERE relative_path IS NOT NULL"
            ) ?? 0
            guard total > budgetBytes else { return [] }

            var freed: Int64 = 0
            var paths: [String] = []
            let rows = try Row.fetchAll(
                db,
                sql: """
                    SELECT rowid, relative_path, byte_count FROM thumbnail
                    WHERE relative_path IS NOT NULL
                    ORDER BY last_access_at ASC
                    """
            )
            var rowIDs: [Int64] = []
            for row in rows where total - freed > budgetBytes {
                guard let path: String = row["relative_path"], let rowID: Int64 = row["rowid"] else { continue }
                freed += row["byte_count"] ?? 0
                paths.append(path)
                rowIDs.append(rowID)
            }
            guard !rowIDs.isEmpty else { return [] }
            try db.execute(
                sql: "DELETE FROM thumbnail WHERE rowid IN (\(databaseQuestionMarks(count: rowIDs.count)))",
                arguments: StatementArguments(rowIDs.map { $0.databaseValue })
            )
            return paths
        }
    }

    /// Age-based eviction for the inline grid tiers: drop tiles for files nobody
    /// has looked at since `date`. Cheap to regenerate, so time rather than a
    /// byte budget is the right lever.
    public func evictInlineEntries(notAccessedSince date: Date) throws {
        try pool.write { db in
            try db.execute(
                sql: "DELETE FROM thumbnail WHERE data IS NOT NULL AND last_access_at < ?",
                arguments: [date.timeIntervalSince1970]
            )
        }
    }

    /// One pass of the limits in `policy`: previews over the budget or standing
    /// between the disk and its minimum, oldest first, and optionally grid tiles
    /// past their age. Returns the preview paths the caller must unlink.
    public func trim(policy: ThumbnailCachePolicy, freeBytes: Int64?, includingTiles: Bool) throws -> [String] {
        let used = try usage().previewBytes
        let dropped = try evictFileBackedEntries(
            toBudget: policy.previewTarget(usedBytes: used, freeBytes: freeBytes)
        )
        if includingTiles {
            try evictInlineEntries(notAccessedSince: clock().addingTimeInterval(-policy.tileMaxAge))
        }
        return dropped
    }

    /// What the cache takes on disk.
    public func usage() throws -> ThumbnailCacheUsage {
        try pool.read { db in
            let previews = try Int64.fetchOne(
                db, sql: "SELECT COALESCE(SUM(byte_count), 0) FROM thumbnail WHERE relative_path IS NOT NULL"
            ) ?? 0
            let pages = try Int64.fetchOne(db, sql: "PRAGMA page_count") ?? 0
            let pageSize = try Int64.fetchOne(db, sql: "PRAGMA page_size") ?? 0
            return ThumbnailCacheUsage(previewBytes: previews, tileDatabaseBytes: pages * pageSize)
        }
    }

    /// Drops every row, for the user clearing the cache. The store's own settings
    /// stay. Returns the preview paths the caller must unlink.
    public func removeEverything() throws -> [String] {
        try pool.write { db in
            let paths = try String.fetchAll(
                db, sql: "SELECT relative_path FROM thumbnail WHERE relative_path IS NOT NULL"
            )
            try db.execute(sql: "DELETE FROM thumbnail")
            return paths
        }
    }

    /// Gives freed space back to the disk, when enough has been freed to be worth
    /// rewriting the file. SQLite otherwise keeps freed pages for reuse, so deleting
    /// tiles alone frees nothing.
    ///
    /// Not on the actor: a rewrite takes seconds, and tile reads go on meanwhile
    /// on their own connections. Only writes wait.
    ///
    /// - Parameter freeBytes: VACUUM writes a new copy before it frees the old one,
    ///   so without room for that copy it does not start.
    /// - Returns: whether it compacted.
    @discardableResult
    public nonisolated func compactIfWorthwhile(
        freeBytes: Int64?,
        minimumReclaim: Int64 = 64 * 1024 * 1024
    ) throws -> Bool {
        let (reclaimable, total) = try pool.read { db -> (Int64, Int64) in
            let pageSize = try Int64.fetchOne(db, sql: "PRAGMA page_size") ?? 0
            let free = try Int64.fetchOne(db, sql: "PRAGMA freelist_count") ?? 0
            let pages = try Int64.fetchOne(db, sql: "PRAGMA page_count") ?? 0
            return (free * pageSize, pages * pageSize)
        }
        // A fifth of the file as well, so a large cache is not rewritten for a
        // small share of it.
        guard reclaimable >= minimumReclaim, reclaimable * 5 >= total || minimumReclaim == 0 else { return false }
        if let freeBytes, freeBytes < (total - reclaimable) * 2 { return false }
        try pool.vacuum()
        // VACUUM in WAL mode leaves a WAL as large as the database.
        try pool.writeWithoutTransaction { db in _ = try db.checkpoint(.truncate) }
        return true
    }

    /// Drops tiles for these files that were rendered under a *superseded*
    /// interpretation — the ones left behind when a clip's or a camera's log
    /// profile changes.
    ///
    /// Not strictly necessary: `colorInterpretationID` is part of the key, so a
    /// superseded row is already unreachable and ages out of the LRU on its own.
    /// It is worth calling for the per-camera correction, where one click can
    /// supersede four hundred clips at once and there is no reason to carry
    /// their tiles until the budget notices.
    ///
    /// Returns the file-backed paths the caller must unlink, same contract as
    /// the eviction passes. Rows go first for the same reason: an orphaned file
    /// wastes disk, a surviving row renders a permanently blank cell.
    @discardableResult
    public func discardEntries(
        forFiles ids: [FileID],
        supersededBy interpretation: ColorInterpretationID
    ) throws -> [String] {
        guard !ids.isEmpty else { return [] }
        return try pool.write { db in
            var paths: [String] = []
            // Chunked because a camera-model correction can name every clip
            // from that body, which is far more than one statement's worth of
            // bound variables.
            for chunk in stride(from: 0, to: ids.count, by: 400).map({
                Array(ids[$0..<min($0 + 400, ids.count)])
            }) {
                let placeholders = databaseQuestionMarks(count: chunk.count)
                let arguments = StatementArguments(
                    chunk.map { $0.databaseValue } + [interpretation.rawValue.databaseValue]
                )
                paths += try String.fetchAll(
                    db,
                    sql: """
                        SELECT relative_path FROM thumbnail
                        WHERE file_id IN (\(placeholders)) AND color_interp_id <> ?
                          AND relative_path IS NOT NULL
                        """,
                    arguments: arguments
                )
                try db.execute(
                    sql: """
                        DELETE FROM thumbnail
                        WHERE file_id IN (\(placeholders)) AND color_interp_id <> ?
                        """,
                    arguments: arguments
                )
            }
            return paths
        }
    }

    /// Drops every entry for these files, whatever they were rendered under.
    ///
    /// For files leaving the library entirely. The superseding variant above
    /// deliberately keeps the current interpretation's tile; this one keeps
    /// nothing, because there is no longer a file for a tile to belong to.
    ///
    /// Returns the file-backed paths the caller must unlink, same contract as
    /// the eviction passes.
    @discardableResult
    public func discardEntries(forFiles ids: [FileID]) throws -> [String] {
        guard !ids.isEmpty else { return [] }
        return try pool.write { db in
            var paths: [String] = []
            for chunk in stride(from: 0, to: ids.count, by: 400).map({
                Array(ids[$0..<min($0 + 400, ids.count)])
            }) {
                let placeholders = databaseQuestionMarks(count: chunk.count)
                let arguments = StatementArguments(chunk.map { $0.databaseValue })
                paths += try String.fetchAll(
                    db,
                    sql: """
                        SELECT relative_path FROM thumbnail
                        WHERE file_id IN (\(placeholders)) AND relative_path IS NOT NULL
                        """,
                    arguments: arguments
                )
                try db.execute(
                    sql: "DELETE FROM thumbnail WHERE file_id IN (\(placeholders))",
                    arguments: arguments
                )
            }
            return paths
        }
    }

    /// Drops every entry rendered under an older pipeline version.
    /// Returns the file-backed paths the caller must unlink.
    @discardableResult
    public func purgeEntries(olderThanSchemaVersion version: Int) throws -> [String] {
        try pool.write { db in
            let paths = try String.fetchAll(
                db,
                sql: "SELECT relative_path FROM thumbnail WHERE schema_version < ? AND relative_path IS NOT NULL",
                arguments: [version]
            )
            try db.execute(sql: "DELETE FROM thumbnail WHERE schema_version < ?", arguments: [version])
            return paths
        }
    }

    public func totalBytes() throws -> Int64 {
        try pool.read { db in
            try Int64.fetchOne(db, sql: "SELECT COALESCE(SUM(byte_count), 0) FROM thumbnail") ?? 0
        }
    }

    // MARK: - Metadata

    public func metaValue(forKey key: String) throws -> String? {
        try pool.read { db in
            try String.fetchOne(db, sql: "SELECT value FROM meta WHERE key = ?", arguments: [key])
        }
    }

    public func setMetaValue(_ value: String, forKey key: String) throws {
        try pool.write { db in
            try db.execute(
                sql: """
                    INSERT INTO meta (key, value) VALUES (?, ?)
                    ON CONFLICT(key) DO UPDATE SET value = excluded.value
                    """,
                arguments: [key, value]
            )
        }
    }

    // MARK: - Row mapping

    private static func entry(from row: Row) -> ThumbnailEntry? {
        guard
            let fileID: FileID = row["file_id"],
            let tier: ThumbnailTier = row["tier"],
            let colorInterpretation: String = row["color_interp_id"],
            let pixelWidth: Int = row["pixel_width"],
            let pixelHeight: Int = row["pixel_height"],
            let format: String = row["format"]
        else { return nil }

        let payload: ThumbnailPayload
        if let data: Data = row["data"] {
            payload = .inline(data)
        } else if let path: String = row["relative_path"] {
            payload = .file(relativePath: path, byteCount: row["byte_count"] ?? 0)
        } else {
            return nil
        }

        return ThumbnailEntry(
            key: ThumbnailKey(
                fileID: fileID,
                tier: tier,
                colorInterpretationID: ColorInterpretationID(rawValue: colorInterpretation)
            ),
            payload: payload,
            pixelWidth: pixelWidth,
            pixelHeight: pixelHeight,
            format: format
        )
    }

    /// Generation ID decides when both sides have one — it is the sharper
    /// signal. Otherwise size and modification date do, which is the usual case
    /// on a network volume.
    private static func row(_ row: Row, matches source: ThumbnailSource) -> Bool {
        let storedSize: Int64 = row["source_size"] ?? -1
        guard storedSize == source.size else { return false }

        let storedGeneration: Data? = row["source_generation_id"]
        if let storedGeneration, let generationID = source.generationID {
            return storedGeneration == generationID
        }

        let storedModification: Double? = row["source_modification_date"]
        switch (storedModification, source.modificationDate) {
        case (nil, nil):
            return true
        case let (stored?, current?):
            return abs(stored - current.timeIntervalSince1970) < 0.001
        default:
            return false
        }
    }
}
