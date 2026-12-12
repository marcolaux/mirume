//! Schema and migrations.
//!
//! The tables mirror the Swift library after `v13.integer-keys` column for
//! column (`volume`, `root`, `file`, `file_metadata`), so that milestone 3
//! can open a Swift-era library in place: the shapes already agree, and the
//! Rust build only adds its own indexes. Dates are `DOUBLE` seconds since
//! 1970, ids uppercase UUID text next to integer keys, booleans 0/1.
//!
//! Rules (research report 05): no `WITHOUT ROWID` tables and no `DELETE`
//! without `WHERE` (the update hook is silent for both); migrations are
//! additive. Applied migrations are recorded in `mirume_migrations`, apart
//! from GRDB's `grdb_migrations`, so a Swift build is never confused by them.

use rusqlite::{Connection, OptionalExtension, Transaction};

use crate::DbError;

pub struct Migration {
    pub id: &'static str,
    pub run: fn(&Transaction<'_>) -> rusqlite::Result<()>,
}

pub const MIGRATIONS: &[Migration] = &[Migration { id: "rust.v1.browse", run: v1_browse }];

fn v1_browse(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(
        "
        CREATE TABLE volume (
            id                      TEXT    PRIMARY KEY NOT NULL,
            mount_point             TEXT    NOT NULL,
            name                    TEXT,
            is_local                BOOLEAN NOT NULL,
            supports_persistent_ids BOOLEAN NOT NULL DEFAULT 0,
            first_seen_at           DOUBLE  NOT NULL,
            last_seen_at            DOUBLE  NOT NULL
        );
        CREATE TABLE root (
            key             INTEGER PRIMARY KEY AUTOINCREMENT,
            id              TEXT   NOT NULL UNIQUE,
            volume_id       TEXT   NOT NULL REFERENCES volume(id),
            path            TEXT   NOT NULL,
            display_name    TEXT,
            bookmark        BLOB,
            added_at        DOUBLE NOT NULL,
            last_scanned_at DOUBLE
        );
        CREATE INDEX root_on_volume ON root(volume_id);
        CREATE TABLE file (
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
        CREATE UNIQUE INDEX file_on_location ON file(root_key, relative_path);
        CREATE INDEX file_on_filename_size ON file(filename_lower, size);
        CREATE INDEX file_on_missing ON file(missing_since) WHERE missing_since IS NOT NULL;
        CREATE TABLE file_metadata (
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
        CREATE INDEX rust_file_on_grid_order ON file(modification_date, filename_lower, key)
            WHERE missing_since IS NULL;
        ",
    )
}

/// Applies every migration not yet applied, each in its own transaction.
pub fn migrate(conn: &mut Connection) -> Result<Vec<&'static str>, DbError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS mirume_migrations (identifier TEXT PRIMARY KEY NOT NULL, applied_at DOUBLE NOT NULL)",
    )?;
    let has_grdb: bool = conn
        .query_row("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'grdb_migrations'", [], |_| Ok(true))
        .optional()?
        .unwrap_or(false);
    if has_grdb {
        // Milestone 3 upgrades a Swift-era library (with a backup first).
        return Err(DbError::SwiftLibrary);
    }
    let applied: Vec<String> = {
        let mut st = conn.prepare("SELECT identifier FROM mirume_migrations")?;
        st.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?
    };
    if let Some(unknown) = applied.iter().find(|a| !MIGRATIONS.iter().any(|m| m.id == a.as_str())) {
        return Err(DbError::Newer(unknown.clone()));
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
