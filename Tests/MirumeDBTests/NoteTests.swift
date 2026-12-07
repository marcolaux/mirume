import Foundation
import GRDB
import Testing
import MirumeCore
@testable import MirumeDB

@Test func aNoteRoundTrips() async throws {
    try await withLibrary { library in
        let file = observedFile(root: library.rootA, volume: library.local, path: "IMG_2000.CR3", inode: 200)
        let id = try #require(try await library.matcher.resolve([file])[0].fileID)

        try await library.database.setNote("Shot at **f/1.4**, focus is on the ear", for: id)

        let note = try #require(try await library.database.note(for: id))
        #expect(note.body == "Shot at **f/1.4**, focus is on the ear")
    }
}

@Test func markdownIsStoredExactlyAsTyped() async throws {
    try await withLibrary { library in
        let file = observedFile(root: library.rootA, volume: library.local, path: "IMG_2001.CR3", inode: 201)
        let id = try #require(try await library.matcher.resolve([file])[0].fileID)

        // Interior blank lines separate markdown blocks, list markers and
        // backticks are syntax, and trailing two spaces are a hard break. A
        // store that "tidies" any of this silently rewrites the document.
        let body = """
            # Selects

            - the wide one
            - the `35mm` frame

            Ask the client about **crop**.
            """
        try await library.database.setNote(body, for: id)

        let note = try #require(try await library.database.note(for: id))
        #expect(note.body == body, "the note is the document; storing it must be lossless")
    }
}

@Test func clearingANoteRemovesTheRow() async throws {
    try await withLibrary { library in
        let file = observedFile(root: library.rootA, volume: library.local, path: "IMG_2002.CR3", inode: 202)
        let id = try #require(try await library.matcher.resolve([file])[0].fileID)

        try await library.database.setNote("temporary", for: id)
        #expect(try await library.database.filesWithNotes(among: [id]) == [id])

        try await library.database.setNote(nil, for: id)
        #expect(try await library.database.note(for: id) == nil)
        #expect(try await library.database.filesWithNotes(among: [id]).isEmpty)
    }
}

/// The `CHECK` in the schema means a blank body has nowhere to go, so the API
/// has to reach the delete path rather than the insert. Whitespace-only counts
/// as blank: someone who selects all and hits space has emptied the note.
@Test func aWhitespaceOnlyNoteIsNoNote() async throws {
    try await withLibrary { library in
        let file = observedFile(root: library.rootA, volume: library.local, path: "IMG_2003.CR3", inode: 203)
        let id = try #require(try await library.matcher.resolve([file])[0].fileID)

        try await library.database.setNote("keep me", for: id)
        try await library.database.setNote("   \n\t\n  ", for: id)

        #expect(try await library.database.note(for: id) == nil)
    }
}

@Test func editingANoteReplacesItRatherThanAccumulating() async throws {
    try await withLibrary { library in
        let file = observedFile(root: library.rootA, volume: library.local, path: "IMG_2004.CR3", inode: 204)
        let id = try #require(try await library.matcher.resolve([file])[0].fileID)

        try await library.database.setNote("first", for: id)
        try await library.database.setNote("second", for: id)

        let note = try #require(try await library.database.note(for: id))
        #expect(note.body == "second")

        let count = try await library.database.reader.read { db in
            try Int.fetchOne(
                db,
                sql: "SELECT COUNT(*) FROM file_note WHERE file_key = (SELECT key FROM file WHERE id = ?)",
                arguments: [id]
            )
        }
        #expect(count == 1)
    }
}

@Test func notesAreFetchedInBatchesAndAbsentOnesStayAbsent() async throws {
    try await withLibrary { library in
        let withNote = observedFile(root: library.rootA, volume: library.local, path: "IMG_2005.CR3", inode: 205)
        let without = observedFile(root: library.rootA, volume: library.local, path: "IMG_2006.CR3", inode: 206)
        let resolved = try await library.matcher.resolve([withNote, without])
        let noted = try #require(resolved[0].fileID)
        let bare = try #require(resolved[1].fileID)

        try await library.database.setNote("only this one", for: noted)

        let notes = try await library.database.notes(for: [noted, bare])
        #expect(notes.count == 1)
        #expect(notes[noted]?.body == "only this one")
        #expect(notes[bare] == nil, "no note is an absent key, never an empty string")
    }
}

@Test func emptyBatchesDoNotQuery() async throws {
    try await withLibrary { library in
        let notes = try await library.database.notes(for: [])
        let flagged = try await library.database.filesWithNotes(among: [])
        #expect(notes.isEmpty)
        #expect(flagged.isEmpty)
    }
}

/// A note is the user's own writing — the most irreplaceable thing in the
/// library, because unlike a capture date or a thumbnail nothing can recompute
/// it. Removing a folder and undoing has to bring it back.
@Test func removingAFolderCarriesItsNotesAndUndoBringsThemBack() async throws {
    try await withLibrary { library in
        let file = observedFile(root: library.rootA, volume: library.local, path: "IMG_2007.CR3", inode: 207)
        let id = try #require(try await library.matcher.resolve([file])[0].fileID)
        try await library.database.setNote("the one the client picked", for: id)

        let removed = try await library.database.removeFiles([id])
        #expect(try await library.database.note(for: id) == nil)

        try await library.database.restore(removed)
        let note = try #require(try await library.database.note(for: id))
        #expect(note.body == "the one the client picked")
    }
}

/// The cascade, directly. Without it a deleted file leaves a note row pointing
/// at nothing, and the next file to be handed that id inherits someone else's
/// writing.
@Test func deletingAFileTakesItsNoteWithIt() async throws {
    try await withLibrary { library in
        let file = observedFile(root: library.rootA, volume: library.local, path: "IMG_2008.CR3", inode: 208)
        let id = try #require(try await library.matcher.resolve([file])[0].fileID)
        try await library.database.setNote("orphan me", for: id)

        _ = try await library.database.removeFiles([id])

        let orphans = try await library.database.reader.read { db in
            try Int.fetchOne(db, sql: "SELECT COUNT(*) FROM file_note") ?? 0
        }
        #expect(orphans == 0)
    }
}

/// The panel showed whatever the note said when it appeared, so a note written
/// in the viewer's popover did not show up in the inspector standing next to
/// it. The observation is what closes that, and its contract is two-part: the
/// current value on subscribe, and every later write.
@Test(.timeLimit(.minutes(1)))
func aNoteObservationEmitsTheCurrentValueAndThenEveryWrite() async throws {
    try await withLibrary { library in
        let file = observedFile(root: library.rootA, volume: library.local, path: "IMG_2009.CR3", inode: 209)
        let id = try #require(try await library.matcher.resolve([file])[0].fileID)
        try await library.database.setNote("as it stands", for: id)

        var notes = library.database.observeNote(for: id).makeAsyncIterator()

        let first = try await notes.next()
        #expect(first??.body == "as it stands", "subscribing must deliver what is already there")

        try await library.database.setNote("written somewhere else", for: id)
        let second = try await notes.next()
        #expect(second??.body == "written somewhere else")

        // Deletion is a value too. A note cleared in the popover has to empty
        // the editor, not leave the last text sitting in it.
        try await library.database.setNote(nil, for: id)
        let third = try await notes.next()
        #expect(third ?? nil == nil, "a deleted note must arrive as nil, not as silence")
    }
}
