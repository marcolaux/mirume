import Foundation
import MirumeCore
import MirumeDevelop
import Observation

/// Identifies one editing surface (`DevelopModel` instance).
///
/// Keyed per editor rather than directly on `NSWindow` so the exact same
/// single-writer lease machinery works for Tabs & Split Views when two panes
/// inside one window show the same photo.
public struct EditOwnerID: Hashable, Sendable {
    public let rawValue: UUID

    public init(_ rawValue: UUID = UUID()) {
        self.rawValue = rawValue
    }
}

/// Public description of who holds an edit lease right now.
public struct EditLeaseInfo: Equatable, Sendable {
    public let assetID: AssetID
    public let ownerID: EditOwnerID
    public let ownerTitle: String
    /// The holder's library window, when it registered one. Two editors in
    /// the same window are split panes or tabs of one workspace, and hand the
    /// lease over on focus without the cross-window conflict banner.
    public let windowID: UUID?
    /// The holder's tab within that window, when it registered one.
    public let tabID: TabID?

    public init(
        assetID: AssetID, ownerID: EditOwnerID, ownerTitle: String,
        windowID: UUID? = nil, tabID: TabID? = nil
    ) {
        self.assetID = assetID
        self.ownerID = ownerID
        self.ownerTitle = ownerTitle
        self.windowID = windowID
        self.tabID = tabID
    }
}

/// Outcome of requesting exclusive editing access for an asset.
public enum EditLeaseResult: Equatable, Sendable {
    case acquired
    case blockedBy(EditLeaseInfo)
}

/// Callback bundle registered by each `DevelopModel` with `EditLeaseRegistry`.
@MainActor
public struct EditLeaseParticipant {
    public let ownerID: EditOwnerID
    public let title: @MainActor () -> String
    /// Lower numbers are closer to front (matching `NSWindow.orderedIndex`).
    /// Used when 2+ windows are waiting for a released lease so the frontmost
    /// waiting window wins promotion (D4).
    public let windowOrder: @MainActor () -> Int
    public let bringToFront: @MainActor () -> Void
    /// Called during "Edit Here" (steal): cleanly ends active gestures/overlays,
    /// flushes and awaits all DB recipe writes, and transitions self to read-only
    /// naming `newHolder`.
    public let relinquish: @MainActor (AssetID, EditLeaseInfo) async -> Void
    /// Called when a lease on `assetID` is released and this participant is
    /// selected to be promoted from read-only to active editor.
    public let onLeaseBecameAvailable: @MainActor (AssetID) -> Void
    /// The library window this editor lives in (`WindowID.rawValue`).
    public let windowID: UUID?
    /// The workspace tab this editor belongs to.
    public let tabID: TabID?

    public init(
        ownerID: EditOwnerID,
        title: @escaping @MainActor () -> String,
        windowOrder: @escaping @MainActor () -> Int = { Int.max },
        bringToFront: @escaping @MainActor () -> Void,
        relinquish: @escaping @MainActor (AssetID, EditLeaseInfo) async -> Void,
        onLeaseBecameAvailable: @escaping @MainActor (AssetID) -> Void,
        windowID: UUID? = nil,
        tabID: TabID? = nil
    ) {
        self.windowID = windowID
        self.tabID = tabID
        self.ownerID = ownerID
        self.title = title
        self.windowOrder = windowOrder
        self.bringToFront = bringToFront
        self.relinquish = relinquish
        self.onLeaseBecameAvailable = onLeaseBecameAvailable
    }
}

/// Process-wide coordinator enforcing single-writer editing per `AssetID`
/// across all windows (and future tabs/split panes).
///
/// Any number of windows may view an asset in the grid or full-screen viewer
/// without acquiring a lease. Only entering the Edit face acquires a lease;
/// other windows entering Edit on the same `AssetID` enter read-only blocked
/// mode with explicit **Show Editing Window** and atomic **Edit Here** steal
/// actions, and automatically unlock when the holder leaves the photo (D4).
@MainActor
@Observable
public final class EditLeaseRegistry {
    /// Active leases: at most one editor per `AssetID`.
    public private(set) var leases: [AssetID: EditOwnerID] = [:]
    /// Assets currently mid-handoff while awaiting the previous holder's DB flush.
    public private(set) var stealingAssets: Set<AssetID> = []

    @ObservationIgnored private var participants: [EditOwnerID: EditLeaseParticipant] = [:]
    /// Owners currently displaying the Edit face in read-only mode waiting on an asset.
    @ObservationIgnored private var waiters: [AssetID: [EditOwnerID]] = [:]
    /// Invoked when an asset's last editor releases its lease and no waiting
    /// editor takes over — used to notify `ImmichPublishService.noteIdle(_:)`.
    @ObservationIgnored public var onAssetFullyReleased: (@MainActor (AssetID) -> Void)?

    public init() {}

    public func register(_ participant: EditLeaseParticipant) {
        participants[participant.ownerID] = participant
    }

    public func unregister(_ ownerID: EditOwnerID) {
        participants.removeValue(forKey: ownerID)
        for assetID in Array(waiters.keys) {
            removeWaiter(ownerID, for: assetID)
        }
        let held = leases.compactMap { $0.value == ownerID ? $0.key : nil }
        for assetID in held {
            release(assetID, by: ownerID)
        }
    }

    /// Attempts to acquire the exclusive edit lease for `assetID`.
    /// Returns `.acquired` if granted (or already held by `ownerID`), or
    /// `.blockedBy(EditLeaseInfo)` if another owner holds it (and registers
    /// `ownerID` as a waiter for automatic promotion on release).
    public func tryAcquire(_ assetID: AssetID, for ownerID: EditOwnerID) -> EditLeaseResult {
        if let holderID = leases[assetID] {
            if holderID == ownerID {
                removeWaiter(ownerID, for: assetID)
                return .acquired
            }
            addWaiter(ownerID, for: assetID)
            return .blockedBy(makeInfo(assetID: assetID, ownerID: holderID))
        }
        leases[assetID] = ownerID
        removeWaiter(ownerID, for: assetID)
        return .acquired
    }

    /// Releases `assetID` if held by `ownerID` (and removes `ownerID` from
    /// waiters). Promotes the frontmost waiting editor if any; otherwise fires
    /// `onAssetFullyReleased(assetID)`.
    public func release(_ assetID: AssetID, by ownerID: EditOwnerID) {
        removeWaiter(ownerID, for: assetID)
        guard leases[assetID] == ownerID else { return }
        leases.removeValue(forKey: assetID)
        promoteNextWaiter(for: assetID)
        if leases[assetID] == nil {
            onAssetFullyReleased?(assetID)
        }
    }

    /// Removes `ownerID` from the waiter list for `assetID` (e.g. navigated
    /// away or left the Edit face while blocked).
    public func stopWaiting(for assetID: AssetID, ownerID: EditOwnerID) {
        removeWaiter(ownerID, for: assetID)
    }

    /// Brings the window currently holding `assetID` to the foreground and
    /// makes it key.
    public func focusHolder(of assetID: AssetID) {
        guard let holderID = leases[assetID], let participant = participants[holderID] else { return }
        participant.bringToFront()
    }

    /// Atomically steals the edit lease from the current holder and grants it
    /// to `newOwner`.
    ///
    /// 1. Awaits `currentHolder.relinquish(assetID, newHolderInfo)` (ends
    ///    active drags/overlays, flushes & awaits DB recipe writes, demotes to
    ///    read-only).
    /// 2. Transfers `leases[assetID] = newOwner` and demotes the old holder to
    ///    the waiter list (so it auto-unlocks if `newOwner` later leaves).
    /// 3. Returns `true` if `newOwner` now holds the lease.
    public func steal(_ assetID: AssetID, for newOwner: EditOwnerID) async -> Bool {
        if leases[assetID] == newOwner {
            removeWaiter(newOwner, for: assetID)
            return true
        }
        guard !stealingAssets.contains(assetID) else { return false }
        guard let oldHolderID = leases[assetID] else {
            leases[assetID] = newOwner
            removeWaiter(newOwner, for: assetID)
            return true
        }

        stealingAssets.insert(assetID)
        defer { stealingAssets.remove(assetID) }

        let newInfo = makeInfo(assetID: assetID, ownerID: newOwner)
        if let oldParticipant = participants[oldHolderID] {
            await oldParticipant.relinquish(assetID, newInfo)
        }

        // If the requester unregistered (e.g. closed its window) while awaiting
        // the old holder's flush, do not leave a dead owner holding the lease.
        guard participants[newOwner] != nil else {
            if leases[assetID] == oldHolderID {
                leases.removeValue(forKey: assetID)
                if participants[oldHolderID] != nil {
                    addWaiter(oldHolderID, for: assetID)
                }
                promoteNextWaiter(for: assetID)
                if leases[assetID] == nil {
                    onAssetFullyReleased?(assetID)
                }
            }
            return false
        }

        leases[assetID] = newOwner
        removeWaiter(newOwner, for: assetID)
        if oldHolderID != newOwner, participants[oldHolderID] != nil {
            addWaiter(oldHolderID, for: assetID)
        }
        return true
    }

    /// Returns lease info if `assetID` is currently held by someone other than
    /// `excluding`, with the holder's live window title.
    public func holder(of assetID: AssetID, excluding ownerID: EditOwnerID? = nil) -> EditLeaseInfo? {
        guard let holderID = leases[assetID], holderID != ownerID else { return nil }
        return makeInfo(assetID: assetID, ownerID: holderID)
    }

    /// The holder of `assetID` when it is another editor in the *same* library
    /// window — another tab or split pane of one workspace — and nil when the
    /// lease is free, held by `ownerID` itself, held from another window, or
    /// held by an editor that registered no window.
    ///
    /// A split pane gaining focus uses this to take the lease over at once
    /// (`steal`, which flushes the inactive pane's pending save first) instead
    /// of showing the cross-window "Editing in another window" banner.
    public func sameWindowHolder(
        of assetID: AssetID, in windowID: UUID, excluding ownerID: EditOwnerID
    ) -> EditLeaseInfo? {
        guard let info = holder(of: assetID, excluding: ownerID), info.windowID == windowID else { return nil }
        return info
    }

    /// Batch helper for Paste, Sync, Apply Style, and Undo/Redo.
    public func lockedAssets(in ids: [AssetID], excluding ownerID: EditOwnerID) -> [AssetID: EditLeaseInfo] {
        var result: [AssetID: EditLeaseInfo] = [:]
        for id in ids {
            if let info = holder(of: id, excluding: ownerID) {
                result[id] = info
            }
        }
        return result
    }

    // MARK: - Waiters

    private func addWaiter(_ ownerID: EditOwnerID, for assetID: AssetID) {
        var list = waiters[assetID] ?? []
        if !list.contains(ownerID) {
            list.append(ownerID)
            waiters[assetID] = list
        }
    }

    private func removeWaiter(_ ownerID: EditOwnerID, for assetID: AssetID) {
        guard var list = waiters[assetID] else { return }
        list.removeAll { $0 == ownerID }
        waiters[assetID] = list.isEmpty ? nil : list
    }

    private func promoteNextWaiter(for assetID: AssetID) {
        while let list = waiters[assetID], !list.isEmpty {
            // Pick the frontmost registered waiter (stable tie-break by FIFO).
            var bestIndex: Int?
            var bestOrder = Int.max
            for (index, candidate) in list.enumerated() {
                guard let participant = participants[candidate] else { continue }
                let order = participant.windowOrder()
                if bestIndex == nil || order < bestOrder {
                    bestIndex = index
                    bestOrder = order
                }
            }
            guard let chosenIndex = bestIndex else {
                waiters.removeValue(forKey: assetID)
                return
            }
            let chosenID = list[chosenIndex]
            removeWaiter(chosenID, for: assetID)
            guard let participant = participants[chosenID] else { continue }
            participant.onLeaseBecameAvailable(assetID)
            if leases[assetID] != nil { return }
        }
    }

    private func makeInfo(assetID: AssetID, ownerID: EditOwnerID) -> EditLeaseInfo {
        let participant = participants[ownerID]
        return EditLeaseInfo(
            assetID: assetID,
            ownerID: ownerID,
            ownerTitle: participant?.title() ?? "",
            windowID: participant?.windowID,
            tabID: participant?.tabID
        )
    }
}
