//! Schema and migrations.
//!
//! `rust.v1.browse` mirrors the Swift library after `v13.integer-keys` column
//! for column (`volume`, `root`, `file`, `file_metadata`).
//! `rust.v2.compat` adds the remaining Swift-era user tables (`rating`,
//! `file_note`, `file_edit`, `virtual_copy`, `edit_snapshot`, `edit_style`,
//! `album_group`, `album`, `album_member`, `smart_album`, `tag`, `file_tag`,
//! `file_bin`, `log_detection`, `camera_log_override`, `export_folder`,
//! `team_*` tables and triggers) so fresh Rust libraries and upgraded Swift
//! libraries share one uniform schema.
//!
//! Rules (research report 05): no `WITHOUT ROWID` tables on Rust-created
//! tables, no `DELETE` without `WHERE` (the update hook is silent for both);
//! migrations are additive. Applied migrations are recorded in
//! `mirume_migrations`, apart from GRDB's `grdb_migrations`.

use rusqlite::{Connection, OptionalExtension, Transaction};

use crate::DbError;

pub struct Migration {
    pub id: &'static str,
    pub run: fn(&Transaction<'_>) -> rusqlite::Result<()>,
}

pub const MIGRATIONS: &[Migration] = &[
    Migration { id: "rust.v1.browse", run: v1_browse },
    Migration { id: "rust.v2.compat", run: v2_compat },
    Migration { id: "rust.v3.immich", run: v3_immich },
    Migration { id: "rust.v4.xmp_dismiss", run: v4_xmp_dismiss },
    Migration { id: "rust.v5.perf_indexes", run: v5_perf_indexes },
    Migration { id: "rust.v6.root_selection", run: v6_root_selection },
    Migration { id: "rust.v7.query_indexes", run: v7_query_indexes },
    Migration { id: "rust.v8.trash_history", run: v8_trash_history },
];

/// Every GRDB migration identifier shipped by the Swift app (`v1` through `v22`).
pub const KNOWN_SWIFT_MIGRATIONS: &[&str] = &[
    "v1.initial",
    "v2.not-log-is-an-answer",
    "v3.indexes-the-planner-uses",
    "v4.notes",
    "v5.immich-mirror",
    "v6.immich-folder-kinds",
    "v7.virtual-copies",
    "v8.edits",
    "v9.published-renders",
    "v10.immich-bin",
    "v11.albums-tags",
    "v12.card-volumes",
    "v13.integer-keys",
    "v14.project-history",
    "v15.local-bin",
    "v16.export-folders",
    "v17.edit-snapshots",
    "v18.look-references",
    "v19.remove-look-references",
    "v20.virtual-copy-bin",
    "v21.smart-albums-and-groups",
    "v22.team",
];

/// Minimum Swift migration required for in-place upgrade.
pub const SWIFT_FLOOR_MIGRATION: &str = "v13.integer-keys";

/// Cutover sentinel written to `grdb_migrations` on upgrade so older Swift
/// builds refuse the upgraded library via `hasBeenSuperseded` instead of
/// running with a half-compatible schema.
pub const RUST_CUTOVER_SENTINEL: &str = "zz.rust-owned";

fn v1_browse(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS volume (
            id                      TEXT    PRIMARY KEY NOT NULL,
            mount_point             TEXT    NOT NULL,
            name                    TEXT,
            is_local                BOOLEAN NOT NULL,
            supports_persistent_ids BOOLEAN NOT NULL DEFAULT 0,
            first_seen_at           DOUBLE  NOT NULL,
            last_seen_at            DOUBLE  NOT NULL,
            is_card                 BOOLEAN NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS root (
            key             INTEGER PRIMARY KEY AUTOINCREMENT,
            id              TEXT   NOT NULL UNIQUE,
            volume_id       TEXT   NOT NULL REFERENCES volume(id),
            path            TEXT   NOT NULL,
            display_name    TEXT,
            bookmark        BLOB,
            added_at        DOUBLE NOT NULL,
            last_scanned_at DOUBLE
        );
        CREATE INDEX IF NOT EXISTS root_on_volume ON root(volume_id);
        CREATE TABLE IF NOT EXISTS file (
            key               INTEGER PRIMARY KEY AUTOINCREMENT,
            id                TEXT    NOT NULL UNIQUE,
            root_key          INTEGER NOT NULL REFERENCES root(key),
            relative_path     TEXT    NOT NULL,
            filename          TEXT    NOT NULL,
            filename_lower    TEXT    NOT NULL,
            file_extension    TEXT    NOT NULL,
            kind              TEXT    NOT NULL,
            volume_id         TEXT    NOT NULL REFERENCES volume(id),
            size              INTEGER NOT NULL,
            modification_date DOUBLE,
            creation_date     DOUBLE,
            inode             INTEGER,
            document_id       INTEGER,
            generation_id     BLOB,
            content_hash      BLOB,
            hash_algo_version INTEGER,
            first_seen_at     DOUBLE  NOT NULL,
            last_seen_at      DOUBLE  NOT NULL,
            missing_since     DOUBLE,
            CHECK ((content_hash IS NULL) = (hash_algo_version IS NULL))
        );
        CREATE UNIQUE INDEX IF NOT EXISTS file_on_location ON file(root_key, relative_path);
        CREATE INDEX IF NOT EXISTS file_on_filename_size ON file(filename_lower, size);
        CREATE INDEX IF NOT EXISTS file_on_volume_document ON file(volume_id, document_id)
            WHERE document_id IS NOT NULL;
        CREATE INDEX IF NOT EXISTS file_on_volume_inode ON file(volume_id, inode)
            WHERE inode IS NOT NULL;
        CREATE INDEX IF NOT EXISTS file_on_missing ON file(missing_since) WHERE missing_since IS NOT NULL;
        CREATE TABLE IF NOT EXISTS file_metadata (
            file_key                 INTEGER PRIMARY KEY REFERENCES file(key) ON DELETE CASCADE,
            capture_date             DOUBLE,
            capture_date_source      INTEGER,
            utc_offset_seconds       INTEGER,
            camera_make              TEXT,
            camera_model             TEXT,
            lens_model               TEXT,
            pixel_width              INTEGER,
            pixel_height             INTEGER,
            orientation              INTEGER,
            iso                      INTEGER,
            exposure_time_seconds    DOUBLE,
            f_number                 DOUBLE,
            focal_length_mm          DOUBLE,
            duration_seconds         DOUBLE,
            frame_rate               DOUBLE,
            codec_four_cc            TEXT,
            bits_per_component       INTEGER,
            is_playable              BOOLEAN,
            external_rating          INTEGER,
            external_label           TEXT,
            source_size              INTEGER NOT NULL,
            source_modification_date DOUBLE,
            source_generation_id     BLOB,
            extracted_at             DOUBLE  NOT NULL,
            origin                   INTEGER NOT NULL DEFAULT 0
        );
        -- The grid's order is one index walk: modification date (never
        -- creation date: copies reset it), then name, then key.
        CREATE INDEX IF NOT EXISTS rust_file_on_grid_order ON file(modification_date, filename_lower, key)
            WHERE missing_since IS NULL;
        CREATE INDEX IF NOT EXISTS file_metadata_on_camera_model ON file_metadata(camera_model)
            WHERE camera_model IS NOT NULL;
        ",
    )
}

/// Additive schema matching Swift post-`v22.team` for ratings, notes, edits,
/// virtual copies, snapshots, styles, albums, groups, smart albums, tags, bin,
/// log overrides, export folders, and `.mirume-team` sync tables + triggers.
pub(crate) fn v2_compat(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    // Ensure columns added in later Swift migrations exist on upgraded tables.
    ensure_column(tx, "volume", "is_card", "BOOLEAN NOT NULL DEFAULT 0")?;

    tx.execute_batch(
        "
        CREATE INDEX IF NOT EXISTS file_on_content_hash ON file(hash_algo_version, content_hash)
            WHERE content_hash IS NOT NULL;
        CREATE INDEX IF NOT EXISTS rust_file_on_grid_order ON file(modification_date, filename_lower, key)
            WHERE missing_since IS NULL;

        CREATE TABLE IF NOT EXISTS rating (
            file_key                  INTEGER PRIMARY KEY REFERENCES file(key) ON DELETE CASCADE,
            stars                     INTEGER,
            is_rejected               BOOLEAN NOT NULL DEFAULT 0,
            label                     TEXT,
            updated_at                DOUBLE  NOT NULL,
            sidecar_modification_date DOUBLE,
            sidecar_written_at        DOUBLE,
            CHECK (stars IS NULL OR (stars >= 0 AND stars <= 5))
        );

        CREATE TABLE IF NOT EXISTS log_detection (
            file_key    INTEGER PRIMARY KEY REFERENCES file(key) ON DELETE CASCADE,
            profile     TEXT,
            confidence  INTEGER NOT NULL,
            origin      TEXT    NOT NULL,
            detected_at DOUBLE  NOT NULL
        );

        CREATE TABLE IF NOT EXISTS camera_log_override (
            camera_model TEXT   PRIMARY KEY NOT NULL,
            camera_make  TEXT,
            profile      TEXT,
            updated_at   DOUBLE NOT NULL
        );

        CREATE TABLE IF NOT EXISTS file_note (
            file_key   INTEGER PRIMARY KEY REFERENCES file(key) ON DELETE CASCADE,
            body       TEXT   NOT NULL,
            updated_at DOUBLE NOT NULL,
            CHECK (body <> '')
        );

        CREATE TABLE IF NOT EXISTS file_edit (
            file_key    INTEGER PRIMARY KEY REFERENCES file(key) ON DELETE CASCADE,
            recipe      BLOB   NOT NULL,
            recipe_hash TEXT   NOT NULL,
            updated_at  DOUBLE NOT NULL
        );

        CREATE TABLE IF NOT EXISTS virtual_copy (
            id                TEXT    PRIMARY KEY NOT NULL,
            file_key          INTEGER NOT NULL REFERENCES file(key) ON DELETE CASCADE,
            number            INTEGER NOT NULL,
            created_at        DOUBLE  NOT NULL,
            stars             INTEGER,
            is_rejected       BOOLEAN NOT NULL DEFAULT 0,
            label             TEXT,
            rating_updated_at DOUBLE,
            note              TEXT,
            note_updated_at   DOUBLE,
            log_override      BOOLEAN NOT NULL DEFAULT 0,
            log_profile       TEXT,
            edit_recipe       BLOB,
            edit_recipe_hash  TEXT,
            edit_updated_at   DOUBLE,
            binned_at         DOUBLE,
            CHECK (stars IS NULL OR (stars >= 0 AND stars <= 5)),
            CHECK (note IS NULL OR note <> ''),
            CHECK (log_override = 1 OR log_profile IS NULL),
            UNIQUE (file_key, number)
        );

        CREATE TABLE IF NOT EXISTS edit_snapshot (
            id          TEXT    PRIMARY KEY NOT NULL,
            file_key    INTEGER NOT NULL REFERENCES file(key) ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED,
            copy_id     TEXT    REFERENCES virtual_copy(id) ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED,
            name        TEXT    NOT NULL CHECK (name <> ''),
            recipe      BLOB,
            created_at  DOUBLE  NOT NULL
        );
        CREATE INDEX IF NOT EXISTS edit_snapshot_owner ON edit_snapshot(file_key, copy_id, created_at);

        CREATE TABLE IF NOT EXISTS edit_style (
            id         TEXT    PRIMARY KEY NOT NULL,
            name       TEXT    NOT NULL,
            kind       TEXT    NOT NULL,
            recipe     BLOB    NOT NULL,
            sort_index INTEGER NOT NULL DEFAULT 0,
            created_at DOUBLE  NOT NULL,
            CHECK (name <> ''),
            CHECK (kind IN ('style', 'preset'))
        );

        CREATE TABLE IF NOT EXISTS album_group (
            key         INTEGER PRIMARY KEY AUTOINCREMENT,
            id          TEXT    NOT NULL UNIQUE,
            name        TEXT    NOT NULL,
            parent_key  INTEGER REFERENCES album_group(key) ON DELETE SET NULL,
            external_id TEXT,
            created_at  DOUBLE  NOT NULL
        );
        CREATE UNIQUE INDEX IF NOT EXISTS album_group_on_external_id ON album_group(external_id)
            WHERE external_id IS NOT NULL;

        CREATE TABLE IF NOT EXISTS album (
            key         INTEGER PRIMARY KEY AUTOINCREMENT,
            id          TEXT    NOT NULL UNIQUE,
            name        TEXT    NOT NULL,
            created_at  DOUBLE  NOT NULL,
            parent_key  INTEGER REFERENCES album_group(key) ON DELETE SET NULL,
            external_id TEXT,
            CHECK (name <> '')
        );

        CREATE TABLE IF NOT EXISTS album_member (
            album_key INTEGER NOT NULL REFERENCES album(key) ON DELETE CASCADE,
            file_key  INTEGER NOT NULL REFERENCES file(key) ON DELETE CASCADE,
            PRIMARY KEY (album_key, file_key)
        );
        CREATE INDEX IF NOT EXISTS album_member_on_file ON album_member(file_key);

        CREATE TABLE IF NOT EXISTS smart_album (
            key            INTEGER PRIMARY KEY AUTOINCREMENT,
            id             TEXT    NOT NULL UNIQUE,
            name           TEXT    NOT NULL,
            parent_key     INTEGER REFERENCES album_group(key) ON DELETE SET NULL,
            external_id    TEXT,
            predicate_json TEXT    NOT NULL,
            created_at     DOUBLE  NOT NULL,
            updated_at     DOUBLE  NOT NULL
        );
        CREATE UNIQUE INDEX IF NOT EXISTS smart_album_on_external_id ON smart_album(external_id)
            WHERE external_id IS NOT NULL;

        CREATE TABLE IF NOT EXISTS tag (
            key        INTEGER PRIMARY KEY AUTOINCREMENT,
            id         TEXT   NOT NULL UNIQUE,
            name       TEXT   NOT NULL,
            name_key   TEXT   NOT NULL UNIQUE,
            created_at DOUBLE NOT NULL,
            CHECK (name <> '')
        );

        CREATE TABLE IF NOT EXISTS file_tag (
            file_key   INTEGER NOT NULL REFERENCES file(key) ON DELETE CASCADE,
            tag_key    INTEGER NOT NULL REFERENCES tag(key) ON DELETE CASCADE,
            source     INTEGER NOT NULL CHECK (source IN (0, 1)),
            updated_at DOUBLE  NOT NULL,
            PRIMARY KEY (file_key, tag_key)
        );
        CREATE INDEX IF NOT EXISTS file_tag_on_tag ON file_tag(tag_key);

        CREATE TABLE IF NOT EXISTS file_bin (
            file_key   INTEGER PRIMARY KEY REFERENCES file(key) ON DELETE CASCADE,
            binned_at  DOUBLE  NOT NULL
        );

        CREATE TABLE IF NOT EXISTS export_folder (
            root_key       INTEGER NOT NULL REFERENCES root(key) ON DELETE CASCADE,
            relative_path  TEXT    NOT NULL,
            created_at     DOUBLE  NOT NULL,
            PRIMARY KEY (root_key, relative_path)
        );

        -- Team sync tables (compatible with Swift v22.team).
        CREATE TABLE IF NOT EXISTS team_membership (
            id              INTEGER PRIMARY KEY CHECK (id = 1),
            team_id         TEXT    NOT NULL,
            team_name       TEXT    NOT NULL,
            folder_path     TEXT    NOT NULL,
            folder_bookmark BLOB,
            device_id       TEXT    NOT NULL,
            author          TEXT    NOT NULL,
            joined_at       DOUBLE  NOT NULL,
            clock_wall      INTEGER NOT NULL DEFAULT 0,
            clock_counter   INTEGER NOT NULL DEFAULT 0
        );

        CREATE TABLE IF NOT EXISTS team_root (
            id                 TEXT   PRIMARY KEY NOT NULL,
            name               TEXT   NOT NULL,
            anchor             TEXT,
            immich_server_path TEXT,
            local_path         TEXT,
            mapped_by          TEXT   CHECK (mapped_by IN ('anchor', 'immich', 'user')),
            seeded_at          DOUBLE,
            CHECK ((local_path IS NULL) = (mapped_by IS NULL))
        );

        CREATE TABLE IF NOT EXISTS team_field_clock (
            file_key INTEGER NOT NULL REFERENCES file(key) ON DELETE CASCADE,
            field    TEXT    NOT NULL,
            stamp    TEXT    NOT NULL,
            digest   TEXT    NOT NULL,
            PRIMARY KEY (file_key, field)
        );

        CREATE TABLE IF NOT EXISTS team_entity_clock (
            field TEXT PRIMARY KEY NOT NULL,
            stamp TEXT NOT NULL,
            value BLOB
        );

        CREATE TABLE IF NOT EXISTS team_outbox (
            seq       INTEGER PRIMARY KEY AUTOINCREMENT,
            operation BLOB    NOT NULL
        );

        CREATE TABLE IF NOT EXISTS team_cursor (
            device_id TEXT    PRIMARY KEY NOT NULL,
            segment   INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS team_parked (
            root_id   TEXT NOT NULL,
            path_key  TEXT NOT NULL,
            field     TEXT NOT NULL,
            stamp     TEXT NOT NULL,
            operation BLOB NOT NULL,
            PRIMARY KEY (root_id, path_key, field)
        );

        CREATE TABLE IF NOT EXISTS team_dirty_file (
            file_key INTEGER PRIMARY KEY
        );

        CREATE TABLE IF NOT EXISTS team_dirty_entity (
            field TEXT PRIMARY KEY NOT NULL
        );
        ",
    )?;

    // Additive columns for Swift libraries upgraded from v13..v20.
    ensure_column(tx, "virtual_copy", "stars", "INTEGER")?;
    ensure_column(tx, "virtual_copy", "is_rejected", "BOOLEAN NOT NULL DEFAULT 0")?;
    ensure_column(tx, "virtual_copy", "label", "TEXT")?;
    ensure_column(tx, "virtual_copy", "rating_updated_at", "DOUBLE")?;
    ensure_column(tx, "virtual_copy", "note", "TEXT")?;
    ensure_column(tx, "virtual_copy", "note_updated_at", "DOUBLE")?;
    ensure_column(tx, "virtual_copy", "log_override", "BOOLEAN NOT NULL DEFAULT 0")?;
    ensure_column(tx, "virtual_copy", "log_profile", "TEXT")?;
    ensure_column(tx, "virtual_copy", "edit_recipe", "BLOB")?;
    ensure_column(tx, "virtual_copy", "edit_recipe_hash", "TEXT")?;
    ensure_column(tx, "virtual_copy", "edit_updated_at", "DOUBLE")?;
    ensure_column(tx, "virtual_copy", "binned_at", "DOUBLE")?;
    ensure_column(tx, "album", "parent_key", "INTEGER REFERENCES album_group(key) ON DELETE SET NULL")?;
    ensure_column(tx, "album", "external_id", "TEXT")?;
    tx.execute_batch(
        "CREATE UNIQUE INDEX IF NOT EXISTS album_on_external_id ON album(external_id) WHERE external_id IS NOT NULL;",
    )?;

    // Team sync dirty-marking triggers (idempotent via IF NOT EXISTS, matching v22.team).
    install_team_triggers(tx)?;
    Ok(())
}

/// Additive schema for the Immich mirror and published-render ledger, matching
/// Swift post-`v13.integer-keys` column names while avoiding `WITHOUT ROWID`
/// so SQLite's update hook sees every write.
pub(crate) fn v3_immich(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS immich_account (
            id                    TEXT    PRIMARY KEY NOT NULL,
            server_url            TEXT    NOT NULL,
            user_id               TEXT    NOT NULL,
            display_name          TEXT    NOT NULL,
            is_admin              BOOLEAN NOT NULL DEFAULT 0,
            last_sync_at          DOUBLE,
            last_asset_updated_at DOUBLE
        );

        CREATE TABLE IF NOT EXISTS immich_path_mapping (
            account_id    TEXT NOT NULL REFERENCES immich_account(id) ON DELETE CASCADE,
            server_prefix TEXT NOT NULL,
            local_prefix  TEXT NOT NULL,
            library_id    TEXT,
            kind          TEXT NOT NULL DEFAULT 'external',
            PRIMARY KEY (account_id, server_prefix)
        );

        CREATE TABLE IF NOT EXISTS immich_library (
            id                TEXT   PRIMARY KEY NOT NULL,
            account_id        TEXT   NOT NULL REFERENCES immich_account(id) ON DELETE CASCADE,
            owner_id          TEXT   NOT NULL,
            name              TEXT   NOT NULL,
            import_paths_json TEXT   NOT NULL,
            refreshed_at      DOUBLE NOT NULL
        );

        CREATE TABLE IF NOT EXISTS immich_asset (
            asset_id           TEXT    PRIMARY KEY NOT NULL,
            account_id         TEXT    NOT NULL REFERENCES immich_account(id) ON DELETE CASCADE,
            owner_id           TEXT    NOT NULL,
            library_id         TEXT,
            original_path      TEXT    NOT NULL,
            local_path         TEXT,
            checksum           BLOB,
            type               TEXT    NOT NULL,
            is_trashed         BOOLEAN NOT NULL DEFAULT 0,
            is_favorite        BOOLEAN NOT NULL DEFAULT 0,
            rating             INTEGER,
            description        TEXT,
            width              INTEGER,
            height             INTEGER,
            make               TEXT,
            model              TEXT,
            lens_model         TEXT,
            date_time_original DOUBLE,
            time_zone          TEXT,
            iso                INTEGER,
            f_number           DOUBLE,
            exposure_time_s    DOUBLE,
            focal_length_mm    DOUBLE,
            duration_ms        INTEGER,
            file_created_at    DOUBLE  NOT NULL,
            file_modified_at   DOUBLE  NOT NULL,
            updated_at         DOUBLE  NOT NULL,
            file_key           INTEGER REFERENCES file(key) ON DELETE SET NULL,
            visibility         TEXT
        );
        CREATE INDEX IF NOT EXISTS immich_asset_on_account_updated ON immich_asset(account_id, updated_at);
        CREATE INDEX IF NOT EXISTS immich_asset_on_local_path ON immich_asset(local_path)
            WHERE local_path IS NOT NULL;
        CREATE INDEX IF NOT EXISTS immich_asset_on_file ON immich_asset(file_key)
            WHERE file_key IS NOT NULL;
        CREATE INDEX IF NOT EXISTS immich_asset_on_account_trash ON immich_asset(account_id, owner_id)
            WHERE is_trashed = 1;

        CREATE TABLE IF NOT EXISTS immich_album (
            id                     TEXT    PRIMARY KEY NOT NULL,
            account_id             TEXT    NOT NULL REFERENCES immich_account(id) ON DELETE CASCADE,
            name                   TEXT    NOT NULL,
            owner_user_id          TEXT    NOT NULL,
            owner_name             TEXT    NOT NULL,
            role                   TEXT    NOT NULL,
            is_shared              BOOLEAN NOT NULL DEFAULT 0,
            asset_count            INTEGER NOT NULL DEFAULT 0,
            updated_at             DOUBLE  NOT NULL,
            last_modified_asset_at DOUBLE
        );
        CREATE INDEX IF NOT EXISTS immich_album_on_account ON immich_album(account_id);

        CREATE TABLE IF NOT EXISTS immich_album_asset (
            album_id TEXT NOT NULL REFERENCES immich_album(id) ON DELETE CASCADE,
            asset_id TEXT NOT NULL,
            PRIMARY KEY (album_id, asset_id)
        );
        CREATE INDEX IF NOT EXISTS immich_album_asset_on_asset ON immich_album_asset(asset_id);

        CREATE TABLE IF NOT EXISTS immich_source (
            root_key   INTEGER PRIMARY KEY REFERENCES root(key) ON DELETE CASCADE,
            account_id TEXT    NOT NULL REFERENCES immich_account(id) ON DELETE CASCADE,
            owner_id   TEXT    NOT NULL,
            kind       TEXT    NOT NULL
        );

        CREATE TABLE IF NOT EXISTS published_render (
            path        TEXT   PRIMARY KEY NOT NULL,
            account_id  TEXT   NOT NULL,
            file_id     TEXT   NOT NULL,
            copy_id     TEXT   NOT NULL DEFAULT '',
            asset_id    TEXT,
            stack_id    TEXT,
            stack_state TEXT   NOT NULL DEFAULT 'pending',
            recipe_hash TEXT   NOT NULL,
            format      TEXT   NOT NULL,
            written_at  DOUBLE NOT NULL,
            last_error  TEXT,
            CHECK (stack_state IN ('pending', 'stacked', 'notStacked')),
            UNIQUE (account_id, file_id, copy_id)
        );
        CREATE INDEX IF NOT EXISTS published_render_on_file ON published_render(file_id);
        ",
    )?;
    // Ensure additive columns exist on upgraded Swift libraries.
    ensure_column(tx, "immich_path_mapping", "kind", "TEXT NOT NULL DEFAULT 'external'")?;
    ensure_column(tx, "immich_asset", "visibility", "TEXT")?;
    Ok(())
}

/// Non-mutating foreign Lightroom `crs:` XMP acknowledgement table (`rust.v4.xmp_dismiss`).
pub(crate) fn v4_xmp_dismiss(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS dismissed_foreign_xmp (
            file_key   INTEGER PRIMARY KEY REFERENCES file(key) ON DELETE CASCADE,
            crs_hash   TEXT    NOT NULL,
            updated_at DOUBLE  NOT NULL
        );
        ",
    )
}

/// Performance indexes for foreign-key cascades (`rust.v5.perf_indexes`).
pub(crate) fn v5_perf_indexes(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(
        "
        CREATE INDEX IF NOT EXISTS edit_snapshot_on_copy ON edit_snapshot(copy_id)
            WHERE copy_id IS NOT NULL;
        ",
    )
}

/// Partial roots (`rust.v6.root_selection`): a root added from dropped files
/// reads only the paths listed here, relative to it. No rows means the whole
/// folder, which is every root that existed before (PLAN.md, "Adding single
/// files in place").
pub(crate) fn v6_root_selection(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS root_selection (
            root_key      INTEGER NOT NULL REFERENCES root(key) ON DELETE CASCADE,
            relative_path TEXT    NOT NULL,
            PRIMARY KEY (root_key, relative_path)
        ) WITHOUT ROWID;
        ",
    )
}

/// Query performance indexes (`rust.v7.query_indexes`):
/// - partial index on `file(size)` for duplicate candidate narrowing
/// - composite index on `file_tag(source, tag_key, file_key)` for tag filtering and counts
/// - index on `file_metadata(capture_date)` for capture-date ordering and range predicates
pub(crate) fn v7_query_indexes(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(
        "
        CREATE INDEX IF NOT EXISTS idx_file_size_present ON file(size) WHERE missing_since IS NULL AND size > 0;
        CREATE INDEX IF NOT EXISTS idx_file_tag_source_key ON file_tag(source, tag_key, file_key);
        CREATE INDEX IF NOT EXISTS idx_file_metadata_capture_date ON file_metadata(capture_date);
        ",
    )
}

/// Persisted ledger of files Mirume moved to the OS Trash (`rust.v8.trash_history`),
/// powering the dedicated Trash (`Papierkorb`) sidebar view with real thumbnails,
/// per-item Put Back, companion RAW+JPEG / `.xmp` grouping, and Finder reconciliation.
pub(crate) fn v8_trash_history(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS trash_history (
            id                 INTEGER PRIMARY KEY AUTOINCREMENT,
            batch_id           TEXT    NOT NULL,
            original_path      TEXT    NOT NULL,
            trashed_path       TEXT    NOT NULL UNIQUE,
            root_key           INTEGER,
            volume_mount_point TEXT    NOT NULL,
            filename           TEXT    NOT NULL,
            kind               TEXT    NOT NULL,
            size_bytes         INTEGER NOT NULL,
            pixel_width        INTEGER,
            pixel_height       INTEGER,
            orientation        INTEGER,
            trashed_at         DOUBLE  NOT NULL,
            companions_json    TEXT    NOT NULL DEFAULT '[]',
            thumb_jpeg         BLOB
        );
        CREATE INDEX IF NOT EXISTS trash_history_on_trashed_at ON trash_history(trashed_at DESC);
        ",
    )
}

fn ensure_column(tx: &Transaction<'_>, table: &str, column: &str, definition: &str) -> rusqlite::Result<()> {
    let mut st = tx.prepare(&format!("PRAGMA table_info(\"{table}\")"))?;
    let exists = st
        .query_map([], |r| r.get::<_, String>(1))?
        .filter_map(Result::ok)
        .any(|name| name == column);
    if !exists {
        tx.execute(&format!("ALTER TABLE \"{table}\" ADD COLUMN {column} {definition}"), [])?;
    }
    Ok(())
}

fn install_team_triggers(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    let in_team = "EXISTS (SELECT 1 FROM team_membership)";
    let file_trigger = |table: &str, event: &str, when: Option<&str>| {
        let row = if event == "DELETE" { "OLD" } else { "NEW" };
        let ev_lower = event.split_whitespace().next().unwrap_or(event).to_ascii_lowercase();
        let name = format!("team_{table}_{ev_lower}");
        let cond = match when {
            Some(w) => format!("{in_team} AND ({w})"),
            None => in_team.to_owned(),
        };
        format!(
            "CREATE TRIGGER IF NOT EXISTS {name} AFTER {event} ON {table}
             WHEN {cond}
             BEGIN
                 INSERT INTO team_dirty_file (file_key) SELECT {row}.file_key
                 WHERE NOT EXISTS (SELECT 1 FROM team_dirty_file WHERE file_key = {row}.file_key);
             END;"
        )
    };
    let entity_trigger = |table: &str, event: &str, key_expr: String| {
        let ev_lower = event.split_whitespace().next().unwrap_or(event).to_ascii_lowercase();
        let name = format!("team_{table}_{ev_lower}");
        format!(
            "CREATE TRIGGER IF NOT EXISTS {name} AFTER {event} ON {table}
             WHEN {in_team}
             BEGIN
                 INSERT INTO team_dirty_entity (field) SELECT {key_expr}
                 WHERE NOT EXISTS (SELECT 1 FROM team_dirty_entity WHERE field = {key_expr});
             END;"
        )
    };

    let mut stmts = vec![
        file_trigger("rating", "INSERT", None),
        file_trigger("rating", "DELETE", None),
        file_trigger(
            "rating",
            "UPDATE",
            Some("NEW.stars IS NOT OLD.stars OR NEW.is_rejected IS NOT OLD.is_rejected OR NEW.label IS NOT OLD.label"),
        ),
    ];
    for table in ["file_note", "file_edit", "file_bin", "virtual_copy", "edit_snapshot"] {
        stmts.push(file_trigger(table, "INSERT", None));
        stmts.push(file_trigger(table, "DELETE", None));
        stmts.push(file_trigger(table, "UPDATE", None));
    }
    stmts.push(file_trigger("album_member", "INSERT", None));
    stmts.push(file_trigger("album_member", "DELETE", None));
    stmts.push(file_trigger("file_tag", "INSERT", Some("NEW.source = 1")));
    stmts.push(file_trigger("file_tag", "DELETE", Some("OLD.source = 1")));
    stmts.push(file_trigger("file_tag", "UPDATE", Some("NEW.source = 1 OR OLD.source = 1")));
    stmts.push(file_trigger("log_detection", "INSERT", Some("NEW.origin = 'userPerClip'")));
    stmts.push(file_trigger("log_detection", "DELETE", Some("OLD.origin = 'userPerClip'")));
    stmts.push(file_trigger("log_detection", "UPDATE", Some("NEW.origin = 'userPerClip' OR OLD.origin = 'userPerClip'")));

    for (table, prefix) in [("album", "album:"), ("album_group", "group:"), ("smart_album", "smart:"), ("edit_style", "style:")] {
        for event in ["INSERT", "UPDATE", "DELETE"] {
            let row = if event == "DELETE" { "OLD" } else { "NEW" };
            stmts.push(entity_trigger(table, event, format!("'{prefix}' || {row}.id")));
        }
    }
    for event in ["INSERT", "UPDATE", "DELETE"] {
        let row = if event == "DELETE" { "OLD" } else { "NEW" };
        stmts.push(entity_trigger("camera_log_override", event, format!("'cameraLog:' || {row}.camera_model")));
        stmts.push(entity_trigger("export_folder", event, format!("'x:' || {row}.root_key || ':' || {row}.relative_path")));
    }

    for sql in stmts {
        tx.execute_batch(&sql)?;
    }
    Ok(())
}

/// Checks whether `grdb_migrations` exists in `conn`.
pub(crate) fn has_grdb_migrations(conn: &Connection) -> Result<bool, DbError> {
    Ok(conn
        .query_row("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'grdb_migrations'", [], |_| Ok(true))
        .optional()?
        .unwrap_or(false))
}

/// Reads all applied GRDB migration identifiers from `grdb_migrations`.
pub(crate) fn grdb_applied(conn: &Connection) -> Result<Vec<String>, DbError> {
    if !has_grdb_migrations(conn)? {
        return Ok(Vec::new());
    }
    let mut st = conn.prepare("SELECT identifier FROM grdb_migrations ORDER BY identifier")?;
    let rows = st.query_map([], |r| r.get(0))?.collect::<Result<Vec<String>, _>>()?;
    Ok(rows)
}

/// Validates a Swift library's `grdb_migrations` identifiers against the floor
/// (`v13.integer-keys`) and known set.
pub(crate) fn validate_swift_migrations(applied: &[String]) -> Result<(), DbError> {
    for id in applied {
        if id != RUST_CUTOVER_SENTINEL && !KNOWN_SWIFT_MIGRATIONS.contains(&id.as_str()) {
            return Err(DbError::Newer(id.clone()));
        }
    }
    if !applied.iter().any(|id| id == SWIFT_FLOOR_MIGRATION) {
        return Err(DbError::SwiftLibraryTooOld);
    }
    Ok(())
}

/// Applies every Rust migration not yet applied, each in its own transaction.
///
/// For Swift-era libraries (`grdb_migrations` present without prior Rust
/// upgrade), call [`crate::upgrade::upgrade_if_needed`] first so the mandatory
/// `WriteGate` backup and verification run before any write.
pub fn migrate(conn: &mut Connection) -> Result<Vec<&'static str>, DbError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS mirume_migrations (identifier TEXT PRIMARY KEY NOT NULL, applied_at DOUBLE NOT NULL)",
    )?;
    let applied: Vec<String> = {
        let mut st = conn.prepare("SELECT identifier FROM mirume_migrations")?;
        st.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?
    };
    if let Some(unknown) = applied.iter().find(|a| !MIGRATIONS.iter().any(|m| m.id == a.as_str())) {
        return Err(DbError::Newer(unknown.clone()));
    }
    if has_grdb_migrations(conn)? {
        let grdb = grdb_applied(conn)?;
        validate_swift_migrations(&grdb)?;
        // A Swift library that has not gone through `upgrade_if_needed` (which
        // records `rust.v1.browse` + `zz.rust-owned` after creating a verified
        // backup) must not be silently mutated without a backup.
        if !applied.iter().any(|a| a == "rust.v1.browse") {
            return Err(DbError::SwiftLibrary);
        }
    }
    let mut ran = Vec::new();
    for m in MIGRATIONS {
        if applied.iter().any(|a| a == m.id) {
            continue;
        }
        let tx = conn.transaction()?;
        (m.run)(&tx)?;
        tx.execute("INSERT INTO mirume_migrations (identifier, applied_at) VALUES (?1, ?2)", (m.id, crate::now()))?;
        tx.commit()?;
        ran.push(m.id);
    }
    Ok(ran)
}
