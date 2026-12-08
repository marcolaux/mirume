import Foundation
import GRDB
import MirumeCore

/// A local album — the app's own, library-wide, working without Immich.
///
/// The identity belongs to the album, not its name: renames keep every saved
/// scope and menu command pointing at the same album, and duplicate names are
/// allowed because the row, not the spelling, disambiguates.
///
/// `memberCount` is how many files the album currently holds — read out with
/// the albums, because the sidebar's badge is one `COUNT` away from the same
/// read anyway. Missing files stay members.
public struct LibraryAlbum: Sendable, Hashable, Identifiable {
    public var id: AlbumID
    public var name: String
    public var createdAt: Date
    /// All members; a file observed gone is still one, exactly like Immich's
    /// mirror holds members the local walk has not reached.
    public var memberCount: Int
    /// Optional owning sidebar group (`album_group`), nil at top level.
    public var parentID: AlbumGroupID?
    /// External catalog identity (e.g. `c1:<uuid>`) for idempotent re-import.
    public var externalID: String?

    public init(
        id: AlbumID,
        name: String,
        createdAt: Date,
        memberCount: Int,
        parentID: AlbumGroupID? = nil,
        externalID: String? = nil
    ) {
        self.id = id
        self.name = name
        self.createdAt = createdAt
        self.memberCount = memberCount
        self.parentID = parentID
        self.externalID = externalID
    }
}

/// The row of `album`. `LibraryAlbum` carries the count, which is a join, not
/// a column — this is the plain shape.
struct AlbumRecord: LibraryRecord, Sendable, Hashable {
    static let databaseTableName = "album"

    var key: Int64?
    var id: AlbumID
    var name: String
    var parentKey: Int64?
    var externalID: String?
    var createdAt: Date

    enum CodingKeys: String, CodingKey {
        case key
        case id
        case name
        case parentKey = "parent_key"
        case externalID = "external_id"
        case createdAt = "created_at"
    }

    /// The member count is filled in by whatever read the membership alongside.
    var album: LibraryAlbum {
        LibraryAlbum(id: id, name: name, createdAt: createdAt, memberCount: 0, externalID: externalID)
    }
}