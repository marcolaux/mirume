import Foundation
import GRDB
import MirumeCore

/// Albums that exist in `library.sqlite` and nowhere else — the library-wide
/// local albums, working with no Immich account. Membership is file-level:
/// virtual copies ride the file's membership, and a file observed gone stays
/// a member, exactly like its Immich counterpart holds members a local walk
/// has not reached.
///
/// One write transaction per command, in `replaceImmichAlbumMembership`'s
/// pattern; observations are `trackingConstantRegion`, so a busy scan re-runs
/// the query on a reader instead of in the writer's lane.
public enum AlbumError: Error, Equatable {
    /// A blank album name is not an album.
    case emptyName
}

extension LibraryDatabase {

    // MARK: - Reading

    /// Every local album with its member count, oldest first, then by name.
    public func observeAlbums() -> AsyncValueObservation<[LibraryAlbum]> {
        ValueObservation
            .trackingConstantRegion { db in try Self.albums(in: db) }
            .values(in: pool)
    }

    public func albums() async throws -> [LibraryAlbum] {
        try await pool.read { db in try Self.albums(in: db) }
    }

    fileprivate static func albums(in db: Database) throws -> [LibraryAlbum] {
        let rows = try Row.fetchAll(
            db,
            sql: """
                SELECT a.id, a.name, a.created_at, a.external_id,
                       g.id AS parent_id, COUNT(m.file_key) AS member_count
                FROM album a
                LEFT JOIN album_group g ON g.key = a.parent_key
                LEFT JOIN album_member m ON m.album_key = a.key
                GROUP BY a.key
                ORDER BY a.created_at, a.name, a.id
                """
        )
        return rows.compactMap { row in
            guard
                let id: AlbumID = row["id"],
                let name: String = row["name"],
                let createdAt: Double = row["created_at"]
            else { return nil }
            let parentID: AlbumGroupID? = row["parent_id"]
            let externalID: String? = row["external_id"]
            return LibraryAlbum(
                id: id, name: name, createdAt: Date(timeIntervalSince1970: createdAt),
                memberCount: row["member_count"] ?? 0,
                parentID: parentID,
                externalID: externalID
            )
        }
    }

    /// The album's members, as file ids. An empty album answers an empty set —
    /// a real answer, not the absence of a selection, so a collection scope
    /// resolved from it shows nothing rather than everything.
    public func fileIDs(inAlbum id: AlbumID) async throws -> Set<FileID> {
        try await pool.read { db in
            Set(try FileID.fetchAll(
                db,
                sql: """
                    SELECT f.id FROM album a
                    JOIN album_member m ON m.album_key = a.key
                    JOIN file f ON f.key = m.file_key
                    WHERE a.id = ?
                    """,
                arguments: [id]
            ))
        }
    }

    // MARK: - Album commands

    /// Creates an album. Names are trimmed at the edges; a blank name errors
    /// rather than minting one. Duplicate names are allowed, like Immich's.
    /// The first member count is known without asking: there is none.
    @discardableResult
    public func createAlbum(name: String, parentID: AlbumGroupID? = nil) async throws -> LibraryAlbum {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { throw AlbumError.emptyName }
        let now = clock()
        let id = AlbumID()
        try await pool.write { db in
            let parentKey = try parentID.flatMap { try Self.albumGroupKey(for: $0, in: db) }
            try AlbumRecord(
                key: nil, id: id, name: trimmed, parentKey: parentKey, externalID: nil, createdAt: now
            ).insert(db)
        }
        return LibraryAlbum(id: id, name: trimmed, createdAt: now, memberCount: 0, parentID: parentID)
    }

    /// Idempotently creates or updates a local album keyed by `externalID`
    /// (e.g. `c1:<ZUUID>`), returning its `AlbumID` and whether it was newly created.
    @discardableResult
    public func upsertAlbum(
        externalID: String,
        name: String,
        parentID: AlbumGroupID? = nil
    ) async throws -> (id: AlbumID, created: Bool) {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { throw AlbumError.emptyName }
        let now = clock()
        return try await pool.write { db in
            let parentKey = try parentID.flatMap { try Self.albumGroupKey(for: $0, in: db) }
            if let existingID = try AlbumID.fetchOne(
                db,
                sql: "SELECT id FROM album WHERE external_id = ?",
                arguments: [externalID]
            ) {
                try db.execute(
                    sql: "UPDATE album SET name = ?, parent_key = ? WHERE id = ?",
                    arguments: [trimmed, parentKey, existingID]
                )
                return (existingID, false)
            }
            let id = AlbumID()
            try AlbumRecord(
                key: nil, id: id, name: trimmed, parentKey: parentKey, externalID: externalID, createdAt: now
            ).insert(db)
            return (id, true)
        }
    }

    /// Moves a local album into a group (or to the top level when `parentID` is nil).
    public func setAlbumParent(_ id: AlbumID, parentID: AlbumGroupID?) async throws {
        try await pool.write { db in
            let parentKey = try parentID.flatMap { try Self.albumGroupKey(for: $0, in: db) }
            try db.execute(
                sql: "UPDATE album SET parent_key = ? WHERE id = ?",
                arguments: [parentKey, id]
            )
        }
    }

    /// Renames the album, trimming as `createAlbum` does.
    ///
    /// - Throws: `AlbumError.emptyName` for a blank name.
    public func renameAlbum(_ id: AlbumID, to name: String) async throws {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { throw AlbumError.emptyName }
        try await pool.write { db in
            try db.execute(sql: "UPDATE album SET name = ? WHERE id = ?", arguments: [trimmed, id])
        }
    }

    /// Removes the album — the container only. Nothing happens to the files.
    ///
    /// The confirmation is the caller's to ask for; this layer is
    /// unconditional on purpose, because local albums have no permission
    /// model to negotiate.
    public func deleteAlbum(_ id: AlbumID) async throws {
        try await pool.write { db in
            try db.execute(sql: "DELETE FROM album WHERE id = ?", arguments: [id])
            try Self.notifyAlbumMembersChanged(in: db)
        }
    }

    /// Adds files to the album, and returns how many rows it actually added —
    /// the banner's "Added 2" is the moved rows, not the selection's size.
    /// Idempotent: already-members are not changes. One transaction.
    @discardableResult
    public func addFiles(_ fileIDs: [FileID], toAlbum id: AlbumID) async throws -> Int {
        guard !fileIDs.isEmpty else { return 0 }
        return try await pool.write { db in
            var added = 0
            let albumKey = try Self.requireAlbumKey(id, in: db)
            let statement = try db.cachedStatement(
                sql: "INSERT OR IGNORE INTO album_member (album_key, file_key) VALUES (?, ?)"
            )
            for fileID in fileIDs {
                try statement.execute(arguments: [albumKey, try Self.requireFileKey(fileID, in: db)])
                added += db.changesCount
            }
            try Self.notifyAlbumMembersChanged(in: db)
            return added
        }
    }

    /// Removes files from the album, returning how many rows that actually
    /// moved. Again the container only: the files are nowhere near this write.
    @discardableResult
    public func removeFiles(_ fileIDs: [FileID], fromAlbum id: AlbumID) async throws -> Int {
        guard !fileIDs.isEmpty else { return 0 }
        return try await pool.write { db in
            var removed = 0
            for chunk in stride(from: 0, to: fileIDs.count, by: 400).map({ fileIDs[$0..<min($0 + 400, fileIDs.count)] }) {
                try db.execute(
                    sql: """
                        DELETE FROM album_member
                        WHERE album_key = (SELECT key FROM album WHERE id = ?)
                          AND file_key IN (SELECT key FROM file WHERE id IN (\(databaseQuestionMarks(count: chunk.count))))
                        """,
                    arguments: StatementArguments([id.databaseValue] + chunk.map(\.databaseValue))
                )
                removed += db.changesCount
            }
            try Self.notifyAlbumMembersChanged(in: db)
            return removed
        }
    }

    /// `album_member` is `WITHOUT ROWID`, and SQLite's update hook, which is how
    /// an observation notices a write, does not fire for those tables. A grid
    /// browsing an album reads the table directly, so it has to be told.
    private static func notifyAlbumMembersChanged(in db: Database) throws {
        try db.notifyChanges(in: Table("album_member"))
    }
}