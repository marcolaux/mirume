import Foundation
import GRDB
import Testing
import MirumeCore
@testable import MirumeDB

private func withProject(
    now: @escaping @Sendable () -> Date = { Date(timeIntervalSince1970: 1_700_000_000) },
    _ body: (ProjectDocument) async throws -> Void
) async throws {
    let directory = FileManager.default.temporaryDirectory
        .appending(path: "mirume-project-tests-\(UUID().uuidString)", directoryHint: .isDirectory)
    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: directory) }
    let url = directory.appending(path: "Trip.\(ProjectDocument.fileExtension)", directoryHint: .notDirectory)
    try await body(ProjectDocument(contentsOf: url, now: now))
}

// MARK: - Membership

@Test func membershipIsOrderedAndSurvivesReopening() async throws {
    let directory = FileManager.default.temporaryDirectory
        .appending(path: "mirume-project-tests-\(UUID().uuidString)", directoryHint: .isDirectory)
    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: directory) }
    let url = directory.appending(path: "Trip.mirume", directoryHint: .notDirectory)

    let ids = (0..<5).map { _ in FileID() }
    do {
        let document = try ProjectDocument(contentsOf: url)
        try await document.setMembership(ids)
        try await document.saveViewState(ProjectViewState(sort: .filename(ascending: false)))
    }

    // Continuous save: no explicit save call anywhere above, and nothing is lost.
    let reopened = try ProjectDocument(contentsOf: url)
    #expect(try await reopened.membership() == ids)
    #expect(try await reopened.viewState().sort == .filename(ascending: false))
}

@Test func resettingMembershipKeepsTheDateAFileJoined() async throws {
    let clock = MutableClock(Date(timeIntervalSince1970: 1_700_000_000))
    try await withProject(now: clock.closure) { document in
        let kept = FileID()
        let dropped = FileID()
        try await document.setMembership([kept, dropped])

        clock.advance(86_400)
        let added = FileID()
        try await document.setMembership([kept, added])

        #expect(try await document.membership() == [kept, added])
        // A rescan reordering the project is not the same event as a file
        // joining it, so `kept` must not look like it arrived a day later.
        let joinDates = try await document.membershipJoinDates()
        #expect(joinDates[kept] == Date(timeIntervalSince1970: 1_700_000_000))
        #expect(joinDates[added] == Date(timeIntervalSince1970: 1_700_086_400))
        #expect(joinDates[dropped] == nil)
    }
}

@Test func addingToMembershipAppendsWithoutDisturbingExistingOrder() async throws {
    try await withProject { document in
        let first = FileID(), second = FileID()
        try await document.setMembership([first, second])

        let third = FileID()
        try await document.addToMembership([second, third])
        #expect(try await document.membership() == [first, second, third], "an existing member is not re-appended")
    }
}

// MARK: - Removal semantics

@Test func removingFromProjectAlsoClearsCollectionsAndCanvases() async throws {
    try await withProject { document in
        let keep = FileID(), remove = FileID()
        try await document.setMembership([keep, remove])
        let selects = try await document.createCollection(name: "Selects")
        try await document.addToCollection(selects, files: [keep, remove])
        try await document.setCanvasLayout([
            CanvasItem(fileID: keep, x: 0, y: 0, width: 100, height: 100),
            CanvasItem(fileID: remove, x: 200, y: 0, width: 100, height: 100),
        ])

        try await document.removeFromProject([remove])

        // One statement, and no orphan can outlive the member it belonged to.
        #expect(try await document.membership() == [keep])
        #expect(try await document.collectionMembers(selects) == [AssetID(keep)])
        #expect(try await document.canvasLayout().map(\.fileID) == [keep])
    }
}

@Test func removingFromACollectionLeavesTheFileInTheProject() async throws {
    try await withProject { document in
        let file = FileID()
        try await document.setMembership([file])
        let selects = try await document.createCollection(name: "Selects")
        try await document.addToCollection(selects, files: [file])

        try await document.removeFromCollection(selects, files: [file])
        #expect(try await document.collectionMembers(selects).isEmpty)
        #expect(try await document.membership() == [file], "Remove from Collection is not Remove from Project")
    }
}

@Test func removingARootKeepsItsFilesUntilTheUserSaysOtherwise() async throws {
    try await withProject { document in
        let rootID = RootID()
        try await document.addRoot(ProjectRoot(id: rootID, path: "/Volumes/NAS/Trip"))
        let file = FileID()
        try await document.setMembership([file])

        try await document.removeRoot(rootID)
        #expect(try await document.roots().isEmpty)
        #expect(try await document.membership() == [file], "membership is never silently dropped")
    }
}

// MARK: - Collections

@Test func collectionsRememberTheirNameOrderAndViewMode() async throws {
    try await withProject { document in
        let selects = try await document.createCollection(name: "Selects")
        let edit = try await document.createCollection(name: "Video Edit", viewMode: .canvas)

        #expect(try await document.collections().map(\.name) == ["Selects", "Video Edit"])
        #expect(try await document.collections().last?.viewMode == .canvas)

        try await document.renameCollection(selects, to: "Keepers")
        try await document.reorderCollections([edit, selects])
        #expect(try await document.collections().map(\.name) == ["Video Edit", "Keepers"])

        try await document.deleteCollection(edit)
        #expect(try await document.collections().map(\.name) == ["Keepers"])
    }
}

@Test func aCollectionCannotHoldAFileTheProjectDoesNot() async throws {
    try await withProject { document in
        let selects = try await document.createCollection(name: "Selects")
        // The foreign key is the guard: a bucket must not outlive its contents.
        await #expect(throws: (any Error).self) {
            try await document.addToCollection(selects, files: [FileID()])
        }
    }
}

// MARK: - Canvas

@Test func canvasLayoutsAreScopedPerCollection() async throws {
    try await withProject { document in
        let file = FileID()
        try await document.setMembership([file])
        let collection = try await document.createCollection(name: "Board", viewMode: .canvas)
        try await document.addToCollection(collection, files: [file])

        try await document.setCanvasLayout(
            [CanvasItem(fileID: file, x: 10, y: 20, width: 300, height: 200, z: 1, rotation: 0.5)]
        )
        try await document.setCanvasLayout(
            [CanvasItem(fileID: file, x: 999, y: 999, width: 100, height: 100)],
            for: collection
        )

        // Canvas is a display mode of a scope, so one file sits in two places
        // without the layouts colliding.
        let project = try #require(try await document.canvasLayout().first)
        #expect(project.x == 10)
        #expect(project.rotation == 0.5)
        #expect(try await document.canvasLayout(for: collection).first?.x == 999)
    }
}

// MARK: - View state

@Test func viewStateStoresTheSelectionNotTheResolvedSets() async throws {
    try await withProject { document in
        let rootID = RootID()
        let state = ProjectViewState(
            sort: .captureDate(ascending: false),
            filter: GridFilter(rating: .atLeast(3), kinds: [.raw], filenameSearch: "sunset"),
            selectedRoots: [rootID],
            selectedCameraModels: ["A7 IV"],
            scrollAnchor: AssetID(FileID())
        )
        try await document.saveViewState(state)
        #expect(try await document.viewState() == state)

        // Ten thousand identities must not be duplicated into this row beside
        // the membership table that already holds them.
        let json = try await document.rawViewStateJSON()
        #expect(json?.contains("projectMembership") != true)
        #expect((json?.count ?? 0) < 2_000)
    }
}

@Test func anUnarrangedProjectReportsDefaultsRatherThanNothing() async throws {
    try await withProject { document in
        // "No saved state" and "the default state" are the same thing to a
        // caller; returning an optional only pushes the decision outward.
        let state = try await document.viewState()
        #expect(state.sort == .captureDate(ascending: true))
        #expect(state.selectedRoots.isEmpty)
    }
}

// MARK: - Restore

@Test func restoringAProjectPaintsFromLocalDataAlone() async throws {
    try await withLibrary { library in
        try await withProject { document in
            // A scan happened once, some time ago.
            var ids: [FileID] = []
            for (index, path) in ["100CANON/IMG_1.CR3", "100CANON/IMG_2.CR3", "A/CLIP.MOV"].enumerated() {
                let observed = observedFile(
                    root: library.rootA, volume: library.local, path: path,
                    modified: referenceModificationDate.addingTimeInterval(Double(100 - index * 10)),
                    inode: UInt64(400 + index)
                )
                ids.append(try #require(try await library.matcher.resolve([observed])[0].fileID))
            }
            try await library.database.setRating(Rating(stars: 5), for: ids[0])

            try await document.addRoot(ProjectRoot(id: library.rootA, path: "/Users/example/Trip/CamA"))
            try await library.database.materializeMembership(for: document)

            let selects = try await document.createCollection(name: "Selects")
            try await document.addToCollection(selects, files: [ids[0]])
            try await document.saveViewState(ProjectViewState(selectedCollection: selects))

            let restored = try await library.database.restore(document)
            #expect(restored.items.map(\.fileID) == [ids[0]], "scoped to the selected collection")
            #expect(restored.items.first?.rating.stars == 5, "ratings joined from the library, not the document")
            #expect(restored.collections.map(\.name) == ["Selects"])
            #expect(restored.roots.map(\.id) == [library.rootA])
        }
    }
}

@Test func aDeletedCollectionDoesNotLeaveTheGridMysteriouslyEmpty() async throws {
    try await withLibrary { library in
        try await withProject { document in
            let observed = observedFile(root: library.rootA, volume: library.local, path: "IMG_1.CR3", inode: 410)
            let id = try #require(try await library.matcher.resolve([observed])[0].fileID)
            try await document.setMembership([id])

            let collection = try await document.createCollection(name: "Gone")
            try await document.saveViewState(ProjectViewState(selectedCollection: collection))
            try await document.deleteCollection(collection)

            // Honouring the stale selection would resolve to an empty member set
            // and paint an empty grid with no visible reason.
            let restored = try await library.database.restore(document)
            #expect(restored.items.map(\.fileID) == [id])
            #expect(restored.selectedCollectionMembers == nil)
        }
    }
}

@Test func membershipIsMaterializedNotDerivedFromRoots() async throws {
    try await withLibrary { library in
        try await withProject { document in
            let observed = observedFile(root: library.rootA, volume: library.local, path: "IMG_1.CR3", inode: 420)
            let id = try #require(try await library.matcher.resolve([observed])[0].fileID)
            try await document.addRoot(ProjectRoot(id: library.rootA, path: "/Users/example/Trip/CamA"))
            try await library.database.materializeMembership(for: document)

            // A file marked missing while its volume was mounted stays a member.
            // Only the user removes members.
            try await library.database.markFilesMissing([id])
            let restored = try await library.database.restore(document)
            #expect(restored.items.map(\.fileID) == [id])
            #expect(restored.items.first?.isMissing == true)
        }
    }
}

// MARK: - Locking

@Test func aCopyOfAHeldDocumentIsWritableToTheSameProcess() async throws {
    let directory = FileManager.default.temporaryDirectory
        .appending(path: "mirume-project-tests-\(UUID().uuidString)", directoryHint: .isDirectory)
    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: directory) }
    let source = directory.appending(path: "Untitled.mirume", directoryHint: .notDirectory)
    let copy = directory.appending(path: "Trip.mirume", directoryHint: .notDirectory)

    // `Save As…` is a byte copy of a document this process held, lock row
    // included — the release happens before the copy, but a release that
    // failed on a sleeping share leaves the row in place. Once this process
    // has let go of the original, the copy must not open read-only against
    // a lock nobody holds.
    let held = try ProjectDocument(contentsOf: source)
    try await held.setMembership([FileID()])
    try FileManager.default.copyItem(at: source, to: copy)
    let stillHeld = try ProjectDocument(contentsOf: copy)
    #expect(stillHeld.isReadOnly, "a lock this process still holds is a real second open")
    try await held.releaseLock()

    let reopened = try ProjectDocument(contentsOf: copy)
    #expect(reopened.blockedBy == nil)
    #expect(!reopened.isReadOnly)
    try await reopened.setMembership([FileID(), FileID()])
    #expect(try await reopened.membership().count == 2)
    _ = held
}

// MARK: - Identity

private func projectDirectory() throws -> URL {
    let directory = FileManager.default.temporaryDirectory
        .appending(path: "mirume-project-tests-\(UUID().uuidString)", directoryHint: .isDirectory)
    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    return directory
}

/// A document as a build from before project ids wrote it: migrated, with
/// `created_at` and nothing else in `project_meta`, and no lock held.
private func makeDocumentWithoutID(at url: URL) throws {
    let queue = try DatabaseQueue(path: url.path(percentEncoded: false))
    try ProjectSchema.migrator().migrate(queue)
    try queue.write { db in
        try db.execute(sql: "INSERT INTO project_meta (key, value) VALUES ('created_at', '1700000000.0')")
    }
}

private func storedProjectID(at url: URL) throws -> String? {
    let queue = try DatabaseQueue(path: url.path(percentEncoded: false))
    return try queue.read { db in
        try String.fetchOne(db, sql: "SELECT value FROM project_meta WHERE key = 'project_id'")
    }
}

@Test func aNewDocumentHasAnIDThatSurvivesReopening() async throws {
    let directory = try projectDirectory()
    defer { try? FileManager.default.removeItem(at: directory) }
    let url = directory.appending(path: "Trip.mirume", directoryHint: .notDirectory)

    let created = try ProjectDocument(contentsOf: url)
    let id = try #require(created.projectID)
    try await created.releaseLock()

    let reopened = try ProjectDocument(contentsOf: url)
    #expect(reopened.projectID == id)
    #expect(try storedProjectID(at: url) == id.uuidString)
}

@Test func aDocumentFromBeforeIDsGetsOneOnOpenAndKeepsIt() async throws {
    let directory = try projectDirectory()
    defer { try? FileManager.default.removeItem(at: directory) }
    let url = directory.appending(path: "Old.mirume", directoryHint: .notDirectory)
    try makeDocumentWithoutID(at: url)
    #expect(try storedProjectID(at: url) == nil)

    let first = try ProjectDocument(contentsOf: url)
    let id = try #require(first.projectID)
    try await first.releaseLock()

    let second = try ProjectDocument(contentsOf: url)
    #expect(second.projectID == id)
}

@Test func aReadOnlyOpenReadsTheIDOfAHeldDocument() async throws {
    let directory = try projectDirectory()
    defer { try? FileManager.default.removeItem(at: directory) }
    let url = directory.appending(path: "Trip.mirume", directoryHint: .notDirectory)

    let held = try ProjectDocument(contentsOf: url)
    let second = try ProjectDocument(contentsOf: url)
    #expect(second.isReadOnly)
    #expect(second.projectID == held.projectID)
    #expect(second.projectID != nil)
}

@Test func aReadOnlyOpenNeverMintsAnID() async throws {
    let directory = try projectDirectory()
    defer { try? FileManager.default.removeItem(at: directory) }
    let url = directory.appending(path: "Old.mirume", directoryHint: .notDirectory)
    try makeDocumentWithoutID(at: url)

    // Another Mac has it open, heartbeat fresh.
    let queue = try DatabaseQueue(path: url.path(percentEncoded: false))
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
    #expect(document.isReadOnly)
    #expect(document.projectID == nil, "unverifiable, never a guess")
    #expect(try storedProjectID(at: url) == nil)
}

@Test func aNewIDReplacesTheCopiedOneAndLeavesTheOriginalAlone() async throws {
    let directory = try projectDirectory()
    defer { try? FileManager.default.removeItem(at: directory) }
    let original = directory.appending(path: "Trip.mirume", directoryHint: .notDirectory)
    let copy = directory.appending(path: "Trip copy.mirume", directoryHint: .notDirectory)

    let source = try ProjectDocument(contentsOf: original)
    let originalID = try #require(source.projectID)
    try await source.releaseLock()
    try FileManager.default.copyItem(at: original, to: copy)

    let copied = try ProjectDocument(contentsOf: copy)
    #expect(copied.projectID == originalID, "a byte copy carries the id along")
    let fresh = try await copied.assignNewProjectID()
    #expect(fresh != originalID)
    #expect(copied.projectID == fresh)
    try await copied.releaseLock()

    #expect(try ProjectDocument(contentsOf: copy).projectID == fresh)
    #expect(try storedProjectID(at: original) == originalID.uuidString)
}

@Test func aReadOnlyDocumentRefusesANewID() async throws {
    let directory = try projectDirectory()
    defer { try? FileManager.default.removeItem(at: directory) }
    let url = directory.appending(path: "Trip.mirume", directoryHint: .notDirectory)

    let held = try ProjectDocument(contentsOf: url)
    let second = try ProjectDocument(contentsOf: url)
    #expect(second.isReadOnly)
    await #expect(throws: ProjectDocumentError.self) { try await second.assignNewProjectID() }
    #expect(second.projectID == held.projectID)
}

@Test func exportCopyWhileOpenAndLockedProducesWritableCopy() async throws {
    let directory = try projectDirectory()
    defer { try? FileManager.default.removeItem(at: directory) }
    let originalURL = directory.appending(path: "Trip.mirume", directoryHint: .notDirectory)
    let copyURL = directory.appending(path: "Trip Copy.mirume", directoryHint: .notDirectory)

    let original = try ProjectDocument(contentsOf: originalURL)
    let originalID = try #require(original.projectID)
    let fileA = FileID(), fileB = FileID()
    try await original.setMembership([fileA, fileB])
    try await original.saveViewState(ProjectViewState(sort: .filename(ascending: false)))

    // Export while original remains open and locked (simulating Window B still holding it).
    try await original.exportCopy(to: copyURL)

    let copy = try ProjectDocument(contentsOf: copyURL)
    #expect(!copy.isReadOnly)
    #expect(copy.blockedBy == nil)
    #expect(try await copy.membership() == [fileA, fileB])
    #expect(try await copy.viewState().sort == .filename(ascending: false))

    let freshID = try await copy.assignNewProjectID()
    #expect(freshID != originalID)
    #expect(copy.projectID == freshID)
    #expect(original.projectID == originalID)
    #expect(try storedProjectID(at: originalURL) == originalID.uuidString)

    // Original stays writable and locked against a raw second open.
    let rawSecond = try ProjectDocument(contentsOf: originalURL)
    #expect(rawSecond.isReadOnly)
    try await original.addToMembership([FileID()])
    #expect(try await original.membership().count == 3)
    #expect(try await copy.membership().count == 2)

    try await copy.releaseLock()
    try await original.releaseLock()
}

@Test func fileInfoReturnsFileDetailsForSidecars() async throws {
    try await withLibrary { library in
        let observed = observedFile(root: library.rootA, volume: library.local, path: "100CANON/IMG_42.CR3", inode: 900)
        let id = try #require(try await library.matcher.resolve([observed])[0].fileID)
        var metadata = FileMetadata()
        metadata.orientation = 6
        try await library.database.storeMetadata(metadata, for: id)

        let info = try #require(try await library.database.fileInfo(for: id))
        #expect(info.filename == "IMG_42.CR3")
        #expect(info.kind == .raw)
        #expect(info.orientation == 6)
        #expect(!info.isMissing)
        #expect(info.url.lastPathComponent == "IMG_42.CR3")

        try await library.database.markFilesMissing([id])
        let missingInfo = try #require(try await library.database.fileInfo(for: id))
        #expect(missingInfo.isMissing)
    }
}

// MARK: - Workspace layout (v4)

private func tableNames(at url: URL) throws -> Set<String> {
    let queue = try DatabaseQueue(path: url.path(percentEncoded: false))
    return try queue.read { db in
        Set(try String.fetchAll(db, sql: "SELECT name FROM sqlite_master WHERE type = 'table'"))
    }
}

@Test func aNewDocumentHasTheWorkspaceLayoutTableAndNoLayout() async throws {
    let directory = try projectDirectory()
    defer { try? FileManager.default.removeItem(at: directory) }
    let url = directory.appending(path: "Trip.mirume", directoryHint: .notDirectory)

    let document = try ProjectDocument(contentsOf: url)
    #expect(try tableNames(at: url).contains("workspace_layout"))
    #expect(try await document.workspaceLayoutJSON() == nil, "nothing saved is nil, not an empty layout")
    #expect(try await document.rawV2Workspace() == nil)
    try await document.releaseLock()
}

@Test func anUpgradedDocumentGainsTheLayoutTableAndKeepsItsV2Workspace() async throws {
    let directory = try projectDirectory()
    defer { try? FileManager.default.removeItem(at: directory) }
    let url = directory.appending(path: "Old.mirume", directoryHint: .notDirectory)

    // A document as a v3 build left it: a v2 workspace saved, no v4 table.
    let pinned = AssetID(FileID())
    let v2 = Workspace(
        tabs: [
            .single(Pane(viewState: ProjectViewState(sort: .filename()))),
            .split(leading: Pane(), trailing: Pane(kind: .item(pinned)), ratio: 0.3),
        ],
        activeTabIndex: 1
    )
    do {
        let queue = try DatabaseQueue(path: url.path(percentEncoded: false))
        try ProjectSchema.migrator().migrate(queue, upTo: "v3.collection-versions")
        let tabsJSON = String(decoding: try JSONEncoder().encode(v2.tabs), as: UTF8.self)
        try await queue.write { db in
            try db.execute(
                sql: "INSERT INTO workspace (id, tabs_json, active_tab, updated_at) VALUES (1, ?, 1, 0)",
                arguments: [tabsJSON]
            )
        }
        try queue.close()
    }
    #expect(try !tableNames(at: url).contains("workspace_layout"))

    let document = try ProjectDocument(contentsOf: url)
    #expect(try tableNames(at: url).contains("workspace_layout"))
    #expect(try await document.workspaceLayoutJSON() == nil)
    // Raw: the pinned pane survives even though its file is no member.
    #expect(try await document.rawV2Workspace() == v2)
    // Resolved: the old reader still drops it.
    #expect(try await document.workspace().tabs.count == 2)
    try await document.releaseLock()
}

@Test func workspaceLayoutJSONRoundTripsVerbatimAndReplacesTheRow() async throws {
    try await withProject { document in
        let first = Data(#"{"schemaVersion":1,"tabs":{},"tree":{"a":1}}"#.utf8)
        try await document.saveWorkspaceLayoutJSON(first)
        #expect(try await document.workspaceLayoutJSON() == first)

        let second = Data(#"{"schemaVersion":1,"tabs":{"x":{}},"tree":{"b":2}}"#.utf8)
        try await document.saveWorkspaceLayoutJSON(second)
        #expect(try await document.workspaceLayoutJSON() == second)
    }
}

@Test func workspaceLayoutSurvivesReopeningAndLeavesTheViewStateAlone() async throws {
    let directory = try projectDirectory()
    defer { try? FileManager.default.removeItem(at: directory) }
    let url = directory.appending(path: "Trip.mirume", directoryHint: .notDirectory)
    let layout = Data(#"{"schemaVersion":1}"#.utf8)

    let document = try ProjectDocument(contentsOf: url)
    try await document.saveViewState(ProjectViewState(sort: .size(ascending: false)))
    try await document.saveWorkspaceLayoutJSON(layout)
    try await document.releaseLock()

    let reopened = try ProjectDocument(contentsOf: url)
    #expect(try await reopened.workspaceLayoutJSON() == layout)
    #expect(try await reopened.viewState().sort == .size(ascending: false))
    try await reopened.releaseLock()
}

@Test func aReadOnlyDocumentReadsTheLayoutButRefusesToWriteOne() async throws {
    let directory = try projectDirectory()
    defer { try? FileManager.default.removeItem(at: directory) }
    let url = directory.appending(path: "Trip.mirume", directoryHint: .notDirectory)
    let layout = Data(#"{"schemaVersion":1,"tree":"held"}"#.utf8)

    let held = try ProjectDocument(contentsOf: url)
    try await held.saveWorkspaceLayoutJSON(layout)

    let second = try ProjectDocument(contentsOf: url)
    #expect(second.isReadOnly)
    #expect(try await second.workspaceLayoutJSON() == layout)
    let error = await #expect(throws: ProjectDocumentError.self) {
        try await second.saveWorkspaceLayoutJSON(Data(#"{"schemaVersion":1}"#.utf8))
    }
    if case .some(.readOnly) = error {} else { Issue.record("expected .readOnly, got \(String(describing: error))") }
    #expect(try await held.workspaceLayoutJSON() == layout, "the refused write changed nothing")
    try await held.releaseLock()
}
