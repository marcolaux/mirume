//! Thumbnail SQLite store (`thumbs.sqlite`).
//!
//! Separate from `library.sqlite` so thumbnail churn never contends with library
//! metadata writes, and so `mirume-grid`'s [`SqliteThumbnails`](mirume_grid::SqliteThumbnails)
//! readers can read blobs directly with `SELECT data FROM thumbnail WHERE file_id = ?1`
//! over WAL without any application-level locking.
//!
//! Writes are gated by [`WriteGate`] and refused on network volumes, mirroring
//! `mirume-db::Library`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use mirume_fsio::write::WriteGate;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};

#[derive(Debug)]
pub enum StoreError {
    Sqlite(rusqlite::Error),
    /// The write gate refused the thumbnail cache path.
    Refused(String),
    /// The cache lies on a network volume (SQLite WAL locking is unsafe there).
    NetworkVolume(PathBuf),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sqlite(e) => write!(f, "{e}"),
            Self::Refused(e) => write!(f, "{e}"),
            Self::NetworkVolume(p) => {
                write!(f, "{} is on a network volume; the thumbnail cache must be on a local disk", p.display())
            }
        }
    }
}

impl std::error::Error for StoreError {}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Sqlite(e)
    }
}

pub type StoreResult<T> = Result<T, StoreError>;

/// One encoded thumbnail row to store.
#[derive(Clone, Debug)]
pub struct ThumbnailRecord {
    pub file_id: i64,
    pub data: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub source_size: u64,
    pub source_modified: Option<f64>,
}

/// Source validity key recorded for an existing thumbnail.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KnownThumbnail {
    pub source_size: Option<u64>,
    pub source_modified: Option<f64>,
}

impl KnownThumbnail {
    pub fn matches(&self, size: u64, modified: Option<f64>) -> bool {
        self.source_size == Some(size) && same_date(self.source_modified, modified)
    }
}

const THUMB_READERS: usize = 4;

/// Default byte budget for persisted edited thumbnails (`edited_thumb` table) in `thumbs.sqlite` (256 MiB).
pub const DEFAULT_EDITED_THUMB_MAX_BYTES: u64 = 256 * 1024 * 1024;

/// Bumped whenever edited-thumbnail CPU rendering or cache-key semantics change so old
/// persisted `edited_thumb` rows are automatically invalidated on upgrade.
pub const EDITED_THUMB_RENDERER_VERSION: u32 = 2;

/// Minimum interval (ms) before a hot `get_edited_thumb` refreshes `updated_at` in SQLite.
const EDITED_THUMB_TOUCH_THROTTLE_MS: i64 = 60_000;

/// The writable thumbnail cache (`thumbs.sqlite`).
///
/// Uses one serialized writer connection and a small pool of WAL read-only
/// connections so `get()`, `get_edited_thumb()`, `dimensions()`, `known()`, and
/// `total_bytes()` never contend with background `put_batch()` or `clear()` writes.
pub struct ThumbnailStore {
    writer: Mutex<Connection>,
    readers: Vec<Mutex<Connection>>,
    next_reader: AtomicU64,
    path: Option<PathBuf>,
    edited_thumb_max_bytes: u64,
    edited_thumb_bytes: AtomicU64,
    edited_thumb_clock: AtomicI64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

fn unix_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(i64::MAX as u128) as i64)
}

fn same_date(a: Option<f64>, b: Option<f64>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => (x - y).abs() < 1e-6,
        _ => false,
    }
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS thumbnail (
    file_id INTEGER PRIMARY KEY,
    data BLOB NOT NULL,
    width INTEGER NOT NULL DEFAULT 0,
    height INTEGER NOT NULL DEFAULT 0,
    source_size INTEGER,
    source_modification_date REAL,
    generated_at REAL NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS thumbnail_on_dims ON thumbnail(file_id, width, height);
CREATE TABLE IF NOT EXISTS edited_thumb (
    file_key TEXT NOT NULL,
    master_key INTEGER NOT NULL DEFAULT 0,
    recipe_hash TEXT NOT NULL,
    engine_version INTEGER NOT NULL,
    width INTEGER NOT NULL,
    height INTEGER NOT NULL,
    jpeg BLOB NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (file_key, recipe_hash, engine_version)
);
CREATE INDEX IF NOT EXISTS idx_edited_thumb_updated_at ON edited_thumb(updated_at);
CREATE INDEX IF NOT EXISTS idx_edited_thumb_master_key ON edited_thumb(master_key);
";

impl ThumbnailStore {
    /// Opens or creates `thumbs.sqlite` at `path`. Refused unless `gate` allows
    /// `path` (and its `-wal`/`-shm` siblings) and the volume is local.
    pub fn open(path: &Path, gate: &WriteGate) -> StoreResult<Self> {
        let checked = gate.check(path).map_err(|e| StoreError::Refused(e.to_string()))?;
        let dir = checked.parent().unwrap_or(&checked);
        if let Ok(v) = mirume_fsio::probe(dir)
            && !v.is_local
        {
            return Err(StoreError::NetworkVolume(checked));
        }
        for suffix in ["-wal", "-shm"] {
            let mut p = checked.clone().into_os_string();
            p.push(suffix);
            gate.check(Path::new(&p)).map_err(|e| StoreError::Refused(e.to_string()))?;
        }
        let conn = Connection::open(&checked)?;
        configure(&conn, true)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        ensure_rust_schema(&conn)?;
        let (edited_bytes, edited_max_ts) = load_edited_thumb_stats(&conn)?;
        let mut readers = Vec::with_capacity(THUMB_READERS);
        for _ in 0..THUMB_READERS {
            let r = Connection::open_with_flags(
                &checked,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX | OpenFlags::SQLITE_OPEN_URI,
            )?;
            configure_reader(&r)?;
            readers.push(Mutex::new(r));
        }
        Ok(Self {
            writer: Mutex::new(conn),
            readers,
            next_reader: AtomicU64::new(0),
            path: Some(checked),
            edited_thumb_max_bytes: DEFAULT_EDITED_THUMB_MAX_BYTES,
            edited_thumb_bytes: AtomicU64::new(edited_bytes),
            edited_thumb_clock: AtomicI64::new(edited_max_ts.max(unix_millis())),
        })
    }

    /// An in-memory thumbnail store for tests and headless runs without disk writes.
    pub fn open_in_memory() -> StoreResult<Self> {
        let conn = Connection::open_in_memory()?;
        configure(&conn, false)?;
        ensure_rust_schema(&conn)?;
        Ok(Self {
            writer: Mutex::new(conn),
            readers: Vec::new(),
            next_reader: AtomicU64::new(0),
            path: None,
            edited_thumb_max_bytes: DEFAULT_EDITED_THUMB_MAX_BYTES,
            edited_thumb_bytes: AtomicU64::new(0),
            edited_thumb_clock: AtomicI64::new(unix_millis()),
        })
    }

    /// Overrides the maximum byte budget for the `edited_thumb` LRU cache.
    pub fn with_edited_thumb_max_bytes(mut self, max_bytes: u64) -> Self {
        self.edited_thumb_max_bytes = max_bytes;
        self
    }

    /// Current total JPEG payload bytes tracked in `edited_thumb`.
    pub fn edited_thumb_bytes(&self) -> u64 {
        self.edited_thumb_bytes.load(Ordering::Acquire)
    }

    fn next_edited_timestamp(&self) -> i64 {
        let now_ms = unix_millis();
        match self
            .edited_thumb_clock
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |prev| Some(now_ms.max(prev + 1)))
        {
            Ok(prev) | Err(prev) => now_ms.max(prev + 1),
        }
    }

    fn read<T>(&self, f: impl FnOnce(&Connection) -> StoreResult<T>) -> StoreResult<T> {
        if self.readers.is_empty() {
            return f(&lock(&self.writer));
        }
        let start = self.next_reader.fetch_add(1, Ordering::Relaxed) as usize;
        for i in 0..self.readers.len() {
            if let Ok(conn) = self.readers[(start + i) % self.readers.len()].try_lock() {
                return f(&conn);
            }
        }
        f(&lock(&self.readers[start % self.readers.len()]))
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Writes a batch of thumbnails in one transaction, invalidating any persisted
    /// `edited_thumb` rows whose `master_key` (or `file_key`) matches an updated base
    /// thumbnail so regenerated or re-saved sources never serve stale edited thumbnails.
    pub fn put_batch(&self, rows: &[ThumbnailRecord]) -> StoreResult<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let mut conn = lock(&self.writer);
        let tx = conn.transaction()?;
        let t = now();
        {
            let mut st = tx.prepare_cached(
                "INSERT INTO thumbnail (file_id, data, width, height, source_size, source_modification_date, generated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(file_id) DO UPDATE SET
                    data = excluded.data,
                    width = excluded.width,
                    height = excluded.height,
                    source_size = excluded.source_size,
                    source_modification_date = excluded.source_modification_date,
                    generated_at = excluded.generated_at",
            )?;
            for row in rows {
                st.execute(params![
                    row.file_id,
                    row.data,
                    row.width,
                    row.height,
                    row.source_size as i64,
                    row.source_modified,
                    t,
                ])?;
            }
        }
        let removed_edited_bytes =
            delete_edited_thumbs_for_masters_tx(&tx, rows.iter().map(|r| r.file_id))?;
        tx.commit()?;
        if removed_edited_bytes > 0 {
            let _ = self.edited_thumb_bytes.try_update(
                Ordering::AcqRel,
                Ordering::Acquire,
                |cur| Some(cur.saturating_sub(removed_edited_bytes)),
            );
        }
        Ok(())
    }

    /// Reads one thumbnail blob back (non-blocking WAL reader for on-disk stores).
    pub fn get(&self, file_id: i64) -> StoreResult<Option<Vec<u8>>> {
        self.read(|conn| {
            let mut st = conn.prepare_cached("SELECT data FROM thumbnail WHERE file_id = ?1")?;
            Ok(st.query_row([file_id], |r| r.get(0)).optional()?)
        })
    }

    /// Reads a persisted edited-thumbnail JPEG keyed by `(file_key, recipe_hash, engine_version)`.
    ///
    /// Uses the non-blocking WAL reader pool; only refreshes `updated_at` on the writer
    /// connection when the stored timestamp is more than 60 seconds old.
    pub fn get_edited_thumb(
        &self,
        file_key: &str,
        recipe_hash: &str,
        engine_version: u32,
    ) -> StoreResult<Option<(u32, u32, Vec<u8>)>> {
        let row: Option<(i64, i64, Vec<u8>, i64)> = self.read(|conn| {
            let mut st = conn.prepare_cached(
                "SELECT width, height, jpeg, updated_at
                 FROM edited_thumb
                 WHERE file_key = ?1 AND recipe_hash = ?2 AND engine_version = ?3",
            )?;
            Ok(st
                .query_row(params![file_key, recipe_hash, i64::from(engine_version)], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .optional()?)
        })?;
        let Some((w, h, jpeg, existing_updated_at)) = row else {
            return Ok(None);
        };
        let now_ms = unix_millis();
        if now_ms.saturating_sub(existing_updated_at) > EDITED_THUMB_TOUCH_THROTTLE_MS {
            let ts = self.next_edited_timestamp();
            let conn = lock(&self.writer);
            let mut touch = conn.prepare_cached(
                "UPDATE edited_thumb SET updated_at = ?1
                 WHERE file_key = ?2 AND recipe_hash = ?3 AND engine_version = ?4",
            )?;
            let _ = touch.execute(params![ts, file_key, recipe_hash, i64::from(engine_version)]);
        }
        Ok(Some((w.max(0) as u32, h.max(0) as u32, jpeg)))
    }

    /// Persists an edited-thumbnail JPEG keyed by `(file_key, recipe_hash, engine_version)`
    /// (recording `master_key` for base-thumbnail invalidation, including virtual copies)
    /// and prunes oldest rows when total `edited_thumb` bytes exceed the configured LRU cap.
    #[allow(clippy::too_many_arguments)]
    pub fn put_edited_thumb(
        &self,
        file_key: &str,
        master_key: i64,
        recipe_hash: &str,
        engine_version: u32,
        width: u32,
        height: u32,
        jpeg: &[u8],
    ) -> StoreResult<()> {
        let ts = self.next_edited_timestamp();
        let ev = i64::from(engine_version);
        let mut conn = lock(&self.writer);
        let tx = conn.transaction()?;

        let old_len: u64 = tx
            .prepare_cached(
                "SELECT length(jpeg) FROM edited_thumb
                 WHERE file_key = ?1 AND recipe_hash = ?2 AND engine_version = ?3",
            )?
            .query_row(params![file_key, recipe_hash, ev], |r| r.get::<_, i64>(0))
            .optional()?
            .unwrap_or(0)
            .max(0) as u64;

        {
            let mut st = tx.prepare_cached(
                "INSERT INTO edited_thumb (file_key, master_key, recipe_hash, engine_version, width, height, jpeg, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(file_key, recipe_hash, engine_version) DO UPDATE SET
                    master_key = excluded.master_key,
                    width = excluded.width,
                    height = excluded.height,
                    jpeg = excluded.jpeg,
                    updated_at = excluded.updated_at",
            )?;
            st.execute(params![
                file_key,
                master_key,
                recipe_hash,
                ev,
                i64::from(width),
                i64::from(height),
                jpeg,
                ts,
            ])?;
        }

        let mut total_bytes = self
            .edited_thumb_bytes
            .load(Ordering::Acquire)
            .saturating_sub(old_len)
            .saturating_add(jpeg.len() as u64);

        if total_bytes > self.edited_thumb_max_bytes {
            let mut del = tx.prepare_cached(
                "DELETE FROM edited_thumb WHERE file_key = ?1 AND recipe_hash = ?2 AND engine_version = ?3",
            )?;
            while total_bytes > self.edited_thumb_max_bytes {
                let candidates: Vec<(String, String, i64, u64)> = {
                    let mut sel = tx.prepare_cached(
                        "SELECT file_key, recipe_hash, engine_version, length(jpeg)
                         FROM edited_thumb
                         WHERE NOT (file_key = ?1 AND recipe_hash = ?2 AND engine_version = ?3)
                         ORDER BY updated_at ASC
                         LIMIT 256",
                    )?;
                    sel.query_map(params![file_key, recipe_hash, ev], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, i64>(2)?,
                            r.get::<_, i64>(3)?.max(0) as u64,
                        ))
                    })?
                    .collect::<std::result::Result<Vec<_>, _>>()?
                };
                if candidates.is_empty() {
                    break;
                }
                for (fk, rh, ver, sz) in candidates {
                    if total_bytes <= self.edited_thumb_max_bytes {
                        break;
                    }
                    del.execute(params![fk, rh, ver])?;
                    total_bytes = total_bytes.saturating_sub(sz);
                }
            }
        }

        tx.commit()?;
        self.edited_thumb_bytes.store(total_bytes, Ordering::Release);
        Ok(())
    }

    /// Deletes every persisted edited thumbnail belonging to `file_key`.
    pub fn delete_edited_thumbs_for_file(&self, file_key: &str) -> StoreResult<()> {
        let mut conn = lock(&self.writer);
        let tx = conn.transaction()?;
        let removed_bytes: u64 = tx
            .prepare_cached("SELECT COALESCE(SUM(length(jpeg)), 0) FROM edited_thumb WHERE file_key = ?1")?
            .query_row([file_key], |r| r.get::<_, i64>(0))?
            .max(0) as u64;
        tx.execute("DELETE FROM edited_thumb WHERE file_key = ?1", [file_key])?;
        tx.commit()?;
        if removed_bytes > 0 {
            let _ = self
                .edited_thumb_bytes
                .try_update(Ordering::AcqRel, Ordering::Acquire, |cur| Some(cur.saturating_sub(removed_bytes)));
        }
        Ok(())
    }

    /// Returns the validity keys of every stored thumbnail so a scan can skip
    /// unchanged files without re-reading them.
    pub fn known(&self) -> StoreResult<HashMap<i64, KnownThumbnail>> {
        self.read(|conn| {
            let mut st = conn.prepare_cached("SELECT file_id, source_size, source_modification_date FROM thumbnail")?;
            let mut out = HashMap::new();
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                let id: i64 = r.get(0)?;
                let size: Option<i64> = r.get(1)?;
                let modified: Option<f64> = r.get(2)?;
                out.insert(id, KnownThumbnail { source_size: size.map(|s| s as u64), source_modified: modified });
            }
            Ok(out)
        })
    }

    /// Returns stored `(width, height)` pixel dimensions for every generated thumbnail.
    pub fn dimensions(&self) -> StoreResult<HashMap<i64, (u32, u32)>> {
        self.read(|conn| {
            let mut st = conn.prepare_cached("SELECT file_id, width, height FROM thumbnail WHERE width > 0 AND height > 0")?;
            let mut out = HashMap::new();
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                let id: i64 = r.get(0)?;
                let w: i64 = r.get(1)?;
                let h: i64 = r.get(2)?;
                if w > 0 && h > 0 {
                    out.insert(id, (w as u32, h as u32));
                }
            }
            Ok(out)
        })
    }

    /// Removes thumbnails for files that are no longer in the library.
    pub fn remove(&self, file_ids: &[i64]) -> StoreResult<usize> {
        self.remove_chunked(file_ids, 2_000)
    }

    /// Removes thumbnails in bounded transactions so pruning after a huge folder
    /// removal never stalls concurrent thumbnail generation.
    pub fn remove_chunked(&self, file_ids: &[i64], batch_size: usize) -> StoreResult<usize> {
        if file_ids.is_empty() {
            return Ok(0);
        }
        let batch_size = batch_size.max(1);
        let mut deleted = 0usize;
        for batch in file_ids.chunks(batch_size) {
            let mut conn = lock(&self.writer);
            let tx = conn.transaction()?;
            {
                let mut st = tx.prepare_cached("DELETE FROM thumbnail WHERE file_id = ?1")?;
                for id in batch {
                    deleted += st.execute([id])?;
                }
            }
            let removed_edited_bytes =
                delete_edited_thumbs_for_masters_tx(&tx, batch.iter().copied())?;
            tx.commit()?;
            drop(conn);
            if removed_edited_bytes > 0 {
                let _ = self.edited_thumb_bytes.try_update(
                    Ordering::AcqRel,
                    Ordering::Acquire,
                    |cur| Some(cur.saturating_sub(removed_edited_bytes)),
                );
            }
            if file_ids.len() > batch_size {
                std::thread::yield_now();
            }
        }
        Ok(deleted)
    }

    pub fn count(&self) -> StoreResult<usize> {
        self.read(|conn| {
            let n: i64 = conn.query_row("SELECT count(*) FROM thumbnail", [], |r| r.get(0))?;
            Ok(n.max(0) as usize)
        })
    }

    /// Approximate total bytes stored in the thumbnail cache.
    ///
    /// On-disk stores use O(1) SQLite page statistics (`(page_count - freelist_count) * page_size`)
    /// when non-empty, avoiding a full multi-GB `SUM(length(data))` scan of every thumbnail blob.
    pub fn total_bytes(&self) -> StoreResult<u64> {
        self.read(|conn| {
            if self.path.is_none() {
                let n: i64 = conn.query_row("SELECT COALESCE(SUM(length(data)), 0) FROM thumbnail", [], |r| r.get(0))?;
                return Ok(n.max(0) as u64);
            }
            let has_any: i64 = conn.query_row("SELECT EXISTS(SELECT 1 FROM thumbnail)", [], |r| r.get(0))?;
            if has_any == 0 {
                return Ok(0);
            }
            let page_count: i64 = conn.query_row("PRAGMA page_count", [], |r| r.get(0))?;
            let freelist_count: i64 = conn.query_row("PRAGMA freelist_count", [], |r| r.get(0))?;
            let page_size: i64 = conn.query_row("PRAGMA page_size", [], |r| r.get(0))?;
            let active_pages = page_count.saturating_sub(freelist_count).max(0) as u64;
            Ok(active_pages.saturating_mul(page_size.max(0) as u64))
        })
    }

    /// Removes every cached thumbnail (source files, ratings, and edits are untouched).
    pub fn clear(&self) -> StoreResult<usize> {
        let mut conn = lock(&self.writer);
        let tx = conn.transaction()?;
        let deleted = tx.execute("DELETE FROM thumbnail", [])?;
        tx.execute("DELETE FROM edited_thumb", [])?;
        tx.commit()?;
        self.edited_thumb_bytes.store(0, Ordering::Release);
        Ok(deleted)
    }
}

fn delete_edited_thumbs_for_masters_tx(
    tx: &rusqlite::Transaction<'_>,
    file_ids: impl IntoIterator<Item = i64>,
) -> StoreResult<u64> {
    let mut sum_st = tx.prepare_cached(
        "SELECT COALESCE(SUM(length(jpeg)), 0) FROM edited_thumb WHERE master_key = ?1 OR file_key = ?2",
    )?;
    let mut del_st =
        tx.prepare_cached("DELETE FROM edited_thumb WHERE master_key = ?1 OR file_key = ?2")?;
    let mut removed_bytes = 0u64;
    for id in file_ids {
        let id_str = id.to_string();
        let bytes: i64 = sum_st.query_row(params![id, &id_str], |r| r.get(0))?;
        if bytes > 0 {
            removed_bytes = removed_bytes.saturating_add(bytes as u64);
        }
        del_st.execute(params![id, &id_str])?;
    }
    Ok(removed_bytes)
}

fn load_edited_thumb_stats(conn: &Connection) -> StoreResult<(u64, i64)> {
    let (bytes, max_ts): (i64, i64) = conn.query_row(
        "SELECT COALESCE(SUM(length(jpeg)), 0), COALESCE(MAX(updated_at), 0) FROM edited_thumb",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok((bytes.max(0) as u64, max_ts))
}

/// Ensures `thumbnail` matches the Rust schema (`file_id INTEGER PRIMARY KEY`,
/// `data`, `width`, `height`, `source_size`, `source_modification_date`,
/// `generated_at`).
///
/// Swift-era `thumbs.sqlite` files created a `thumbnail` table with `file_id TEXT`,
/// `pixel_width`, `pixel_height`, and `created_at`. Because `thumbs.sqlite` is a
/// strictly regenerable cache (never holding user metadata, ratings, or edits),
/// an incompatible legacy `thumbnail` table is dropped and recreated cleanly while
/// preserving sibling tables such as `ai_mask_cache`.
fn ensure_rust_schema(conn: &Connection) -> StoreResult<()> {
    let mut st = conn.prepare("PRAGMA table_info(thumbnail)")?;
    let cols: Vec<(String, String, i64)> = st
        .query_map([], |r| Ok((r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(5)?)))?
        .collect::<std::result::Result<_, _>>()?;
    drop(st);

    if !cols.is_empty() {
        let has_col = |name: &str| cols.iter().any(|(c, _, _)| c == name);
        let file_id_is_int_pk = cols
            .iter()
            .any(|(c, ty, pk)| c == "file_id" && *pk == 1 && ty.eq_ignore_ascii_case("INTEGER"));
        let compatible = file_id_is_int_pk
            && has_col("data")
            && has_col("width")
            && has_col("height")
            && has_col("source_size")
            && has_col("source_modification_date")
            && has_col("generated_at");
        if !compatible {
            conn.execute_batch("DROP TABLE IF EXISTS thumbnail;")?;
        }
    }

    // Upgrade pre-master_key `edited_thumb` tables in place before creating the master_key index.
    let mut edited_st = conn.prepare("PRAGMA table_info(edited_thumb)")?;
    let edited_cols: Vec<String> = edited_st
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<std::result::Result<_, _>>()?;
    drop(edited_st);
    if !edited_cols.is_empty() && !edited_cols.iter().any(|c| c == "master_key") {
        conn.execute_batch(
            "ALTER TABLE edited_thumb ADD COLUMN master_key INTEGER NOT NULL DEFAULT 0;
             UPDATE edited_thumb
             SET master_key = CAST(file_key AS INTEGER)
             WHERE master_key = 0 AND CAST(CAST(file_key AS INTEGER) AS TEXT) = file_key;",
        )?;
    }

    conn.execute_batch(SCHEMA)?;
    Ok(())
}

fn configure_reader(c: &Connection) -> StoreResult<()> {
    c.busy_timeout(std::time::Duration::from_secs(5))?;
    c.pragma_update(None, "cache_size", -16_000)?;
    c.pragma_update(None, "mmap_size", 536_870_912_i64)?;
    c.set_prepared_statement_cache_capacity(32);
    Ok(())
}

fn configure(c: &Connection, on_disk: bool) -> StoreResult<()> {
    c.busy_timeout(std::time::Duration::from_secs(5))?;
    c.pragma_update(None, "cache_size", -16_000)?;
    if on_disk {
        c.pragma_update(None, "synchronous", "NORMAL")?;
        c.pragma_update(None, "wal_autocheckpoint", 10_000)?;
        c.pragma_update(None, "mmap_size", 536_870_912_i64)?;
    }
    c.set_prepared_statement_cache_capacity(32);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mirume_grid::{SqliteThumbnails, ThumbnailSource};

    #[test]
    fn write_gate_enforced_and_grid_reads_same_file() {
        let dir = tempfile::tempdir().unwrap();
        let own = dir.path().join("own");
        let src = dir.path().join("photos");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::create_dir_all(&src).unwrap();

        let gate = WriteGate::new();
        gate.allow(&own).unwrap();
        gate.protect(&src).unwrap();

        // Refused inside a protected source root or outside allowed roots.
        assert!(matches!(ThumbnailStore::open(&src.join("thumbs.sqlite"), &gate), Err(StoreError::Refused(_))));
        assert!(matches!(ThumbnailStore::open(&dir.path().join("thumbs.sqlite"), &gate), Err(StoreError::Refused(_))));

        let path = own.join("thumbs.sqlite");
        let store = ThumbnailStore::open(&path, &gate).unwrap();
        store
            .put_batch(&[
                ThumbnailRecord {
                    file_id: 42,
                    data: vec![0xFF, 0xD8, 0xFF, 0xD9],
                    width: 512,
                    height: 341,
                    source_size: 12_345,
                    source_modified: Some(1_700_000_000.25),
                },
                ThumbnailRecord {
                    file_id: 99,
                    data: vec![0xFF, 0xD8, 0x00, 0xD9],
                    width: 256,
                    height: 256,
                    source_size: 999,
                    source_modified: None,
                },
            ])
            .unwrap();
        assert_eq!(store.count().unwrap(), 2);

        let known = store.known().unwrap();
        assert!(known[&42].matches(12_345, Some(1_700_000_000.25)));
        assert!(!known[&42].matches(12_346, Some(1_700_000_000.25)));

        // `mirume-grid`'s read-only SqliteThumbnails reads the exact same WAL file.
        let grid_src = SqliteThumbnails::open(&path).unwrap();
        let mut reader = grid_src.open_reader().unwrap();
        let mut buf = Vec::new();
        assert!(reader.read(42, &mut buf).unwrap());
        assert_eq!(buf, [0xFF, 0xD8, 0xFF, 0xD9]);
        assert!(!reader.read(1, &mut buf).unwrap());

        assert_eq!(store.remove(&[99]).unwrap(), 1);
        assert_eq!(store.count().unwrap(), 1);
    }

    #[test]
    fn upgrades_legacy_swift_thumbnail_schema_preserving_sibling_tables() {
        let dir = tempfile::tempdir().unwrap();
        let own = dir.path().join("own");
        std::fs::create_dir_all(&own).unwrap();
        let path = own.join("thumbs.sqlite");

        // Seed a Swift-era `thumbs.sqlite` with `file_id TEXT`, `pixel_width`, `pixel_height`,
        // `created_at` (no `width`, `height`, `generated_at`), plus a sibling `ai_mask_cache` table.
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "
                CREATE TABLE thumbnail (
                    file_id TEXT NOT NULL,
                    tier INTEGER NOT NULL,
                    color_interp_id TEXT NOT NULL,
                    schema_version INTEGER NOT NULL,
                    source_size INTEGER NOT NULL,
                    source_modification_date DOUBLE,
                    source_generation_id BLOB,
                    pixel_width INTEGER NOT NULL,
                    pixel_height INTEGER NOT NULL,
                    format TEXT NOT NULL,
                    data BLOB,
                    relative_path TEXT,
                    byte_count INTEGER NOT NULL,
                    created_at DOUBLE NOT NULL,
                    last_access_at DOUBLE NOT NULL
                );
                INSERT INTO thumbnail VALUES (
                    'UUID-1', 0, 'raw', 1, 1000, 1.0, NULL, 512, 341, 'jpeg',
                    x'FFD8FFD9', NULL, 4, 1.0, 1.0
                );
                CREATE TABLE ai_mask_cache (k TEXT PRIMARY KEY, v BLOB NOT NULL);
                INSERT INTO ai_mask_cache VALUES ('keep-me', x'0102');
                ",
            )
            .unwrap();
        }

        let gate = WriteGate::new();
        gate.allow(&own).unwrap();
        let store = ThumbnailStore::open(&path, &gate).expect("must rebuild incompatible Swift thumbnail table");
        assert_eq!(store.count().unwrap(), 0);
        store
            .put_batch(&[ThumbnailRecord {
                file_id: 157357,
                data: vec![0xFF, 0xD8, 0xFF, 0xD9],
                width: 512,
                height: 341,
                source_size: 40_000,
                source_modified: Some(1_700_000_000.0),
            }])
            .expect("put_batch must succeed after legacy schema rebuild");
        assert_eq!(store.get(157357).unwrap().as_deref(), Some(&[0xFF, 0xD8, 0xFF, 0xD9][..]));
        assert_eq!(store.dimensions().unwrap().get(&157357), Some(&(512, 341)));
        assert!(store.known().unwrap()[&157357].matches(40_000, Some(1_700_000_000.0)));

        // Sibling `ai_mask_cache` table must remain completely intact!
        let verify = Connection::open(&path).unwrap();
        let kept: Vec<u8> = verify
            .query_row("SELECT v FROM ai_mask_cache WHERE k = 'keep-me'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(kept, vec![1, 2]);
    }

    #[test]
    fn wal_readers_o1_total_bytes_and_chunked_remove() {
        let dir = tempfile::tempdir().unwrap();
        let own = dir.path().join("own");
        std::fs::create_dir_all(&own).unwrap();
        let gate = WriteGate::new();
        gate.allow(&own).unwrap();
        let store = std::sync::Arc::new(ThumbnailStore::open(&own.join("thumbs.sqlite"), &gate).unwrap());

        assert_eq!(store.total_bytes().unwrap(), 0);
        let records: Vec<ThumbnailRecord> = (1..=15)
            .map(|id| ThumbnailRecord {
                file_id: id,
                data: vec![0xAA; 2048],
                width: 256,
                height: 256,
                source_size: 4096,
                source_modified: Some(1_700_000_000.0),
            })
            .collect();
        store.put_batch(&records).unwrap();
        assert_eq!(store.count().unwrap(), 15);
        assert!(store.total_bytes().unwrap() > 0, "populated on-disk store must report non-zero bytes");

        // Concurrent reads via WAL reader pool alongside writes.
        let s_reader = std::sync::Arc::clone(&store);
        let reader_thread = std::thread::spawn(move || {
            for id in 1..=15 {
                assert!(s_reader.get(id).unwrap().is_some());
            }
            assert_eq!(s_reader.dimensions().unwrap().len(), 15);
        });
        reader_thread.join().unwrap();

        // Chunked delete removes only requested IDs across multiple batches.
        let to_remove: Vec<i64> = (1..=10).collect();
        let removed = store.remove_chunked(&to_remove, 4).unwrap();
        assert_eq!(removed, 10);
        assert_eq!(store.count().unwrap(), 5);
        assert!(store.get(1).unwrap().is_none());
        assert!(store.get(15).unwrap().is_some());

        store.clear().unwrap();
        assert_eq!(store.count().unwrap(), 0);
        assert_eq!(store.total_bytes().unwrap(), 0);
    }

    #[test]
    fn edited_thumb_put_get_delete_and_lru_pruning() {
        let dir = tempfile::tempdir().unwrap();
        let own = dir.path().join("own");
        std::fs::create_dir_all(&own).unwrap();
        let gate = WriteGate::new();
        gate.allow(&own).unwrap();
        let path = own.join("thumbs.sqlite");

        // 2500-byte LRU budget holds two 1000-byte JPEGs, evicting the oldest on the 3rd.
        let store = ThumbnailStore::open(&path, &gate)
            .unwrap()
            .with_edited_thumb_max_bytes(2500);

        let jpeg_a = vec![0xA1; 1000];
        let jpeg_b = vec![0xB2; 1000];
        let jpeg_c = vec![0xC3; 1000];

        assert!(store.get_edited_thumb("file-1", "hash-a", 1).unwrap().is_none());
        store.put_edited_thumb("file-1", 1, "hash-a", 1, 512, 341, &jpeg_a).unwrap();
        store.put_edited_thumb("file-1", 1, "hash-b", 1, 512, 341, &jpeg_b).unwrap();
        assert_eq!(store.edited_thumb_bytes(), 2000);

        // Engine version isolates cache keys cleanly.
        assert!(store.get_edited_thumb("file-1", "hash-a", 2).unwrap().is_none());
        let (w, h, data) = store.get_edited_thumb("file-1", "hash-a", 1).unwrap().expect("hit A");
        assert_eq!((w, h, data), (512, 341, jpeg_a));

        // Third 1000-byte entry exceeds 2500 bytes -> evicts oldest (`file-1`, `hash-a`, 1).
        store.put_edited_thumb("file-2", 2, "hash-c", 1, 400, 300, &jpeg_c).unwrap();
        assert!(store.edited_thumb_bytes() <= 2500);
        assert!(store.get_edited_thumb("file-1", "hash-a", 1).unwrap().is_none(), "oldest row must be pruned");
        assert!(store.get_edited_thumb("file-1", "hash-b", 1).unwrap().is_some());
        assert_eq!(
            store.get_edited_thumb("file-2", "hash-c", 1).unwrap(),
            Some((400, 300, jpeg_c.clone()))
        );

        // Persists across reopen and initializes tracked byte count from SQLite.
        drop(store);
        let reopened = ThumbnailStore::open(&path, &gate).unwrap();
        assert_eq!(reopened.edited_thumb_bytes(), 2000);
        assert_eq!(
            reopened.get_edited_thumb("file-2", "hash-c", 1).unwrap(),
            Some((400, 300, jpeg_c))
        );

        // Delete all edited thumbs for file-1 leaves file-2 intact and updates byte count.
        reopened.delete_edited_thumbs_for_file("file-1").unwrap();
        assert!(reopened.get_edited_thumb("file-1", "hash-b", 1).unwrap().is_none());
        assert!(reopened.get_edited_thumb("file-2", "hash-c", 1).unwrap().is_some());
        assert_eq!(reopened.edited_thumb_bytes(), 1000);

        reopened.clear().unwrap();
        assert_eq!(reopened.edited_thumb_bytes(), 0);
        assert!(reopened.get_edited_thumb("file-2", "hash-c", 1).unwrap().is_none());
    }

    #[test]
    fn put_batch_and_remove_invalidate_master_and_virtual_copy_edited_thumbs_and_migrate_schema() {
        let dir = tempfile::tempdir().unwrap();
        let own = dir.path().join("own");
        std::fs::create_dir_all(&own).unwrap();
        let path = own.join("thumbs.sqlite");

        // Seed an older `edited_thumb` table without `master_key`.
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "
                CREATE TABLE edited_thumb (
                    file_key TEXT NOT NULL,
                    recipe_hash TEXT NOT NULL,
                    engine_version INTEGER NOT NULL,
                    width INTEGER NOT NULL,
                    height INTEGER NOT NULL,
                    jpeg BLOB NOT NULL,
                    updated_at INTEGER NOT NULL,
                    PRIMARY KEY (file_key, recipe_hash, engine_version)
                );
                INSERT INTO edited_thumb VALUES ('42', 'old-hash', 1, 100, 100, x'AABBCCDD', 1);
                ",
            )
            .unwrap();
        }

        let gate = WriteGate::new();
        gate.allow(&own).unwrap();
        let store = ThumbnailStore::open(&path, &gate).unwrap();
        assert_eq!(store.edited_thumb_bytes(), 4);

        // Add current master + virtual-copy edited thumbs for master 42, plus unrelated master 99.
        let jpeg_m42 = vec![0x11; 500];
        let jpeg_vc42 = vec![0x22; 600];
        let jpeg_m99 = vec![0x33; 700];
        let jpeg_vc99 = vec![0x44; 800];
        store.put_edited_thumb("42", 42, "h1", EDITED_THUMB_RENDERER_VERSION, 512, 341, &jpeg_m42).unwrap();
        store.put_edited_thumb("-9001", 42, "h2", EDITED_THUMB_RENDERER_VERSION, 512, 341, &jpeg_vc42).unwrap();
        store.put_edited_thumb("99", 99, "h3", EDITED_THUMB_RENDERER_VERSION, 512, 341, &jpeg_m99).unwrap();
        store.put_edited_thumb("-9002", 99, "h4", EDITED_THUMB_RENDERER_VERSION, 512, 341, &jpeg_vc99).unwrap();
        assert_eq!(store.edited_thumb_bytes(), 4 + 500 + 600 + 700 + 800);

        // Regenerating base thumbnail 42 via `put_batch` invalidates legacy row, master 42, and VC -9001.
        store
            .put_batch(&[ThumbnailRecord {
                file_id: 42,
                data: vec![0xFF, 0xD8, 0xFF, 0xD9],
                width: 512,
                height: 341,
                source_size: 2048,
                source_modified: Some(1_700_000_001.0),
            }])
            .unwrap();
        assert!(store.get_edited_thumb("42", "old-hash", 1).unwrap().is_none());
        assert!(store.get_edited_thumb("42", "h1", EDITED_THUMB_RENDERER_VERSION).unwrap().is_none());
        assert!(store.get_edited_thumb("-9001", "h2", EDITED_THUMB_RENDERER_VERSION).unwrap().is_none());
        assert!(store.get_edited_thumb("99", "h3", EDITED_THUMB_RENDERER_VERSION).unwrap().is_some());
        assert!(store.get_edited_thumb("-9002", "h4", EDITED_THUMB_RENDERER_VERSION).unwrap().is_some());
        assert_eq!(store.edited_thumb_bytes(), 700 + 800);

        // Removing base thumbnail 99 invalidates both master 99 and VC -9002 and drops bytes to 0.
        store
            .put_batch(&[ThumbnailRecord {
                file_id: 99,
                data: vec![0xFF, 0xD8, 0xFF, 0xD9],
                width: 256,
                height: 256,
                source_size: 1024,
                source_modified: None,
            }])
            .unwrap();
        // Re-populate edited thumbs for 99 after put_batch, then test remove(&[99]).
        store.put_edited_thumb("99", 99, "h3", EDITED_THUMB_RENDERER_VERSION, 512, 341, &jpeg_m99).unwrap();
        store.put_edited_thumb("-9002", 99, "h4", EDITED_THUMB_RENDERER_VERSION, 512, 341, &jpeg_vc99).unwrap();
        assert_eq!(store.edited_thumb_bytes(), 700 + 800);

        assert_eq!(store.remove(&[99]).unwrap(), 1);
        assert!(store.get_edited_thumb("99", "h3", EDITED_THUMB_RENDERER_VERSION).unwrap().is_none());
        assert!(store.get_edited_thumb("-9002", "h4", EDITED_THUMB_RENDERER_VERSION).unwrap().is_none());
        assert_eq!(store.edited_thumb_bytes(), 0);
    }
}
