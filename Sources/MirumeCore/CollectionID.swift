import Foundation

/// A bucket inside a project.
///
/// Lives in Core, beside `FileID` and `RootID`, because the UI passes it
/// everywhere — sidebar rows, drop targets, tab identity, canvas layouts, split
/// panes — and none of that should have to import the persistence layer for an
/// identifier. That collections only *exist* inside a project document is a
/// storage fact, not a vocabulary one.
///
/// Minted and opaque, for the same reason as `FileID`: a name is not an
/// identity, and renaming a collection must not orphan its members or its
/// canvas layout.
public struct CollectionID: Sendable, Hashable, Codable, CustomStringConvertible {
    public let rawValue: UUID

    public init(_ rawValue: UUID = UUID()) { self.rawValue = rawValue }

    public var description: String { rawValue.uuidString }
}
