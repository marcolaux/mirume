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
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use mirume_fsio::write::WriteGate;
use rusqlite::{Connection, OptionalExtension, params};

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

/// The writable thumbnail cache (`thumbs.sqlite`).
pub struct ThumbnailStore {
    writer: Mutex<Connection>,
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
        conn.execute_batch(SCHEMA)?;
        Ok(Self { writer: Mutex::new(conn), path: Some(checked) })
    }

    /// An in-memory thumbnail store for tests and headless runs without disk writes.
    pub fn open_in_memory() -> StoreResult<Self> {
        let conn = Connection::open_in_memory()?;
        configure(&conn, false)?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self { writer: Mutex::new(conn), path: None })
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

    /// Reads one thumbnail blob back (mainly for tests and diagnostics; the grid
    /// reads directly via `mirume_grid::SqliteThumbnails` on its own loader threads).
    pub fn get(&self, file_id: i64) -> StoreResult<Option<Vec<u8>>> {
        let conn = lock(&self.writer);
        let mut st = conn.prepare_cached("SELECT data FROM thumbnail WHERE file_id = ?1")?;
        Ok(st.query_row([file_id], |r| r.get(0)).optional()?)
    }

    /// Returns the validity keys of every stored thumbnail so a scan can skip
    /// unchanged files without re-reading them.
    pub fn known(&self) -> StoreResult<HashMap<i64, KnownThumbnail>> {
        let conn = lock(&self.writer);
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
    }

    /// Returns stored `(width, height)` pixel dimensions for every generated thumbnail.
    pub fn dimensions(&self) -> StoreResult<HashMap<i64, (u32, u32)>> {
        let conn = lock(&self.writer);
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
    }

    /// Removes thumbnails for files that are no longer in the library.
    pub fn remove(&self, file_ids: &[i64]) -> StoreResult<usize> {
        if file_ids.is_empty() {
            return Ok(0);
        }
        let mut conn = lock(&self.writer);
        let tx = conn.transaction()?;
        let mut deleted = 0;
        {
            let mut st = tx.prepare_cached("DELETE FROM thumbnail WHERE file_id = ?1")?;
            for id in file_ids {
                deleted += st.execute([id])?;
            }
        }
        tx.commit()?;
        Ok(deleted)
    }

    pub fn count(&self) -> StoreResult<usize> {
        let conn = lock(&self.writer);
        let n: i64 = conn.query_row("SELECT count(*) FROM thumbnail", [], |r| r.get(0))?;
        Ok(n.max(0) as usize)
    }

    /// Approximate total bytes stored in the thumbnail cache.
    pub fn total_bytes(&self) -> StoreResult<u64> {
        let conn = lock(&self.writer);
        let n: i64 = conn.query_row("SELECT COALESCE(SUM(length(data)), 0) FROM thumbnail", [], |r| r.get(0))?;
        Ok(n.max(0) as u64)
    }

    /// Removes every cached thumbnail (source files, ratings, and edits are untouched).
    pub fn clear(&self) -> StoreResult<usize> {
        let conn = lock(&self.writer);
        let deleted = conn.execute("DELETE FROM thumbnail", [])?;
        Ok(deleted)
    }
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
}
