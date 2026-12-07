import Foundation

/// A virtual copy: a second version of a file that exists only in the library.
///
/// No bytes are duplicated and nothing is written beside the media — a copy is
/// one row in the library database that points at its file, the Lightroom
/// model. It has its own rating, note, collections and colour interpretation,
/// and is where per-version edits will live, while the file underneath stays
/// byte-identical (invariant 1).
///
/// Minted and opaque for the same reason as `FileID`: a copy's number is a
/// label for the user, not an identity, and must be free to change without
/// orphaning what refers to it.
public struct VirtualCopyID: Sendable, Hashable, Codable, CustomStringConvertible {
    public let rawValue: UUID

    public init(_ rawValue: UUID) { self.rawValue = rawValue }
    public init() { self.rawValue = UUID() }

    public var description: String { rawValue.uuidString }
}

/// One thing in the grid: a file's original version, or one of its virtual
/// copies.
///
/// What belongs to the *bytes* — location, metadata, thumbnails, identity,
/// relink — is keyed by `fileID`. What belongs to a *version* — selection,
/// rating, note, collection membership, colour interpretation — is keyed by the
/// whole value, so the original and each copy can differ.
///
/// The original encodes exactly as a `FileID` does, so every persisted
/// selection, scroll anchor and canvas item written before copies existed still
/// decodes, as the original.
public struct AssetID: Sendable, Hashable, Codable, CustomStringConvertible {
    public let fileID: FileID
    /// Nil for the original.
    public let copyID: VirtualCopyID?

    public init(_ fileID: FileID, copy copyID: VirtualCopyID? = nil) {
        self.fileID = fileID
        self.copyID = copyID
    }

    public var isVirtualCopy: Bool { copyID != nil }

    /// The original this version belongs to — itself, for an original.
    public var original: AssetID { AssetID(fileID) }

    public var description: String {
        copyID.map { "\(fileID)/\($0)" } ?? fileID.description
    }

    private enum CodingKeys: String, CodingKey {
        /// `FileID`'s own key, which is what makes an original decode from
        /// anything that stored a `FileID`.
        case rawValue
        case copy
    }

    public init(from decoder: any Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        fileID = FileID(try container.decode(UUID.self, forKey: .rawValue))
        copyID = try container.decodeIfPresent(UUID.self, forKey: .copy).map(VirtualCopyID.init)
    }

    public func encode(to encoder: any Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        try container.encode(fileID.rawValue, forKey: .rawValue)
        try container.encodeIfPresent(copyID?.rawValue, forKey: .copy)
    }
}
