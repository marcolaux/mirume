import Foundation
import GRDB

/// Shared conventions for every record in `library.sqlite`.
///
/// The only thing it actually changes is date storage. GRDB's default is a
/// formatted string; we store `DOUBLE` epoch seconds instead, because capture
/// dates are sorted and range-queried on every grid render and comparing
/// doubles beats comparing text — and because a string in a `DOUBLE` column
/// would silently fall back to text affinity, which sorts *nearly* right and
/// would be miserable to track down.
protocol LibraryRecord: Codable, FetchableRecord, PersistableRecord {}

extension LibraryRecord {
    static func databaseDateEncodingStrategy(for column: String) -> DatabaseDateEncodingStrategy {
        .timeIntervalSince1970
    }

    static func databaseDateDecodingStrategy(for column: String) -> DatabaseDateDecodingStrategy {
        .timeIntervalSince1970
    }
}

/// `inode` and `documentID` arrive from the filesystem as `UInt64`, but SQLite
/// integers are signed. GRDB's `UInt64` conversion traps above `Int64.max`, and
/// this app enumerates arbitrary network volumes it did not create — so the two
/// columns are stored as bit patterns and converted at the record boundary.
/// Equality is preserved exactly, which is all the matcher compares on.
enum FilesystemIdentifier {
    static func stored(_ value: UInt64?) -> Int64? {
        value.map { Int64(bitPattern: $0) }
    }

    static func loaded(_ value: Int64?) -> UInt64? {
        value.map { UInt64(bitPattern: $0) }
    }
}
