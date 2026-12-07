import Foundation
import GRDB
import Testing
import MirumeCore
@testable import MirumeDB

private func makeProjectURL() throws -> URL {
    let directory = FileManager.default.temporaryDirectory
        .appending(path: "mirume-workspace-tests-\(UUID().uuidString)", directoryHint: .isDirectory)
    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    return directory.appending(path: "Trip.mirume", directoryHint: .notDirectory)
}

// MARK: - Advisory locking

/// Writes a lock row directly, standing in for another process — or another
/// machine, which is the case that matters and cannot be simulated any other
/// way. Done here rather than through a test-only method on `ProjectDocument`,
/// so the shipped type carries no backdoor.
private func writeLockRow(at url: URL, host: String, pid: Int32, heartbeatAgo: TimeInterval) throws {
    let queue = try DatabaseQueue(path: url.path(percentEncoded: false))
    let now = Date().timeIntervalSince1970
    try queue.write { db in
        try db.execute(
            sql: """
                INSERT INTO access_lock (id, host, process_id, owner_token, taken_at, heartbeat_at)
                VALUES (1, ?, ?, ?, ?, ?)
                ON CONFLICT(id) DO UPDATE SET
                    host = excluded.host, process_id = excluded.process_id,
                    owner_token = excluded.owner_token,
                    taken_at = excluded.taken_at, heartbeat_at = excluded.heartbeat_at
                """,
            arguments: [host, pid, "forged-\(UUID().uuidString)", now - heartbeatAgo, now - heartbeatAgo]
        )
    }
}

@Test func aSecondOpenIsReadOnlyAndNamesTheHolder() async throws {
    let url = try makeProjectURL()
    defer { try? FileManager.default.removeItem(at: url.deletingLastPathComponent()) }

    let first = try ProjectDocument(contentsOf: url)
    #expect(first.blockedBy == nil)
    #expect(!first.isReadOnly)

    // A project on a share is reachable from a second machine, and SQLite's
    // locking over SMB cannot arbitrate that. Advisory, but never silent.
    let second = try ProjectDocument(contentsOf: url)
    let holder = try #require(second.blockedBy)
    #expect(second.isReadOnly)
    #expect(holder.isCurrentProcess, "same process here, but the mechanism is host + pid")

    await #expect(throws: ProjectDocumentError.self) {
        try await second.setMembership([FileID()])
    }
    // Reading is unaffected: a locked project is still fully browsable.
    #expect(try await second.membership().isEmpty)

    _ = first
}

@Test func releasingTheLockLetsTheNextOpenWrite() async throws {
    let url = try makeProjectURL()
    defer { try? FileManager.default.removeItem(at: url.deletingLastPathComponent()) }

    let first = try ProjectDocument(contentsOf: url)
    try await first.releaseLock()

    let second = try ProjectDocument(contentsOf: url)
    #expect(second.blockedBy == nil, "closing cleanly must not make the next machine wait out the timeout")
    try await second.setMembership([FileID()])
    #expect(try await second.membership().count == 1)
}

@Test func aLockFromADeadProcessOnThisHostIsTakenOverImmediately() async throws {
    let url = try makeProjectURL()
    defer { try? FileManager.default.removeItem(at: url.deletingLastPathComponent()) }

    let owner = try ProjectDocument(contentsOf: url)
    try await owner.releaseLock()

    // A fresh heartbeat, but from a PID on this host that cannot exist. Waiting
    // out a five-minute timeout after our own app crashed would be
    // indefensible, so liveness short-circuits it.
    try writeLockRow(at: url, host: ProcessInfo.processInfo.hostName, pid: 0x7FFF_FFFE, heartbeatAgo: 1)

    let reopened = try ProjectDocument(contentsOf: url)
    #expect(reopened.blockedBy == nil)
}

@Test func aLockFromAnotherHostIsHonouredUntilItsHeartbeatGoesStale() async throws {
    let url = try makeProjectURL()
    defer { try? FileManager.default.removeItem(at: url.deletingLastPathComponent()) }

    let owner = try ProjectDocument(contentsOf: url)
    try await owner.releaseLock()

    // Liveness is unknowable across machines, so the heartbeat is the only
    // evidence there is — and a live one has to be believed.
    try writeLockRow(at: url, host: "someone-elses-mac", pid: 1234, heartbeatAgo: 30)
    let blocked = try ProjectDocument(contentsOf: url)
    #expect(blocked.blockedBy?.host == "someone-elses-mac")
    #expect(blocked.isReadOnly)

    try writeLockRow(
        at: url,
        host: "someone-elses-mac",
        pid: 1234,
        heartbeatAgo: ProjectDocument.lockTimeout + 60
    )
    let takenOver = try ProjectDocument(contentsOf: url)
    #expect(takenOver.blockedBy == nil, "a heartbeat older than the timeout means abandoned")
}

@Test func refreshingTheHeartbeatKeepsAnIdleProjectHeld() async throws {
    let url = try makeProjectURL()
    defer { try? FileManager.default.removeItem(at: url.deletingLastPathComponent()) }

    let owner = try ProjectDocument(contentsOf: url)
    // A document left open all afternoon without an edit is still legitimately
    // open, which is why the heartbeat is driven by the app lifecycle rather
    // than by writes.
    try await owner.refreshLock()

    let second = try ProjectDocument(contentsOf: url)
    #expect(second.blockedBy != nil)
}

// MARK: - Incremental canvas

@Test func movingItemsLeavesTheRestOfTheLayoutAlone() async throws {
    let url = try makeProjectURL()
    defer { try? FileManager.default.removeItem(at: url.deletingLastPathComponent()) }
    let document = try ProjectDocument(contentsOf: url)

    let ids = (0..<3).map { _ in FileID() }
    try await document.setMembership(ids)
    try await document.setCanvasLayout(ids.enumerated().map { index, id in
        CanvasItem(fileID: id, x: Double(index) * 100, y: 0, width: 50, height: 50, z: index)
    })

    try await document.moveCanvasItems([
        CanvasItem(fileID: ids[1], x: 999, y: 888, width: 50, height: 50, z: 1)
    ])

    let layout = try await document.canvasLayout()
    #expect(layout.count == 3, "untouched items are not rewritten and not lost")
    #expect(layout.first { $0.fileID == ids[1] }?.x == 999)
    #expect(layout.first { $0.fileID == ids[0] }?.x == 0)
    #expect(layout.first { $0.fileID == ids[2] }?.x == 200)
}

@Test func removingACanvasItemIsALayoutEditNotARemoval() async throws {
    let url = try makeProjectURL()
    defer { try? FileManager.default.removeItem(at: url.deletingLastPathComponent()) }
    let document = try ProjectDocument(contentsOf: url)

    let id = FileID()
    try await document.setMembership([id])
    try await document.setCanvasLayout([CanvasItem(fileID: id, x: 0, y: 0, width: 10, height: 10)])

    try await document.removeCanvasItems([id])
    #expect(try await document.canvasLayout().isEmpty)
    #expect(try await document.membership() == [id], "taking it off the board does not take it out of the project")
}

// MARK: - Workspace

@Test func workspaceRoundTripsThroughTheDocument() async throws {
    let url = try makeProjectURL()
    defer { try? FileManager.default.removeItem(at: url.deletingLastPathComponent()) }
    let document = try ProjectDocument(contentsOf: url)

    let pinned = FileID()
    try await document.setMembership([pinned])
    let workspace = Workspace(
        tabs: [
            .single(Pane(viewMode: .canvas)),
            .split(
                leading: Pane(viewState: ProjectViewState(filter: GridFilter(rating: .atLeast(4)))),
                trailing: Pane(kind: .item(AssetID(pinned))),
                ratio: 0.6
            ),
        ],
        activeTabIndex: 1
    )
    try await document.saveWorkspace(workspace)

    let restored = try await document.workspace()
    #expect(restored.tabs.count == 2)
    #expect(restored.activeTabIndex == 1)
    #expect(restored.tabs[0].panes.first?.viewMode == .canvas)
    #expect(restored.tabs[1].panes.last?.pinnedItem == AssetID(pinned))
    if case let .split(_, _, ratio) = restored.tabs[1] { #expect(ratio == 0.6) } else { Issue.record("split lost") }
}

@Test func aPanePinnedToANonMemberIsDroppedRatherThanRestoredBroken() async throws {
    let removed = FileID()
    let kept = FileID()
    let workspace = Workspace(tabs: [
        .single(Pane(kind: .item(AssetID(removed)))),
        .single(Pane(kind: .item(AssetID(kept)))),
    ], activeTabIndex: 1)

    let resolved = workspace.resolved(membership: [kept])
    #expect(resolved.tabs.count == 1)
    #expect(resolved.tabs[0].panes.first?.pinnedItem == AssetID(kept))
    #expect(resolved.activeTabIndex == 0, "the active index is clamped rather than left dangling")
}

@Test func aSplitThatLosesOneSideCollapsesToTheSurvivor() async throws {
    let gone = FileID(), kept = FileID()
    let workspace = Workspace(tabs: [
        .split(leading: Pane(kind: .item(AssetID(gone))), trailing: Pane(kind: .item(AssetID(kept))), ratio: 0.5)
    ])

    let resolved = workspace.resolved(membership: [kept])
    #expect(resolved.tabs.count == 1)
    // A half-empty split is worse than no split.
    if case let .single(pane) = resolved.tabs[0] {
        #expect(pane.pinnedItem == AssetID(kept))
    } else {
        Issue.record("expected the split to collapse")
    }
}

@Test func aProjectAlwaysOpensWithAtLeastOnePane() async throws {
    let workspace = Workspace(tabs: [
        .single(Pane(kind: .item(AssetID(FileID())))),
        .split(leading: Pane(kind: .item(AssetID(FileID()))), trailing: Pane(kind: .item(AssetID(FileID()))), ratio: 0.5),
    ])

    // Everything resolves away. A window with no content is not a state the
    // user can click their way out of.
    let resolved = workspace.resolved(membership: [])
    #expect(resolved.tabs.count == 1)
    #expect(resolved.tabs[0].panes.first?.kind == .scope)
    #expect(resolved.activeTabIndex == 0)
}

@Test func scopePanesSurviveRegardlessOfMembership() async throws {
    let workspace = Workspace(tabs: [.single(Pane(kind: .scope, viewMode: .canvas))])
    let resolved = workspace.resolved(membership: [])
    #expect(resolved.tabs[0].panes.first?.viewMode == .canvas, "an empty scope is a valid view, not a broken one")
}

@Test func restoreCarriesTheWorkspaceAndTheLockState() async throws {
    try await withLibrary { library in
        let url = try makeProjectURL()
        defer { try? FileManager.default.removeItem(at: url.deletingLastPathComponent()) }
        let document = try ProjectDocument(contentsOf: url)

        let observed = observedFile(root: library.rootA, volume: library.local, path: "IMG_1.CR3", inode: 900)
        let id = try #require(try await library.matcher.resolve([observed])[0].fileID)
        try await document.setMembership([id])
        try await document.saveWorkspace(Workspace(tabs: [.single(Pane(kind: .item(AssetID(id))))]))

        let restored = try await library.database.restore(document)
        #expect(restored.workspace.tabs.count == 1)
        #expect(restored.blockedBy == nil)
    }
}
