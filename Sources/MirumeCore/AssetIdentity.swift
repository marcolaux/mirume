import Foundation

/// Everything we know about *which file this is*, independent of where it currently sits.
///
/// Matching is tiered because no single field survives every scenario:
/// path+size+mtime covers the steady state, the volume/inode pair survives
/// renames and moves, and the partial content hash survives copies to another
/// volume and NAS remounts where the OS reports no stable identifiers at all.
public struct AssetIdentity: Sendable, Hashable, Codable {
    /// `URLResourceKey.volumeUUIDStringKey`. Frequently nil on SMB — when it is,
    /// `contentKey` becomes the only cross-session identity.
    public var volumeUUID: String?
    /// `URLResourceKey.fileIdentifierKey` (inode). Not persistent on all volumes.
    public var inode: UInt64?
    /// `URLResourceKey.documentIdentifierKey`. Persistent across restarts where
    /// supported, survives safe-saves, not copied with the file. Often nil.
    public var documentID: UInt64?
    /// `URLResourceKey.generationIdentifierKey`, opaque. Changes precisely when
    /// the data fork changes.
    ///
    /// Preferred over size+mtime for cache validity because mtime has
    /// one-second granularity on several filesystems: a file rewritten within
    /// the same second at the same byte count is invisible to a size+mtime
    /// check and would serve a stale thumbnail indefinitely. (It is *not* that
    /// xattr writes move mtime — they update `attributeModificationDate`, not
    /// `contentModificationDate`, which is why Finder tagging a file leaves its
    /// modification date alone.)
    ///
    /// Measured **present** on SMB (2026-09-01), which the research predicted it
    /// would not be — so this is usable on network volumes, not just local ones.
    public var generationID: Data?

    public var size: Int64
    public var modificationDate: Date?

    /// Partial content hash. See `ContentKey` for the exact recipe and why it is
    /// versioned.
    public var contentKey: ContentKey?

    public init(
        volumeUUID: String? = nil,
        inode: UInt64? = nil,
        documentID: UInt64? = nil,
        generationID: Data? = nil,
        size: Int64,
        modificationDate: Date? = nil,
        contentKey: ContentKey? = nil
    ) {
        self.volumeUUID = volumeUUID
        self.inode = inode
        self.documentID = documentID
        self.generationID = generationID
        self.size = size
        self.modificationDate = modificationDate
        self.contentKey = contentKey
    }

    /// True when the OS gave us something durable enough to match on without
    /// hashing. On SMB this is routinely false, which is the case the content
    /// hash exists for.
    public var hasStableFilesystemIdentity: Bool {
        volumeUUID != nil && (documentID != nil || inode != nil)
    }
}

/// A cheap content fingerprint: SHA-256 over the file size plus a few sampled
/// windows, rather than the whole file. Full-hashing a library of 30 MB RAWs
/// would mean reading terabytes.
///
/// The algorithm is versioned so the sampling recipe can change later without
/// silently comparing new hashes against old ones — a mismatch in `algorithm`
/// means "recompute", not "different file".
public struct ContentKey: Sendable, Hashable, Codable {
    public enum Algorithm: Int, Sendable, Codable {
        /// SHA-256 over: size ‖ first 64 KiB ‖ last 64 KiB ‖ (middle 64 KiB when
        /// size > 4 MiB). Three scattered reads. Superseded — retained so
        /// existing digests are recognised as "computed under an older recipe"
        /// rather than silently compared against v2 values.
        case sampled64KiBv1 = 1

        /// SHA-256 over: size ‖ first 1 MiB ‖ last 256 KiB, or the whole file
        /// when it is smaller than the two windows combined.
        ///
        /// Shaped by measurement rather than intuition. On SMB a seek costs
        /// ~8 ms while contiguous bytes are nearly free — a 1 MiB read (23 ms)
        /// is *faster* than a 64 KiB read (31 ms), because per-operation
        /// overhead swamps transfer. So the right move is fewer, larger reads:
        /// v2 costs about 38 ms against v1's ~90 ms while sampling 1.25 MiB
        /// instead of 192 KiB. Cheaper **and** a stronger discriminator.
        ///
        /// The tail window is retained deliberately against the simpler
        /// head-only option: files that are byte-identical at the head and
        /// differ only near the end are rare among camera originals but
        /// entirely normal once an editor rewrites trailing metadata in place.
        /// Merging two distinct files silently destroys one's ratings, so the
        /// second seek is worth its 15 ms.
        case sampledHeadTailV2 = 2
    }

    public var algorithm: Algorithm
    public var digest: Data

    public init(algorithm: Algorithm = .sampledHeadTailV2, digest: Data) {
        self.algorithm = algorithm
        self.digest = digest
    }

    // v1 constants. Names kept stable — `MirumeIngest.ContentHasher`
    // compiles against them — and retained for recomputing legacy rows.
    public static let windowSize = 64 * 1024
    public static let middleWindowThreshold: Int64 = 4 * 1024 * 1024

    // v2 constants.
    public static let headWindowSize = 1024 * 1024
    public static let tailWindowSize = 256 * 1024

    /// Below this, v2 hashes the entire file in a single read — both cheaper
    /// than two seeks and perfectly discriminating.
    public static var wholeFileThreshold: Int64 { Int64(headWindowSize + tailWindowSize) }

    /// The byte ranges v2 reads for a file of the given size, in ascending
    /// order. One range means "hash the whole file".
    public static func v2Ranges(forSize size: Int64) -> [Range<Int64>] {
        guard size > wholeFileThreshold else { return [0..<max(size, 0)] }
        return [
            0..<Int64(headWindowSize),
            (size - Int64(tailWindowSize))..<size,
        ]
    }
}
