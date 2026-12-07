import Foundation

/// How much disk the thumbnail cache may use, and when it gives way.
///
/// The cache lives in Application Support on purpose: macOS clears Caches under
/// disk pressure, and a preview re-read from a NAS is not free. The price is that
/// nothing else will ever clean it up, so this has to.
///
/// Pure, so the rules can be tested without a disk that is actually full.
public struct ThumbnailCachePolicy: Sendable, Hashable {
    /// Loupe and full previews, oldest removed first.
    public var previewBudget: Int64
    /// Below this much free space, no new preview is saved and the oldest go.
    /// A fixed amount, not a percentage: 10% of a 1 TB disk is 100 GB, which a
    /// disk can be below for years with nothing wrong.
    public var minimumFreeSpace: Int64
    /// Grid tiles not looked at for this long go. Cheap to make again, so age
    /// rather than a size budget is the right lever.
    public var tileMaxAge: TimeInterval

    public init(previewBudget: Int64, minimumFreeSpace: Int64, tileMaxAge: TimeInterval) {
        self.previewBudget = previewBudget
        self.minimumFreeSpace = minimumFreeSpace
        self.tileMaxAge = tileMaxAge
    }

    public static let standard = ThumbnailCachePolicy(
        previewBudget: 8 * 1024 * 1024 * 1024,
        minimumFreeSpace: 10 * 1024 * 1024 * 1024,
        tileMaxAge: 180 * 24 * 60 * 60
    )

    /// Whether a new preview may be saved. Nil free space means the volume would
    /// not say, and not knowing is no reason to stop caching. The picture still
    /// shows either way: only keeping it is at stake.
    public func allowsNewPreview(freeBytes: Int64?) -> Bool {
        guard let freeBytes else { return true }
        return freeBytes >= minimumFreeSpace
    }

    /// How many bytes of previews may stay: the budget, less whatever it takes to
    /// get the disk back above the minimum.
    public func previewTarget(usedBytes: Int64, freeBytes: Int64?) -> Int64 {
        let shortfall = freeBytes.map { max(0, minimumFreeSpace - $0) } ?? 0
        return min(previewBudget, max(0, usedBytes - shortfall))
    }
}

/// What the cache takes on disk, for Settings.
public struct ThumbnailCacheUsage: Sendable, Hashable {
    /// Preview files, as recorded when they were written.
    public var previewBytes: Int64
    /// The database of grid tiles, including space it has freed but not returned.
    public var tileDatabaseBytes: Int64

    public var totalBytes: Int64 { previewBytes + tileDatabaseBytes }
}
