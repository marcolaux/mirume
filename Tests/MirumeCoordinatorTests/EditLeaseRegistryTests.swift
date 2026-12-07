import Foundation
import Testing
import MirumeCore
import MirumeDevelop
@testable import MirumeCoordinator

@Test @MainActor func editLeaseAcquireConflictAndVirtualCopyIndependence() {
    let registry = EditLeaseRegistry()
    let win1 = EditOwnerID()
    let win2 = EditOwnerID()
    var focusedWin1 = false

    registry.register(EditLeaseParticipant(
        ownerID: win1,
        title: { "Trip 2026 — 1" },
        bringToFront: { focusedWin1 = true },
        relinquish: { _, _ in },
        onLeaseBecameAvailable: { _ in }
    ))
    registry.register(EditLeaseParticipant(
        ownerID: win2,
        title: { "Trip 2026 — 2" },
        bringToFront: {},
        relinquish: { _, _ in },
        onLeaseBecameAvailable: { _ in }
    ))

    let file = FileID()
    let original = AssetID(file)
    let copy = AssetID(file, copy: VirtualCopyID())

    #expect(registry.tryAcquire(original, for: win1) == .acquired)
    // Re-acquiring by same owner succeeds idempotently.
    #expect(registry.tryAcquire(original, for: win1) == .acquired)

    // Second window on same original is blocked and names Window 1.
    let conflict = registry.tryAcquire(original, for: win2)
    #expect(conflict == .blockedBy(EditLeaseInfo(assetID: original, ownerID: win1, ownerTitle: "Trip 2026 — 1")))

    // Virtual copy of the exact same RAW acquires independently with zero conflict.
    #expect(registry.tryAcquire(copy, for: win2) == .acquired)

    // Focus brings Window 1 forward.
    registry.focusHolder(of: original)
    #expect(focusedWin1)

    // Batch lock check reports only assets leased by others.
    let lockedForWin2 = registry.lockedAssets(in: [original, copy], excluding: win2)
    #expect(lockedForWin2.count == 1)
    #expect(lockedForWin2[original]?.ownerID == win1)
}

@Test @MainActor func editLeaseAtomicStealAwaitsRelinquishAndTransfers() async {
    let registry = EditLeaseRegistry()
    let win1 = EditOwnerID()
    let win2 = EditOwnerID()
    let photo = AssetID(FileID())

    var flushed = false
    var demotedTo: EditLeaseInfo?

    registry.register(EditLeaseParticipant(
        ownerID: win1,
        title: { "Window 1" },
        bringToFront: {},
        relinquish: { _, newHolder in
            // Simulate awaiting DB flush before handing over.
            try? await Task.sleep(for: .milliseconds(20))
            flushed = true
            demotedTo = newHolder
        },
        onLeaseBecameAvailable: { _ in }
    ))
    registry.register(EditLeaseParticipant(
        ownerID: win2,
        title: { "Window 2" },
        bringToFront: {},
        relinquish: { _, _ in },
        onLeaseBecameAvailable: { _ in }
    ))

    #expect(registry.tryAcquire(photo, for: win1) == .acquired)
    #expect(registry.tryAcquire(photo, for: win2) == .blockedBy(EditLeaseInfo(assetID: photo, ownerID: win1, ownerTitle: "Window 1")))

    let stolen = await registry.steal(photo, for: win2)
    #expect(stolen)
    #expect(flushed)
    #expect(demotedTo?.ownerID == win2)
    #expect(demotedTo?.ownerTitle == "Window 2")
    #expect(registry.leases[photo] == win2)
    #expect(registry.holder(of: photo, excluding: win1)?.ownerID == win2)
}

@Test @MainActor func editLeaseReleasePromotesFrontmostWaiterAndFiresIdleOnlyWhenEmpty() {
    let registry = EditLeaseRegistry()
    let win1 = EditOwnerID()
    let win2 = EditOwnerID()
    let win3 = EditOwnerID()
    let photo = AssetID(FileID())

    var promoted: [EditOwnerID] = []
    var fullyReleased: [AssetID] = []
    registry.onAssetFullyReleased = { fullyReleased.append($0) }

    registry.register(EditLeaseParticipant(
        ownerID: win1,
        title: { "W1" },
        windowOrder: { 0 },
        bringToFront: {},
        relinquish: { _, _ in },
        onLeaseBecameAvailable: { _ in }
    ))
    registry.register(EditLeaseParticipant(
        ownerID: win2,
        title: { "W2" },
        windowOrder: { 5 }, // further back
        bringToFront: {},
        relinquish: { _, _ in },
        onLeaseBecameAvailable: { id in
            promoted.append(win2)
            _ = registry.tryAcquire(id, for: win2)
        }
    ))
    registry.register(EditLeaseParticipant(
        ownerID: win3,
        title: { "W3" },
        windowOrder: { 1 }, // frontmost waiter!
        bringToFront: {},
        relinquish: { _, _ in },
        onLeaseBecameAvailable: { id in
            promoted.append(win3)
            _ = registry.tryAcquire(id, for: win3)
        }
    ))

    #expect(registry.tryAcquire(photo, for: win1) == .acquired)
    _ = registry.tryAcquire(photo, for: win2)
    _ = registry.tryAcquire(photo, for: win3)

    // Unregistering win1 (simulating window close) promotes frontmost waiter win3,
    // and does NOT fire onAssetFullyReleased because win3 took over.
    registry.unregister(win1)
    #expect(promoted == [win3])
    #expect(registry.leases[photo] == win3)
    #expect(fullyReleased.isEmpty)

    // win2 stops waiting, then win3 releases -> now fully released!
    registry.stopWaiting(for: photo, ownerID: win2)
    registry.release(photo, by: win3)
    #expect(registry.leases[photo] == nil)
    #expect(fullyReleased == [photo])
}

@Test @MainActor func editLeaseStealHandlesRequesterClosingMidRelinquish() async {
    let registry = EditLeaseRegistry()
    let win1 = EditOwnerID()
    let win2 = EditOwnerID()
    let photo = AssetID(FileID())

    var win1PromotedBack = false
    registry.register(EditLeaseParticipant(
        ownerID: win1,
        title: { "W1" },
        bringToFront: {},
        relinquish: { _, _ in
            // Requester closes its window while win1 is flushing to DB.
            registry.unregister(win2)
        },
        onLeaseBecameAvailable: { id in
            win1PromotedBack = true
            _ = registry.tryAcquire(id, for: win1)
        }
    ))
    registry.register(EditLeaseParticipant(
        ownerID: win2,
        title: { "W2" },
        bringToFront: {},
        relinquish: { _, _ in },
        onLeaseBecameAvailable: { _ in }
    ))

    #expect(registry.tryAcquire(photo, for: win1) == .acquired)
    let stolen = await registry.steal(photo, for: win2)
    #expect(!stolen)
    #expect(win1PromotedBack)
    #expect(registry.leases[photo] == win1)
}

@Test @MainActor func editLeaseBackAndForthStealPreservesWaiters() async {
    let registry = EditLeaseRegistry()
    let win1 = EditOwnerID()
    let win2 = EditOwnerID()
    let photo = AssetID(FileID())
    var win1AutoPromoted = false

    registry.register(EditLeaseParticipant(
        ownerID: win1,
        title: { "Window 1" },
        bringToFront: {},
        relinquish: { _, _ in },
        onLeaseBecameAvailable: { id in
            win1AutoPromoted = true
            _ = registry.tryAcquire(id, for: win1)
        }
    ))
    registry.register(EditLeaseParticipant(
        ownerID: win2,
        title: { "Window 2" },
        bringToFront: {},
        relinquish: { _, _ in },
        onLeaseBecameAvailable: { _ in }
    ))

    #expect(registry.tryAcquire(photo, for: win1) == .acquired)
    #expect(await registry.steal(photo, for: win2))
    #expect(registry.leases[photo] == win2)

    // When win2 releases after stealing, win1 (demoted to waiter) auto-promotes!
    registry.release(photo, by: win2)
    #expect(win1AutoPromoted)
    #expect(registry.leases[photo] == win1)
}


// MARK: - Tabs and split panes (window + tab ownership)

@MainActor
private func register(
    _ registry: EditLeaseRegistry, _ owner: EditOwnerID, title: String,
    window: UUID?, tab: TabID?,
    relinquish: @escaping @MainActor (AssetID, EditLeaseInfo) async -> Void = { _, _ in },
    onAvailable: @escaping @MainActor (AssetID) -> Void = { _ in }
) {
    registry.register(EditLeaseParticipant(
        ownerID: owner,
        title: { title },
        bringToFront: {},
        relinquish: relinquish,
        onLeaseBecameAvailable: onAvailable,
        windowID: window,
        tabID: tab
    ))
}

@Test @MainActor func editLeaseInfoReportsWindowAndTab() {
    let registry = EditLeaseRegistry()
    let window = UUID()
    let tab = TabID()
    let editor = EditOwnerID()
    let other = EditOwnerID()
    register(registry, editor, title: "Shoot — 1", window: window, tab: tab)
    register(registry, other, title: "Shoot — 2", window: UUID(), tab: TabID())

    let photo = AssetID(FileID())
    #expect(registry.tryAcquire(photo, for: editor) == .acquired)

    let info = registry.holder(of: photo, excluding: other)
    #expect(info?.windowID == window)
    #expect(info?.tabID == tab)
    #expect(info?.ownerTitle == "Shoot — 1")
    // The blocked result carries them too, for the conflict banner.
    #expect(registry.tryAcquire(photo, for: other) == .blockedBy(EditLeaseInfo(
        assetID: photo, ownerID: editor, ownerTitle: "Shoot — 1", windowID: window, tabID: tab)))
}

@Test @MainActor func sameWindowHolderTellsSplitPanesFromOtherWindows() {
    let registry = EditLeaseRegistry()
    let windowA = UUID()
    let windowB = UUID()
    let paneLeft = EditOwnerID()
    let paneRight = EditOwnerID()
    let otherWindow = EditOwnerID()
    let legacy = EditOwnerID()
    register(registry, paneLeft, title: "A", window: windowA, tab: TabID())
    register(registry, paneRight, title: "A", window: windowA, tab: TabID())
    register(registry, otherWindow, title: "B", window: windowB, tab: TabID())
    register(registry, legacy, title: "Legacy", window: nil, tab: nil)

    let inLeft = AssetID(FileID())
    let inOther = AssetID(FileID())
    let inLegacy = AssetID(FileID())
    let free = AssetID(FileID())
    #expect(registry.tryAcquire(inLeft, for: paneLeft) == .acquired)
    #expect(registry.tryAcquire(inOther, for: otherWindow) == .acquired)
    #expect(registry.tryAcquire(inLegacy, for: legacy) == .acquired)

    // A split pane of the same window holds it: a seamless handover.
    #expect(registry.sameWindowHolder(of: inLeft, in: windowA, excluding: paneRight)?.ownerID == paneLeft)
    // Held from another window: the banner, not a handover.
    #expect(registry.sameWindowHolder(of: inOther, in: windowA, excluding: paneRight) == nil)
    #expect(registry.holder(of: inOther, excluding: paneRight)?.windowID == windowB)
    // An editor that registered no window is never treated as a sibling pane.
    #expect(registry.sameWindowHolder(of: inLegacy, in: windowA, excluding: paneRight) == nil)
    // Free, or held by the asker itself: nothing to hand over.
    #expect(registry.sameWindowHolder(of: free, in: windowA, excluding: paneRight) == nil)
    #expect(registry.sameWindowHolder(of: inLeft, in: windowA, excluding: paneLeft) == nil)
}

@Test @MainActor func sameWindowTransferBetweenTabsKeepsOtherWindowBlocked() async {
    let registry = EditLeaseRegistry()
    let window = UUID()
    let otherWindowID = UUID()
    let tab1 = TabID()
    let tab2 = TabID()
    let tab3 = TabID()
    let editor1 = EditOwnerID()
    let editor2 = EditOwnerID()
    let editor3 = EditOwnerID()
    let photo = AssetID(FileID())

    var flushedByTab1 = false
    var flushedByTab2 = false
    register(registry, editor1, title: "Shoot — 1", window: window, tab: tab1,
             relinquish: { _, _ in flushedByTab1 = true })
    register(registry, editor2, title: "Shoot — 1", window: window, tab: tab2,
             relinquish: { _, _ in flushedByTab2 = true })
    register(registry, editor3, title: "Shoot — 2", window: otherWindowID, tab: tab3)

    #expect(registry.tryAcquire(photo, for: editor1) == .acquired)

    // Tab 2 in the same window gains focus: it sees a sibling holder and takes over.
    guard case .blockedBy(let blocking) = registry.tryAcquire(photo, for: editor2) else {
        Issue.record("tab 2 should see tab 1 holding the photo")
        return
    }
    #expect(blocking.tabID == tab1)
    #expect(registry.sameWindowHolder(of: photo, in: window, excluding: editor2)?.tabID == tab1)
    #expect(await registry.steal(photo, for: editor2))
    #expect(flushedByTab1)
    #expect(registry.leases[photo] == editor2)
    #expect(registry.holder(of: photo, excluding: editor1)?.tabID == tab2)

    // A tab in another window stays blocked, and the banner names the holder's window and tab.
    let conflict = registry.tryAcquire(photo, for: editor3)
    #expect(conflict == .blockedBy(EditLeaseInfo(
        assetID: photo, ownerID: editor2, ownerTitle: "Shoot — 1", windowID: window, tabID: tab2)))
    #expect(registry.sameWindowHolder(of: photo, in: otherWindowID, excluding: editor3) == nil)

    // And back again within the window: tab 1 takes it from tab 2 just as cleanly.
    #expect(await registry.steal(photo, for: editor1))
    #expect(flushedByTab2)
    #expect(registry.leases[photo] == editor1)
    #expect(registry.holder(of: photo, excluding: editor3)?.tabID == tab1)
}
