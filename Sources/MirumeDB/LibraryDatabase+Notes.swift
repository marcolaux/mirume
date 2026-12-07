import Foundation
import GRDB
import MirumeCore

/// A note the user wrote about one frame.
///
/// Deliberately not in `MirumeCore`: nothing outside this module produces
/// or consumes one. Ingest never reads a note off a file, Media never renders
/// one, and the app writes it through this API. Core is the vocabulary the
/// scanning and rendering halves share, and a note is not part of it.
///
/// The body is markdown as typed. It is stored exactly as the user wrote it —
/// no normalisation, no rendering, no sanitising — because the text *is* the
/// document and the only thing that ever renders it is our own view. Round
/// tripping has to be lossless or an accidental reformat eats someone's notes.
public struct FileNote: Sendable, Hashable {
    public var body: String
    public var updatedAt: Date

    public init(body: String, updatedAt: Date) {
        self.body = body
        self.updatedAt = updatedAt
    }
}

struct FileNoteRecord: LibraryRecord, Hashable {
    static let databaseTableName = "file_note"

    var fileKey: Int64
    var body: String
    var updatedAt: Date

    enum CodingKeys: String, CodingKey {
        case fileKey = "file_key"
        case body
        case updatedAt = "updated_at"
    }

    var note: FileNote {
        FileNote(body: body, updatedAt: updatedAt)
    }
}

// MARK: - Notes

extension LibraryDatabase {
    /// Writes, or clears, the note on one file.
    ///
    /// Passing nil — or anything that is only whitespace — deletes the row
    /// rather than storing a blank one. A note the user emptied out is a note
    /// they removed, and the schema's `CHECK` would reject the blank anyway.
    ///
    /// Whitespace is trimmed at the edges only. Interior blank lines separate
    /// markdown blocks and are load-bearing.
    public func setNote(_ body: String?, for fileID: FileID) async throws {
        let trimmed = body?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        guard !trimmed.isEmpty else {
            try await pool.write { db in
                try db.execute(
                    sql: "DELETE FROM file_note WHERE file_key = (SELECT key FROM file WHERE id = ?)",
                    arguments: [fileID]
                )
            }
            return
        }
        let now = clock()
        try await pool.write { db in
            let fileKey = try Self.requireFileKey(fileID, in: db)
            try db.execute(
                sql: """
                    INSERT INTO file_note (file_key, body, updated_at)
                    VALUES (?, ?, ?)
                    ON CONFLICT(file_key) DO UPDATE SET
                        body = excluded.body,
                        updated_at = excluded.updated_at
                    """,
                arguments: [fileKey, trimmed, now.timeIntervalSince1970]
            )
        }
    }

    /// The note on one file, or nil when there is none.
    public func note(for fileID: FileID) async throws -> FileNote? {
        try await pool.read { db in
            try FileNoteRecord
                .fetchOne(db, sql: Self.noteOfFileSQL, arguments: [fileID])?
                .note
        }
    }

    /// Notes for a batch. Files without one are simply absent from the result.
    public func notes(for ids: [FileID]) async throws -> [FileID: FileNote] {
        guard !ids.isEmpty else { return [:] }
        return try await pool.read { db in
            let placeholders = databaseQuestionMarks(count: ids.count)
            let rows = try Row.fetchAll(
                db,
                sql: """
                    SELECT f.id AS file_uuid, n.* FROM file f JOIN file_note n ON n.file_key = f.key
                    WHERE f.id IN (\(placeholders))
                    """,
                arguments: StatementArguments(ids.map { $0.databaseValue })
            )
            var result: [FileID: FileNote] = [:]
            for row in rows {
                guard let id: FileID = row["file_uuid"], result[id] == nil else { continue }
                result[id] = try FileNoteRecord(row: row).note
            }
            return result
        }
    }

    /// The note on one file, and every later version of it.
    ///
    /// A note has more than one writer — the inspector's editor and the
    /// viewer's popover, and two windows can be open on the same library — so
    /// "read it once when the panel appears" is only correct until something
    /// else writes. Observing the row is the signal, rather than a change
    /// notification either writer has to remember to post: writers come and go,
    /// and the table is the thing they all agree on.
    ///
    /// Emits nil while there is no note, which is a value and not an absence:
    /// a note deleted elsewhere has to clear the editor, not leave the last
    /// text sitting there.
    public func observeNote(for fileID: FileID) -> AsyncValueObservation<FileNote?> {
        ValueObservation
            .trackingConstantRegion { db in
                try FileNoteRecord
                    .fetchOne(
                        db,
                        sql: Self.noteOfFileSQL,
                        arguments: [fileID]
                    )?
                    .note
            }
            .values(in: pool)
    }

    /// Every file that has a note, and every later version of that set.
    ///
    /// The whole set rather than one observation per visible tile: a grid holds
    /// thousands of cells and this table holds the handful of frames somebody
    /// has actually written about, so one query returning a few dozen ids beats
    /// thousands of observations by every measure. It is also scope-independent,
    /// which means changing the filter or the sidebar selection does not
    /// invalidate it.
    ///
    /// Ids only. The bodies are read when a panel opens; a badge only needs to
    /// know that there is one.
    public func observeFilesWithNotes() -> AsyncValueObservation<Set<FileID>> {
        ValueObservation
            .trackingConstantRegion { db in
                Set(try FileID.fetchAll(db, sql: Self.filesWithNotesSQL))
            }
            .values(in: pool)
    }

    /// Which of these files have a note.
    ///
    /// Row existence, not content — see the `CHECK` in the v4 migration. For a
    /// caller that wants to badge a grid full of tiles without pulling ten
    /// thousand note bodies through the query.
    public func filesWithNotes(among ids: [FileID]) async throws -> Set<FileID> {
        guard !ids.isEmpty else { return [] }
        return try await pool.read { db in
            let placeholders = databaseQuestionMarks(count: ids.count)
            let rows = try FileID.fetchAll(
                db,
                sql: """
                    SELECT f.id FROM file f JOIN file_note n ON n.file_key = f.key
                    WHERE f.id IN (\(placeholders))
                    """,
                arguments: StatementArguments(ids.map { $0.databaseValue })
            )
            return Set(rows)
        }
    }

    private static let noteOfFileSQL = "SELECT * FROM file_note WHERE file_key = (SELECT key FROM file WHERE id = ?)"
    static let filesWithNotesSQL = "SELECT f.id FROM file_note n JOIN file f ON f.key = n.file_key"
}
