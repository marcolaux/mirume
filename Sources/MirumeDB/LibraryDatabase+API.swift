import Foundation
import GRDB
import MirumeCore

// MARK: - Registration

extension LibraryDatabase {
    /// Records a volume, or refreshes what we know about one.
    ///
    /// Must be called before resolving files on that volume: `file` rows
    /// reference it, and the matcher reads `supportsPersistentIDs` from here to
    /// decide whether an unrecognised inode means "new file" or "we cannot tell
    /// without hashing".
    public func registerVolume(_ traits: VolumeTraits, name: String? = nil) async throws {
        let record = VolumeRecord(traits: traits, name: name, now: clock())
        try await pool.write { db in
            try db.execute(
                sql: """
                    INSERT INTO volume (id, mount_point, name, is_local, supports_persistent_ids,
                                        first_seen_at, last_seen_at)
                    VALUES (?, ?, ?, ?, ?, ?, ?)
                    ON CONFLICT(id) DO UPDATE SET
                        mount_point = excluded.mount_point,
                        name = COALESCE(excluded.name, volume.name),
                        is_local = excluded.is_local,
                        supports_persistent_ids = excluded.supports_persistent_ids,
                        last_seen_at = excluded.last_seen_at
                    """,
                arguments: [
                    record.id, record.mountPoint, record.name, record.isLocal,
                    record.supportsPersistentIDs,
                    record.firstSeenAt.timeIntervalSince1970,
                    record.lastSeenAt.timeIntervalSince1970,
                ]
            )
        }
    }

    /// Records a dropped root folder, and returns the identity of that
    /// location — which may not be the `id` passed in.
    ///
    /// **Idempotent on `(volumeID, path)`.** A root *is* its location, so
    /// registering the same folder twice is the same root, and the passed-in
    /// `id` is used only when the location is genuinely new. Without this a
    /// scanner minting a fresh `RootID` per scan would create a parallel root
    /// row for the same folder, and since tier-1 identity keys on
    /// `(rootID, relativePath)`, every file in it would resolve `.new` — the
    /// "a rescan is nearly free" property, quietly gone. It also means two
    /// projects that add the same folder share its files rather than
    /// duplicating them.
    ///
    /// Passing an `id` that already exists at a *different* path is the relink
    /// case: the root keeps its identity and moves. `addedAt` survives either
    /// way — the date the user added a folder is theirs, not a scan artefact.
    @discardableResult
    public func registerRoot(
        id: RootID = RootID(),
        volumeID: VolumeID,
        path: String,
        displayName: String? = nil,
        bookmark: Data? = nil
    ) async throws -> RootID {
        let normalized = Self.normalizedRootPath(path)
        let addedAt = clock().timeIntervalSince1970
        return try await pool.write { db in
            if let existing = try RootID.fetchOne(
                db,
                sql: "SELECT id FROM root WHERE volume_id = ? AND path = ?",
                arguments: [volumeID, normalized]
            ) {
                try db.execute(
                    sql: """
                        UPDATE root SET
                            display_name = COALESCE(?, display_name),
                            bookmark = COALESCE(?, bookmark)
                        WHERE id = ?
                        """,
                    arguments: [displayName, bookmark, existing]
                )
                return existing
            }

            try db.execute(
                sql: """
                    INSERT INTO root (id, volume_id, path, display_name, bookmark, added_at, last_scanned_at)
                    VALUES (?, ?, ?, ?, ?, ?, NULL)
                    ON CONFLICT(id) DO UPDATE SET
                        volume_id = excluded.volume_id,
                        path = excluded.path,
                        display_name = COALESCE(excluded.display_name, root.display_name),
                        bookmark = COALESCE(excluded.bookmark, root.bookmark)
                    """,
                arguments: [id, volumeID, normalized, displayName, bookmark, addedAt]
            )
            return id
        }
    }

    /// A folder the library already knows, at a new place.
    ///
    /// For a share remounted somewhere else — the same NAS over SMB at
    /// `/Volumes/share` and later over NFS under the home folder. Every file
    /// keeps its id, and with it its rating, note, capture date, log decision
    /// and project memberships: only where the folder is changes. Files store
    /// paths relative to their root, so this is one root row and the files'
    /// volume, in one transaction.
    ///
    /// - Throws: `RelinkError.locationTaken` when the new place is already a
    ///   different folder in the library. Merging two roots is a decision about
    ///   which copy of every file wins, and not one to make silently.
    public func relinkRoot(_ id: RootID, to path: String, on volume: VolumeTraits) async throws {
        try await registerVolume(volume)
        let normalized = Self.normalizedRootPath(path)
        try await pool.write { db in
            if let other = try RootID.fetchOne(
                db,
                sql: "SELECT id FROM root WHERE volume_id = ? AND path = ? AND id != ?",
                arguments: [volume.id, normalized, id]
            ) {
                throw RelinkError.locationTaken(other)
            }
            try db.execute(
                sql: "UPDATE root SET volume_id = ?, path = ? WHERE id = ?",
                arguments: [volume.id, normalized, id]
            )
            guard db.changesCount == 1 else { throw RelinkError.unknownRoot }
            try db.execute(
                sql: "UPDATE file SET volume_id = ? WHERE root_key = (SELECT key FROM root WHERE id = ?)",
                arguments: [volume.id, id]
            )
        }
    }

    /// The identity already registered for a location, if any.
    public func rootID(forPath path: String, volumeID: VolumeID) async throws -> RootID? {
        let normalized = Self.normalizedRootPath(path)
        return try await pool.read { db in
            try RootID.fetchOne(
                db,
                sql: "SELECT id FROM root WHERE volume_id = ? AND path = ?",
                arguments: [volumeID, normalized]
            )
        }
    }

    /// Canonicalises a root path so that `/Trip`, `/Trip/` and `/Users/../Trip`
    /// are one location rather than three roots holding the same files.
    static func normalizedRootPath(_ path: String) -> String {
        var result = URL(filePath: path).standardizedFileURL.path(percentEncoded: false)
        while result.count > 1, result.hasSuffix("/") { result.removeLast() }
        return result
    }
}

// MARK: - Presence

extension LibraryDatabase {
    /// The unguarded primitive. Deliberately **internal**: marking files
    /// missing without first establishing that the volume is mounted and the
    /// scan was complete is the single most user-alarming thing this module can
    /// do, so the only public routes are `reconcile(_:volumeState:)` and
    /// `markFilesDeleted(_:volumesConfirmedMounted:)`, both of which require the
    /// caller to state what they have confirmed.
    ///
    /// Rows are marked, never deleted: project membership must not vanish
    /// underneath the user, and the ratings hang off these rows.
    func markFilesMissing(_ ids: [FileID]) async throws {
        guard !ids.isEmpty else { return }
        let timestamp = clock().timeIntervalSince1970
        try await pool.write { db in
            let placeholders = databaseQuestionMarks(count: ids.count)
            try db.execute(
                sql: """
                    UPDATE file SET missing_since = ?
                    WHERE id IN (\(placeholders)) AND missing_since IS NULL
                    """,
                arguments: StatementArguments([timestamp] + ids.map { $0.databaseValue })
            )
        }
    }

    /// A row whose content matches a digest and that the library still
    /// believes is present where it recorded it.
    ///
    /// Handed out rather than judged here: deciding whether that belief still
    /// holds means touching the filesystem, and this module never does. A stat
    /// inside the matcher's write transaction would hold SQLite's single
    /// writer open across an SMB round trip, which is the same reason hashing
    /// happens outside it.
    public struct ContentMatch: Sendable, Hashable {
        public var fileID: FileID
        public var volumeID: VolumeID
        /// Where the library last saw the file.
        public var url: URL
        /// The root's own recorded location. Whether *this* is reachable, not
        /// whether the file is, separates an unplugged volume from a file that
        /// left one.
        public var rootURL: URL
    }

    /// Present rows matching these digests, for a caller deciding whether a
    /// freshly hashed file is a newcomer or one of these having moved.
    public func presentFiles(matching keys: [ContentKey]) async throws -> [ContentKey: [ContentMatch]] {
        guard !keys.isEmpty else { return [:] }
        let byAlgorithm = Dictionary(grouping: Set(keys), by: \.algorithm)
        return try await pool.read { db in
            var result: [ContentKey: [ContentMatch]] = [:]
            for (algorithm, group) in byAlgorithm {
                let digests = group.map(\.digest)
                let rows = try Row.fetchAll(
                    db,
                    sql: """
                        SELECT f.id AS id, f.volume_id AS volume_id,
                               f.relative_path AS relative_path, f.content_hash AS content_hash,
                               rt.path AS root_path
                        FROM file f JOIN root rt ON rt.key = f.root_key
                        WHERE f.missing_since IS NULL
                          AND f.hash_algo_version = ?
                          AND f.content_hash IN (\(databaseQuestionMarks(count: digests.count)))
                        """,
                    arguments: StatementArguments(
                        [algorithm.rawValue.databaseValue] + digests.map { $0.databaseValue }
                    )
                )
                for row in rows {
                    guard let id: FileID = row["id"],
                          let volumeID: VolumeID = row["volume_id"],
                          let relativePath: String = row["relative_path"],
                          let rootPath: String = row["root_path"],
                          let digest: Data = row["content_hash"]
                    else { continue }
                    let rootURL = URL(fileURLWithPath: rootPath)
                    result[ContentKey(algorithm: algorithm, digest: digest), default: []].append(
                        ContentMatch(
                            fileID: id, volumeID: volumeID,
                            url: rootURL.appending(path: relativePath), rootURL: rootURL
                        )
                    )
                }
            }
            return result
        }
    }

    public func missingFileIDs() async throws -> [FileID] {
        try await pool.read { db in
            try FileID.fetchAll(db, sql: "SELECT id FROM file WHERE missing_since IS NOT NULL")
        }
    }
}

// MARK: - Outstanding work

extension LibraryDatabase {
    /// Which of these files still need Pass B.
    ///
    /// Derived from storage rather than from a per-file `FileResolution`, and
    /// that is the point: a metadata row is valid only while the `source_*`
    /// columns still describe the file, so this answers correctly however the
    /// file arrived — new, changed, moved, or moved *and* changed, which is the
    /// one case a single resolution verdict cannot express. Schedule from this,
    /// not from the enum, and Pass B can never be skipped for a file that needs it.
    public func filesNeedingMetadata(among ids: [FileID]) async throws -> [FileID] {
        guard !ids.isEmpty else { return [] }
        return try await pool.read { db in
            let placeholders = databaseQuestionMarks(count: ids.count)
            return try FileID.fetchAll(
                db,
                sql: """
                    SELECT f.id FROM file f
                    LEFT JOIN file_metadata m
                        ON m.file_key = f.key
                        AND m.source_size = f.size
                        AND m.source_modification_date IS f.modification_date
                    WHERE f.id IN (\(placeholders)) AND m.file_key IS NULL
                    """,
                arguments: StatementArguments(ids.map { $0.databaseValue })
            )
        }
    }
}

// MARK: - Metadata

extension LibraryDatabase {
    /// Stores Pass B output for a file, snapshotting the file state it was read
    /// from so the row can later be recognised as stale.
    ///
    /// Gamma is deliberately not part of this. Pass B produces *evidence* — a
    /// transfer function tag, primaries, bit depth, make and model — and every
    /// conclusion drawn from that evidence is policy with exactly one
    /// implementation, in the media layer, because the same facts read
    /// differently per vendor: Sony, Panasonic and Canon all tag log footage
    /// with a Rec.709 transfer, so a tag lookup that concluded "not log" would
    /// quietly mark real log footage as ordinary and store a verdict that stops
    /// anything looking again. Conclusions arrive through
    /// `recordLogAssessment(_:for:)`.
    public func storeMetadata(_ metadata: FileMetadata, for fileID: FileID) async throws {
        try await storeMetadata([(fileID, metadata)])
    }

    /// The batch form Pass B should use: one transaction for a run of
    /// outcomes rather than one per file. The commit is cheap; what is not is
    /// that every commit touching `file_metadata` wakes the grid's observation
    /// for another full fetch, so ten thousand commits meant ten thousand grid
    /// fetches. PLAN.md: "one transaction per batch rather than autocommitting
    /// per row".
    public func storeMetadata(_ batch: [(fileID: FileID, metadata: FileMetadata)]) async throws {
        guard !batch.isEmpty else { return }
        let timestamp = clock()
        try await pool.write { db in
            for (fileID, metadata) in batch {
                // By `id`, spelled out: `key: fileID` would bind the UUID against
                // the integer primary key, find nothing, and skip the row silently.
                guard let file = try FileRecord.fetchOne(db, key: ["id": fileID]), let fileKey = file.key
                else { continue }
                let record = FileMetadataRecord(
                    fileKey: fileKey,
                    metadata: metadata,
                    source: file,
                    extractedAt: timestamp
                )
                try record.upsert(db)
            }
        }
    }

    /// Reads metadata for a set of files, returning only rows that still
    /// describe the file as it is now. A stale row reads as absent, so callers
    /// never see metadata belonging to superseded content.
    public func metadata(for ids: [FileID]) async throws -> [FileID: FileMetadata] {
        guard !ids.isEmpty else { return [:] }
        let unique = Array(Set(ids))
        return try await pool.read { db in
            // No log detection is attached here, deliberately. A gamma
            // conclusion is not metadata read off the file — it is a judgement
            // with its own precedence, its own writer and three states, and
            // `LogDetection?` can express only two of them. `logAssessments(for:)`
            // is the read that can. Leaving a half-answer on `FileMetadata` is
            // how the "not log" / "not looked" ambiguity gets reintroduced.
            var result: [FileID: FileMetadata] = [:]
            result.reserveCapacity(unique.count)
            for chunk in stride(from: 0, to: unique.count, by: 400).map({ unique[$0..<min($0 + 400, unique.count)] }) {
                let placeholders = databaseQuestionMarks(count: chunk.count)
                let arguments = StatementArguments(chunk.map { $0.databaseValue })
                let rows = try Row.fetchAll(
                    db,
                    sql: """
                        SELECT f.id AS file_uuid, m.* FROM file f
                        JOIN file_metadata m
                            ON m.file_key = f.key
                            AND m.source_size = f.size
                            AND m.source_modification_date IS f.modification_date
                        WHERE f.id IN (\(placeholders))
                        """,
                    arguments: arguments
                )
                for row in rows {
                    guard let id: FileID = row["file_uuid"], result[id] == nil else { continue }
                    result[id] = try FileMetadataRecord(row: row).metadata
                }
            }
            return result
        }
    }
}

// MARK: - Ratings

extension LibraryDatabase {
    public func setRating(_ rating: Rating, for fileID: FileID) async throws {
        let updatedAt = clock().timeIntervalSince1970
        try await pool.write { db in
            let fileKey = try Self.requireFileKey(fileID, in: db)
            try db.execute(
                sql: """
                    INSERT INTO rating (file_key, stars, is_rejected, label, updated_at,
                                        sidecar_modification_date, sidecar_written_at)
                    VALUES (?, ?, ?, ?, ?, NULL, NULL)
                    ON CONFLICT(file_key) DO UPDATE SET
                        stars = excluded.stars,
                        is_rejected = excluded.is_rejected,
                        label = excluded.label,
                        updated_at = excluded.updated_at
                    """,
                arguments: [fileKey, rating.stars, rating.isRejected, rating.label, updatedAt]
            )
        }
    }

    public func ratings(for ids: [FileID]) async throws -> [FileID: Rating] {
        guard !ids.isEmpty else { return [:] }
        return try await pool.read { db in
            let placeholders = databaseQuestionMarks(count: ids.count)
            let rows = try Row.fetchAll(
                db,
                sql: """
                    SELECT f.id AS file_uuid, r.* FROM file f JOIN rating r ON r.file_key = f.key
                    WHERE f.id IN (\(placeholders))
                    """,
                arguments: StatementArguments(ids.map { $0.databaseValue })
            )
            var result: [FileID: Rating] = [:]
            for row in rows {
                guard let id: FileID = row["file_uuid"], result[id] == nil else { continue }
                result[id] = try RatingRecord(row: row).rating
            }
            return result
        }
    }

    /// Updates `file_metadata.external_rating` and `external_label` from `.xmp`
    /// sidecars read during a scan, without touching the user's `rating` rows.
    ///
    /// A nil rating/label from a sidecar clears the sidecar's previous external
    /// value only when the sidecar actually exists and was read (callers pass
    /// entries only for files whose sidecar was read).
    public func reconcileSidecarRatings(
        _ entries: [(fileID: FileID, rating: Int?, label: String?)]
    ) async throws {
        guard !entries.isEmpty else { return }
        try await pool.write { db in
            for entry in entries {
                guard let fileKey = try Self.fileKey(entry.fileID, in: db) else { continue }
                let normalizedLabel = entry.label.flatMap { ColorLabel(xmpLabel: $0)?.xmpName ?? $0 }
                try db.execute(
                    sql: """
                        UPDATE file_metadata
                        SET external_rating = ?, external_label = ?
                        WHERE file_key = ?
                        """,
                    arguments: [entry.rating, normalizedLabel, fileKey]
                )
            }
        }
    }

    /// Bulk-applies imported ratings and/or color labels (e.g. from a Capture
    /// One catalog) into the `rating` table.
    ///
    /// - Parameters:
    ///   - overwriteRatings: When false, leaves existing Mirume star/reject
    ///     ratings alone and fills only unrated files.
    ///   - overwriteLabels: When false, leaves existing Mirume color labels
    ///     alone and fills only unlabeled files.
    /// - Returns: Number of files whose rating or label row was created or updated.
    @discardableResult
    public func applyImportedRatings(
        _ entries: [(fileID: FileID, rating: Rating)],
        overwriteRatings: Bool = false,
        overwriteLabels: Bool = false
    ) async throws -> Int {
        guard !entries.isEmpty else { return 0 }
        let updatedAt = clock().timeIntervalSince1970
        return try await pool.write { db in
            var changed = 0
            for entry in entries {
                let incomingStars = entry.rating.stars
                let incomingRejected = entry.rating.isRejected
                let incomingLabel = entry.rating.colorLabel?.xmpName ?? entry.rating.label
                guard incomingStars != nil || incomingRejected || incomingLabel != nil else { continue }
                guard let fileKey = try Self.fileKey(entry.fileID, in: db) else { continue }

                let existing = try Row.fetchOne(
                    db,
                    sql: "SELECT stars, is_rejected, label FROM rating WHERE file_key = ?",
                    arguments: [fileKey]
                )
                if let existing {
                    let curStars: Int? = existing["stars"]
                    let curRejected: Bool = existing["is_rejected"] ?? false
                    let curLabel: String? = existing["label"]

                    let hasCurRating = curStars != nil || curRejected
                    let hasIncomingRating = incomingStars != nil || incomingRejected
                    let nextStars = (overwriteRatings && hasIncomingRating) || (!hasCurRating && hasIncomingRating)
                        ? incomingStars : curStars
                    let nextRejected = (overwriteRatings && hasIncomingRating) || (!hasCurRating && hasIncomingRating)
                        ? incomingRejected : curRejected

                    let nextLabel: String? = if let incomingLabel, overwriteLabels || curLabel == nil {
                        incomingLabel
                    } else {
                        curLabel
                    }

                    if nextStars != curStars || nextRejected != curRejected || nextLabel != curLabel {
                        try db.execute(
                            sql: """
                                UPDATE rating
                                SET stars = ?, is_rejected = ?, label = ?, updated_at = ?
                                WHERE file_key = ?
                                """,
                            arguments: [nextStars, nextRejected, nextLabel, updatedAt, fileKey]
                        )
                        changed += 1
                    }
                } else {
                    try db.execute(
                        sql: """
                            INSERT INTO rating (file_key, stars, is_rejected, label, updated_at,
                                                sidecar_modification_date, sidecar_written_at)
                            VALUES (?, ?, ?, ?, ?, NULL, NULL)
                            """,
                        arguments: [fileKey, incomingStars, incomingRejected, incomingLabel, updatedAt]
                    )
                    changed += 1
                }
            }
            return changed
        }
    }
}

/// `?, ?, ?` for an `IN` clause. SQLite's variable limit is far above our batch
/// size of ~256, so binding the list is safe and keeps the values out of the SQL.
func databaseQuestionMarks(count: Int) -> String {
    Array(repeating: "?", count: count).joined(separator: ", ")
}

/// Why a folder could not be moved to a new place.
public enum RelinkError: Error, Equatable {
    /// The new place is already this other folder in the library.
    case locationTaken(RootID)
    case unknownRoot
}
