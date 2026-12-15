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
use std::sync::atomic::{AtomicU64, Ordering};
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

/// The writable thumbnail cache (`thumbs.sqlite`).
///
/// Uses one serialized writer connection and a small pool of WAL read-only
/// connections so `get()`, `dimensions()`, `known()`, and `total_bytes()` never
/// contend with background `put_batch()` or `clear()` writes.
pub struct ThumbnailStore {
    writer: Mutex<Connection>,
    readers: Vec<Mutex<Connection>>,
    next_reader: AtomicU64,
    path: Option<PathBuf>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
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
        })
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

    /// Writes a batch of thumbnails in one transaction.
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
        tx.commit()?;
        Ok(())
    }

    /// Reads one thumbnail blob back (non-blocking WAL reader for on-disk stores).
    pub fn get(&self, file_id: i64) -> StoreResult<Option<Vec<u8>>> {
        self.read(|conn| {
            let mut st = conn.prepare_cached("SELECT data FROM thumbnail WHERE file_id = ?1")?;
            Ok(st.query_row([file_id], |r| r.get(0)).optional()?)
        })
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
            tx.commit()?;
            drop(conn);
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
        let conn = lock(&self.writer);
        let deleted = conn.execute("DELETE FROM thumbnail", [])?;
        Ok(deleted)
    }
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
}
