import Foundation
import GRDB
import MirumeCore

/// Everything a removal took, in a form that can put it back.
///
/// Rows are captured as column→value maps read from the schema itself rather
/// than as typed records, so a table that gains a column keeps round-tripping
/// without anyone remembering to update this file. That matters more than it
/// looks: the thing being preserved is the user's own work — ratings, capture
/// dates, log decisions — and a silently dropped column is a silently lost
/// rating.
public struct RemovedRecords: Sendable {
    /// Tables in dependency order: a root before the files that reference it,
    /// files before the rows that cascade from them. Restoring walks this
    /// forward, which is why the order is built rather than sorted.
    var tables: [(table: String, rows: [[String: DatabaseValue]])] = []
    /// The files that went, for callers with caches keyed by file id.
    public internal(set) var fileIDs: [FileID] = []
    /// Virtual copies removed on their own, without their files. A file's
    /// copies leaving with it are not listed here; they are part of the file.
    public internal(set) var copyIDs: [VirtualCopyID] = []

    /// Nothing removed: what a removal that failed leaves its caller with.
    public init() {}

    /// Both removals as one, for undoing them together. `other`'s tables go
    /// after this one's, so restoring puts this removal's files back before
    /// anything of `other`'s that hangs off them.
    public func appending(_ other: RemovedRecords) -> RemovedRecords {
        var result = self
        for (table, rows) in other.tables {
            if let index = result.tables.firstIndex(where: { $0.table == table }) {
                result.tables[index].rows += rows
            } else {
                result.tables.append((table, rows))
            }
        }
        result.fileIDs += other.fileIDs
        result.copyIDs += other.copyIDs
        return result
    }

    public var isEmpty: Bool { fileIDs.isEmpty && copyIDs.isEmpty && tables.allSatisfy { $0.rows.isEmpty } }
    public var count: Int { fileIDs.count + copyIDs.count }
}

// MARK: - Removal

/// Taking things *out* of the library.
///
/// Nothing here touches a file on disk, and nothing here can be made to: every
/// statement in this file names one of our own tables (invariant 1). The user
/// removes a folder they no longer want listed; the folder itself is exactly as
/// it was, and dropping it back in re-adds it.
///
/// What a removal really costs is the work the library did *about* those files,
/// which re-adding the folder does not bring back — so every removal hands back
/// a `RemovedRecords` that `restore(_:)` can replay in full.
extension LibraryDatabase {

    /// Tables that hang off `file`, in the order they must be restored.
    /// `log_detection_v2` supersedes `log_detection`; both are carried because
    /// a library migrated mid-life can hold rows in either.
    private static let fileOwnedTables = [
        "file_metadata", "rating", "log_detection", "log_detection_v2", "file_note", "virtual_copy", "file_edit",
        "edit_snapshot", "album_member", "file_tag", "file_bin",
    ]

    /// Forgets these files.
    ///
    /// Metadata, ratings, log detections and notes go with them through the
    /// schema's cascades — but they are read out first, so the whole set can
    /// come back.
    ///
    /// - Returns: what was removed. An id that was already gone contributes
    ///   nothing and is not an error: two windows can remove the same selection.
    @discardableResult
    public func removeFiles(_ ids: [FileID]) async throws -> RemovedRecords {
        guard !ids.isEmpty else { return RemovedRecords() }
        return try await pool.write { db in
            var records = RemovedRecords()
            for chunk in Self.chunked(ids) {
                let placeholders = databaseQuestionMarks(count: chunk.count)
                let arguments = StatementArguments(chunk.map { $0.databaseValue })
                try Self.capture(
                    into: &records, db: db,
                    fileClause: "file_key IN (SELECT key FROM file WHERE id IN (\(placeholders)))",
                    fileTableClause: "id IN (\(placeholders))",
                    arguments: arguments
                )
                try db.execute(
                    sql: "DELETE FROM file WHERE id IN (\(placeholders))",
                    arguments: arguments
                )
            }
            return records
        }
    }

    /// Forgets a source folder and everything under it.
    ///
    /// Files go first: `file.root_key` references `root(key)` without a cascade,
    /// so deleting the root while its files still point at it is a foreign key
    /// violation, not a silent orphaning. Both happen in one transaction, so a
    /// failure leaves the source intact rather than half-removed.
    ///
    /// The volume row stays. It is a few bytes describing a disk that still
    /// exists, and it carries the identity that lets a *different* source on the
    /// same NAS keep working.
    @discardableResult
    public func removeRoot(_ id: RootID) async throws -> RemovedRecords {
        try await pool.write { db in
            var records = RemovedRecords()
            records.tables.append((
                "root",
                try Row.fetchAll(db, sql: "SELECT * FROM root WHERE id = ?", arguments: [id])
                    .map(Self.dictionary)
            ))
            try Self.capture(
                into: &records, db: db,
                fileClause: "file_key IN (SELECT key FROM file WHERE root_key = (SELECT key FROM root WHERE id = ?))",
                fileTableClause: "root_key = (SELECT key FROM root WHERE id = ?)",
                arguments: [id]
            )
            // The source's export folders, so an undone removal doesn't start
            // scanning exports in as photos.
            if try db.tableExists("export_folder") {
                Self.append(&records, table: "export_folder", rows: try Row.fetchAll(
                    db, sql: "SELECT * FROM export_folder WHERE root_key = (SELECT key FROM root WHERE id = ?)",
                    arguments: [id]))
            }
            try db.execute(sql: "DELETE FROM file WHERE root_key = (SELECT key FROM root WHERE id = ?)", arguments: [id])
            try db.execute(sql: "DELETE FROM root WHERE id = ?", arguments: [id])
            return records
        }
    }

    /// Puts back exactly what a removal took.
    ///
    /// Undo has to survive the folder having been dropped back in meanwhile,
    /// which is the whole reason this is not three `INSERT`s:
    ///
    /// - A source restored onto a path that has since been re-added keeps the
    ///   *live* root and remaps the restored files onto it, rather than leaving
    ///   two sidebar rows for one folder.
    /// - A file whose location is already occupied by the rescan loses — the
    ///   unique index on `(root_key, relative_path)` says so — and its ratings
    ///   are then deliberately not restored either, because the row they hang
    ///   off no longer exists and inserting them would break the foreign key.
    ///
    /// So undo restores everything it still can, and quietly declines the rows
    /// reality has moved past.
    ///
    /// **Keys are never reused** (AUTOINCREMENT), which is what makes reinserting
    /// a captured row under its own key safe. A key handed out again would make
    /// `INSERT OR IGNORE` silently drop the file and everything hanging off it.
    public func restore(_ records: RemovedRecords) async throws {
        guard !records.isEmpty else { return }
        try await pool.write { db in
            var rootRemapping: [DatabaseValue: DatabaseValue] = [:]

            for (table, rows) in records.tables {
                switch table {
                case "root":
                    for row in rows {
                        guard let key = row["key"], let id = row["id"],
                              let volume = row["volume_id"], let path = row["path"]
                        else { continue }
                        // A live root already standing on this path wins, and
                        // the restored files are pointed at it. So does one
                        // holding this identity: the same folder re-registered
                        // under its old id has a new key, and files restored
                        // under the old one would reference nothing.
                        if let existing = try DatabaseValue.fetchOne(
                            db,
                            sql: """
                                SELECT key FROM root WHERE (volume_id = ? AND path = ?) OR id = ?
                                ORDER BY (volume_id = ? AND path = ?) DESC LIMIT 1
                                """,
                            arguments: [volume, path, id, volume, path]
                        ), existing != key {
                            rootRemapping[key] = existing
                            continue
                        }
                        try Self.insert(row, into: table, db: db)
                    }
                case "file", "export_folder":
                    for row in rows {
                        var row = row
                        if let old = row["root_key"], let new = rootRemapping[old] {
                            row["root_key"] = new
                        }
                        try Self.insert(row, into: table, db: db)
                    }
                default:
                    // Only for files that are actually there. A rating whose
                    // file lost to a rescan has nothing to attach to. Checked
                    // against the rows' own files rather than `fileIDs`, so a
                    // virtual copy removed without its file comes back too.
                    let referenced = Array(Set(rows.compactMap { $0["file_key"] }))
                    let restored = try Self.existingFileKeys(referenced, db: db)
                    for row in rows {
                        guard let fileKey = row["file_key"], restored.contains(fileKey) else { continue }
                        try Self.insert(row, into: table, db: db)
                    }
                }
            }
        }
    }

    private static func insert(
        _ row: [String: DatabaseValue], into table: String, db: Database
    ) throws {
        guard !row.isEmpty else { return }
        let columns = row.keys.sorted()
        let list = columns.map { "\"\($0)\"" }.joined(separator: ", ")
        let placeholders = databaseQuestionMarks(count: columns.count)
        try db.execute(
            sql: "INSERT OR IGNORE INTO \"\(table)\" (\(list)) VALUES (\(placeholders))",
            arguments: StatementArguments(columns.map { row[$0] ?? .null })
        )
    }

    private static func existingFileKeys(
        _ keys: [DatabaseValue], db: Database
    ) throws -> Set<DatabaseValue> {
        var found: Set<DatabaseValue> = []
        for chunk in chunked(keys) {
            let placeholders = databaseQuestionMarks(count: chunk.count)
            found.formUnion(try DatabaseValue.fetchAll(
                db,
                sql: "SELECT key FROM file WHERE key IN (\(placeholders))",
                arguments: StatementArguments(chunk)
            ))
        }
        return found
    }

    // MARK: - Capture

    /// Reads the `file` rows and everything cascading from them.
    ///
    /// - Parameters:
    ///   - fileClause: a `WHERE` fragment for the dependent tables, which key on
    ///     `file_key`.
    ///   - fileTableClause: the same selection expressed against `file` itself.
    private static func capture(
        into records: inout RemovedRecords,
        db: Database,
        fileClause: String,
        fileTableClause: String,
        arguments: StatementArguments
    ) throws {
        records.fileIDs += try FileID.fetchAll(
            db, sql: "SELECT id FROM file WHERE \(fileTableClause)", arguments: arguments
        )
        append(
            &records, table: "file",
            rows: try Row.fetchAll(
                db, sql: "SELECT * FROM file WHERE \(fileTableClause)", arguments: arguments
            )
        )
        for table in fileOwnedTables {
            // A library that has not migrated far enough simply has no such
            // table; there is nothing to preserve and nothing to restore.
            guard try db.tableExists(table) else { continue }
            append(
                &records, table: table,
                rows: try Row.fetchAll(
                    db, sql: "SELECT * FROM \"\(table)\" WHERE \(fileClause)", arguments: arguments
                )
            )
        }
    }

    static func append(_ records: inout RemovedRecords, table: String, rows: [Row]) {
        guard !rows.isEmpty else { return }
        let mapped = rows.map(dictionary)
        if let index = records.tables.firstIndex(where: { $0.table == table }) {
            records.tables[index].rows += mapped
        } else {
            records.tables.append((table, mapped))
        }
    }

    private static func dictionary(_ row: Row) -> [String: DatabaseValue] {
        var result: [String: DatabaseValue] = [:]
        for (column, value) in row { result[column] = value }
        return result
    }

    /// SQLite binds a bounded number of variables per statement, and a removal
    /// can easily name every file on a card.
    private static func chunked<Element>(_ ids: [Element], size: Int = 400) -> [[Element]] {
        stride(from: 0, to: ids.count, by: size).map {
            Array(ids[$0..<min($0 + size, ids.count)])
        }
    }
}
