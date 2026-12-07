import Foundation
import GRDB

/// Schema and migrations for `thumbs.sqlite`.
enum ThumbnailSchema {
    static func migrator() -> DatabaseMigrator {
        var migrator = DatabaseMigrator()
        migrator.registerMigration("v1.initial") { db in
            try db.execute(sql: """
                CREATE TABLE meta (
                    key   TEXT PRIMARY KEY NOT NULL,
                    value TEXT NOT NULL
                )
                """)

            // No foreign key to `file` — it lives in another database file.
            // Orphaned rows are therefore possible (a file removed from the
            // library leaves its tiles behind) and are cleaned up by eviction
            // rather than by a constraint.
            //
            // `color_interp_id` and `schema_version` are opaque here: both are
            // owned by the media layer. The first is part of the key because a
            // log clip's tile is only correct under the interpretation it was
            // rendered with; the second exists so a pipeline change can
            // invalidate everything at once.
            try db.execute(sql: """
                CREATE TABLE thumbnail (
                    file_id                  TEXT    NOT NULL,
                    tier                     INTEGER NOT NULL,
                    color_interp_id          TEXT    NOT NULL,
                    schema_version           INTEGER NOT NULL,
                    source_size              INTEGER NOT NULL,
                    source_modification_date DOUBLE,
                    source_generation_id     BLOB,
                    pixel_width              INTEGER NOT NULL,
                    pixel_height             INTEGER NOT NULL,
                    format                   TEXT    NOT NULL,
                    data                     BLOB,
                    relative_path            TEXT,
                    byte_count               INTEGER NOT NULL,
                    created_at               DOUBLE  NOT NULL,
                    last_access_at           DOUBLE  NOT NULL,
                    -- Exactly one storage location. A row with both, or with
                    -- neither, is a bug rather than a state to handle at read time.
                    CHECK ((data IS NULL) <> (relative_path IS NULL))
                )
                """)

            try db.execute(sql: """
                CREATE UNIQUE INDEX thumbnail_on_key ON thumbnail(file_id, tier, color_interp_id)
                """)
            // Both eviction passes scan in access order; separating the
            // file-backed ones keeps the size-budgeted LRU from walking the
            // hundreds of thousands of inline grid tiles.
            try db.execute(sql: """
                CREATE INDEX thumbnail_on_file_access ON thumbnail(last_access_at)
                WHERE relative_path IS NOT NULL
                """)
            try db.execute(sql: """
                CREATE INDEX thumbnail_on_inline_access ON thumbnail(last_access_at)
                WHERE data IS NOT NULL
                """)
        }
        return migrator
    }
}
