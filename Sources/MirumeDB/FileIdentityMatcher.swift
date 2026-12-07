import Foundation
import GRDB
import MirumeCore

/// Failures specific to identity resolution.
public enum IdentityMatcherError: Error, CustomStringConvertible, Sendable {
    case unregisteredVolume(VolumeID)
    case unregisteredRoot(RootID)
    case contentKeyCountMismatch(files: Int, keys: Int)

    public var description: String {
        switch self {
        case let .unregisteredVolume(id):
            return "Volume \(id) has not been registered. Call registerVolume(_:) before resolving files on it."
        case let .unregisteredRoot(id):
            return "Root \(id) has not been registered. Call registerRoot(_:) before resolving files under it."
        case let .contentKeyCountMismatch(files, keys):
            return """
                Content-key resolution needs one key per file, index-aligned, but got \(files) files and \(keys) keys.
                """
        }
    }
}

/// The tiered file-identity matcher.
///
/// Turns a batch of `ObservedFile`s into `FileResolution`s in one transaction —
/// one transaction per batch, never one per row, because on a scan of 10,000
/// files the commits are the cost, not the lookups.
///
/// The tiers, cheapest first:
/// 1. **Location.** `(rootID, relativePath)` with a size and mtime check. One
///    indexed hit, and it covers the overwhelming majority of a rescan.
/// 2. **Filesystem identity.** `(volume, documentID)` then `(volume, inode)`.
///    Catches renames and moves within a volume.
/// 3. **Content hash.** Delegated to the caller, which reads ~192 KiB on its own
///    bandwidth budget and calls back through `resolve(_:withContentKeys:)`.
///    Catches copies, and is the *only* identity available on SMB mounts that
///    report no durable identifiers.
///
/// Hashing is deliberately not performed here: it is network I/O, and doing it
/// inside the write transaction would hold SQLite's single writer open across an
/// SMB round trip, stalling every other batch behind it.
public final class FileIdentityMatcher: FileIdentityResolving, Sendable {
    private let database: LibraryDatabase
    private let now: @Sendable () -> Date

    /// - Parameter now: injectable clock. Tests need to place observations at
    ///   controlled instants; production passes the default.
    public init(database: LibraryDatabase, now: @escaping @Sendable () -> Date = { Date() }) {
        self.database = database
        self.now = now
    }

    // MARK: - FileIdentityResolving

    public func resolve(_ batch: [ObservedFile]) async throws -> [FileResolution] {
        guard !batch.isEmpty else { return [] }
        let timestamp = now()
        return try await database.pool.write { db in
            let volumes = try Self.volumeTraits(for: batch, in: db)
            let roots = try Self.rootKeys(for: batch, in: db)
            return try batch.map { observed in
                try Self.resolve(
                    observed,
                    contentKey: nil,
                    roots: roots,
                    volumeSupportsPersistentIDs: volumes[observed.volumeID] ?? false,
                    in: db,
                    now: timestamp
                )
            }
        }
    }

    public func resolve(
        _ batch: [ObservedFile],
        withContentKeys keys: [ContentKey]
    ) async throws -> [FileResolution] {
        try await resolve(batch, withContentKeys: keys, relinkable: [])
    }

    /// - Parameter relinkable: rows the caller has established are no longer
    ///   where the library recorded them, so a content match may claim them
    ///   rather than insert a second row. See `relinkTarget(matching:...)` for
    ///   why this cannot be decided here.
    public func resolve(
        _ batch: [ObservedFile],
        withContentKeys keys: [ContentKey],
        relinkable: Set<FileID>
    ) async throws -> [FileResolution] {
        guard batch.count == keys.count else {
            throw IdentityMatcherError.contentKeyCountMismatch(files: batch.count, keys: keys.count)
        }
        guard !batch.isEmpty else { return [] }
        let timestamp = now()
        return try await database.pool.write { db in
            let volumes = try Self.volumeTraits(for: batch, in: db)
            let roots = try Self.rootKeys(for: batch, in: db)
            return try zip(batch, keys).map { observed, key in
                try Self.resolve(
                    observed,
                    contentKey: key,
                    roots: roots,
                    volumeSupportsPersistentIDs: volumes[observed.volumeID] ?? false,
                    relinkable: relinkable,
                    in: db,
                    now: timestamp
                )
            }
        }
    }

    // MARK: - Resolution

    /// Resolves one observation. `contentKey` is nil on the first pass and
    /// present on the callback pass, which is the only difference between them —
    /// the tiers are otherwise identical, and the callback deliberately re-runs
    /// tiers 1 and 2 because other batches may have committed in the meantime.
    private static func resolve(
        _ observed: ObservedFile,
        contentKey: ContentKey?,
        roots: [RootID: Int64],
        volumeSupportsPersistentIDs: Bool,
        relinkable: Set<FileID> = [],
        in db: Database,
        now: Date
    ) throws -> FileResolution {
        guard let rootKey = roots[observed.rootID] else {
            throw IdentityMatcherError.unregisteredRoot(observed.rootID)
        }

        // Tier 1 — same place. The steady-state case: nothing moved, nothing
        // changed, and the answer costs one index seek.
        if var row = try fileAtLocation(rootKey: rootKey, relativePath: observed.relativePath, in: db) {
            let unchanged = row.matchesContent(of: observed)
            // Only the columns that moved. A whole-row `update` rewrote all
            // nineteen columns and every index on them for each unchanged
            // file on a rescan — and, because the grid observes those columns,
            // refetched the grid for every batch of nothing.
            let before = row
            row.apply(observed, rootKey: rootKey, now: now)
            if let contentKey { row.contentKey = contentKey }
            try row.updateChanges(db, from: before)
            return unchanged ? .existing(row.id) : .changed(row.id)
        }

        // Tier 2 — same volume, same file, different path.
        if var row = try fileByFilesystemIdentity(
            observed,
            volumeSupportsPersistentIDs: volumeSupportsPersistentIDs,
            in: db
        ) {
            let previousRootID = try rootID(forKey: row.rootKey, in: db)
            let previousRelativePath = row.relativePath
            let before = row
            row.apply(observed, rootKey: rootKey, now: now)
            if let contentKey { row.contentKey = contentKey }
            try row.updateChanges(db, from: before)
            return .moved(row.id, previousRootID: previousRootID, previousRelativePath: previousRelativePath)
        }

        // Tier 3 — content. Only reachable on the callback pass.
        if let contentKey {
            if var row = try relinkTarget(matching: contentKey, allowing: relinkable, in: db) {
                let previousRootID = try rootID(forKey: row.rootKey, in: db)
                let previousRelativePath = row.relativePath
                let before = row
                row.apply(observed, rootKey: rootKey, now: now)
                row.contentKey = contentKey
                try row.updateChanges(db, from: before)
                return .moved(row.id, previousRootID: previousRootID, previousRelativePath: previousRelativePath)
            }
            var record = FileRecord(newFileFor: observed, rootKey: rootKey, now: now)
            record.contentKey = contentKey
            try record.insert(db)
            return .new(record.id)
        }

        // No content hash yet. Whether a miss here means "new" or "we cannot
        // tell yet" depends on whether this volume's identifiers can be trusted
        // across sessions. Where they can, an unrecognised identifier really is
        // a new file and hashing it would be wasted I/O. On a network volume it
        // proves nothing, so every unmatched file goes to the hash — which on a
        // NAS makes tier 3 the common path rather than the rare one.
        let hasDurableIdentifier = observed.documentID != nil || observed.inode != nil
        if volumeSupportsPersistentIDs && hasDurableIdentifier {
            let record = FileRecord(newFileFor: observed, rootKey: rootKey, now: now)
            try record.insert(db)
            return .new(record.id)
        }

        return .needsContentHash(candidate: try relinkCandidate(for: observed, in: db)?.id)
    }

    // MARK: - Lookups

    private static func fileAtLocation(
        rootKey: Int64,
        relativePath: String,
        in db: Database
    ) throws -> FileRecord? {
        try FileRecord.fetchOne(
            db,
            sql: "SELECT * FROM file WHERE root_key = ? AND relative_path = ?",
            arguments: [rootKey, relativePath]
        )
    }

    /// Document ID first, then inode — and the two are trusted differently on
    /// purpose.
    ///
    /// A document ID is issued to be stable and is not recycled, so a match is
    /// accepted even when the size changed: that is a file both moved and
    /// edited, which is unusual but real.
    ///
    /// An inode is weaker in two distinct ways, and each needs its own guard.
    /// It is *recycled* — the filesystem hands a deleted file's inode to a new
    /// one — so a match without a size check would occasionally graft one
    /// file's identity, ratings and history onto an unrelated file. And on a
    /// volume that declares its identifiers non-persistent it is not stable
    /// across mounts at all, so it is not consulted there.
    ///
    /// That second guard exists because of measured SMB behaviour (PLAN.md,
    /// "MEASURED: real NAS characteristics"): our NAS reports an inode while
    /// declaring `volumeSupportsPersistentIDs == false`, and `VolumeID` falls
    /// back to the mount path, which is typically identical across remounts.
    /// Trusting the inode would therefore silently match a *remounted* volume's
    /// recycled inode against a row from a previous session. Network volumes
    /// fall through to the content hash instead, which is the designed
    /// cross-session identity there rather than a fallback.
    private static func fileByFilesystemIdentity(
        _ observed: ObservedFile,
        volumeSupportsPersistentIDs: Bool,
        in db: Database
    ) throws -> FileRecord? {
        if let documentID = FilesystemIdentifier.stored(observed.documentID) {
            if let row = try FileRecord.fetchOne(
                db,
                sql: "SELECT * FROM file WHERE volume_id = ? AND document_id = ? LIMIT 1",
                arguments: [observed.volumeID, documentID]
            ) {
                return row
            }
        }

        if volumeSupportsPersistentIDs, let inode = FilesystemIdentifier.stored(observed.inode) {
            return try FileRecord.fetchOne(
                db,
                sql: "SELECT * FROM file WHERE volume_id = ? AND inode = ? AND size = ? LIMIT 1",
                arguments: [observed.volumeID, inode, observed.size]
            )
        }

        return nil
    }

    /// Finds a file whose content matches — **and which is not somewhere else
    /// right now.**
    ///
    /// The restriction is the guard against merging two genuinely distinct
    /// files. Identical copies of one shot in two folders are ordinary in this
    /// app's world (a card copied twice, a `Selects` folder duplicated), and
    /// they hash identically. Without it, scanning the second copy would match
    /// the first, rewrite that row's location, and make the first copy silently
    /// disappear from the library along with its ratings.
    ///
    /// Two things satisfy it. A row already marked missing — reconciliation has
    /// been past and found the file gone. Or a row the *caller* has established
    /// is no longer where we left it: on a volume with no persistent
    /// identifiers the content hash is the only cross-session identity there
    /// is, and a shoot moved to a new folder between scans would otherwise
    /// arrive as a stranger and be added a second time, because nothing had yet
    /// had reason to look at the old location. Establishing that needs a stat,
    /// which belongs outside this transaction — hence `relinkable` rather than
    /// a filesystem call here.
    private static func relinkTarget(
        matching key: ContentKey,
        allowing relinkable: Set<FileID>,
        in db: Database
    ) throws -> FileRecord? {
        let rows = try FileRecord.fetchAll(
            db,
            sql: """
                SELECT * FROM file
                WHERE hash_algo_version = ? AND content_hash = ?
                ORDER BY (missing_since IS NOT NULL) DESC, last_seen_at DESC
                """,
            arguments: [key.algorithm.rawValue, key.digest]
        )
        return rows.first { $0.missingSince != nil || relinkable.contains($0.id) }
    }

    /// A cheap guess at what this file might turn out to be, offered alongside
    /// `.needsContentHash` so the caller can prioritise. Filename and size are a
    /// strong hint and cost nothing — they are already indexed — but they are
    /// only a hint: the digest decides.
    private static func relinkCandidate(for observed: ObservedFile, in db: Database) throws -> FileRecord? {
        try FileRecord.fetchOne(
            db,
            sql: """
                SELECT * FROM file
                WHERE filename_lower = ? AND size = ?
                ORDER BY (missing_since IS NOT NULL) DESC, last_seen_at DESC
                LIMIT 1
                """,
            arguments: [observed.filename.lowercased(), observed.size]
        )
    }

    // MARK: - Referential checks

    /// Loads `supports_persistent_ids` for every volume in the batch, and fails
    /// loudly if one was never registered.
    ///
    /// Without this the insert would fail on a foreign-key violation naming a
    /// constraint rather than the volume, which is a much longer walk to the
    /// actual mistake.
    private static func volumeTraits(
        for batch: [ObservedFile],
        in db: Database
    ) throws -> [VolumeID: Bool] {
        var result: [VolumeID: Bool] = [:]
        for volumeID in Set(batch.map(\.volumeID)) {
            guard let supports = try Bool.fetchOne(
                db,
                sql: "SELECT supports_persistent_ids FROM volume WHERE id = ?",
                arguments: [volumeID]
            ) else {
                throw IdentityMatcherError.unregisteredVolume(volumeID)
            }
            result[volumeID] = supports
        }
        return result
    }

    /// The batch's roots by key, one lookup per root rather than one per file,
    /// failing loudly if one was never registered.
    private static func rootKeys(for batch: [ObservedFile], in db: Database) throws -> [RootID: Int64] {
        var result: [RootID: Int64] = [:]
        for rootID in Set(batch.map(\.rootID)) {
            guard let key = try LibraryDatabase.rootKey(rootID, in: db) else {
                throw IdentityMatcherError.unregisteredRoot(rootID)
            }
            result[rootID] = key
        }
        return result
    }

    /// Where a file that moved used to be. A foreign key guarantees the row.
    private static func rootID(forKey key: Int64, in db: Database) throws -> RootID {
        guard let id = try RootID.fetchOne(db, sql: "SELECT id FROM root WHERE key = ?", arguments: [key]) else {
            throw DatabaseError(resultCode: .SQLITE_CORRUPT, message: "file row references missing root key \(key)")
        }
        return id
    }
}
