import Foundation
import GRDB
import MirumeCore

// Camera cards (PLAN.md, "Card importer and Move"). A card is an ordinary root,
// so ratings, edits, thumbnails and identity need no second path. What this adds
// is the fact that its volume is a card, which has to outlive the card being
// ejected: an offline card still shows as one, and still refuses sidecars.

/// One file on a card, as an import needs it.
public struct CardFile: Sendable, Hashable, Identifiable {
    public var id: FileID
    public var relativePath: String
    public var filename: String
    public var kind: MediaKind
    public var size: Int64
    public var modificationDate: Date?
    public var captureDate: Date?
    public var hasFingerprint: Bool
    /// The same bytes are already in the library, somewhere other than a card.
    public var isImported: Bool

    public init(
        id: FileID, relativePath: String, filename: String, kind: MediaKind, size: Int64,
        modificationDate: Date? = nil, captureDate: Date? = nil,
        hasFingerprint: Bool = false, isImported: Bool = false
    ) {
        self.id = id
        self.relativePath = relativePath
        self.filename = filename
        self.kind = kind
        self.size = size
        self.modificationDate = modificationDate
        self.captureDate = captureDate
        self.hasFingerprint = hasFingerprint
        self.isImported = isImported
    }
}

extension LibrarySource {
    /// This source is a whole card, rather than a folder that happens to be on
    /// one. A folder on a card stays an ordinary source, but it still gets no
    /// sidecars, because the gate works on the volume.
    public var isCard: Bool {
        volume.isCard
            && LibraryDatabase.normalizedRootPath(url.path(percentEncoded: false))
                == LibraryDatabase.normalizedRootPath(volume.mountPoint.path(percentEncoded: false))
    }
}

extension LibraryDatabase {
    /// Records that a volume the library already knows is a card, mounted here.
    ///
    /// A volume the library has never seen is left alone: inserting a card
    /// writes nothing until the user opens it.
    ///
    /// When a card comes back at a different path, its roots follow. Two cards
    /// with one name mount as `/Volumes/LUMIX` and `/Volumes/LUMIX 1`, depending
    /// on which went in first, and a root left at the old path would be a second
    /// set of files on the next scan, without their ratings or edits.
    ///
    /// Writes only when something changed. The sidebar observes these tables,
    /// so an unconditional write would wake it on every mount.
    public func noteCardMounted(_ traits: VolumeTraits) async throws {
        let mountPoint = Self.normalizedRootPath(traits.mountPoint.path(percentEncoded: false))
        let timestamp = clock().timeIntervalSince1970
        try await pool.write { db in
            // First, and for an unknown card too: the card now in the slot may
            // not be opened for a while, and the other's rows must not read it.
            try Self.displaceOtherCards(at: mountPoint, keeping: traits.id, in: db)

            guard let volume = try Row.fetchOne(
                db,
                sql: "SELECT mount_point, is_card FROM volume WHERE id = ?",
                arguments: [traits.id]
            ) else { return }
            let stored: String = volume["mount_point"]
            let isCard: Bool = volume["is_card"]
            let previous = Self.normalizedRootPath(stored)
            guard previous != mountPoint || !isCard else { return }

            if previous != mountPoint {
                try Self.moveRoots(of: traits.id, from: previous, to: mountPoint, in: db)
            }
            try db.execute(
                sql: "UPDATE volume SET mount_point = ?, is_card = 1, last_seen_at = ? WHERE id = ?",
                arguments: [mountPoint, timestamp, traits.id]
            )
        }
    }

    /// Moves every other card out of the path this one just took.
    ///
    /// Cameras give their cards the same few names, so while card A is ejected,
    /// card B can mount at A's `/Volumes/LUMIX`. A's rows would then point at B's
    /// files: its `P1000001.RW2` could be thumbnailed from B's photo with that
    /// name and cached under A's file. Pointing A's roots at a path that cannot
    /// exist makes every read of them fail the way an offline file should, at
    /// every read site at once. `noteCardMounted` puts them back when A returns.
    private static func displaceOtherCards(at mountPoint: String, keeping id: VolumeID, in db: Database) throws {
        for volume in try Row.fetchAll(
            db,
            sql: "SELECT id, mount_point FROM volume WHERE is_card = 1 AND id != ?",
            arguments: [id]
        ) {
            let other: VolumeID = volume["id"]
            let stored: String = volume["mount_point"]
            let previous = normalizedRootPath(stored)
            guard previous == mountPoint else { continue }
            let displaced = "/Volumes/.mirume-offline/\(UUID().uuidString)"
            try moveRoots(of: other, from: previous, to: displaced, in: db)
            try db.execute(
                sql: "UPDATE volume SET mount_point = ? WHERE id = ?",
                arguments: [displaced, other]
            )
        }
    }

    private static func moveRoots(
        of volume: VolumeID, from previous: String, to mountPoint: String, in db: Database
    ) throws {
        for root in try Row.fetchAll(
            db,
            sql: "SELECT id, path FROM root WHERE volume_id = ?",
            arguments: [volume]
        ) {
            let id: RootID = root["id"]
            let path: String = root["path"]
            guard path == previous || path.hasPrefix(previous + "/") else { continue }
            try db.execute(
                sql: "UPDATE root SET path = ? WHERE id = ?",
                arguments: [mountPoint + path.dropFirst(previous.count), id]
            )
        }
    }

    /// Every file a card holds, with what an import needs to know about each.
    public func cardFiles(in rootID: RootID) async throws -> [CardFile] {
        try await pool.read { db in
            try Row.fetchAll(
                db,
                sql: """
                    SELECT f.id, f.relative_path, f.filename, f.kind, f.size, f.modification_date,
                           f.content_hash IS NOT NULL AS has_fingerprint,
                           m.capture_date,
                           \(Self.isImportedSQL) AS is_imported
                    FROM file f
                    LEFT JOIN file_metadata m ON m.file_key = f.key
                    WHERE f.root_key = (SELECT key FROM root WHERE id = ?) AND f.missing_since IS NULL
                    """,
                arguments: [rootID]
            ).compactMap { row -> CardFile? in
                guard let id: FileID = row["id"], let kind = MediaKind(rawValue: row["kind"]) else { return nil }
                return CardFile(
                    id: id,
                    relativePath: row["relative_path"],
                    filename: row["filename"],
                    kind: kind,
                    size: row["size"],
                    modificationDate: (row["modification_date"] as Double?).map(Date.init(timeIntervalSince1970:)),
                    captureDate: (row["capture_date"] as Double?).map(Date.init(timeIntervalSince1970:)),
                    hasFingerprint: row["has_fingerprint"],
                    isImported: row["is_imported"]
                )
            }
        }
    }

    /// The card's files already safe somewhere else, for the grid to mark.
    public func importedCardFiles(in rootID: RootID) async throws -> Set<FileID> {
        try await pool.read { db in
            Set(try FileID.fetchAll(
                db,
                sql: "SELECT f.id FROM file f WHERE f.root_key = (SELECT key FROM root WHERE id = ?) AND \(Self.isImportedSQL)",
                arguments: [rootID]
            ))
        }
    }

    /// Of `ids`, the files whose bytes are already in the library *outside*
    /// `ids` — present, and not on a card.
    ///
    /// For an import session (PLAN.md, "Import sessions"), whose files sit on
    /// ordinary disks: two copies of one shot dropped into the same session
    /// must not each count the other as imported, which `cardFiles(in:)`'s
    /// rule would do, since it only leaves out the file itself.
    public func filesAlreadyImported(_ ids: Set<FileID>) async throws -> Set<FileID> {
        guard !ids.isEmpty else { return [] }
        let list = Self.jsonIDList(ids)
        return try await pool.read { db in
            Set(try FileID.fetchAll(
                db,
                sql: """
                    SELECT f.id FROM file f
                    WHERE f.id IN (SELECT value FROM json_each(?))
                      AND f.content_hash IS NOT NULL AND EXISTS (
                        SELECT 1 FROM file o JOIN volume v ON v.id = o.volume_id
                        WHERE o.hash_algo_version = f.hash_algo_version AND o.content_hash = f.content_hash
                          AND o.id NOT IN (SELECT value FROM json_each(?))
                          AND o.missing_since IS NULL AND v.is_card = 0)
                    """,
                arguments: [list, list]
            ))
        }
    }

    /// The same bytes in a file that is present and not on a card. A copy on a
    /// disk that is unplugged still counts: being offline is not being gone.
    private static let isImportedSQL = """
        (f.content_hash IS NOT NULL AND EXISTS (
            SELECT 1 FROM file o JOIN volume v ON v.id = o.volume_id
            WHERE o.hash_algo_version = f.hash_algo_version AND o.content_hash = f.content_hash
              AND o.id != f.id AND o.missing_since IS NULL AND v.is_card = 0))
        """

    /// Gives a copy everything said about the file it was copied from: rating,
    /// note, edit, snapshots, virtual copies, tags, albums, log decision and
    /// metadata.
    ///
    /// Anything the copy already has stays, because the copy can be an existing
    /// row that came back. Columns are read from the schema, so a column added
    /// later cannot be silently dropped from an import.
    ///
    /// - Returns: whether the source had metadata, so the caller knows whether
    ///   the copy still needs its file read.
    @discardableResult
    public func carryOver(from source: FileID, to target: FileID) async throws -> Bool {
        try await pool.write { db in
            // Nothing is known about a file that is not here.
            guard let sourceKey = try Self.fileKey(source, in: db) else { return false }
            let targetKey = try Self.requireFileKey(target, in: db)
            for table in ["rating", "file_note", "file_edit", "file_tag", "album_member", "log_detection", "file_metadata"] {
                // A sidecar's dates describe the sidecar beside the card's file.
                try Self.copyRows(
                    of: table, from: sourceKey, to: targetKey,
                    excluding: ["sidecar_modification_date", "sidecar_written_at"], in: db)
            }
            // Validity is checked against the file it describes. The bytes are
            // verified identical, but a generation id belongs to one file.
            try db.execute(
                sql: """
                    UPDATE file_metadata SET (source_size, source_modification_date, source_generation_id) =
                        (SELECT size, modification_date, generation_id FROM file WHERE key = ?)
                    WHERE file_key = ?
                    """,
                arguments: [targetKey, targetKey]
            )
            let hasCopies = try Bool.fetchOne(
                db, sql: "SELECT EXISTS (SELECT 1 FROM virtual_copy WHERE file_key = ?)", arguments: [targetKey]
            ) ?? false
            // Snapshots carry a key of their own, which `copyRows` would
            // collide on; the original's go across under new ids unless the
            // copy already has some.
            let hasSnapshots = try Bool.fetchOne(
                db, sql: "SELECT EXISTS (SELECT 1 FROM edit_snapshot WHERE file_key = ? AND copy_id IS NULL)",
                arguments: [targetKey]
            ) ?? false
            if !hasSnapshots {
                try Self.copySnapshots(from: (sourceKey, nil), to: (targetKey, nil), in: db)
            }
            if !hasCopies {
                let columns = try Self.columns(of: "virtual_copy", excluding: ["id", "file_key"], in: db)
                let list = columns.joined(separator: ", ")
                for copy in try String.fetchAll(
                    db, sql: "SELECT id FROM virtual_copy WHERE file_key = ?", arguments: [sourceKey]
                ) {
                    let newCopy = UUID().uuidString
                    try db.execute(
                        sql: """
                            INSERT INTO virtual_copy (id, file_key, \(list))
                            SELECT ?, ?, \(list) FROM virtual_copy WHERE id = ?
                            """,
                        arguments: [newCopy, targetKey, copy]
                    )
                    try Self.copySnapshots(from: (sourceKey, copy), to: (targetKey, newCopy), in: db)
                }
            }
            return try Bool.fetchOne(
                db, sql: "SELECT EXISTS (SELECT 1 FROM file_metadata WHERE file_key = ?)", arguments: [sourceKey]
            ) ?? false
        }
    }

    /// One version's snapshots onto another version, each under a new id.
    private static func copySnapshots(
        from source: (file: Int64, copy: String?), to target: (file: Int64, copy: String?), in db: Database
    ) throws {
        let rows = try Row.fetchAll(
            db,
            sql: "SELECT name, recipe, created_at FROM edit_snapshot WHERE file_key = ? AND copy_id IS ?",
            arguments: [source.file, source.copy]
        )
        for row in rows {
            try db.execute(
                sql: "INSERT INTO edit_snapshot (id, file_key, copy_id, name, recipe, created_at) VALUES (?, ?, ?, ?, ?, ?)",
                arguments: [UUID().uuidString, target.file, target.copy,
                            row["name"] as String, row["recipe"] as Data?, row["created_at"] as Double]
            )
        }
    }

    private static func columns(of table: String, excluding: Set<String>, in db: Database) throws -> [String] {
        try Row.fetchAll(db, sql: "PRAGMA table_info(\(table))")
            .map { $0["name"] as String }
            .filter { !excluding.contains($0) }
    }

    private static func copyRows(
        of table: String, from source: Int64, to target: Int64, excluding: Set<String>, in db: Database
    ) throws {
        let list = try columns(of: table, excluding: excluding.union(["file_key"]), in: db).joined(separator: ", ")
        try db.execute(
            sql: """
                INSERT OR IGNORE INTO \(table) (file_key, \(list))
                SELECT ?, \(list) FROM \(table) WHERE file_key = ?
                """,
            arguments: [target, source]
        )
    }

    /// Where every known card was last mounted, for the sidecar gate.
    public func cardMountPoints() async throws -> [String] {
        try await pool.read { db in
            // Normalized here: a scan's `registerVolume` stores the mount point
            // as the volume reports it, with its trailing slash.
            try String.fetchAll(db, sql: "SELECT mount_point FROM volume WHERE is_card = 1")
                .map(Self.normalizedRootPath)
        }
    }
}
