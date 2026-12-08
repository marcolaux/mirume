import Foundation
import GRDB
import MirumeCore

// Persistence conformances for Core's vocabulary types.
//
// These live here, not in Core, so that GRDB stays out of the dependency graph
// of everything that merely wants to talk about a file (see CLAUDE.md). Core and
// this module ship in the same package, so no `@retroactive` is needed and there
// is no risk of a competing definition elsewhere.

/// Stored as the UUID string rather than a 16-byte blob. Costs ~20 bytes a row
/// and buys greppable identifiers in project documents, log output and error
/// messages — worth it when the whole point of the type is being traceable
/// across three databases.
extension FileID: DatabaseValueConvertible {
    public var databaseValue: DatabaseValue { rawValue.uuidString.databaseValue }

    public static func fromDatabaseValue(_ dbValue: DatabaseValue) -> FileID? {
        String.fromDatabaseValue(dbValue).flatMap(UUID.init(uuidString:)).map(FileID.init)
    }
}

extension VirtualCopyID: DatabaseValueConvertible {
    public var databaseValue: DatabaseValue { rawValue.uuidString.databaseValue }

    public static func fromDatabaseValue(_ dbValue: DatabaseValue) -> VirtualCopyID? {
        String.fromDatabaseValue(dbValue).flatMap(UUID.init(uuidString:)).map(VirtualCopyID.init)
    }
}

extension RootID: DatabaseValueConvertible {
    public var databaseValue: DatabaseValue { rawValue.uuidString.databaseValue }

    public static func fromDatabaseValue(_ dbValue: DatabaseValue) -> RootID? {
        String.fromDatabaseValue(dbValue).flatMap(UUID.init(uuidString:)).map(RootID.init)
    }
}

extension AlbumID: DatabaseValueConvertible {
    public var databaseValue: DatabaseValue { rawValue.uuidString.databaseValue }

    public static func fromDatabaseValue(_ dbValue: DatabaseValue) -> AlbumID? {
        String.fromDatabaseValue(dbValue).flatMap(UUID.init(uuidString:)).map(AlbumID.init)
    }
}

extension AlbumGroupID: DatabaseValueConvertible {
    public var databaseValue: DatabaseValue { rawValue.uuidString.databaseValue }

    public static func fromDatabaseValue(_ dbValue: DatabaseValue) -> AlbumGroupID? {
        String.fromDatabaseValue(dbValue).flatMap(UUID.init(uuidString:)).map(AlbumGroupID.init)
    }
}

extension SmartAlbumID: DatabaseValueConvertible {
    public var databaseValue: DatabaseValue { rawValue.uuidString.databaseValue }

    public static func fromDatabaseValue(_ dbValue: DatabaseValue) -> SmartAlbumID? {
        String.fromDatabaseValue(dbValue).flatMap(UUID.init(uuidString:)).map(SmartAlbumID.init)
    }
}

extension ColorLabel: DatabaseValueConvertible {}

extension TagID: DatabaseValueConvertible {
    public var databaseValue: DatabaseValue { rawValue.uuidString.databaseValue }

    public static func fromDatabaseValue(_ dbValue: DatabaseValue) -> TagID? {
        String.fromDatabaseValue(dbValue).flatMap(UUID.init(uuidString:)).map(TagID.init)
    }
}

extension VolumeID: DatabaseValueConvertible {
    public var databaseValue: DatabaseValue { rawValue.databaseValue }

    public static func fromDatabaseValue(_ dbValue: DatabaseValue) -> VolumeID? {
        String.fromDatabaseValue(dbValue).map { VolumeID(rawValue: $0) }
    }
}

// Raw-representable enums get their conversion for free from GRDB. Stored as
// their raw values: strings where a human reading the table matters more than
// bytes, integers where the value is ordered and compared in SQL.
extension MediaKind: DatabaseValueConvertible {}
extension LogProfile: DatabaseValueConvertible {}
extension LogProfileOrigin: DatabaseValueConvertible {}
extension LogConfidence: DatabaseValueConvertible {}
extension CaptureDate.Source: DatabaseValueConvertible {}
extension ContentKey.Algorithm: DatabaseValueConvertible {}
