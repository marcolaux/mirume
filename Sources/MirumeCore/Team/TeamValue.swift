import Foundation

/// A JSON value, as a journal operation carries it. The journal is read by
/// every Mirume in a team — later on Windows and Linux too — so a value is
/// plain JSON, never a Swift encoding.
public indirect enum TeamValue: Sendable, Hashable, Codable {
    case null
    case bool(Bool)
    case int(Int64)
    case double(Double)
    case string(String)
    case array([TeamValue])
    case object([String: TeamValue])

    public init(from decoder: any Decoder) throws {
        let c = try decoder.singleValueContainer()
        if c.decodeNil() {
            self = .null
        } else if let value = try? c.decode(Bool.self) {
            self = .bool(value)
        } else if let value = try? c.decode(Int64.self) {
            self = .int(value)
        } else if let value = try? c.decode(Double.self) {
            self = .double(value)
        } else if let value = try? c.decode(String.self) {
            self = .string(value)
        } else if let value = try? c.decode([TeamValue].self) {
            self = .array(value)
        } else {
            self = .object(try c.decode([String: TeamValue].self))
        }
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.singleValueContainer()
        switch self {
        case .null: try c.encodeNil()
        case .bool(let value): try c.encode(value)
        case .int(let value): try c.encode(value)
        case .double(let value): try c.encode(value)
        case .string(let value): try c.encode(value)
        case .array(let value): try c.encode(value)
        case .object(let value): try c.encode(value)
        }
    }

    // MARK: Reading

    public subscript(key: String) -> TeamValue? {
        guard case .object(let object) = self else { return nil }
        if case .null = object[key] { return nil }
        return object[key]
    }

    public var string: String? {
        if case .string(let value) = self { return value }
        return nil
    }

    public var int: Int64? {
        switch self {
        case .int(let value): value
        case .double(let value) where value.rounded() == value && abs(value) < 9e15: Int64(value)
        default: nil
        }
    }

    public var double: Double? {
        switch self {
        case .int(let value): Double(value)
        case .double(let value): value
        default: nil
        }
    }

    public var bool: Bool? {
        if case .bool(let value) = self { return value }
        return nil
    }

    public var object: [String: TeamValue]? {
        if case .object(let value) = self { return value }
        return nil
    }

    // MARK: Converting

    /// The JSON an `Encodable` writes, as a value.
    public init(encoding value: some Encodable) throws {
        let data = try JSONEncoder().encode(value)
        self = try JSONDecoder().decode(TeamValue.self, from: data)
    }

    /// The value read back as `type`.
    public func decode<T: Decodable>(_ type: T.Type) throws -> T {
        try JSONDecoder().decode(type, from: try JSONEncoder().encode(self))
    }

    /// Sorted keys, no escaped slashes: the same value is the same bytes on
    /// every device, which is what a digest of it needs.
    public func canonicalData() throws -> Data {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        return try encoder.encode(self)
    }

    /// Every object anywhere inside, this one included — for finding, say,
    /// the LUTs a recipe names wherever they sit.
    public func forEachObject(_ body: ([String: TeamValue]) -> Void) {
        switch self {
        case .object(let object):
            body(object)
            for value in object.values { value.forEachObject(body) }
        case .array(let array):
            for value in array { value.forEachObject(body) }
        default:
            break
        }
    }
}

/// The merge units a team shares (docs/TEAM-SYNC.md, "Fields"). Each is
/// last-writer-wins on its own, so two people changing different things on
/// one picture never overwrite each other.
public enum TeamField {
    // On a file (the operation names it).
    public static let rating = "rating"
    public static let label = "label"
    public static let note = "note"
    public static let bin = "bin"
    /// The user's own answer to "is this clip log?" (per clip).
    public static let log = "log"
    public static func tag(_ name: String) -> String { "tag:" + tagKey(name) }
    /// One tool of an edit: the recipe's top-level key ("exposure", "layers").
    public static func recipe(_ part: String) -> String { "recipe:" + part }
    public static func member(album: String) -> String { "member:" + album }
    public static func snapshot(_ id: String) -> String { "snap:" + id }
    /// A virtual copy's existence.
    public static func copy(_ id: String) -> String { "copy:" + id }
    /// One of a virtual copy's own fields: `rating`, `label`, `note`, `bin`,
    /// `log` or `recipe:<part>`.
    public static func copy(_ id: String, _ field: String) -> String { "c:" + id + ":" + field }

    // On the library (the operation names no file).
    public static func album(_ id: String) -> String { "album:" + id }
    public static func group(_ id: String) -> String { "group:" + id }
    public static func smartAlbum(_ id: String) -> String { "smart:" + id }
    public static func style(_ id: String) -> String { "style:" + id }
    public static func cameraLog(_ model: String) -> String { "cameraLog:" + model }
    /// An export folder, keyed by its root and case-folded path.
    public static func exportFolder(root: TeamRootID, path: String) -> String {
        "export:" + root.rawValue + ":" + TeamPath.foldKey(path)
    }

    /// Trimmed and lowercased, as the library keys its tags.
    public static func tagKey(_ name: String) -> String {
        name.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
    }

    /// The fields whose value goes into a `.xmp` sidecar's develop settings.
    public static func isRecipe(_ field: String) -> Bool { field.hasPrefix("recipe:") }

    /// `(copy id, field)` for a copy's own field, nil for any other.
    public static func splitCopyField(_ field: String) -> (copy: String, field: String)? {
        guard field.hasPrefix("c:") else { return nil }
        let rest = field.dropFirst(2)
        guard let colon = rest.firstIndex(of: ":") else { return nil }
        return (String(rest[..<colon]), String(rest[rest.index(after: colon)...]))
    }
}
