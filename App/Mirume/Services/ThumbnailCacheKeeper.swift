import Foundation
import MirumeDB

/// Keeps the thumbnail cache from filling the disk (`ThumbnailCachePolicy`).
///
/// Its own actor so that none of this is on the main thread or in the pipeline's
/// way. Only ever touches the app's own cache: the rows in `thumbs.sqlite` and the
/// preview files beside it, never anything of the user's (invariant 1).
actor ThumbnailCacheKeeper {
    private let store: ThumbnailStore
    private let previews: PreviewFileStore
    private let directory: URL
    private let policy: ThumbnailCachePolicy

    /// Preview writes between trims. A large enough batch that a trim is rare,
    /// small against the budget so the cache cannot run far past it in a session.
    private static let trimEveryBytes: Int64 = 256 * 1024 * 1024
    /// A preview is a few MB and the margin is gigabytes, so a slightly old answer
    /// is fine, and a save per arrow key should not ask the volume each time.
    private static let freeSpaceFreshness: Duration = .seconds(30)

    private var writtenSinceTrim: Int64 = 0
    private var isTrimming = false
    private var lastFreeBytes: Int64?
    private var checkedAt: ContinuousClock.Instant?

    init(store: ThumbnailStore, previews: PreviewFileStore, directory: URL, policy: ThumbnailCachePolicy = .standard) {
        self.store = store
        self.previews = previews
        self.directory = directory
        self.policy = policy
    }

    // MARK: - Saving

    func allowsNewPreview() -> Bool {
        policy.allowsNewPreview(freeBytes: recentFreeBytes())
    }

    /// A preview landed. Trims off to the side, so the save that crossed the line
    /// does not wait for it.
    func noteWritten(bytes: Int64) {
        writtenSinceTrim += bytes
        guard writtenSinceTrim >= Self.trimEveryBytes else { return }
        Task { await trim() }
    }

    // MARK: - Trimming

    /// The periodic look at the disk. Does nothing while there is room.
    func checkFreeSpace() async {
        checkedAt = nil
        guard !policy.allowsNewPreview(freeBytes: recentFreeBytes()) else { return }
        await trim()
    }

    /// Once at launch: everything, including the tiles' age limit and handing freed
    /// database space back to the disk, which a session's trims leave alone.
    func trimAtLaunch() async {
        await trim(includingTiles: true)
    }

    private func trim(includingTiles: Bool = false) async {
        guard !isTrimming else { return }
        isTrimming = true
        defer { isTrimming = false }
        writtenSinceTrim = 0
        checkedAt = nil
        let free = recentFreeBytes()
        // What was looked at lately has to count, or the newest go first.
        try? await store.flushAccessLog()
        guard let dropped = try? await store.trim(policy: policy, freeBytes: free, includingTiles: includingTiles)
        else { return }
        await previews.remove(dropped)
        if !dropped.isEmpty { Trace.note("cache trim dropped \(dropped.count) previews, free \(free ?? -1)") }
        if includingTiles { _ = try? store.compactIfWorthwhile(freeBytes: free) }
    }

    // MARK: - Settings

    func usage() async -> ThumbnailCacheUsage? {
        try? await store.usage()
    }

    /// Everything goes, and comes back as photos are viewed.
    func clear() async {
        guard let dropped = try? await store.removeEverything() else { return }
        await previews.remove(dropped)
        writtenSinceTrim = 0
        checkedAt = nil
        _ = try? store.compactIfWorthwhile(freeBytes: recentFreeBytes(), minimumReclaim: 0)
    }

    // MARK: - The disk

    private func recentFreeBytes() -> Int64? {
        let now = ContinuousClock.now
        if let checkedAt, now - checkedAt < Self.freeSpaceFreshness { return lastFreeBytes }
        checkedAt = now
        // A URL caches its resource values, so ask through a fresh one.
        let url = URL(filePath: directory.path(percentEncoded: false), directoryHint: .isDirectory)
        lastFreeBytes = (try? url.resourceValues(forKeys: [.volumeAvailableCapacityForImportantUsageKey]))?
            .volumeAvailableCapacityForImportantUsage
        return lastFreeBytes
    }
}
