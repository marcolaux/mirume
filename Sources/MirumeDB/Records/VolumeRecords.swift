import Foundation
import GRDB
import MirumeCore

/// A row of `volume`.
///
/// Note what is absent: no `isMounted`. Mount state is live and belongs to the
/// filesystem, not to a table that would go stale the instant the NAS is
/// unplugged. `VolumeTraits.isMounted` is answered at runtime.
struct VolumeRecord: LibraryRecord, Hashable {
    static let databaseTableName = "volume"

    var id: VolumeID
    var mountPoint: String
    var name: String?
    var isLocal: Bool
    /// Whether the volume reported usable document IDs or inodes. False for
    /// most SMB mounts, which is what forces tier-3 content hashing there.
    var supportsPersistentIDs: Bool
    var firstSeenAt: Date
    var lastSeenAt: Date

    enum CodingKeys: String, CodingKey {
        case id
        case mountPoint = "mount_point"
        case name
        case isLocal = "is_local"
        case supportsPersistentIDs = "supports_persistent_ids"
        case firstSeenAt = "first_seen_at"
        case lastSeenAt = "last_seen_at"
    }

    init(traits: VolumeTraits, name: String? = nil, now: Date) {
        self.id = traits.id
        self.mountPoint = traits.mountPoint.path(percentEncoded: false)
        self.name = name
        self.isLocal = traits.isLocal
        self.supportsPersistentIDs = traits.supportsPersistentIDs
        self.firstSeenAt = now
        self.lastSeenAt = now
    }
}

/// A row of `root`: one folder the user dropped in.
struct RootRecord: LibraryRecord, Hashable {
    static let databaseTableName = "root"

    var key: Int64?
    var id: RootID
    var volumeID: VolumeID
    /// The root's absolute path as of the last successful resolve. Updated when
    /// a stale bookmark resolves somewhere new.
    var path: String
    var displayName: String?
    /// A plain, non-security-scoped bookmark. Per-root only — one per dropped
    /// folder, never one per file — so that a moved folder is found again
    /// without storing 10,000 bookmarks.
    var bookmark: Data?
    var addedAt: Date
    var lastScannedAt: Date?

    enum CodingKeys: String, CodingKey {
        case key
        case id
        case volumeID = "volume_id"
        case path
        case displayName = "display_name"
        case bookmark
        case addedAt = "added_at"
        case lastScannedAt = "last_scanned_at"
    }

    init(
        id: RootID = RootID(),
        volumeID: VolumeID,
        path: String,
        displayName: String? = nil,
        bookmark: Data? = nil,
        addedAt: Date,
        lastScannedAt: Date? = nil
    ) {
        self.key = nil
        self.id = id
        self.volumeID = volumeID
        self.path = path
        self.displayName = displayName
        self.bookmark = bookmark
        self.addedAt = addedAt
        self.lastScannedAt = lastScannedAt
    }
}
