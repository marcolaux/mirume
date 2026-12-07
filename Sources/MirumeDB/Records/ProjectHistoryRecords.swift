import Foundation
import GRDB

/// One project the app has opened or created: a row of the sidebar's project
/// switcher and of `File ▸ Open Recent`.
///
/// `path` and `displayName` are as last seen. Nothing here says whether the
/// file is still there — the list is shown without a stat (a sleeping NAS
/// would block the main thread) and finds out when the user picks a row.
public struct ProjectHistoryEntry: Sendable, Equatable, Identifiable {
    /// The document's `project_meta.project_id`.
    public var id: UUID
    /// The last known absolute path.
    public var path: String
    /// The file name without its extension.
    public var displayName: String
    public var lastOpenedAt: Date

    public init(id: UUID, path: String, displayName: String, lastOpenedAt: Date) {
        self.id = id
        self.path = path
        self.displayName = displayName
        self.lastOpenedAt = lastOpenedAt
    }
}

/// The row of `project_history`.
///
/// The id is stored as text, not GRDB's default 16-byte blob for `UUID`: the
/// column is declared `TEXT` and the document holds the same spelling, so a
/// person reading either file sees one value.
struct ProjectHistoryRecord: LibraryRecord, Sendable, Hashable {
    static let databaseTableName = "project_history"

    var projectID: String
    var path: String
    var displayName: String
    var lastOpenedAt: Date

    enum CodingKeys: String, CodingKey {
        case projectID = "project_id"
        case path
        case displayName = "display_name"
        case lastOpenedAt = "last_opened_at"
    }

    init(entry: ProjectHistoryEntry) {
        projectID = entry.id.uuidString
        path = entry.path
        displayName = entry.displayName
        lastOpenedAt = entry.lastOpenedAt
    }

    /// Nil for a row whose id is not a UUID, which only a hand-edited library
    /// could hold; such a row is skipped rather than failing the whole list.
    var entry: ProjectHistoryEntry? {
        UUID(uuidString: projectID).map {
            ProjectHistoryEntry(id: $0, path: path, displayName: displayName, lastOpenedAt: lastOpenedAt)
        }
    }
}
