import Foundation

/// A sidebar folder/group that organizes local albums and smart views.
public struct AlbumGroupID: Sendable, Hashable, Codable, CustomStringConvertible {
    public let rawValue: UUID

    public init(_ rawValue: UUID) { self.rawValue = rawValue }
    public init() { self.rawValue = UUID() }

    public var description: String { rawValue.uuidString }
}

/// A dynamic smart view (smart album) defined by a predicate tree.
public struct SmartAlbumID: Sendable, Hashable, Codable, CustomStringConvertible {
    public let rawValue: UUID

    public init(_ rawValue: UUID) { self.rawValue = rawValue }
    public init() { self.rawValue = UUID() }

    public var description: String { rawValue.uuidString }
}

/// A grouping container for albums and smart views in the library.
public struct AlbumGroup: Sendable, Hashable, Identifiable, Codable {
    public var id: AlbumGroupID
    public var name: String
    public var parentID: AlbumGroupID?
    public var externalID: String?
    public var createdAt: Date

    public init(
        id: AlbumGroupID,
        name: String,
        parentID: AlbumGroupID? = nil,
        externalID: String? = nil,
        createdAt: Date
    ) {
        self.id = id
        self.name = name
        self.parentID = parentID
        self.externalID = externalID
        self.createdAt = createdAt
    }
}

/// A saved dynamic query (Smart View / Smart Album) in the global library.
public struct SmartAlbum: Sendable, Hashable, Identifiable, Codable {
    public var id: SmartAlbumID
    public var name: String
    public var parentID: AlbumGroupID?
    public var externalID: String?
    public var predicate: SmartAlbumPredicate
    public var createdAt: Date
    public var updatedAt: Date

    public init(
        id: SmartAlbumID,
        name: String,
        parentID: AlbumGroupID? = nil,
        externalID: String? = nil,
        predicate: SmartAlbumPredicate,
        createdAt: Date,
        updatedAt: Date
    ) {
        self.id = id
        self.name = name
        self.parentID = parentID
        self.externalID = externalID
        self.predicate = predicate
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }
}

/// Recursive boolean tree of filter conditions for a Smart View.
///
/// Mirrors both standard macOS predicate editors (All / Any) and Capture One's
/// nested `<MatchOperator Kind="AND|OR">` XML trees without losing nesting.
public indirect enum SmartAlbumPredicate: Sendable, Hashable, Codable {
    public enum MatchKind: String, Sendable, Hashable, Codable {
        case all
        case any
    }

    case group(match: MatchKind, children: [SmartAlbumPredicate])
    case rule(SmartAlbumRule)

    /// Convenience factory for a flat group of rules.
    public static func all(_ rules: [SmartAlbumRule]) -> SmartAlbumPredicate {
        .group(match: .all, children: rules.map(Self.rule))
    }

    public static func any(_ rules: [SmartAlbumRule]) -> SmartAlbumPredicate {
        .group(match: .any, children: rules.map(Self.rule))
    }

    /// True when the predicate has no concrete rules.
    public var isEmpty: Bool {
        switch self {
        case .rule: return false
        case .group(_, let children): return children.allSatisfy(\.isEmpty)
        }
    }
}

/// One leaf condition inside a `SmartAlbumPredicate`.
public struct SmartAlbumRule: Sendable, Hashable, Codable, Identifiable {
    public enum Field: String, CaseIterable, Sendable, Hashable, Codable {
        case tag
        case rating
        case colorLabel
        case mediaKind
        case fileExtension
        case filename
        case cameraModel
        case lensModel
        case captureDate
        case iso
        case fNumber
        case focalLengthMM
        case isEdited
        case anyText
    }

    public enum Operator: String, CaseIterable, Sendable, Hashable, Codable {
        case equals
        case notEquals
        case contains
        case notContains
        case startsWith
        case greaterThan
        case greaterThanOrEqual
        case lessThan
        case lessThanOrEqual
        case isEmpty
        case isNotEmpty
        case inLastDays
    }

    public enum Value: Sendable, Hashable, Codable {
        case text(String)
        case int(Int)
        case double(Double)
        case bool(Bool)
        case date(Date)
        case none

        public var textValue: String {
            switch self {
            case .text(let s): s
            case .int(let i): String(i)
            case .double(let d): String(d)
            case .bool(let b): b ? "true" : "false"
            case .date(let date): date.ISO8601Format()
            case .none: ""
            }
        }
    }

    public var id: UUID
    public var field: Field
    public var op: Operator
    public var value: Value

    public init(id: UUID = UUID(), field: Field, op: Operator, value: Value = .none) {
        self.id = id
        self.field = field
        self.op = op
        self.value = value
    }

    /// Default operators appropriate for each field (used by the rule editor).
    public static func supportedOperators(for field: Field) -> [Operator] {
        switch field {
        case .tag:
            return [.equals, .notEquals, .contains, .notContains, .isEmpty, .isNotEmpty]
        case .rating:
            return [.equals, .notEquals, .greaterThanOrEqual, .lessThanOrEqual, .greaterThan, .lessThan]
        case .colorLabel:
            return [.equals, .notEquals, .isEmpty, .isNotEmpty]
        case .mediaKind:
            return [.equals, .notEquals]
        case .fileExtension:
            return [.equals, .notEquals, .contains, .notContains]
        case .filename, .cameraModel, .lensModel, .anyText:
            return [.contains, .notContains, .equals, .notEquals, .startsWith]
        case .captureDate:
            return [.greaterThanOrEqual, .lessThanOrEqual, .inLastDays]
        case .iso, .fNumber, .focalLengthMM:
            return [.equals, .greaterThanOrEqual, .lessThanOrEqual, .greaterThan, .lessThan]
        case .isEdited:
            return [.equals]
        }
    }
}
