import Foundation

/// The durable identity of a file in the global library.
///
/// Deliberately opaque and *minted*, never derived from path, inode or content
/// hash. All three of those can change for a file that is still the same file,
/// and a derived key would force every project document to be rewritten on
/// relink. Assigned once at first insert and never recomputed; the content hash
/// stays a lookup column, not the key.
///
/// Project documents reference files by this and only this.
public struct FileID: Sendable, Hashable, Codable, CustomStringConvertible {
    public let rawValue: UUID

    public init(_ rawValue: UUID) { self.rawValue = rawValue }
    public init() { self.rawValue = UUID() }

    public var description: String { rawValue.uuidString }
}

/// A folder the user dropped in. Files store `(rootID, relativePath)` rather
/// than an absolute path, which is what makes the "locate folder → bulk relink
/// the whole subtree" flow cheap: relinking rewrites one root, not N files.
public struct RootID: Sendable, Hashable, Codable, CustomStringConvertible {
    public let rawValue: UUID

    public init(_ rawValue: UUID) { self.rawValue = rawValue }
    public init() { self.rawValue = UUID() }

    public var description: String { rawValue.uuidString }
}

/// A local album in the global library — the app's own, not the Immich
/// mirror's. Minted like `FileID`: an album keeps its identity across renames,
/// and a grid menu command or saved scope that names it keeps meaning the same
/// album whatever it is called this week.
public struct AlbumID: Sendable, Hashable, Codable, CustomStringConvertible {
    public let rawValue: UUID

    public init(_ rawValue: UUID) { self.rawValue = rawValue }
    public init() { self.rawValue = UUID() }

    public var description: String { rawValue.uuidString }
}

/// One flat tag (an XMP `dc:subject` keyword). The identity belongs to the
/// *spelling-agnostic* tag, not to any one file's use of it, so a filter that
/// names a tag survives the user correcting its capitalization. `Codable`
/// because `GridFilter` persists inside project workspace blobs.
public struct TagID: Sendable, Hashable, Codable, CustomStringConvertible {
    public let rawValue: UUID

    public init(_ rawValue: UUID) { self.rawValue = rawValue }
    public init() { self.rawValue = UUID() }

    public var description: String { rawValue.uuidString }
}

/// Identifies a mounted volume. The scan scheduler keys one work queue per
/// volume, so this is the unit that concurrency budgets are attached to.
public struct VolumeID: Sendable, Hashable, Codable, CustomStringConvertible {
    /// `volumeUUIDStringKey` when the OS provides one. On SMB it frequently does
    /// not, so we fall back to a normalised mount identity.
    public let rawValue: String

    public init(rawValue: String) { self.rawValue = rawValue }

    /// Fallback identity for volumes with no UUID: the resolved mount point.
    /// Stable within a session, which is all the scheduler needs.
    public init(mountPoint: URL) { self.rawValue = "mount:" + mountPoint.standardizedFileURL.path }

    public var description: String { rawValue }
}

/// What we know about a volume's performance characteristics. Drives the two
/// concurrency budgets and the per-volume resource-key set.
public struct VolumeTraits: Sendable, Hashable, Codable {
    public var id: VolumeID
    public var mountPoint: URL
    public var isLocal: Bool
    public var isReadOnly: Bool
    public var supportsPersistentIDs: Bool
    /// False once the volume disappears. An unmounted volume means "offline",
    /// never "these files are missing" — see invariant in PLAN.md.
    public var isMounted: Bool

    public init(
        id: VolumeID,
        mountPoint: URL,
        isLocal: Bool,
        isReadOnly: Bool = false,
        supportsPersistentIDs: Bool = false,
        isMounted: Bool = true
    ) {
        self.id = id
        self.mountPoint = mountPoint
        self.isLocal = isLocal
        self.isReadOnly = isReadOnly
        self.supportsPersistentIDs = supportsPersistentIDs
        self.isMounted = isMounted
    }

    /// Enumeration, `stat`, header prefix reads: latency-bound, so high
    /// concurrency converts round-trip wait into throughput.
    public var latencyBoundConcurrency: Int {
        isLocal ? max(4, ProcessInfo.processInfo.activeProcessorCount) : 16
    }

    /// Thumbnail source reads and content hashing: bandwidth-bound. On a slow
    /// link the pipe saturates regardless, and more in flight only splits it and
    /// delays every individual result.
    public var bandwidthBoundConcurrency: Int {
        isLocal ? max(2, ProcessInfo.processInfo.activeProcessorCount / 2) : 3
    }
}
