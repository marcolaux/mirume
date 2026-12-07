import Foundation
import GRDB
import MirumeCore

/// Who produced a `file_metadata` row.
///
/// Stored as an integer so SQL can compare it, and so a scanned row can be
/// told apart from a mirrored one without a join.
public enum MetadataOrigin: Int, Sendable, Hashable, Codable, DatabaseValueConvertible {
    /// Read from the file's own header by Pass B.
    case scanned = 0
    /// Taken from the Immich mirror.
    case immich = 1
}

// Immich identifiers are opaque server strings and stay `String` here; Core is
// deliberately untouched. Dates are stored as `timeIntervalSince1970` through
// `LibraryRecord`, like every other table.

public struct ImmichAccountRecord: LibraryRecord, Sendable, Hashable, Identifiable {
    public static let databaseTableName = "immich_account"

    // Restated here: the shared defaults on `LibraryRecord` are internal, and
    // these types are public.
    public static func databaseDateEncodingStrategy(for column: String) -> DatabaseDateEncodingStrategy {
        .timeIntervalSince1970
    }

    public static func databaseDateDecodingStrategy(for column: String) -> DatabaseDateDecodingStrategy {
        .timeIntervalSince1970
    }

    public var id: String
    public var serverURL: String
    public var userID: String
    public var displayName: String
    public var isAdmin: Bool
    public var lastSyncAt: Date?
    public var lastAssetUpdatedAt: Date?

    public init(
        id: String,
        serverURL: String,
        userID: String,
        displayName: String,
        isAdmin: Bool = false,
        lastSyncAt: Date? = nil,
        lastAssetUpdatedAt: Date? = nil
    ) {
        self.id = id
        self.serverURL = serverURL
        self.userID = userID
        self.displayName = displayName
        self.isAdmin = isAdmin
        self.lastSyncAt = lastSyncAt
        self.lastAssetUpdatedAt = lastAssetUpdatedAt
    }

    enum CodingKeys: String, CodingKey {
        case id
        case serverURL = "server_url"
        case userID = "user_id"
        case displayName = "display_name"
        case isAdmin = "is_admin"
        case lastSyncAt = "last_sync_at"
        case lastAssetUpdatedAt = "last_asset_updated_at"
    }
}

public struct ImmichPathMappingRecord: LibraryRecord, Sendable, Hashable {
    public static let databaseTableName = "immich_path_mapping"

    // Restated here: the shared defaults on `LibraryRecord` are internal, and
    // these types are public.
    public static func databaseDateEncodingStrategy(for column: String) -> DatabaseDateEncodingStrategy {
        .timeIntervalSince1970
    }

    public static func databaseDateDecodingStrategy(for column: String) -> DatabaseDateDecodingStrategy {
        .timeIntervalSince1970
    }

    /// Which of Immich's two kinds of folder a mapping is.
    public enum Kind: String, Sendable, Hashable, Codable {
        /// Immich's own storage, `UPLOAD_LOCATION`: `upload/<user>/…`,
        /// `library/<label>/…` and `thumbs/<owner>/…` beneath it. One per
        /// account.
        case mediaRoot
        /// An external library's import path: a folder Immich indexes in place.
        case external
    }

    public var accountID: String
    public var serverPrefix: String
    public var localPrefix: String
    public var libraryID: String?
    public var kind: Kind

    public init(
        accountID: String,
        serverPrefix: String,
        localPrefix: String,
        libraryID: String? = nil,
        kind: Kind = .external
    ) {
        self.accountID = accountID
        self.serverPrefix = serverPrefix
        self.localPrefix = localPrefix
        self.libraryID = libraryID
        self.kind = kind
    }

    enum CodingKeys: String, CodingKey {
        case accountID = "account_id"
        case serverPrefix = "server_prefix"
        case localPrefix = "local_prefix"
        case libraryID = "library_id"
        case kind
    }
}

public struct ImmichAssetRecord: Codable, FetchableRecord, TableRecord, Sendable, Hashable, Identifiable {
    public static let databaseTableName = "immich_asset"

    // Restated here: the shared defaults on `LibraryRecord` are internal, and
    // these types are public.
    public static func databaseDateEncodingStrategy(for column: String) -> DatabaseDateEncodingStrategy {
        .timeIntervalSince1970
    }

    public static func databaseDateDecodingStrategy(for column: String) -> DatabaseDateDecodingStrategy {
        .timeIntervalSince1970
    }

    public var assetID: String
    public var accountID: String
    public var ownerID: String
    public var libraryID: String?
    /// The path as the Immich server reports it.
    public var originalPath: String
    /// `originalPath` mapped to this Mac; nil when no mapping covers it.
    public var localPath: String?
    public var checksum: Data?
    /// `"IMAGE"` or `"VIDEO"` as the server spells it.
    public var type: String
    public var isTrashed: Bool
    public var isFavorite: Bool
    /// The server's `visibility`: `timeline`, `archive`, `hidden` or `locked`.
    /// Nil for rows mirrored before it was recorded.
    public var visibility: String?
    public var rating: Int?
    public var description: String?
    public var width: Int?
    public var height: Int?
    public var make: String?
    public var model: String?
    public var lensModel: String?
    /// IANA identifier or `UTC±H[:MM]`, as the server stores it.
    public var timeZone: String?
    public var dateTimeOriginal: Date?
    public var iso: Int?
    public var fNumber: Double?
    public var exposureTimeSeconds: Double?
    public var focalLengthMM: Double?
    public var durationMS: Int?
    public var fileCreatedAt: Date
    public var fileModifiedAt: Date
    public var updatedAt: Date
    /// The local `file` this asset was linked to, if any. Maintained by
    /// `linkImmichAssets()`; `upsertImmichAssets` preserves it.
    ///
    /// Read through `databaseSelection`: the column is `file_key`. A hand-written
    /// `SELECT *` leaves this nil.
    public var fileID: FileID?

    public static var databaseSelection: [any SQLSelectable] {
        [AllColumns(), SQL("(SELECT id FROM file WHERE key = immich_asset.file_key) AS file_id")]
    }

    public var id: String { assetID }

    public init(
        assetID: String,
        accountID: String,
        ownerID: String,
        libraryID: String? = nil,
        originalPath: String,
        localPath: String? = nil,
        checksum: Data? = nil,
        type: String,
        isTrashed: Bool = false,
        isFavorite: Bool = false,
        visibility: String? = nil,
        rating: Int? = nil,
        description: String? = nil,
        width: Int? = nil,
        height: Int? = nil,
        make: String? = nil,
        model: String? = nil,
        lensModel: String? = nil,
        timeZone: String? = nil,
        dateTimeOriginal: Date? = nil,
        iso: Int? = nil,
        fNumber: Double? = nil,
        exposureTimeSeconds: Double? = nil,
        focalLengthMM: Double? = nil,
        durationMS: Int? = nil,
        fileCreatedAt: Date,
        fileModifiedAt: Date,
        updatedAt: Date,
        fileID: FileID? = nil
    ) {
        self.assetID = assetID
        self.accountID = accountID
        self.ownerID = ownerID
        self.libraryID = libraryID
        self.originalPath = originalPath
        self.localPath = localPath
        self.checksum = checksum
        self.type = type
        self.isTrashed = isTrashed
        self.isFavorite = isFavorite
        self.visibility = visibility
        self.rating = rating
        self.description = description
        self.width = width
        self.height = height
        self.make = make
        self.model = model
        self.lensModel = lensModel
        self.timeZone = timeZone
        self.dateTimeOriginal = dateTimeOriginal
        self.iso = iso
        self.fNumber = fNumber
        self.exposureTimeSeconds = exposureTimeSeconds
        self.focalLengthMM = focalLengthMM
        self.durationMS = durationMS
        self.fileCreatedAt = fileCreatedAt
        self.fileModifiedAt = fileModifiedAt
        self.updatedAt = updatedAt
        self.fileID = fileID
    }

    enum CodingKeys: String, CodingKey {
        case assetID = "asset_id"
        case accountID = "account_id"
        case ownerID = "owner_id"
        case libraryID = "library_id"
        case originalPath = "original_path"
        case localPath = "local_path"
        case checksum
        case type
        case isTrashed = "is_trashed"
        case isFavorite = "is_favorite"
        case visibility
        case rating
        case description
        case width
        case height
        case make
        case model
        case lensModel = "lens_model"
        case timeZone = "time_zone"
        case dateTimeOriginal = "date_time_original"
        case iso
        case fNumber = "f_number"
        case exposureTimeSeconds = "exposure_time_s"
        case focalLengthMM = "focal_length_mm"
        case durationMS = "duration_ms"
        case fileCreatedAt = "file_created_at"
        case fileModifiedAt = "file_modified_at"
        case updatedAt = "updated_at"
        case fileID = "file_id"
    }
}

public struct ImmichAlbumRecord: LibraryRecord, Sendable, Hashable, Identifiable {
    public static let databaseTableName = "immich_album"

    // Restated here: the shared defaults on `LibraryRecord` are internal, and
    // these types are public.
    public static func databaseDateEncodingStrategy(for column: String) -> DatabaseDateEncodingStrategy {
        .timeIntervalSince1970
    }

    public static func databaseDateDecodingStrategy(for column: String) -> DatabaseDateDecodingStrategy {
        .timeIntervalSince1970
    }

    public var id: String
    public var accountID: String
    public var name: String
    public var ownerUserID: String
    public var ownerName: String
    /// This account's role on the album: `owner`, `editor` or `viewer`.
    public var role: String
    public var isShared: Bool
    public var assetCount: Int
    public var updatedAt: Date
    public var lastModifiedAssetAt: Date?

    public init(
        id: String,
        accountID: String,
        name: String,
        ownerUserID: String,
        ownerName: String,
        role: String,
        isShared: Bool,
        assetCount: Int,
        updatedAt: Date,
        lastModifiedAssetAt: Date? = nil
    ) {
        self.id = id
        self.accountID = accountID
        self.name = name
        self.ownerUserID = ownerUserID
        self.ownerName = ownerName
        self.role = role
        self.isShared = isShared
        self.assetCount = assetCount
        self.updatedAt = updatedAt
        self.lastModifiedAssetAt = lastModifiedAssetAt
    }

    enum CodingKeys: String, CodingKey {
        case id
        case accountID = "account_id"
        case name
        case ownerUserID = "owner_user_id"
        case ownerName = "owner_name"
        case role
        case isShared = "is_shared"
        case assetCount = "asset_count"
        case updatedAt = "updated_at"
        case lastModifiedAssetAt = "last_modified_asset_at"
    }
}

/// A library root that is one of Immich's folders, and whose.
///
/// Files under such a root are shown only when the mirror knows them as
/// visible: the server never reports Locked Folder assets, so a file it has
/// not told us about may be exactly one of those.
///
/// Read-only as a record: the table references its root by key, so writing goes
/// through `markImmichSource(_:)`, which resolves one.
public struct ImmichSourceRecord: Codable, FetchableRecord, Sendable, Hashable {
    public var rootID: RootID
    public var accountID: String
    /// The Immich user whose files these are.
    public var ownerID: String
    public var kind: ImmichPathMappingRecord.Kind

    public init(rootID: RootID, accountID: String, ownerID: String, kind: ImmichPathMappingRecord.Kind) {
        self.rootID = rootID
        self.accountID = accountID
        self.ownerID = ownerID
        self.kind = kind
    }

    enum CodingKeys: String, CodingKey {
        case rootID = "root_id"
        case accountID = "account_id"
        case ownerID = "owner_id"
        case kind
    }
}
