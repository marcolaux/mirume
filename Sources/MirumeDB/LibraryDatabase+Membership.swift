import Foundation
import GRDB
import MirumeCore

/// A project's membership, written into the library once as integer keys.
///
/// Opaque, and only good for this process: scopes are cleared whenever the
/// library opens. Every fetch used to bind and parse the whole membership as a
/// 2.4 MB JSON array of UUIDs, 300,000 of them; now it reads a table, and scan
/// batches add to it instead of invalidating it (docs/DB-INTEGER-KEYS-PLAN.md,
/// decision 1).
public struct MembershipScope: Sendable, Hashable {
    let key: Int64

    /// Holds nothing, and needs no binding: a project with nothing in it yet, or
    /// no project open. Shows an empty grid, where a nil scope would show the
    /// whole library. Scope keys start at 1, so this one never has members.
    public static let empty = MembershipScope(key: 0)
}

extension LibraryDatabase {
    /// Writes a membership into a new scope.
    ///
    /// Identities the library does not hold are left out: a file that is not
    /// there has no key, and nothing to show.
    @concurrent
    public func bindMembership(_ ids: some Collection<FileID> & Sendable) async throws -> MembershipScope {
        let json = Self.jsonList(ids.lazy.map(\.rawValue.uuidString))
        let now = clock().timeIntervalSince1970
        return try await pool.write { db in
            try db.execute(
                sql: "INSERT INTO scope (member_count, bound_at) VALUES (0, ?)",
                arguments: [now]
            )
            let key = db.lastInsertedRowID
            try db.execute(sql: Self.insertMembersSQL, arguments: [key, json])
            try db.execute(sql: "UPDATE scope SET member_count = ? WHERE key = ?", arguments: [db.changesCount, key])
            return MembershipScope(key: key)
        }
    }

    /// Adds members, for a scan batch: one statement, no rebinding the whole set.
    ///
    /// The grid refetches because this says so. `scope_member` is `WITHOUT ROWID`,
    /// and SQLite's update hook, which is how an observation notices a write, does
    /// not fire for those tables. Without the call a live grid simply goes stale.
    public func addMembers(_ ids: [FileID], to scope: MembershipScope) async throws {
        guard !ids.isEmpty else { return }
        let json = Self.jsonList(ids.map(\.rawValue.uuidString))
        try await pool.write { db in
            try db.execute(sql: Self.insertMembersSQL, arguments: [scope.key, json])
            try db.notifyChanges(in: Table("scope_member"))
        }
    }

    public func removeMembers(_ ids: [FileID], from scope: MembershipScope) async throws {
        guard !ids.isEmpty else { return }
        let json = Self.jsonList(ids.map(\.rawValue.uuidString))
        try await pool.write { db in
            try db.execute(
                sql: """
                    DELETE FROM scope_member WHERE scope_key = ? AND file_key IN
                        (SELECT f.key FROM json_each(?) j JOIN file f ON f.id = j.value)
                    """,
                arguments: [scope.key, json]
            )
            try db.notifyChanges(in: Table("scope_member"))
        }
    }

    /// Forgets a scope and its members. Anything left behind goes when the
    /// library next opens, so this only keeps a long session's file small.
    public func releaseMembership(_ scope: MembershipScope) async throws {
        try await pool.write { db in
            try db.execute(sql: "DELETE FROM scope WHERE key = ?", arguments: [scope.key])
        }
    }

    /// Scopes do not outlive the process: undo does not either, so nothing can
    /// still reach them, and no project has a stable identity to key one on.
    /// `scope_member` first, whole: that delete frees its pages in one go, where
    /// the cascade from `scope` would walk every row.
    func clearMembershipScopes() throws {
        try pool.write { db in
            guard try Bool.fetchOne(db, sql: "SELECT EXISTS (SELECT 1 FROM scope)") == true else { return }
            try db.execute(sql: "DELETE FROM scope_member")
            try db.execute(sql: "DELETE FROM scope")
        }
    }

    private static let insertMembersSQL = """
        INSERT OR IGNORE INTO scope_member (scope_key, file_key)
        SELECT ?, f.key FROM json_each(?) j JOIN file f ON f.id = j.value
        """
}
