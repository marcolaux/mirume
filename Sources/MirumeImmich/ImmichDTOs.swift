import CoreGraphics
import Foundation

/// JSON conventions shared by every DTO: ISO-8601 with fractional seconds,
/// falling back to whole seconds. Public so a stub in another target can decode
/// a fixture with the exact same rules the client uses.
public enum ImmichJSON {
    public static func makeDecoder() -> JSONDecoder {
        let decoder = JSONDecoder()
        decoder.dateDecodingStrategy = .custom { decoder in
            let text = try decoder.singleValueContainer().decode(String.self)
            if let date = try? Date.ISO8601FormatStyle(includingFractionalSeconds: true).parse(text) {
                return date
            }
            if let date = try? Date.ISO8601FormatStyle().parse(text) {
                return date
            }
            throw DecodingError.dataCorrupted(.init(
                codingPath: decoder.codingPath,
                debugDescription: "Not an ISO-8601 date: \(text)"))
        }
        return decoder
    }

    static func string(from date: Date) -> String {
        Date.ISO8601FormatStyle(includingFractionalSeconds: true).format(date)
    }
}

public struct ImmichServerVersion: Sendable, Codable, Equatable {
    public var major: Int
    public var minor: Int
    public var patch: Int
    /// Release-candidate counter, if the server is a prerelease.
    public var prerelease: Int?

    public init(major: Int, minor: Int, patch: Int, prerelease: Int? = nil) {
        self.major = major
        self.minor = minor
        self.patch = patch
        self.prerelease = prerelease
    }
}

public struct ImmichAbout: Sendable, Equatable {
    public var version: ImmichServerVersion
    /// The server's own version string (e.g. "v3.3.0-rc.0") when the key may read `/server/about`.
    public var versionString: String?
    /// Whether the key can read `/libraries`, which only admin keys can.
    public var isAdmin: Bool

    public init(version: ImmichServerVersion, versionString: String?, isAdmin: Bool) {
        self.version = version
        self.versionString = versionString
        self.isAdmin = isAdmin
    }
}

/// `GET /server/features` — only the flags the app gates commands on are
/// decoded; the rest are tolerated. The server names the flag `trash`; it is
/// decoded leniently (absent on unknown or older shapes) and every caller must
/// treat `nil` as **off**: with trash disabled, `DELETE /assets` is a permanent
/// delete, so an unreadable flag hides the command rather than risk it.
public struct ImmichServerFeatures: Sendable, Decodable, Equatable {
    public let trashEnabled: Bool?

    public init(trashEnabled: Bool?) {
        self.trashEnabled = trashEnabled
    }

    private enum CodingKeys: String, CodingKey { case rawTrash = "trash" }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        trashEnabled = try container.decodeIfPresent(Bool.self, forKey: .rawTrash)
    }
}

/// One search result. Only the fields the mirror consumes are decoded.
public struct ImmichAssetDTO: Sendable, Decodable, Equatable {
    public let id: String
    public let ownerId: String
    public let libraryId: String?
    /// "IMAGE" or "VIDEO" (also "AUDIO"/"OTHER"; callers should ignore those).
    public let type: String
    /// Absolute path **on the server**; map it with `ImmichPathMapper`.
    public let originalPath: String
    public let originalFileName: String
    /// Base64 SHA-1 of the original.
    public let checksum: String
    public let fileCreatedAt: Date
    public let fileModifiedAt: Date
    public let updatedAt: Date
    public let localDateTime: Date?
    public let isTrashed: Bool
    public let isFavorite: Bool
    /// `timeline`, `archive`, `hidden` or `locked` (Immich 1.133+).
    private let rawVisibility: String?
    /// The flag `visibility` replaced, for older servers.
    private let isArchived: Bool?
    public let width: Int?
    public let height: Int?
    public let exifInfo: ImmichExifDTO?

    private let rawDuration: FlexibleString?

    /// What the server shows this asset as: its `visibility`, or — from a
    /// server older than that field — `archive` or `timeline` from the flag it
    /// had instead.
    public var visibility: String {
        rawVisibility ?? (isArchived == true ? "archive" : "timeline")
    }

    /// The server's duration as text. Servers send "HH:mm:ss.SSS…" or a bare
    /// millisecond count; both are kept verbatim here and parsed by `durationMS`.
    public var duration: String? { rawDuration?.value }

    /// Duration in milliseconds, or nil for stills / unparseable values.
    public var durationMS: Int? {
        guard let text = duration?.trimmingCharacters(in: .whitespaces), !text.isEmpty else { return nil }
        if text.contains(":") {
            let parts = text.split(separator: ":")
            guard parts.count == 3,
                  let h = Double(parts[0]), let m = Double(parts[1]), let s = Double(parts[2])
            else { return nil }
            let ms = Int(((h * 60 + m) * 60 + s) * 1000)
            return ms > 0 ? ms : nil
        }
        guard let value = Double(text) else { return nil }
        return value > 0 ? Int(value) : nil
    }

    enum CodingKeys: String, CodingKey {
        case id, ownerId, libraryId, type, originalPath, originalFileName, checksum
        case fileCreatedAt, fileModifiedAt, updatedAt, localDateTime
        case isTrashed, isFavorite, isArchived, width, height, exifInfo
        case rawDuration = "duration"
        case rawVisibility = "visibility"
    }
}

public struct ImmichExifDTO: Sendable, Decodable, Equatable {
    public let make: String?
    public let model: String?
    public let lensModel: String?
    /// Immich's own spelling, e.g. "UTC+2" or "Europe/Berlin".
    public let timeZone: String?
    public let description: String?
    public let exifImageWidth: Int?
    public let exifImageHeight: Int?
    public let iso: Int?
    public let rating: Int?
    public let fNumber: Double?
    public let focalLength: Double?
    /// Shutter speed as Immich stores it: "1/250" or "0.5".
    public let exposureTime: String?
    public let dateTimeOriginal: Date?

    /// `exposureTime` as seconds ("1/250" → 0.004), nil if it does not parse.
    public var exposureTimeSeconds: Double? {
        guard let text = exposureTime?.trimmingCharacters(in: .whitespaces), !text.isEmpty else { return nil }
        if let slash = text.firstIndex(of: "/") {
            guard let n = Double(text[..<slash]), let d = Double(text[text.index(after: slash)...]), d != 0
            else { return nil }
            return n / d
        }
        return Double(text)
    }
}

public struct ImmichUserDTO: Sendable, Decodable, Equatable {
    public let id: String
    public let name: String
    public let email: String?

    public init(id: String, name: String, email: String? = nil) {
        self.id = id
        self.name = name
        self.email = email
    }
}

public struct ImmichAlbumUserDTO: Sendable, Decodable, Equatable {
    public let user: ImmichUserDTO
    /// "viewer" or "editor".
    public let role: String
}

public struct ImmichAlbumDTO: Sendable, Decodable, Equatable {
    public let id: String
    public let albumName: String
    public let ownerId: String?
    public let owner: ImmichUserDTO?
    public let albumUsers: [ImmichAlbumUserDTO]
    public let assetCount: Int
    public let updatedAt: Date
    public let lastModifiedAssetTimestamp: Date?
    public let shared: Bool

    enum CodingKeys: String, CodingKey {
        case id, albumName, ownerId, owner, albumUsers, assetCount, updatedAt
        case lastModifiedAssetTimestamp, shared
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        albumName = try c.decode(String.self, forKey: .albumName)
        ownerId = try c.decodeIfPresent(String.self, forKey: .ownerId)
        owner = try c.decodeIfPresent(ImmichUserDTO.self, forKey: .owner)
        albumUsers = try c.decodeIfPresent([ImmichAlbumUserDTO].self, forKey: .albumUsers) ?? []
        assetCount = try c.decodeIfPresent(Int.self, forKey: .assetCount) ?? 0
        updatedAt = try c.decode(Date.self, forKey: .updatedAt)
        lastModifiedAssetTimestamp = try c.decodeIfPresent(Date.self, forKey: .lastModifiedAssetTimestamp)
        shared = try c.decodeIfPresent(Bool.self, forKey: .shared) ?? false
    }
}

/// One row of a bulk membership answer — `PUT` and `DELETE`
/// `/albums/{id}/assets` return these instead of a single error, so a
/// per-asset failure is data, not an error. `error` is "duplicate" (already
/// a member, on add), "not_found" (not a member, on remove) or
/// "no_permission" (the key lacks `asset.share` for that asset).
public struct ImmichBulkAssetResultDTO: Sendable, Decodable, Equatable {
    public let id: String
    public let success: Bool
    public let error: String?

    public init(id: String, success: Bool, error: String? = nil) {
        self.id = id
        self.success = success
        self.error = error
    }
}

public struct ImmichLibraryDTO: Sendable, Decodable, Equatable {
    public let id: String
    public let ownerId: String
    public let name: String
    public let importPaths: [String]
    public let exclusionPatterns: [String]
}

/// A stack: one primary asset the timeline shows, and the rest under it.
public struct ImmichStackDTO: Sendable, Decodable, Equatable {
    public let id: String
    public let primaryAssetId: String
    public let assetIds: [String]

    enum CodingKeys: String, CodingKey { case id, primaryAssetId, assets }
    private struct Member: Decodable { let id: String }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        primaryAssetId = try c.decode(String.self, forKey: .primaryAssetId)
        assetIds = try c.decodeIfPresent([Member].self, forKey: .assets)?.map(\.id) ?? []
    }

    public init(id: String, primaryAssetId: String, assetIds: [String]) {
        self.id = id
        self.primaryAssetId = primaryAssetId
        self.assetIds = assetIds
    }
}

public struct ImmichTagDTO: Sendable, Decodable, Equatable {
    public let id: String
    /// Full hierarchical value, e.g. "Travel/Italy".
    public let value: String
    public let name: String
    public let parentId: String?
    public let color: String?
}

/// A string-or-number JSON scalar, kept as text.
struct FlexibleString: Sendable, Decodable, Equatable {
    let value: String

    init(from decoder: Decoder) throws {
        let c = try decoder.singleValueContainer()
        if let text = try? c.decode(String.self) {
            value = text
        } else if let int = try? c.decode(Int.self) {
            value = String(int)
        } else {
            value = String(try c.decode(Double.self))
        }
    }
}

/// One face Immich found in an asset (`GET /faces?id=<assetID>`).
///
/// The box is in pixels of `imageWidth` × `imageHeight`, which is the
/// orientation-corrected preview the server ran detection on, origin top-left.
public struct ImmichFaceDTO: Sendable, Decodable, Equatable {
    public struct Person: Sendable, Decodable, Equatable {
        public let id: String
        /// Empty for a cluster the user has not named.
        public let name: String

        public init(id: String, name: String) {
            self.id = id
            self.name = name
        }
    }

    public let id: String
    public let imageWidth: Int
    public let imageHeight: Int
    public let boundingBoxX1: Int
    public let boundingBoxY1: Int
    public let boundingBoxX2: Int
    public let boundingBoxY2: Int
    /// Null while the face is not assigned to anyone.
    public let person: Person?

    public init(
        id: String, imageWidth: Int, imageHeight: Int,
        boundingBoxX1: Int, boundingBoxY1: Int, boundingBoxX2: Int, boundingBoxY2: Int,
        person: Person?
    ) {
        self.id = id
        self.imageWidth = imageWidth
        self.imageHeight = imageHeight
        self.boundingBoxX1 = boundingBoxX1
        self.boundingBoxY1 = boundingBoxY1
        self.boundingBoxX2 = boundingBoxX2
        self.boundingBoxY2 = boundingBoxY2
        self.person = person
    }

    /// The box as a fraction of the image, origin top-left; nil when the
    /// server reported no image size.
    public var normalizedBox: CGRect? {
        guard imageWidth > 0, imageHeight > 0 else { return nil }
        let width = Double(imageWidth), height = Double(imageHeight)
        return CGRect(
            x: Double(min(boundingBoxX1, boundingBoxX2)) / width,
            y: Double(min(boundingBoxY1, boundingBoxY2)) / height,
            width: Double(abs(boundingBoxX2 - boundingBoxX1)) / width,
            height: Double(abs(boundingBoxY2 - boundingBoxY1)) / height)
    }
}

/// Pairs locally detected faces with the people Immich recognised in the same
/// picture, by overlap of their boxes.
public enum ImmichFaceMatcher {
    /// Names by index into `boxes`. Greedy, highest overlap first; only a pair
    /// whose intersection over union reaches `threshold` matches, and only a
    /// face with a named person yields a name.
    ///
    /// - Parameter boxes: normalised, origin top-left, in the same frame as the
    ///   Immich boxes (the oriented picture).
    public static func names(
        boxes: [CGRect], faces: [ImmichFaceDTO], threshold: Double = 0.3
    ) -> [Int: String] {
        var pairs: [(iou: Double, local: Int, remote: Int)] = []
        for (local, box) in boxes.enumerated() {
            for (remote, face) in faces.enumerated() {
                guard let other = face.normalizedBox else { continue }
                let overlap = iou(box, other)
                if overlap >= threshold { pairs.append((overlap, local, remote)) }
            }
        }
        pairs.sort { $0.iou > $1.iou }
        var usedLocal = Set<Int>(), usedRemote = Set<Int>()
        var names: [Int: String] = [:]
        for pair in pairs where !usedLocal.contains(pair.local) && !usedRemote.contains(pair.remote) {
            usedLocal.insert(pair.local)
            usedRemote.insert(pair.remote)
            if let name = faces[pair.remote].person?.name.trimmingCharacters(in: .whitespacesAndNewlines),
               !name.isEmpty {
                names[pair.local] = name
            }
        }
        return names
    }

    static func iou(_ a: CGRect, _ b: CGRect) -> Double {
        let overlap = a.intersection(b)
        guard !overlap.isNull else { return 0 }
        let inter = overlap.width * overlap.height
        let union = a.width * a.height + b.width * b.height - inter
        return union > 0 ? Double(inter / union) : 0
    }
}
