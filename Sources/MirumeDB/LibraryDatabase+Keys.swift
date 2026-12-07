import Foundation
import GRDB
import MirumeCore

// UUIDs are the identities every other module speaks; integer keys are how this
// database references its own rows. Public APIs keep taking `FileID` and friends,
// and the translation happens here, inside the transaction that needs it.
//
// **An insert must never bind a subquery that might be NULL to a key column.**
// `INSERT INTO rating (file_key, …) VALUES ((SELECT key FROM file WHERE id = ?), …)`
// with an unknown id binds NULL to an `INTEGER PRIMARY KEY`, which SQLite answers
// by assigning the next rowid, and that can be another file's key: the rating
// lands on the wrong photo with no error. So a write resolves the key first, and
// an unknown id fails the way the old foreign key on `file_id` did.

extension LibraryDatabase {
    /// The key of a file, or nil when it is not in the library.
    static func fileKey(_ id: FileID, in db: Database) throws -> Int64? {
        try Int64.fetchOne(db.cachedStatement(sql: "SELECT key FROM file WHERE id = ?"), arguments: [id])
    }

    /// The key of a file a write is about to reference.
    ///
    /// - Throws: a foreign key `DatabaseError` when the file is not in the
    ///   library, exactly what referencing it by UUID used to raise.
    static func requireFileKey(_ id: FileID, in db: Database) throws -> Int64 {
        guard let key = try fileKey(id, in: db) else { throw noSuchRow("file", id.rawValue) }
        return key
    }

    static func rootKey(_ id: RootID, in db: Database) throws -> Int64? {
        try Int64.fetchOne(db.cachedStatement(sql: "SELECT key FROM root WHERE id = ?"), arguments: [id])
    }

    static func requireRootKey(_ id: RootID, in db: Database) throws -> Int64 {
        guard let key = try rootKey(id, in: db) else { throw noSuchRow("root", id.rawValue) }
        return key
    }

    static func requireAlbumKey(_ id: AlbumID, in db: Database) throws -> Int64 {
        guard let key = try Int64.fetchOne(
            db.cachedStatement(sql: "SELECT key FROM album WHERE id = ?"), arguments: [id]
        ) else { throw noSuchRow("album", id.rawValue) }
        return key
    }

    private static func noSuchRow(_ table: String, _ id: UUID) -> DatabaseError {
        DatabaseError(
            resultCode: .SQLITE_CONSTRAINT_FOREIGNKEY,
            message: "FOREIGN KEY constraint failed: no \(table) with id \(id.uuidString)"
        )
    }
}
