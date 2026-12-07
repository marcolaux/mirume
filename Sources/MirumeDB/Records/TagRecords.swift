import Foundation
import GRDB
import MirumeCore

/// One flat tag, as XMP `dc:subject` carries them: a keyword, no
/// hierarchy. The identity belongs to the spelling-agnostic tag, so a filter
/// that names a tag survives the user correcting its capitalization, and the
/// row's `name` is only ever a display spelling — the last one written, not a
/// canonical form (Lightroom, Bridge and Immich all own spellings, and none
/// of them is this table's).
public struct LibraryTag: Sendable, Hashable, Identifiable {
    public var id: TagID
    public var name: String

    public init(id: TagID, name: String) {
        self.id = id
        self.name = name
    }
}

/// Where a file's tag came from.
public enum TagSource: Int, Sendable, Codable {
    /// Read out of the file's XMP sidecar by the scan. The sidecar (or its
    /// absence of the keyword) is authoritative per session.
    case sidecar = 0
    /// Typed in this app; survives the scan, feeds the write-back driver.
    case user = 1
}

/// One tag on one file, with its provenance.
public struct FileTag: Sendable, Hashable, Identifiable {
    public var id: TagID { tag.id }
    public var tag: LibraryTag
    public var source: TagSource

    public init(tag: LibraryTag, source: TagSource) {
        self.tag = tag
        self.source = source
    }
}

/// The row of `tag`.
struct TagRecord: LibraryRecord, Sendable, Hashable {
    static let databaseTableName = "tag"

    var key: Int64?
    var id: TagID
    var name: String
    var createdAt: Date

    enum CodingKeys: String, CodingKey {
        case key
        case id
        case name
        case createdAt = "created_at"
    }

    var tag: LibraryTag {
        LibraryTag(id: id, name: name)
    }
}

/// The row of `file_tag`, joined back to a display spelling at read time.
struct FileTagRecord: LibraryRecord, Sendable, Hashable {
    static let databaseTableName = "file_tag"

    var fileKey: Int64
    var tagKey: Int64
    var source: TagSource
    var updatedAt: Date

    enum CodingKeys: String, CodingKey {
        case fileKey = "file_key"
        case tagKey = "tag_key"
        case source
        case updatedAt = "updated_at"
    }
}