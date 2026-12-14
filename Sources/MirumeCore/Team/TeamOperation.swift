import Foundation

/// One device of a team: a Mac (later a PC) with its own library. Minted when
/// the library joins, kept for as long as it stays in the team.
public struct TeamDeviceID: Sendable, Hashable, Codable, CustomStringConvertible {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }
    /// `d-` and a lowercase UUID. No `-`-free requirement: a stamp splits on
    /// the first two dashes only.
    public static func mint() -> TeamDeviceID { TeamDeviceID(rawValue: "d-" + UUID().uuidString.lowercased()) }
    public var description: String { rawValue }

    public init(from decoder: any Decoder) throws {
        rawValue = try decoder.singleValueContainer().decode(String.self)
    }
    public func encode(to encoder: any Encoder) throws {
        var container = encoder.singleValueContainer()
        try container.encode(rawValue)
    }
}

/// A shared folder of a team ("Kunden", "Archiv 2025"). Where it lives is a
/// fact about each device; the id is what the journal names.
public struct TeamRootID: Sendable, Hashable, Codable, CustomStringConvertible {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }
    public static func mint() -> TeamRootID { TeamRootID(rawValue: "r-" + UUID().uuidString.lowercased()) }
    public var description: String { rawValue }

    public init(from decoder: any Decoder) throws {
        rawValue = try decoder.singleValueContainer().decode(String.self)
    }
    public func encode(to encoder: any Encoder) throws {
        var container = encoder.singleValueContainer()
        try container.encode(rawValue)
    }
}

/// A file as the journal names it: a team root and a canonical path inside it
/// (`TeamPath`), plus the evidence that finds it again after a rename.
public struct TeamFileRef: Sendable, Hashable, Codable {
    public var root: TeamRootID
    /// Canonical (`TeamPath`), relative to the root.
    public var path: String
    public var size: Int64?
    /// `v2:<hex>` — the partial content hash (`ContentKey`, v2 only).
    public var hash: String?

    public init(root: TeamRootID, path: String, size: Int64? = nil, hash: String? = nil) {
        self.root = root
        self.path = path
        self.size = size
        self.hash = hash
    }

    /// The wire form of a content key, or nil for one this format does not
    /// carry (v1 is superseded and never published).
    public static func hashText(_ key: ContentKey?) -> String? {
        guard let key, key.algorithm == .sampledHeadTailV2 else { return nil }
        return "v2:" + key.digest.map { String(format: "%02x", $0) }.joined()
    }

    /// The content key a wire hash names, or nil for another version.
    public var contentKey: ContentKey? {
        guard let hash, hash.hasPrefix("v2:") else { return nil }
        let hex = Array(hash.dropFirst(3).utf8)
        guard hex.count % 2 == 0, !hex.isEmpty else { return nil }
        var bytes = Data(capacity: hex.count / 2)
        var index = 0
        while index < hex.count {
            guard let byte = UInt8(String(decoding: hex[index..<index + 2], as: UTF8.self), radix: 16) else { return nil }
            bytes.append(byte)
            index += 2
        }
        return ContentKey(algorithm: .sampledHeadTailV2, digest: bytes)
    }
}

/// One line of a journal segment: who set which field, on which file (or on
/// the library, for albums, styles and the like), to what, and when.
public struct TeamOperation: Sendable, Hashable, Codable {
    /// The wire format's version; a reader skips lines above the one it knows.
    public static let formatVersion = 1

    public var stamp: TeamStamp
    /// The person's display name, for "Anna rated this". Not an identity.
    public var author: String
    /// The file the field belongs to; nil for a field of the library.
    public var file: TeamFileRef?
    /// `TeamField`: the merge unit.
    public var field: String
    /// The field's new value; nil when it was removed or cleared.
    public var value: TeamValue?

    public init(stamp: TeamStamp, author: String, file: TeamFileRef?, field: String, value: TeamValue?) {
        self.stamp = stamp
        self.author = author
        self.file = file
        self.field = field
        self.value = value
    }

    private enum CodingKeys: String, CodingKey {
        case version = "v", stamp = "t", author = "by", file, field, value
    }

    public enum DecodingFailure: Error, Equatable {
        case unsupportedVersion(Int)
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let version = try c.decode(Int.self, forKey: .version)
        guard version <= Self.formatVersion else { throw DecodingFailure.unsupportedVersion(version) }
        stamp = try c.decode(TeamStamp.self, forKey: .stamp)
        author = try c.decodeIfPresent(String.self, forKey: .author) ?? ""
        file = try c.decodeIfPresent(TeamFileRef.self, forKey: .file)
        field = try c.decode(String.self, forKey: .field)
        let raw = try c.decodeIfPresent(TeamValue.self, forKey: .value)
        if case .null = raw { value = nil } else { value = raw }
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(Self.formatVersion, forKey: .version)
        try c.encode(stamp, forKey: .stamp)
        try c.encode(author, forKey: .author)
        try c.encodeIfPresent(file, forKey: .file)
        try c.encode(field, forKey: .field)
        try c.encode(value ?? .null, forKey: .value)
    }

    /// One journal line, without its newline. Sorted keys, so two devices
    /// writing the same operation write the same bytes.
    public func encodedLine() throws -> Data {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        return try encoder.encode(self)
    }

    public static func decode(line: Data) throws -> TeamOperation {
        try JSONDecoder().decode(TeamOperation.self, from: line)
    }

    /// The LUTs the value names (a recipe, a snapshot, a style), wherever
    /// they sit in it: `(digest, name)`.
    public var namedLUTs: [(digest: String, name: String)] {
        var result: [(String, String)] = []
        func collect(_ luts: [TeamValue]) {
            for lut in luts {
                if let digest = lut["digest"]?.string, !digest.isEmpty {
                    result.append((digest, lut["name"]?.string ?? ""))
                }
            }
        }
        // A recipe's `luts` part is the list itself.
        if field.hasSuffix("recipe:luts"), case .array(let luts)? = value { collect(luts) }
        value?.forEachObject { object in
            if case .array(let luts)? = object["luts"] { collect(luts) }
        }
        return result
    }
}

/// "Anna is reviewing this folder": an advisory claim, so two people do not
/// cull the same shoot at once (docs/TEAM-SYNC.md, "Reviews: claims").
public struct TeamClaim: Sendable, Hashable, Codable {
    public static let lapse: TimeInterval = 5 * 60

    public var root: TeamRootID
    /// Canonical folder path inside the root; empty for the root itself.
    public var folder: String
    public var device: TeamDeviceID
    public var author: String
    public var startedAt: Date
    public var heartbeatAt: Date

    public init(root: TeamRootID, folder: String, device: TeamDeviceID, author: String,
                startedAt: Date, heartbeatAt: Date) {
        self.root = root
        self.folder = folder
        self.device = device
        self.author = author
        self.startedAt = startedAt.wholeMilliseconds
        self.heartbeatAt = heartbeatAt.wholeMilliseconds
    }

    /// A claim not refreshed within `lapse` belongs to a Mac that slept,
    /// crashed or left: anyone may start the review.
    public func isLapsed(now: Date) -> Bool {
        now.timeIntervalSince(heartbeatAt) > Self.lapse
    }

    /// Whether this claim covers `path` (a canonical path in the same root):
    /// the folder itself or anything beneath it.
    public func covers(root other: TeamRootID, path: String) -> Bool {
        guard other == root else { return false }
        if folder.isEmpty { return true }
        let lhs = TeamPath.foldKey(path), rhs = TeamPath.foldKey(folder)
        return lhs == rhs || lhs.hasPrefix(rhs + "/")
    }

    private enum CodingKeys: String, CodingKey {
        case version = "v", root, folder, device, author = "by", startedAt, heartbeatAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        root = try c.decode(TeamRootID.self, forKey: .root)
        folder = try c.decode(String.self, forKey: .folder)
        device = try c.decode(TeamDeviceID.self, forKey: .device)
        author = try c.decodeIfPresent(String.self, forKey: .author) ?? ""
        startedAt = Date(timeIntervalSince1970: Double(try c.decode(Int64.self, forKey: .startedAt)) / 1000)
        heartbeatAt = Date(timeIntervalSince1970: Double(try c.decode(Int64.self, forKey: .heartbeatAt)) / 1000)
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(1, forKey: .version)
        try c.encode(root, forKey: .root)
        try c.encode(folder, forKey: .folder)
        try c.encode(device, forKey: .device)
        try c.encode(author, forKey: .author)
        try c.encode(Int64((startedAt.timeIntervalSince1970 * 1000).rounded()), forKey: .startedAt)
        try c.encode(Int64((heartbeatAt.timeIntervalSince1970 * 1000).rounded()), forKey: .heartbeatAt)
    }
}

extension Date {
    /// The precision every date in the team folder is written with: whole
    /// milliseconds since 1970, an integer any platform reads exactly.
    public var wholeMilliseconds: Date {
        Date(timeIntervalSince1970: (timeIntervalSince1970 * 1000).rounded(.down) / 1000)
    }
}

/// "Anna has this picture open in Develop": what one device is editing right
/// now, so a colleague opening the same picture sees it (docs/TEAM-SYNC.md,
/// "Editing at the same time"). Advisory: edits of different tools merge, the
/// same tool's last writer wins.
public struct TeamPresence: Sendable, Hashable, Codable {
    /// Rewritten while the editor stays open; a record older than this is a
    /// Mac that slept or quit.
    public static let lapse: TimeInterval = 90

    public struct Item: Sendable, Hashable, Codable {
        public var root: TeamRootID
        /// Canonical, as in `TeamFileRef`.
        public var path: String
        /// A virtual copy's id, nil for the original.
        public var copy: String?

        public init(root: TeamRootID, path: String, copy: String? = nil) {
            self.root = root
            self.path = path
            self.copy = copy
        }

        /// The same picture, whatever the case of the path.
        public func matches(_ other: Item) -> Bool {
            root == other.root && copy == other.copy && TeamPath.foldKey(path) == TeamPath.foldKey(other.path)
        }
    }

    public var device: TeamDeviceID
    public var author: String
    public var items: [Item]
    public var heartbeatAt: Date

    public init(device: TeamDeviceID, author: String, items: [Item], heartbeatAt: Date) {
        self.device = device
        self.author = author
        self.items = items
        self.heartbeatAt = heartbeatAt.wholeMilliseconds
    }

    public func isLapsed(now: Date) -> Bool {
        now.timeIntervalSince(heartbeatAt) > Self.lapse
    }

    private enum CodingKeys: String, CodingKey {
        case version = "v", device, author = "by", items, heartbeatAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        device = try c.decode(TeamDeviceID.self, forKey: .device)
        author = try c.decodeIfPresent(String.self, forKey: .author) ?? ""
        items = try c.decodeIfPresent([Item].self, forKey: .items) ?? []
        heartbeatAt = Date(timeIntervalSince1970: Double(try c.decode(Int64.self, forKey: .heartbeatAt)) / 1000)
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(1, forKey: .version)
        try c.encode(device, forKey: .device)
        try c.encode(author, forKey: .author)
        try c.encode(items, forKey: .items)
        try c.encode(Int64((heartbeatAt.timeIntervalSince1970 * 1000).rounded()), forKey: .heartbeatAt)
    }
}
