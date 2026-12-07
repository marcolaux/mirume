import Foundation
import GRDB

/// Schema and migrations for a `.mirume` project document.
///
/// Everything here is cheap, user-specific arrangement. Nothing expensive lives
/// in a project: identity, capture dates, camera metadata, thumbnails and
/// ratings are all written to the global library the moment they are computed,
/// before any project exists. That is what makes quitting without saving
/// lossless, and it is why this schema has no derived data in it at all.
enum ProjectSchema {
    static func migrator() -> DatabaseMigrator {
        var migrator = DatabaseMigrator()
        migrator.registerMigration("v1.initial") { db in
            try db.execute(sql: """
                CREATE TABLE project_meta (
                    key   TEXT PRIMARY KEY NOT NULL,
                    value TEXT NOT NULL
                )
                """)

            // The dropped roots. Kept to drive background reconciliation and
            // watching — never to derive what the project contains, which is
            // what `membership` is for.
            try db.execute(sql: """
                CREATE TABLE project_root (
                    id           TEXT    PRIMARY KEY NOT NULL,
                    path         TEXT    NOT NULL,
                    display_name TEXT,
                    bookmark     BLOB,
                    added_at     DOUBLE  NOT NULL,
                    sort_order   INTEGER NOT NULL
                )
                """)

            // Materialized membership: the resolved, ordered set of file
            // identities. This is the table that makes reopening instant.
            // Storing only the roots would make every reopen wait on the NAS to
            // re-enumerate, which is precisely what the app exists to avoid.
            //
            // No foreign key to `file`: that table is in another database.
            // Identities are referenced by FileID and never by rowid, so a
            // library rebuild cannot scramble a project.
            try db.execute(sql: """
                CREATE TABLE membership (
                    file_id  TEXT    PRIMARY KEY NOT NULL,
                    position INTEGER NOT NULL,
                    added_at DOUBLE  NOT NULL
                )
                """)
            try db.execute(sql: "CREATE INDEX membership_on_position ON membership(position)")

            try db.execute(sql: """
                CREATE TABLE collection (
                    id         TEXT    PRIMARY KEY NOT NULL,
                    name       TEXT    NOT NULL,
                    view_mode  TEXT    NOT NULL,
                    sort_order INTEGER NOT NULL,
                    created_at DOUBLE  NOT NULL
                )
                """)

            // Cascading from `membership` is what makes "Remove from Project"
            // correct in one statement: the file leaves its collections and its
            // canvases with it, and no orphan can outlive it. Neither command
            // ever touches a file on disk.
            try db.execute(sql: """
                CREATE TABLE collection_member (
                    collection_id TEXT    NOT NULL REFERENCES collection(id) ON DELETE CASCADE,
                    file_id       TEXT    NOT NULL REFERENCES membership(file_id) ON DELETE CASCADE,
                    position      INTEGER NOT NULL,
                    added_at      DOUBLE  NOT NULL,
                    PRIMARY KEY (collection_id, file_id)
                )
                """)

            // Canvas layouts. `scope_id` is the owning collection, or the empty
            // string for the project's own canvas — a sentinel rather than NULL
            // because SQLite permits NULLs in a primary key, which would quietly
            // let the project canvas hold duplicate rows for one file.
            try db.execute(sql: """
                CREATE TABLE canvas_item (
                    scope_id TEXT    NOT NULL,
                    file_id  TEXT    NOT NULL REFERENCES membership(file_id) ON DELETE CASCADE,
                    x        DOUBLE  NOT NULL,
                    y        DOUBLE  NOT NULL,
                    width    DOUBLE  NOT NULL,
                    height   DOUBLE  NOT NULL,
                    z        INTEGER NOT NULL,
                    rotation DOUBLE  NOT NULL DEFAULT 0,
                    PRIMARY KEY (scope_id, file_id)
                )
                """)

            // Exactly one row, enforced rather than assumed.
            try db.execute(sql: """
                CREATE TABLE view_state (
                    id         INTEGER PRIMARY KEY CHECK (id = 1),
                    state_json TEXT    NOT NULL,
                    updated_at DOUBLE  NOT NULL
                )
                """)
        }

        migrator.registerMigration("v2.workspace") { db in
            // Open tabs and splits. JSON rather than columns because the shape
            // is a small tree the UI owns, nothing queries into it, and a pane's
            // view state is already the compact selection-not-resolved-sets
            // value stored in `view_state`.
            try db.execute(sql: """
                CREATE TABLE workspace (
                    id         INTEGER PRIMARY KEY CHECK (id = 1),
                    tabs_json  TEXT    NOT NULL,
                    active_tab INTEGER NOT NULL,
                    updated_at DOUBLE  NOT NULL
                )
                """)
        }

        migrator.registerMigration("v3.collection-versions") { db in
            // A collection holds versions, not files: a virtual copy can be in
            // one without its original. `copy_id` is the copy, or the empty
            // string for the original — a sentinel rather than NULL for the
            // same primary-key reason as `canvas_item.scope_id`.
            //
            // Copies live in the library, so nothing here can reference them.
            // A row naming a copy that has since been deleted matches nothing
            // in the grid and is harmless; the cascade from `membership` still
            // takes it when its file leaves the project.
            try db.execute(sql: """
                CREATE TABLE collection_member_v3 (
                    collection_id TEXT    NOT NULL REFERENCES collection(id) ON DELETE CASCADE,
                    file_id       TEXT    NOT NULL REFERENCES membership(file_id) ON DELETE CASCADE,
                    copy_id       TEXT    NOT NULL DEFAULT '',
                    position      INTEGER NOT NULL,
                    added_at      DOUBLE  NOT NULL,
                    PRIMARY KEY (collection_id, file_id, copy_id)
                )
                """)
            try db.execute(sql: """
                INSERT INTO collection_member_v3 (collection_id, file_id, copy_id, position, added_at)
                SELECT collection_id, file_id, '', position, added_at FROM collection_member
                """)
            try db.execute(sql: "DROP TABLE collection_member")
            try db.execute(sql: "ALTER TABLE collection_member_v3 RENAME TO collection_member")
        }

        migrator.registerMigration("v4.workspace-layout") { db in
            // One window's tabs and split panes (docs/TABS-AND-SPLITS-PLAN.md
            // §5.3): a versioned JSON tree the app owns, written debounced by
            // the most recently focused window on the project. A table of its
            // own rather than a column on `workspace`, so the v2 rows an
            // older build reads are left exactly as that build wrote them.
            // `view_state` keeps being written alongside, for the same reason.
            try db.execute(sql: """
                CREATE TABLE workspace_layout (
                    id          INTEGER PRIMARY KEY CHECK (id = 1),
                    layout_json TEXT    NOT NULL,
                    updated_at  DOUBLE  NOT NULL
                )
                """)
        }

        return migrator
    }

    /// Creates the advisory-lock table.
    ///
    /// Deliberately outside the migrator, and run before it. Taking the lock has
    /// to happen *before* migrating — migrating a document another machine
    /// currently has open would change the schema underneath it — and the lock
    /// table cannot itself be a migration without that ordering becoming
    /// circular. It holds session state rather than user data, so it is not
    /// something the migrator needs to version.
    static func bootstrapLockTable(_ db: Database) throws {
        try db.execute(sql: """
            CREATE TABLE IF NOT EXISTS access_lock (
                id           INTEGER PRIMARY KEY CHECK (id = 1),
                host         TEXT    NOT NULL,
                process_id   INTEGER NOT NULL,
                owner_token  TEXT    NOT NULL,
                taken_at     DOUBLE  NOT NULL,
                heartbeat_at DOUBLE  NOT NULL
            )
            """)
    }
}
