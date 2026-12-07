import Foundation

/// One file as Pass A saw it: pure observation, no interpretation, no database.
///
/// This is the hand-off type between the ingest layer (which produces these in
/// batches) and the identity matcher (which turns them into `FileResolution`s).
/// Everything here comes from the bulk directory query, so building one costs no
/// extra I/O.
public struct ObservedFile: Sendable, Hashable {
    public var rootID: RootID
    /// Path relative to the dropped root. Stored rather than the absolute path
    /// so relinking a moved folder rewrites one root instead of every file.
    public var relativePath: String
    public var filename: String
    public var fileExtension: String
    public var kind: MediaKind
    public var volumeID: VolumeID

    public var size: Int64

    /// **The date the grid sorts on until EXIF lands.** Use modification, never
    /// creation: copies and rsync routinely reset creation date while preserving
    /// mtime, and cameras write mtime at capture. Sorting on creation date
    /// silently breaks the "ordering is already right before Pass B finishes"
    /// property that the whole ingest speed story depends on.
    public var modificationDate: Date?
    /// Recorded for display and forensics only. Not a sort key.
    public var creationDate: Date?

    public var inode: UInt64?
    public var documentID: UInt64?
    public var generationID: Data?

    public init(
        rootID: RootID,
        relativePath: String,
        filename: String,
        fileExtension: String,
        kind: MediaKind,
        volumeID: VolumeID,
        size: Int64,
        modificationDate: Date? = nil,
        creationDate: Date? = nil,
        inode: UInt64? = nil,
        documentID: UInt64? = nil,
        generationID: Data? = nil
    ) {
        self.rootID = rootID
        self.relativePath = relativePath
        self.filename = filename
        self.fileExtension = fileExtension
        self.kind = kind
        self.volumeID = volumeID
        self.size = size
        self.modificationDate = modificationDate
        self.creationDate = creationDate
        self.inode = inode
        self.documentID = documentID
        self.generationID = generationID
    }

    /// The provisional ordering key, available the instant a file is seen.
    public var provisionalCaptureDate: CaptureDate? {
        modificationDate.map { CaptureDate(date: $0, source: .filesystemModification) }
    }

    public var identity: AssetIdentity {
        AssetIdentity(
            volumeUUID: volumeID.rawValue,
            inode: inode,
            documentID: documentID,
            generationID: generationID,
            size: size,
            modificationDate: modificationDate
        )
    }
}

/// What the identity matcher concluded about one `ObservedFile`.
public enum FileResolution: Sendable, Hashable {
    /// Known file, unchanged. Metadata and thumbnails are already cached —
    /// this is the case that makes a second scan nearly free.
    case existing(FileID)
    /// Known file, still at the same location, but its bytes changed since we
    /// last saw it — size or modification date differs. Covers a re-export over
    /// the same filename, an in-place edit, or a re-copy from the card.
    ///
    /// The `FileID` is unchanged and **must** stay unchanged: projects reference
    /// it, and minting a new one would silently drop the file out of every
    /// project containing it. Cached metadata and thumbnails are stale, so the
    /// file needs Pass B and Pass C again.
    ///
    /// Distinct from `.existing` because a caller that skips re-work on
    /// `.existing` — which is exactly what makes a rescan cheap — would
    /// otherwise show the *previous* image under the current filename forever.
    case changed(FileID)
    /// Known file that has been renamed or moved. Matched via document ID or
    /// inode; the caller should update the stored location.
    case moved(FileID, previousRootID: RootID, previousRelativePath: String)
    /// Not seen before. Needs Pass B metadata and a thumbnail.
    case new(FileID)
    /// The filesystem gave us nothing durable enough to match on — routine on
    /// SMB, where volume UUID and document ID are frequently nil. The caller
    /// computes a partial content hash *on its own bandwidth budget* and calls
    /// back via `resolve(_:withContentKeys:)`.
    ///
    /// The hash is deliberately **not** computed inside the matcher: it is
    /// network I/O, and doing it inside a write transaction would hold the
    /// single writer open across an SMB round trip.
    case needsContentHash(candidate: FileID?)
}

/// Implemented by the persistence layer, consumed by the scan coordinator.
/// Declared here so ingest and persistence can be built independently against
/// one agreed contract rather than two guesses.
public protocol FileIdentityResolving: Sendable {
    /// Resolve a batch (~256 files) in a single transaction.
    func resolve(_ batch: [ObservedFile]) async throws -> [FileResolution]

    /// Second pass for entries that came back `.needsContentHash`, once the
    /// caller has read the sampled windows and computed the digest.
    ///
    /// `batch` is the subset that came back `.needsContentHash`, and `keys` is
    /// index-aligned with it: `keys[i]` is the digest for `batch[i]`. The two
    /// must be equal in length; implementations throw on a mismatch rather than
    /// trapping.
    func resolve(_ batch: [ObservedFile], withContentKeys keys: [ContentKey]) async throws -> [FileResolution]
}
