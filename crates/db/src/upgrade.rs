//! In-place upgrade of Swift-era GRDB libraries (`v13.integer-keys` .. `v22.team`)
//! with mandatory `WriteGate`-validated backup, `quick_check`, additive upgrade,
//! post-upgrade `integrity_check`, table row-count verification, cutover sentinel
//! (`zz.rust-owned`), and a human-readable upgrade log beside the library.
//!
//! Nothing here ever touches a media file.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use mirume_fsio::write::WriteGate;
use rusqlite::{Connection, OpenFlags, OptionalExtension};

use crate::{DbError, schema};

/// Summary returned when a Swift-era GRDB library is upgraded in place.
#[derive(Clone, Debug, PartialEq)]
pub struct UpgradeReport {
    /// Complete pre-upgrade SQLite backup created via `VACUUM INTO`.
    pub backup: PathBuf,
    /// Human-readable upgrade log written beside the library.
    pub log: PathBuf,
    /// Row counts per preserved table before and after the upgrade.
    pub row_counts: BTreeMap<String, (i64, i64)>,
    /// Total wall-clock seconds spent on backup, upgrade, and verification.
    pub seconds: f64,
}

/// Tables whose row counts must match identically before and after upgrade.
const VERIFIED_TABLES: &[&str] = &[
    "volume",
    "root",
    "file",
    "file_metadata",
    "rating",
    "file_note",
    "file_edit",
    "virtual_copy",
    "edit_snapshot",
    "edit_style",
    "album",
    "album_group",
    "album_member",
    "smart_album",
    "tag",
    "file_tag",
    "file_bin",
    "log_detection",
    "camera_log_override",
    "export_folder",
    "immich_account",
    "immich_path_mapping",
    "immich_library",
    "immich_asset",
    "immich_album",
    "immich_album_asset",
    "immich_source",
    "published_render",
];

/// Inspects `path` read-only and, if it is an un-upgraded Swift-era GRDB
/// library, backs it up through `gate` (`VACUUM INTO`), upgrades it additively
/// in place, inserts the `zz.rust-owned` cutover sentinel into
/// `grdb_migrations`, verifies integrity and row counts against the backup,
/// and writes `library-rust-upgrade.log`.
///
/// Returns `Ok(None)` when the file does not exist yet or is already a Rust
/// (or already-upgraded) library.
pub fn upgrade_if_needed(path: &Path, gate: &WriteGate) -> Result<Option<UpgradeReport>, DbError> {
    if !path.exists() {
        return Ok(None);
    }

    // 1. Read-only inspection before any write touches the file.
    let ro = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI)?;
    if !schema::has_grdb_migrations(&ro)? {
        return Ok(None);
    }
    let grdb = schema::grdb_applied(&ro)?;
    schema::validate_swift_migrations(&grdb)?;

    let already_rust = has_table(&ro, "mirume_migrations")?
        && ro
            .query_row("SELECT 1 FROM mirume_migrations WHERE identifier = 'rust.v1.browse'", [], |_| Ok(true))
            .optional()?
            .unwrap_or(false);
    if already_rust {
        return Ok(None);
    }

    let qc = run_pragma_check(&ro, "quick_check")?;
    if qc != "ok" {
        return Err(DbError::Damaged(qc));
    }
    drop(ro);

    // 2. Plan backup and log paths through WriteGate before opening writable.
    let started = Instant::now();
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let backup = next_backup_path(dir, today_ymd());
    let backup_checked = gate.check(&backup).map_err(|e| DbError::Refused(e.to_string()))?;
    let log_path = dir.join("library-rust-upgrade.log");
    let log_checked = gate.check(&log_path).map_err(|e| DbError::Refused(e.to_string()))?;

    // 3. Open writable, checkpoint WAL, take self-contained backup via VACUUM INTO.
    let mut conn = Connection::open(path)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");

    let before_counts = table_row_counts(&conn)?;
    let backup_str = backup_checked
        .to_str()
        .ok_or_else(|| DbError::BackupFailed("backup path is not valid UTF-8".into()))?;
    conn.execute("VACUUM INTO ?1", [backup_str])
        .map_err(|e| DbError::BackupFailed(format!("VACUUM INTO failed: {e}")))?;

    // 4. Verify the backup read-only before mutating the live library.
    verify_backup(&backup_checked, &before_counts)?;

    // 5. Additive in-place upgrade in one atomic transaction.
    let tx = conn.transaction()?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS mirume_migrations (identifier TEXT PRIMARY KEY NOT NULL, applied_at DOUBLE NOT NULL)",
    )?;
    schema::v2_compat(&tx)?;
    schema::v3_immich(&tx)?;
    schema::v4_xmp_dismiss(&tx)?;
    let t = crate::now();
    tx.execute("INSERT OR IGNORE INTO mirume_migrations (identifier, applied_at) VALUES ('rust.v1.browse', ?1)", [t])?;
    tx.execute("INSERT OR IGNORE INTO mirume_migrations (identifier, applied_at) VALUES ('rust.v2.compat', ?1)", [t])?;
    tx.execute("INSERT OR IGNORE INTO mirume_migrations (identifier, applied_at) VALUES ('rust.v3.immich', ?1)", [t])?;
    tx.execute("INSERT OR IGNORE INTO mirume_migrations (identifier, applied_at) VALUES ('rust.v4.xmp_dismiss', ?1)", [t])?;
    tx.execute(
        "INSERT OR IGNORE INTO grdb_migrations (identifier) VALUES (?1)",
        [schema::RUST_CUTOVER_SENTINEL],
    )?;
    tx.commit()?;

    // 6. Post-upgrade integrity check and row-count comparison against backup.
    let integrity = run_pragma_check(&conn, "integrity_check")?;
    if integrity != "ok" {
        return Err(DbError::UpgradeCheckFailed {
            detail: format!("integrity_check failed: {integrity}"),
            backup: backup_checked,
        });
    }
    let after_counts = table_row_counts(&conn)?;
    let mut combined = BTreeMap::new();
    for (&table, &before) in &before_counts {
        let after = *after_counts.get(table).unwrap_or(&0);
        if before != after {
            return Err(DbError::UpgradeCheckFailed {
                detail: format!("table {table} row count changed from {before} to {after}"),
                backup: backup_checked,
            });
        }
        combined.insert(table.to_owned(), (before, after));
    }

    let seconds = started.elapsed().as_secs_f64();
    let log_text = format_upgrade_log(&backup_checked, &qc, &integrity, &combined, seconds);
    gate.replace_own(&log_checked, log_text.as_bytes())
        .map_err(|e| DbError::Refused(e.to_string()))?;

    Ok(Some(UpgradeReport { backup: backup_checked, log: log_checked, row_counts: combined, seconds }))
}

fn verify_backup(backup: &Path, live_counts: &BTreeMap<&'static str, i64>) -> Result<(), DbError> {
    let ro = Connection::open_with_flags(backup, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI)
        .map_err(|e| DbError::BackupFailed(format!("cannot open backup: {e}")))?;
    let qc = run_pragma_check(&ro, "quick_check")
        .map_err(|e| DbError::BackupFailed(format!("backup quick_check error: {e}")))?;
    if qc != "ok" {
        return Err(DbError::BackupFailed(format!("backup quick_check failed: {qc}")));
    }
    let copied_counts = table_row_counts(&ro)
        .map_err(|e| DbError::BackupFailed(format!("backup row count check error: {e}")))?;
    if copied_counts != *live_counts {
        return Err(DbError::BackupFailed("backup row counts differ from live library".into()));
    }
    Ok(())
}

fn has_table(conn: &Connection, name: &str) -> Result<bool, DbError> {
    Ok(conn
        .query_row("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1", [name], |_| Ok(true))
        .optional()?
        .unwrap_or(false))
}

fn run_pragma_check(conn: &Connection, pragma: &str) -> Result<String, DbError> {
    let mut st = conn.prepare(&format!("PRAGMA {pragma}"))?;
    let rows = st.query_map([], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
    Ok(rows.join("; "))
}

fn table_row_counts(conn: &Connection) -> Result<BTreeMap<&'static str, i64>, DbError> {
    let mut counts = BTreeMap::new();
    for &table in VERIFIED_TABLES {
        if has_table(conn, table)? {
            let n: i64 = conn.query_row(&format!("SELECT count(*) FROM \"{table}\""), [], |r| r.get(0))?;
            counts.insert(table, n);
        }
    }
    Ok(counts)
}

fn next_backup_path(dir: &Path, ymd: String) -> PathBuf {
    let stem = format!("library-pre-rust-{ymd}");
    let mut candidate = dir.join(format!("{stem}.sqlite"));
    let mut attempt = 2usize;
    while candidate.exists() {
        candidate = dir.join(format!("{stem}-{attempt}.sqlite"));
        attempt += 1;
    }
    candidate
}

fn today_ymd() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
    let days = secs.div_euclid(86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

fn format_upgrade_log(
    backup: &Path,
    quick_check: &str,
    integrity_check: &str,
    counts: &BTreeMap<String, (i64, i64)>,
    seconds: f64,
) -> String {
    let mut out = String::new();
    out.push_str(&format!("Mirume Rust library upgrade, {}\n", today_ymd()));
    out.push_str(&format!("backup: {}\n", backup.display()));
    out.push_str(&format!("quick_check before: {quick_check}\n"));
    out.push_str(&format!("integrity_check after: {integrity_check}\n"));
    out.push_str("rows per table, before -> after:\n");
    for (table, (before, after)) in counts {
        out.push_str(&format!("  {table}: {before} -> {after}\n"));
    }
    out.push_str(&format!("total: {seconds:.3} s\n"));
    out
}
