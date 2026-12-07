import AppKit
import Foundation
import MirumeCore
import MirumeDB
import MirumeDevelop
import MirumeIngest

/// Stable identity for one library window. Per-surface thumbnail bookkeeping
/// is scoped by `TabID` instead (one grid, viewer and editor per tab), so two
/// split panes of one window never cancel each other's reads.
struct WindowID: Hashable, Sendable {
    let rawValue: UUID
    init(_ rawValue: UUID = UUID()) { self.rawValue = rawValue }
}

/// The grid's view of thumbnails: a synchronous memory cache, one shared task
/// per version, and cancellation that actually reaches the read.
///
/// Cancellation is a bandwidth feature here, not hygiene. On a 100 Mbit link a
/// wasted 2 MB read costs ~170 ms of the machine's entire I/O budget, so a fast
/// scroll past 500 cells must be able to withdraw the work it just asked for.
/// Demand is therefore reference-counted: a cell appearing and the prefetcher
/// looking ahead — or two windows viewing the same photo — are demands on one
/// task, and the task is cancelled only when the last of them goes away.
@MainActor
final class ThumbnailProvider {
    private struct PrefetchKey: Hashable {
        let owner: TabID
        let assetID: AssetID
    }

    private let pipeline: ThumbnailPipeline
    private let logCorrections: LogCorrectionService
    private let memory = NSCache<NSString, ImageBox>()

    private var tasks: [AssetID: Task<DecodedThumbnail?, Never>] = [:]
    private var demands: [AssetID: Set<UUID>] = [:]
    /// Tokens held on behalf of each tab's prefetcher, so a cancel callback
    /// withdraws only that tab's look-ahead and never touches another tab's
    /// (or split pane's, or window's) prefetch or a visible cell.
    private var prefetchTokens: [PrefetchKey: UUID] = [:]

    private let loupeCache = NSCache<NSString, ImageBox>()

    /// Edited tiles currently showing the photo as it was (before/after `\` in
    /// the grid), scoped per tab so toggling in one pane never flips tiles in
    /// another pane or window.
    private var originalTilesByOwner: [TabID: Set<AssetID>] = [:]
    private let originalMemory = NSCache<NSString, ImageBox>()

    /// Per-tab edit maps (tile → edit, built from that tab's grid contents),
    /// merged into `gridEdits` so two tabs or windows on different scopes or
    /// projects never wipe each other's edited tile entries.
    private var editsByOwner: [TabID: [AssetID: GridEdit]] = [:]
    /// Union of every open tab's grid edits.
    private(set) var gridEdits: [AssetID: GridEdit] = [:]
    /// Tiles showing a live develop preview (see `showLiveTile`). Their
    /// decoded image is newer than any saved edit, so a saved hash arriving
    /// late must not throw it away.
    private var liveTiles: Set<AssetID> = []
    private var fullTasks: [AssetID: Task<DecodedThumbnail?, Never>] = [:]
    private var fullDemands: [AssetID: Set<TabID>] = [:]
    private var loupeTasks: [AssetID: Task<DecodedThumbnail?, Never>] = [:]
    private var loupeDemands: [AssetID: Set<TabID>] = [:]

    init(pipeline: ThumbnailPipeline, logCorrections: LogCorrectionService) {
        self.pipeline = pipeline
        self.logCorrections = logCorrections
        // ~256 MB of decoded tiles. Costed in bytes rather than counted,
        // because a 512 px tile and a 128 px tile are not the same object.
        memory.totalCostLimit = 256 * 1024 * 1024
        // A 3200 px tile is ~40 MB decoded, so this is a handful of frames —
        // which is all the viewer needs: the current one and its neighbours.
        loupeCache.totalCostLimit = 512 * 1024 * 1024
        loupeCache.countLimit = 12
    }

    /// A cache hit, without awaiting. Lets a recycled cell paint the right
    /// image in the same turn of the run loop it is configured in, which is the
    /// difference between a grid that scrolls and one that flickers.
    func cached(_ id: AssetID, for owner: TabID? = nil) -> DecodedThumbnail? {
        if let owner, originalTilesByOwner[owner]?.contains(id) == true {
            return originalMemory.object(forKey: Self.cacheKey(id))?.value
        }
        return memory.object(forKey: Self.cacheKey(id))?.value
    }

    /// `\` over the grid: the selected edited tiles show the photo as shot in
    /// `owner`'s grid, or go back to the edit. Returns whether any tile was edited.
    @discardableResult
    func toggleOriginal(_ ids: [AssetID], for owner: TabID) -> Bool {
        let edited = ids.filter { gridEdits[$0] != nil }
        guard !edited.isEmpty else { return false }
        var set = originalTilesByOwner[owner] ?? []
        if edited.allSatisfy(set.contains) {
            set.subtract(edited)
        } else {
            set.formUnion(edited)
        }
        if set.isEmpty {
            originalTilesByOwner.removeValue(forKey: owner)
        } else {
            originalTilesByOwner[owner] = set
        }
        NotificationCenter.default.post(
            name: .liveTilesChanged,
            object: self,
            userInfo: ["ids": Set(edited), "ownerID": owner]
        )
        return true
    }

    /// Forgets every decoded picture in memory, after the cache on disk has been
    /// cleared. Cells on screen keep what they show until they next ask.
    func forgetDecodedImages() {
        memory.removeAllObjects()
        loupeCache.removeAllObjects()
        originalMemory.removeAllObjects()
    }

    /// Back to the edits for `owner`, e.g. when its selection moves on.
    func clearOriginalTiles(for owner: TabID) {
        guard let ids = originalTilesByOwner.removeValue(forKey: owner), !ids.isEmpty else { return }
        if originalTilesByOwner.isEmpty { originalMemory.removeAllObjects() }
        NotificationCenter.default.post(
            name: .liveTilesChanged,
            object: self,
            userInfo: ["ids": ids, "ownerID": owner]
        )
    }

    /// Withdraws every grid look-ahead `owner` holds — a tab going hidden.
    /// Visible cells of other tabs and their prefetches are untouched, and a
    /// read is cancelled only when nobody else still wants it.
    func cancelAllPrefetch(for owner: TabID) {
        let keys = prefetchTokens.keys.filter { $0.owner == owner }
        for key in keys {
            if let token = prefetchTokens.removeValue(forKey: key) {
                withdraw(token, for: key.assetID)
            }
        }
    }

    /// Releases all of `owner`'s bookkeeping when its tab closes: look-ahead,
    /// loupe and full-render demands, before/after tiles and its edit map.
    func clearOwner(_ owner: TabID) {
        cancelAllPrefetch(for: owner)
        cancelLoupeLoads(for: owner, keeping: [])
        cancelFullLoads(for: owner)
        originalTilesByOwner.removeValue(forKey: owner)
        if originalTilesByOwner.isEmpty { originalMemory.removeAllObjects() }
        if editsByOwner.removeValue(forKey: owner) != nil {
            recomputeGridEdits(preferring: nil)
        }
    }

    /// The unedited tile of an item whose edit is on show.
    private func originalImage(for item: Asset, priority: WorkPriority) async -> DecodedThumbnail? {
        if let hit = originalMemory.object(forKey: Self.cacheKey(item.id))?.value { return hit }
        let decoded = await pipeline.gridThumbnail(for: item, priority: priority)
        if let decoded {
            originalMemory.setObject(ImageBox(decoded), forKey: Self.cacheKey(item.id), cost: decoded.byteCount)
        }
        return decoded
    }

    func image(for item: Asset, priority: WorkPriority, owner: TabID? = nil) async -> DecodedThumbnail? {
        if let owner, originalTilesByOwner[owner]?.contains(item.id) == true {
            return await originalImage(for: item, priority: priority)
        }
        if let hit = cached(item.id, for: owner) { return hit }

        let token = UUID()
        let existed = tasks[item.id] != nil
        let task = task(for: item, priority: priority)
        demands[item.id, default: []].insert(token)

        // A cell actually showing the item supersedes this tab's look-ahead
        // that asked for it. Without this the prefetch demand is never
        // withdrawn: the collection view sends a cancel only for items it does
        // *not* display.
        if let owner,
           let superseded = prefetchTokens.removeValue(forKey: PrefetchKey(owner: owner, assetID: item.id)) {
            withdraw(superseded, for: item.id)
        }
        // And its read moves up to match. The task was created by the
        // prefetch, at the prefetch's priority; left there, the tile on screen
        // waited behind every older look-ahead in the volume's queue.
        if existed, priority >= .visibleThumbnail {
            Task { [pipeline] in await pipeline.promote(.init(id: item.id, tier: .grid), to: priority) }
        }

        let result = await withTaskCancellationHandler {
            await task.value
        } onCancel: {
            Task { @MainActor in self.withdraw(token, for: item.id) }
        }

        withdraw(token, for: item.id)
        return result
    }

    /// The viewer's tier. Separate from the grid's cache and its demand
    /// bookkeeping: a loupe render is expensive and long-lived, and one is worth
    /// keeping around for the neighbours the user is about to arrow into.
    func loupeImage(for item: Asset, priority: WorkPriority, owner: TabID) async -> DecodedThumbnail? {
        if let hit = loupeCache.object(forKey: Self.cacheKey(item.id))?.value { return hit }
        loupeDemands[item.id, default: []].insert(owner)
        if let existing = loupeTasks[item.id] {
            // Usually a neighbour preload, queued as look-ahead — and look-ahead
            // now waits while anything on screen does, so unpromoted it would
            // wait for the frame the user is looking at, which is itself.
            if priority > .prefetchThumbnail {
                Task { [pipeline] in await pipeline.promote(.init(id: item.id, tier: .loupe), to: priority) }
            }
            return await existing.value
        }

        let box = TaskBox()
        let task = Task { [pipeline] in
            let decoded = await pipeline.loupeThumbnail(for: item, priority: priority)
            if let decoded, !Task.isCancelled { self.storeLoupe(decoded, for: item.id) }
            // Only our own entry. A cancelled read that unwinds late must not
            // deregister the replacement `cancelLoupeLoads` already let start,
            // or the next request starts a third read of the same frame.
            if let mine = box.task, self.loupeTasks[item.id] == mine {
                self.loupeTasks[item.id] = nil
                self.loupeDemands[item.id] = nil
            }
            return decoded
        }
        box.task = task
        loupeTasks[item.id] = task
        return await task.value
    }

    /// The true render, behind the loupe preview.
    ///
    /// Not cached in memory and not prefetched: it is a 4096 px image and a
    /// demosaic, one frame is enough, and the disk cache is what makes a second
    /// visit instant.
    func fullImage(for item: Asset, priority: WorkPriority, owner: TabID) async -> DecodedThumbnail? {
        fullDemands[item.id, default: []].insert(owner)
        if let existing = fullTasks[item.id] {
            Task { [pipeline] in await pipeline.promote(.init(id: item.id, tier: .full), to: priority) }
            return await existing.value
        }
        let box = TaskBox()
        let task = Task { [pipeline] in
            let decoded = await pipeline.fullThumbnail(for: item, priority: priority)
            if let mine = box.task, self.fullTasks[item.id] == mine {
                self.fullTasks[item.id] = nil
                self.fullDemands[item.id] = nil
            }
            return decoded
        }
        box.task = task
        fullTasks[item.id] = task
        return await task.value
    }

    /// Whether this item's file is on a local disk rather than a network volume.
    func isOnLocalVolume(_ item: Asset) async -> Bool {
        await pipeline.isOnLocalVolume(item)
    }

    /// Keeps background work off this item's volume until `endHold`.
    func beginHold(for item: Asset) async -> ThumbnailPipeline.VolumeHold? {
        await pipeline.beginHold(for: item)
    }

    /// For a file that is not a grid item: an original being published.
    func beginHold(forFileAt url: URL) async -> ThumbnailPipeline.VolumeHold? {
        await pipeline.beginHold(forFileAt: url)
    }

    func endHold(_ hold: ThumbnailPipeline.VolumeHold) async {
        await hold.queue.endHold(hold.id)
    }

    /// Withdraws `owner`'s full-render demand, cancelling the underlying
    /// render only if no other tab is waiting on it.
    func cancelFullLoads(for owner: TabID) {
        for (id, var holders) in fullDemands where holders.contains(owner) {
            holders.remove(owner)
            if holders.isEmpty {
                fullDemands.removeValue(forKey: id)
                fullTasks.removeValue(forKey: id)?.cancel()
            } else {
                fullDemands[id] = holders
            }
        }
    }

    /// Look-ahead for the viewer, biased in the direction of travel by the
    /// caller. Fire-and-forget: the result lands in the cache, and the arrow
    /// press that wants it finds it already there.
    func prefetchLoupe(_ items: [Asset], for owner: TabID) {
        for item in items where loupeCache.object(forKey: Self.cacheKey(item.id)) == nil {
            loupeDemands[item.id, default: []].insert(owner)
            guard loupeTasks[item.id] == nil else { continue }
            Task { _ = await self.loupeImage(for: item, priority: .prefetchThumbnail, owner: owner) }
        }
    }

    /// Withdraws `owner`'s loupe demands outside `keep`, cancelling an
    /// in-flight read only when no other tab still wants that frame.
    func cancelLoupeLoads(for owner: TabID, keeping keep: Set<AssetID>) {
        for (id, var holders) in loupeDemands where !keep.contains(id) && holders.contains(owner) {
            holders.remove(owner)
            if holders.isEmpty {
                loupeDemands.removeValue(forKey: id)
                loupeTasks.removeValue(forKey: id)?.cancel()
            } else {
                loupeDemands[id] = holders
            }
        }
    }

    private func storeLoupe(_ decoded: DecodedThumbnail, for id: AssetID) {
        loupeCache.setObject(ImageBox(decoded), forKey: Self.cacheKey(id), cost: decoded.byteCount)
    }

    /// Drops decoded tiles for these versions, so the next request goes back to the
    /// store — which may now key them under a different colour interpretation.
    func discardMemory(for ids: [AssetID]) {
        for id in ids {
            memory.removeObject(forKey: Self.cacheKey(id))
            loupeCache.removeObject(forKey: Self.cacheKey(id))
        }
    }

    // MARK: - Edits

    /// Updates `owner`'s current edit map, merges across all open tabs, and
    /// drops the decoded tile of every tile whose edit appeared, changed or
    /// went so its next request is the right one.
    ///
    /// - Returns: those tiles, for the grid to redraw.
    @discardableResult
    func setGridEdits(_ edits: [AssetID: GridEdit], for owner: TabID) -> Set<AssetID> {
        if edits.isEmpty {
            editsByOwner.removeValue(forKey: owner)
        } else {
            editsByOwner[owner] = edits
        }
        return recomputeGridEdits(preferring: owner)
    }

    @discardableResult
    private func recomputeGridEdits(preferring preferred: TabID?) -> Set<AssetID> {
        var merged: [AssetID: GridEdit] = [:]
        for (owner, map) in editsByOwner where owner != preferred {
            for (id, edit) in map { merged[id] = edit }
        }
        if let preferred, let map = editsByOwner[preferred] {
            for (id, edit) in map { merged[id] = edit }
        }

        var changed = Set<AssetID>()
        for id in Set(merged.keys).union(gridEdits.keys) where merged[id]?.hash != gridEdits[id]?.hash {
            changed.insert(id)
        }
        gridEdits = merged
        for id in changed {
            // A tile already on its way would land the superseded look.
            tasks[id]?.cancel()
            tasks[id] = nil
            demands[id] = nil
            removeAllPrefetchTokens(for: id)
        }
        // A live tile already shows the newest look, the one this save is
        // catching up with; dropping it would blank the tile and read the
        // file again. Unless the edit went: then the original comes back.
        discardMemory(for: changed.filter { !liveTiles.contains($0) || merged[$0] == nil })
        let unedited = changed.filter { merged[$0] == nil }
        liveTiles.subtract(unedited)
        if !unedited.isEmpty {
            for (owner, var set) in originalTilesByOwner {
                set.subtract(unedited)
                originalTilesByOwner[owner] = set.isEmpty ? nil : set
            }
            if originalTilesByOwner.isEmpty { originalMemory.removeAllObjects() }
        }
        return changed
    }

    /// Shows a develop preview in these tiles right away, while the edit is
    /// still being made: the grid follows a slider as the viewer does. The
    /// saved, encoded tile follows when the edit rests (`storeEditedTile`).
    func showLiveTile(_ image: CGImage, tiles: [AssetID]) {
        let decoded = DecodedThumbnail(image: image)
        for tile in tiles {
            store(decoded, for: tile)
            liveTiles.insert(tile)
        }
        NotificationCenter.default.post(name: .liveTilesChanged, object: self, userInfo: ["ids": Set(tiles)])
    }

    /// Editing has moved on from these tiles; saved edits rule them again.
    func endLiveTiles(_ tiles: [AssetID]) {
        liveTiles.subtract(tiles)
    }

    /// An edited tile rendered elsewhere — by the viewer, from the picture it
    /// already decoded — so the grid shows the edit without reading the file.
    func storeEditedTile(_ rendered: EncodedRender, hash: String, source: Asset, recipeID: AssetID, tiles: [AssetID]) {
        let edit = GridEdit(hash: hash, recipeID: recipeID, source: source)
        Task { [pipeline] in
            guard let decoded = await pipeline.storeEditedGrid(rendered, for: edit) else { return }
            for tile in tiles where self.gridEdits[tile]?.hash == hash {
                self.store(decoded, for: tile)
            }
        }
    }

    // MARK: - Prefetching

    func prefetch(_ items: [Asset], for owner: TabID) {
        // One query for the page rather than a lookup per cell: what a tile is
        // keyed by depends on what the library already concluded about the clip.
        Task { [logCorrections] in await logCorrections.prefetchAssessments(for: items) }
        for item in items {
            let key = PrefetchKey(owner: owner, assetID: item.id)
            guard cached(item.id, for: owner) == nil && prefetchTokens[key] == nil else { continue }
            let token = UUID()
            prefetchTokens[key] = token
            demands[item.id, default: []].insert(token)
            _ = task(for: item, priority: .prefetchThumbnail)
        }
    }

    func cancelPrefetch(_ items: [Asset], for owner: TabID) {
        for item in items {
            let key = PrefetchKey(owner: owner, assetID: item.id)
            guard let token = prefetchTokens.removeValue(forKey: key) else { continue }
            withdraw(token, for: item.id)
        }
    }

    // MARK: - Task bookkeeping

    private func task(for item: Asset, priority: WorkPriority) -> Task<DecodedThumbnail?, Never> {
        if let existing = tasks[item.id] { return existing }
        let box = TaskBox()
        let edit = gridEdits[item.id]
        let task = Task { [pipeline] in
            let decoded: DecodedThumbnail?
            if let edit {
                decoded = await pipeline.editedGridThumbnail(for: item, edit: edit, priority: priority)
            } else {
                decoded = await pipeline.gridThumbnail(for: item, priority: priority)
            }
            if let decoded, !Task.isCancelled {
                self.store(decoded, for: item.id)
            }
            if let mine = box.task, self.tasks[item.id] == mine {
                self.finish(item.id)
            }
            return decoded
        }
        box.task = task
        tasks[item.id] = task
        return task
    }

    /// Drops every record of a task that has completed. Awaiters already hold
    /// the task handle; nobody needs the table entry any more.
    private func finish(_ id: AssetID) {
        tasks[id] = nil
        demands[id] = nil
        removeAllPrefetchTokens(for: id)
    }

    private func removeAllPrefetchTokens(for id: AssetID) {
        let keys = prefetchTokens.keys.filter { $0.assetID == id }
        for key in keys { prefetchTokens.removeValue(forKey: key) }
    }

    private func store(_ decoded: DecodedThumbnail, for id: AssetID) {
        memory.setObject(ImageBox(decoded), forKey: Self.cacheKey(id), cost: decoded.byteCount)
    }

    private func withdraw(_ token: UUID, for id: AssetID) {
        guard var holders = demands[id] else { return }
        holders.remove(token)
        guard holders.isEmpty else {
            demands[id] = holders
            return
        }
        demands[id] = nil
        removeAllPrefetchTokens(for: id)
        // Cancelling a finished task is a no-op, so this needs no "did it
        // succeed" branch — only work nobody is waiting for is stopped.
        tasks.removeValue(forKey: id)?.cancel()
    }

    private static func cacheKey(_ id: AssetID) -> NSString {
        id.description as NSString
    }

    /// Lets a task closure compare itself against the table entry. The handle
    /// does not exist until `Task {}` returns, so the closure reads it through
    /// a box filled in right after.
    private final class TaskBox {
        var task: Task<DecodedThumbnail?, Never>?
    }

    /// `NSCache` holds objects, and a decoded tile is a struct.
    fileprivate final class ImageBox {
        let value: DecodedThumbnail
        init(_ value: DecodedThumbnail) { self.value = value }
    }
}

extension Notification.Name {
    /// Posted by `ThumbnailProvider.showLiveTile`, `toggleOriginal`, and
    /// `clearOriginalTiles`. `userInfo["ids"]` is the `Set<AssetID>` of tiles
    /// to redraw; `userInfo["ownerID"]` (a `TabID`), when present, scopes the
    /// redraw to that one tab's grid (for grid before/after `\` toggles).
    static let liveTilesChanged = Notification.Name("mirume.liveTilesChanged")
}
