import Foundation
import GRDB
import MirumeCore

/// A row of `file`: the durable identity of one media file.
///
/// Location is `(rootID, relativePath)` rather than an absolute path, so moving
/// a dropped folder rewrites one `root` row instead of every file under it.
struct FileRecord: LibraryRecord, Hashable {
    static let databaseTableName = "file"

    /// The row's own key, which every table referencing a file uses. Nil only
    /// on a row not inserted yet.
    var key: Int64?
    var id: FileID
    var rootKey: Int64
    var relativePath: String
    var filename: String
    /// Lowercased copy backing the `(filename_lower, size)` index. Stored rather
    /// than computed in SQL so the index can be used directly, and so matching
    /// is case-insensitive the same way SMB and APFS usually are.
    var filenameLower: String
    var fileExtension: String
    var kind: MediaKind
    var volumeID: VolumeID

    var size: Int64
    /// The sort key until EXIF lands, and half of the tier-1 freshness check.
    var modificationDate: Date?
    var creationDate: Date?

    // Tier-2 evidence. Bit patterns; see `FilesystemIdentifier`.
    var inode: Int64?
    var documentID: Int64?
    var generationID: Data?

    // Tier-3 evidence. Both columns are null or both are set (enforced by a
    // CHECK constraint): a digest without its algorithm version is unusable.
    var contentHash: Data?
    var hashAlgoVersion: Int?

    var firstSeenAt: Date
    var lastSeenAt: Date
    /// Non-nil once the file was observed to be gone *while its volume was
    /// mounted*. An unmounted volume never sets this — that distinction is the
    /// difference between "offline" and the false missing-file cascade
    /// described in PLAN.md.
    var missingSince: Date?

    enum CodingKeys: String, CodingKey {
        case key
        case id
        case rootKey = "root_key"
        case relativePath = "relative_path"
        case filename
        case filenameLower = "filename_lower"
        case fileExtension = "file_extension"
        case kind
        case volumeID = "volume_id"
        case size
        case modificationDate = "modification_date"
        case creationDate = "creation_date"
        case inode
        case documentID = "document_id"
        case generationID = "generation_id"
        case contentHash = "content_hash"
        case hashAlgoVersion = "hash_algo_version"
        case firstSeenAt = "first_seen_at"
        case lastSeenAt = "last_seen_at"
        case missingSince = "missing_since"
    }

    /// The stored content fingerprint, if one has been computed.
    var contentKey: ContentKey? {
        get {
            guard
                let contentHash,
                let hashAlgoVersion,
                let algorithm = ContentKey.Algorithm(rawValue: hashAlgoVersion)
            else { return nil }
            return ContentKey(algorithm: algorithm, digest: contentHash)
        }
        set {
            contentHash = newValue?.digest
            hashAlgoVersion = newValue?.algorithm.rawValue
        }
    }

    /// Whether an observation of the same path describes the same bytes.
    ///
    /// Size and modification date only. Deliberately not generation ID: that
    /// changes on a data-fork write but is absent on most network volumes, so
    /// using it here would make the check pass on a NAS and fail locally for
    /// the same file. It is stored for cache invalidation, where its absence
    /// merely costs a regeneration rather than changing an identity decision.
    func matchesContent(of observed: ObservedFile) -> Bool {
        size == observed.size && sameInstant(modificationDate, observed.modificationDate)
    }

    /// Dates round-trip through `DOUBLE` epoch seconds, so compare with a
    /// tolerance below any filesystem's timestamp resolution rather than for
    /// exact `Date` equality — otherwise a file could look modified purely
    /// because of floating-point round-tripping.
    private func sameInstant(_ a: Date?, _ b: Date?) -> Bool {
        switch (a, b) {
        case (nil, nil): return true
        case let (lhs?, rhs?): return abs(lhs.timeIntervalSince(rhs)) < 0.001
        default: return false
        }
    }

    /// Builds the row for a newly discovered file.
    ///
    /// - Parameter rootKey: the key of `observed.rootID`, which the caller has
    ///   already established exists.
    init(newFileFor observed: ObservedFile, rootKey: Int64, id: FileID = FileID(), now: Date) {
        self.key = nil
        self.id = id
        self.rootKey = rootKey
        self.relativePath = observed.relativePath
        self.filename = observed.filename
        self.filenameLower = observed.filename.lowercased()
        self.fileExtension = observed.fileExtension.lowercased()
        self.kind = observed.kind
        self.volumeID = observed.volumeID
        self.size = observed.size
        self.modificationDate = observed.modificationDate
        self.creationDate = observed.creationDate
        self.inode = FilesystemIdentifier.stored(observed.inode)
        self.documentID = FilesystemIdentifier.stored(observed.documentID)
        self.generationID = observed.generationID
        self.contentHash = nil
        self.hashAlgoVersion = nil
        self.firstSeenAt = now
        self.lastSeenAt = now
        self.missingSince = nil
    }

    /// Folds a fresh observation into an existing row: location, size, dates and
    /// filesystem identifiers are refreshed, and the file is no longer missing.
    ///
    /// `id` and `firstSeenAt` are untouched by construction — the identity is
    /// the thing projects reference, and it must survive every move, rename and
    /// re-export of the file it names.
    ///
    /// The content key is preserved when the bytes are unchanged and cleared
    /// when they are not: a digest that describes superseded content is worse
    /// than no digest, because tier 3 would confidently match on it.
    ///
    /// - Parameter rootKey: the key of `observed.rootID`.
    mutating func apply(_ observed: ObservedFile, rootKey: Int64, now: Date) {
        let contentUnchanged = matchesContent(of: observed)

        self.rootKey = rootKey
        relativePath = observed.relativePath
        filename = observed.filename
        filenameLower = observed.filename.lowercased()
        fileExtension = observed.fileExtension.lowercased()
        kind = observed.kind
        volumeID = observed.volumeID
        size = observed.size
        modificationDate = observed.modificationDate
        creationDate = observed.creationDate
        inode = FilesystemIdentifier.stored(observed.inode)
        documentID = FilesystemIdentifier.stored(observed.documentID)
        generationID = observed.generationID
        lastSeenAt = now
        missingSince = nil

        if !contentUnchanged {
            contentHash = nil
            hashAlgoVersion = nil
        }
    }
}
