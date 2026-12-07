import Foundation
import GRDB

// The project history: every project the app opened or created, newest first,
// keyed by the document's own id (docs/PROJECTS-AND-ACCOUNT-PLAN.md, Part 1b).
// In the library rather than in defaults, so it is per build flavour like the
// library and survives what the library survives.
//
// A row is removed only on the user's say-so (`forgetProject`,
// `clearProjectHistory`), never because an open failed: a project on an
// unmounted NAS is still the user's project.
//
// The untitled session never has a row. That rule is the caller's — this
// file cannot tell an untitled document from any other.

extension LibraryDatabase {
    /// Every remembered project, newest first.
    public func projectHistory() async throws -> [ProjectHistoryEntry] {
        try await pool.read { db in try Self.fetchProjectHistory(in: db) }
    }

    /// Records that a project was opened (or created) at `path`.
    ///
    /// Inserts a row, or moves an existing one to the new path, name and time:
    /// the same document opened from somewhere else is the same project.
    public func recordProjectOpened(
        id: UUID, path: String, displayName: String, at date: Date = Date()
    ) async throws {
        let record = ProjectHistoryRecord(entry: ProjectHistoryEntry(
            id: id, path: path, displayName: displayName, lastOpenedAt: date
        ))
        try await pool.write { db in try record.upsert(db) }
    }

    /// Records an opened document under its own id, at its own path, named
    /// after its file.
    ///
    /// With `renewingID`, the document is first given a new id
    /// (`ProjectDocument.assignNewProjectID()`): a `Save As…` copy carries
    /// its original's, and recording it under that would move the
    /// original's row to the copy's path. Both steps here, in this order,
    /// so no caller can record before the id is renewed.
    ///
    /// - Returns: the id recorded, or nil when the document has none (a
    ///   read-only open of a document no writable build has seen), in which
    ///   case nothing is recorded: an unverifiable document has no row.
    @discardableResult
    public func recordProjectOpened(
        _ document: ProjectDocument, renewingID: Bool = false, at date: Date = Date()
    ) async throws -> UUID? {
        let id = renewingID ? try await document.assignNewProjectID() : document.projectID
        guard let id else { return nil }
        try await recordProjectOpened(
            id: id,
            path: document.url.path(percentEncoded: false),
            displayName: document.url.deletingPathExtension().lastPathComponent,
            at: date
        )
        return id
    }

    /// Points a remembered project at a new location, keeping its id and when
    /// it was last opened. Does nothing if the id is not in the history.
    public func relocateProject(id: UUID, to path: String, displayName: String) async throws {
        try await pool.write { db in
            try db.execute(
                sql: "UPDATE project_history SET path = ?, display_name = ? WHERE project_id = ?",
                arguments: [path, displayName, id.uuidString]
            )
        }
    }

    /// Removes one project from the history. The document is not touched.
    public func forgetProject(id: UUID) async throws {
        try await pool.write { db in
            _ = try ProjectHistoryRecord.deleteOne(db, key: id.uuidString)
        }
    }

    /// Empties the history. No document is touched.
    public func clearProjectHistory() async throws {
        try await pool.write { db in
            _ = try ProjectHistoryRecord.deleteAll(db)
        }
    }

    /// A live view of the history for the sidebar: emits immediately, then on
    /// every change.
    public func observeProjectHistory() -> AsyncValueObservation<[ProjectHistoryEntry]> {
        ValueObservation
            // Constant region, like `observeSources`: fetched on a reader and
            // coalesced. The table is tiny; the reason is uniformity.
            .trackingConstantRegion { db in try Self.fetchProjectHistory(in: db) }
            .values(in: pool)
    }

    private static func fetchProjectHistory(in db: Database) throws -> [ProjectHistoryEntry] {
        try ProjectHistoryRecord
            .order(Column("last_opened_at").desc, Column("project_id"))
            .fetchAll(db)
            .compactMap(\.entry)
    }
}
