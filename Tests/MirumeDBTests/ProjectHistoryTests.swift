import Foundation
import GRDB
import Testing
@testable import MirumeDB

// `project_history`: the projects the app opened, for the sidebar switcher
// and File ▸ Open Recent (docs/PROJECTS-AND-ACCOUNT-PLAN.md, Part 1b).

@Suite("Project history")
struct ProjectHistoryTests {
    @Test("Recording a project twice keeps one row, and the list is newest first")
    func recordTwice() async throws {
        try await withLibrary { library in
            let db = library.database
            let trip = UUID()
            let client = UUID()
            try await db.recordProjectOpened(
                id: trip, path: "/Projects/Trip.mirume", displayName: "Trip",
                at: Date(timeIntervalSince1970: 100))
            try await db.recordProjectOpened(
                id: client, path: "/Projects/Client.mirume", displayName: "Client",
                at: Date(timeIntervalSince1970: 200))
            #expect(try await db.projectHistory().map(\.id) == [client, trip])

            // Opened again, from somewhere else: same row, moved and on top.
            try await db.recordProjectOpened(
                id: trip, path: "/Moved/Trip 2.mirume", displayName: "Trip 2",
                at: Date(timeIntervalSince1970: 300))
            let history = try await db.projectHistory()
            #expect(history == [
                ProjectHistoryEntry(
                    id: trip, path: "/Moved/Trip 2.mirume", displayName: "Trip 2",
                    lastOpenedAt: Date(timeIntervalSince1970: 300)),
                ProjectHistoryEntry(
                    id: client, path: "/Projects/Client.mirume", displayName: "Client",
                    lastOpenedAt: Date(timeIntervalSince1970: 200)),
            ])
        }
    }

    @Test("Relocating changes the path and name, not the id or when it was opened")
    func relocate() async throws {
        try await withLibrary { library in
            let db = library.database
            let id = UUID()
            let opened = Date(timeIntervalSince1970: 100)
            try await db.recordProjectOpened(
                id: id, path: "/NAS/Trip.mirume", displayName: "Trip", at: opened)
            try await db.relocateProject(id: id, to: "/Local/Trip copy.mirume", displayName: "Trip copy")
            #expect(try await db.projectHistory() == [
                ProjectHistoryEntry(
                    id: id, path: "/Local/Trip copy.mirume", displayName: "Trip copy",
                    lastOpenedAt: opened),
            ])

            // An unknown id is not an insert.
            try await db.relocateProject(id: UUID(), to: "/Elsewhere.mirume", displayName: "Elsewhere")
            #expect(try await db.projectHistory().count == 1)
        }
    }

    @Test("Forget removes one row; clear removes all")
    func forgetAndClear() async throws {
        try await withLibrary { library in
            let db = library.database
            let ids = [UUID(), UUID(), UUID()]
            for (index, id) in ids.enumerated() {
                try await db.recordProjectOpened(
                    id: id, path: "/P/\(index).mirume", displayName: "\(index)",
                    at: Date(timeIntervalSince1970: Double(index)))
            }
            try await db.forgetProject(id: ids[1])
            #expect(try await db.projectHistory().map(\.id) == [ids[2], ids[0]])

            try await db.clearProjectHistory()
            #expect(try await db.projectHistory().isEmpty)
        }
    }

    @Test("The id is stored as text, the spelling the document holds")
    func idIsText() async throws {
        try await withLibrary { library in
            let id = UUID()
            try await library.database.recordProjectOpened(id: id, path: "/P.mirume", displayName: "P")
            let stored = try await library.database.pool.read { db in
                try Row.fetchOne(db, sql: "SELECT typeof(project_id) AS type, project_id FROM project_history")
                    .map { [$0["type"] as String?, $0["project_id"] as String?] }
            }
            #expect(stored == ["text", id.uuidString])
        }
    }

    @Test("Save As: the copy is recorded under a new id; the original's row is untouched")
    func saveAsCopyGetsItsOwnRow() async throws {
        try await withLibrary { library in
            let db = library.database
            let directory = FileManager.default.temporaryDirectory
                .appending(path: "mirume-history-\(UUID().uuidString)", directoryHint: .isDirectory)
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            defer { try? FileManager.default.removeItem(at: directory) }
            let original = directory.appending(path: "Trip.mirume", directoryHint: .notDirectory)
            let copy = directory.appending(path: "Client.mirume", directoryHint: .notDirectory)

            let source = try ProjectDocument(contentsOf: original)
            let originalID = try #require(
                try await db.recordProjectOpened(source, at: Date(timeIntervalSince1970: 100)))
            try await source.releaseLock()
            try FileManager.default.copyItem(at: original, to: copy)

            let copied = try ProjectDocument(contentsOf: copy)
            let copyID = try #require(
                try await db.recordProjectOpened(copied, renewingID: true, at: Date(timeIntervalSince1970: 200)))
            #expect(copyID != originalID)
            #expect(try await db.projectHistory() == [
                ProjectHistoryEntry(
                    id: copyID, path: copy.path(percentEncoded: false), displayName: "Client",
                    lastOpenedAt: Date(timeIntervalSince1970: 200)),
                ProjectHistoryEntry(
                    id: originalID, path: original.path(percentEncoded: false), displayName: "Trip",
                    lastOpenedAt: Date(timeIntervalSince1970: 100)),
            ])
        }
    }

    @Test("An unverifiable document is not recorded")
    func readOnlyWithoutIDIsNotRecorded() async throws {
        try await withLibrary { library in
            let directory = FileManager.default.temporaryDirectory
                .appending(path: "mirume-history-\(UUID().uuidString)", directoryHint: .isDirectory)
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            defer { try? FileManager.default.removeItem(at: directory) }
            let url = directory.appending(path: "Old.mirume", directoryHint: .notDirectory)
            let queue = try DatabaseQueue(path: url.path(percentEncoded: false))
            try ProjectSchema.migrator().migrate(queue)
            try await queue.write { db in
                try ProjectSchema.bootstrapLockTable(db)
                try db.execute(
                    sql: """
                        INSERT INTO access_lock (id, host, process_id, owner_token, taken_at, heartbeat_at)
                        VALUES (1, 'another-mac.local', 4242, 'theirs', ?, ?)
                        """,
                    arguments: [Date().timeIntervalSince1970, Date().timeIntervalSince1970]
                )
            }
            let document = try ProjectDocument(contentsOf: url)
            #expect(document.projectID == nil)
            #expect(try await library.database.recordProjectOpened(document) == nil)
            #expect(try await library.database.projectHistory().isEmpty)
        }
    }

    @Test("The observation emits the current list and then each change")
    func observe() async throws {
        try await withLibrary { library in
            let db = library.database
            var iterator = db.observeProjectHistory().makeAsyncIterator()
            #expect(try await iterator.next() == [])
            let id = UUID()
            try await db.recordProjectOpened(
                id: id, path: "/P.mirume", displayName: "P", at: Date(timeIntervalSince1970: 5))
            #expect(try await iterator.next()?.map(\.id) == [id])
            try await db.forgetProject(id: id)
            #expect(try await iterator.next() == [])
        }
    }
}
