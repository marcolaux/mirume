//! The library database: rusqlite over one SQLite file.
//!
//! - **One writer, several readers.** The writer connection sits behind a
//!   mutex, so writes from any thread are serialised; reads go to a small
//!   pool of WAL reader connections and never wait for a write.
//! - **Change feed.** The writer's update hook collects `(table, op, rowid)`
//!   while a transaction runs; only after `COMMIT` succeeds is the batch
//!   published to subscribers (research report 05: never re-query from inside
//!   the hook, never publish a rolled-back change).
//! - **Read-only towards sources.** The library file is opened only after the
//!   write gate has allowed its path, and never on a network volume (SQLite's
//!   locking is not safe there, as in the Swift `DatabaseLocation`).
//!
//! The schema mirrors the Swift library (see [`schema`]).

pub mod capture_one;
pub mod duplicates;
pub mod immich;
pub mod project;
pub mod relink;
pub mod schema;
pub mod smart_album;
pub mod team;
pub mod upgrade;

pub use capture_one::{
    CaptureOneCatalogImporter, CaptureOneImportOptions, CaptureOneImportReport, CaptureOneInspection,
    CaptureOneMappingPreview, CatalogAlbum, CatalogGroup, CatalogRoot, CatalogSmartAlbum,
};
pub use duplicates::{DuplicateFile, DuplicateGroup};
pub use immich::{
    ImmichAccountRecord, ImmichAlbumRecord, ImmichAssetRecord, ImmichLibraryRecord, ImmichPathMappingRecord,
    ImmichSourceRecord, PublishedRenderRecord,
};
pub use project::{CanvasItemRecord, ProjectCollectionRecord, ProjectDocument, ProjectLockHolder, ProjectRootRecord};
pub use relink::{RelinkAssessment, RelinkEvidence, RelinkMatch, RelinkReport};
pub use smart_album::{CompiledSql, SmartAlbumSqlCompiler};
pub use team::{TeamApplyReport, TeamMembership, TeamRootMappedBy, TeamRootState};
pub use upgrade::UpgradeReport;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use mirume_core::{FileMetadata, MediaKind, ObservedFile};
use mirume_fsio::write::WriteGate;
use rusqlite::hooks::Action;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, params};

/// Batch edit entry for a master file: `(file_key, Some((recipe_bytes, recipe_hash)) | None)`.
pub type MasterEditBatchEntry<'a> = (i64, Option<(&'a [u8], &'a str)>);

/// Batch edit entry for a virtual copy: `(copy_id, Some((recipe_bytes, recipe_hash)) | None)`.
pub type CopyEditBatchEntry<'a> = (&'a str, Option<(&'a [u8], &'a str)>);

/// Batch triage entry for a master file: `(file_key, rating, is_rejected, label, is_binned)`.
pub type MasterTriageBatchEntry<'a> = (i64, Option<u8>, bool, Option<&'a str>, bool);

/// Batch triage entry for a virtual copy: `(copy_id, rating, is_rejected, label, is_binned)`.
pub type CopyTriageBatchEntry<'a> = (&'a str, Option<u8>, bool, Option<&'a str>, bool);

#[derive(Debug)]
pub enum DbError {
    Sqlite(rusqlite::Error),
    /// The write gate refused the library's path.
    Refused(String),
    /// The library is on a network volume.
    NetworkVolume(PathBuf),
    /// A Swift-era library reached `migrate` without running backup/upgrade first.
    SwiftLibrary,
    /// A Swift-era library predates `v13.integer-keys` and must be opened once
    /// in the latest Mirume 0.x first.
    SwiftLibraryTooOld,
    /// Pre-upgrade `PRAGMA quick_check` reported corruption; file left untouched.
    Damaged(String),
    /// Creating or verifying the pre-upgrade backup failed; file left untouched.
    BackupFailed(String),
    /// Upgrade committed, but post-upgrade check disagreed (backup preserved).
    UpgradeCheckFailed { detail: String, backup: PathBuf },
    /// Written by a newer build (an unknown migration is recorded).
    Newer(String),
}

impl std::fmt::Display for DbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sqlite(e) => write!(f, "{e}"),
            Self::Refused(e) => write!(f, "{e}"),
            Self::NetworkVolume(p) => write!(f, "{} is on a network volume; the library must be on a local disk", p.display()),
            Self::SwiftLibrary => write!(f, "this Swift library must be upgraded with a backup first"),
            Self::SwiftLibraryTooOld => write!(
                f,
                "this Swift library predates v13.integer-keys; open it once in the latest Mirume 0.x first"
            ),
            Self::Damaged(d) => write!(f, "library failed integrity check and was left untouched: {d}"),
            Self::BackupFailed(d) => write!(f, "pre-upgrade backup failed; library was left untouched: {d}"),
            Self::UpgradeCheckFailed { detail, backup } => write!(
                f,
                "upgrade post-check failed ({detail}); original backup preserved at {}",
                backup.display()
            ),
            Self::Newer(m) => write!(f, "this library was written by a newer Mirume ({m})"),
        }
    }
}

impl std::error::Error for DbError {}

impl From<rusqlite::Error> for DbError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Sqlite(e)
    }
}

pub type Result<T> = std::result::Result<T, DbError>;

/// Seconds since 1970, the library's date encoding.
pub fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// An uppercase UUID, as Swift's `UUID().uuidString` writes them.
pub fn new_id() -> String {
    uuid::Uuid::new_v4().hyphenated().encode_upper(&mut uuid::Uuid::encode_buffer()).to_owned()
}

/// The text the Swift library stores in `file.kind`.
pub fn kind_text(kind: MediaKind) -> &'static str {
    match kind {
        MediaKind::Image => "photo",
        MediaKind::Raw => "raw",
        MediaKind::Video => "video",
        MediaKind::Sidecar => "companion",
    }
}

pub fn kind_from_text(s: &str) -> Option<MediaKind> {
    Some(match s {
        "photo" => MediaKind::Image,
        "raw" => MediaKind::Raw,
        "video" => MediaKind::Video,
        "companion" => MediaKind::Sidecar,
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Op {
    Insert,
    Update,
    Delete,
}

/// The rows one committed transaction changed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChangeBatch {
    /// Increases by one per committed write transaction that changed rows.
    pub revision: u64,
    pub tables: BTreeSet<String>,
    pub rows: Vec<(String, Op, i64)>,
}

/// Lightweight post-commit notification listing only the tables touched by a transaction.
///
/// Unlike [`ChangeBatch`], table-only subscribers never allocate a per-row entry in the
/// SQLite `update_hook`, keeping 100k–300k-row scans and folder removals allocation-free.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TableChangeBatch {
    pub revision: u64,
    pub tables: BTreeSet<String>,
}

type Pending = Arc<Mutex<Vec<(String, Op, i64)>>>;
type PendingTables = Arc<Mutex<BTreeSet<String>>>;

pub struct Library {
    writer: Mutex<Connection>,
    readers: Vec<Mutex<Connection>>,
    next_reader: AtomicU64,
    pending: Pending,
    pending_tables: PendingTables,
    tx_dirty: Arc<AtomicBool>,
    subscriber_count: Arc<AtomicUsize>,
    table_subscriber_count: Arc<AtomicUsize>,
    subscribers: Mutex<Vec<mpsc::Sender<Arc<ChangeBatch>>>>,
    table_subscribers: Mutex<Vec<mpsc::Sender<Arc<TableChangeBatch>>>>,
    revision: AtomicU64,
    path: Option<PathBuf>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

const READERS: usize = 4;

impl Library {
    /// Opens (or creates) the library at `path`. The path must be allowed by
    /// the write gate and lie on a local volume. Swift-era GRDB libraries
    /// (`v13.integer-keys` or newer) are backed up through `gate` and upgraded
    /// in place automatically.
    pub fn open(path: &Path, gate: &WriteGate) -> Result<Self> {
        let (lib, _report) = Self::open_with_upgrade_report(path, gate)?;
        Ok(lib)
    }

    /// Like [`Self::open`], also returning the [`UpgradeReport`] when a
    /// Swift-era GRDB library was backed up and upgraded in place.
    pub fn open_with_upgrade_report(path: &Path, gate: &WriteGate) -> Result<(Self, Option<UpgradeReport>)> {
        let checked = gate.check(path).map_err(|e| DbError::Refused(e.to_string()))?;
        let dir = checked.parent().unwrap_or(&checked);
        if let Ok(v) = mirume_fsio::probe(dir)
            && !v.is_local
        {
            return Err(DbError::NetworkVolume(checked));
        }
        // The -wal and -shm files sit next to the library; check them too.
        for suffix in ["-wal", "-shm"] {
            let mut p = checked.clone().into_os_string();
            p.push(suffix);
            gate.check(Path::new(&p)).map_err(|e| DbError::Refused(e.to_string()))?;
        }
        // If this is a Swift-era GRDB library, back it up and upgrade it in
        // place before opening the normal WAL pool.
        let report = upgrade::upgrade_if_needed(&checked, gate)?;
        let mut writer = Connection::open(&checked)?;
        configure(&writer, true)?;
        writer.pragma_update(None, "journal_mode", "WAL")?;
        schema::migrate(&mut writer)?;
        let mut readers = Vec::with_capacity(READERS);
        for _ in 0..READERS {
            let r = Connection::open_with_flags(
                &checked,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX | OpenFlags::SQLITE_OPEN_URI,
            )?;
            configure(&r, false)?;
            readers.push(Mutex::new(r));
        }
        Ok((Self::assemble(writer, readers, Some(checked))?, report))
    }

    /// A library that lives in memory only: headless runs and tests. Reads
    /// share the writer's connection.
    pub fn open_in_memory() -> Result<Self> {
        let mut writer = Connection::open_in_memory()?;
        configure(&writer, true)?;
        schema::migrate(&mut writer)?;
        Self::assemble(writer, Vec::new(), None)
    }

    fn assemble(mut writer: Connection, readers: Vec<Mutex<Connection>>, path: Option<PathBuf>) -> Result<Self> {
        let pending: Pending = Arc::new(Mutex::new(Vec::new()));
        let pending_tables: PendingTables = Arc::new(Mutex::new(BTreeSet::new()));
        let tx_dirty = Arc::new(AtomicBool::new(false));
        let subscriber_count = Arc::new(AtomicUsize::new(0));
        let table_subscriber_count = Arc::new(AtomicUsize::new(0));
        let sink = Arc::clone(&pending);
        let tables_sink = Arc::clone(&pending_tables);
        let dirty_hook = Arc::clone(&tx_dirty);
        let sub_count_hook = Arc::clone(&subscriber_count);
        let table_sub_count_hook = Arc::clone(&table_subscriber_count);
        writer.update_hook(Some(move |action: Action, _db: &str, table: &str, rowid: i64| {
            dirty_hook.store(true, Ordering::Relaxed);
            if table_sub_count_hook.load(Ordering::Relaxed) > 0 {
                let mut set = lock(&tables_sink);
                if !set.contains(table) {
                    set.insert(table.to_owned());
                }
            }
            // Zero per-row mutex lock or String allocation during 300k scans/deletes when 0 row subscribers listen.
            if sub_count_hook.load(Ordering::Relaxed) == 0 {
                return;
            }
            let op = match action {
                Action::SQLITE_INSERT => Op::Insert,
                Action::SQLITE_DELETE => Op::Delete,
                _ => Op::Update,
            };
            lock(&sink).push((table.to_owned(), op, rowid));
        }))?;
        Ok(Self {
            writer: Mutex::new(writer),
            readers,
            next_reader: AtomicU64::new(0),
            pending,
            pending_tables,
            tx_dirty,
            subscriber_count,
            table_subscriber_count,
            subscribers: Mutex::new(Vec::new()),
            table_subscribers: Mutex::new(Vec::new()),
            revision: AtomicU64::new(0),
            path,
        })
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Receives every committed change (including per-row IDs) from now on.
    pub fn subscribe(&self) -> mpsc::Receiver<Arc<ChangeBatch>> {
        let (tx, rx) = mpsc::channel();
        let mut subs = lock(&self.subscribers);
        subs.push(tx);
        self.subscriber_count.store(subs.len(), Ordering::Relaxed);
        rx
    }

    /// Receives lightweight table-only committed change notifications (zero per-row allocation
    /// in SQLite's `update_hook`).
    pub fn subscribe_tables(&self) -> mpsc::Receiver<Arc<TableChangeBatch>> {
        let (tx, rx) = mpsc::channel();
        let mut subs = lock(&self.table_subscribers);
        subs.push(tx);
        self.table_subscriber_count.store(subs.len(), Ordering::Relaxed);
        rx
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }

    /// Runs `f` in a write transaction. Changes are published after the
    /// commit succeeds; on error the transaction rolls back and nothing is
    /// published.
    pub fn write<T>(&self, f: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
        let mut conn = lock(&self.writer);
        self.tx_dirty.store(false, Ordering::Relaxed);
        if self.subscriber_count.load(Ordering::Relaxed) > 0 {
            lock(&self.pending).clear();
        }
        if self.table_subscriber_count.load(Ordering::Relaxed) > 0 {
            lock(&self.pending_tables).clear();
        }
        let tx = conn.transaction()?;
        let out = match f(&tx) {
            Ok(v) => v,
            Err(e) => {
                drop(tx);
                self.tx_dirty.store(false, Ordering::Relaxed);
                if self.subscriber_count.load(Ordering::Relaxed) > 0 {
                    lock(&self.pending).clear();
                }
                if self.table_subscriber_count.load(Ordering::Relaxed) > 0 {
                    lock(&self.pending_tables).clear();
                }
                return Err(e);
            }
        };
        if let Err(e) = tx.commit() {
            self.tx_dirty.store(false, Ordering::Relaxed);
            if self.subscriber_count.load(Ordering::Relaxed) > 0 {
                lock(&self.pending).clear();
            }
            if self.table_subscriber_count.load(Ordering::Relaxed) > 0 {
                lock(&self.pending_tables).clear();
            }
            return Err(e.into());
        }
        let changed = self.tx_dirty.swap(false, Ordering::Relaxed);
        let rows = if self.subscriber_count.load(Ordering::Relaxed) > 0 {
            std::mem::take(&mut *lock(&self.pending))
        } else {
            Vec::new()
        };
        let touched_tables = if self.table_subscriber_count.load(Ordering::Relaxed) > 0 {
            std::mem::take(&mut *lock(&self.pending_tables))
        } else {
            BTreeSet::new()
        };
        drop(conn);
        if changed || !rows.is_empty() || !touched_tables.is_empty() {
            let revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
            if !rows.is_empty() {
                let tables = rows.iter().map(|r| r.0.clone()).collect();
                let batch = Arc::new(ChangeBatch { revision, tables, rows });
                let mut subs = lock(&self.subscribers);
                subs.retain(|s| s.send(Arc::clone(&batch)).is_ok());
                self.subscriber_count.store(subs.len(), Ordering::Relaxed);
            }
            if !touched_tables.is_empty() {
                let batch = Arc::new(TableChangeBatch { revision, tables: touched_tables });
                let mut subs = lock(&self.table_subscribers);
                subs.retain(|s| s.send(Arc::clone(&batch)).is_ok());
                self.table_subscriber_count.store(subs.len(), Ordering::Relaxed);
            }
        }
        Ok(out)
    }

    /// Runs `f` on a reader connection (the writer's for an in-memory library).
    pub fn read<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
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

    // ---- Roots and volumes ----

    /// Adds a root (or returns the existing one with the same path).
    pub fn add_root(&self, path: &str, volume: &mirume_fsio::Volume) -> Result<Root> {
        self.write(|tx| insert_root(tx, path, volume).map(|(root, _)| root))
    }

    /// Adds a partial root that reads only `relative_paths` (PLAN.md, "Adding
    /// single files in place"), in one transaction, so no scan can ever see
    /// the root without its list and walk the whole folder.
    ///
    /// When a root with this path already exists, the names are added only if
    /// it is itself partial: a whole-folder root already reads them.
    pub fn add_partial_root(
        &self,
        path: &str,
        volume: &mirume_fsio::Volume,
        relative_paths: &[String],
    ) -> Result<Root> {
        self.write(|tx| {
            let (root, created) = insert_root(tx, path, volume)?;
            let partial: bool = tx
                .prepare_cached("SELECT EXISTS (SELECT 1 FROM root_selection WHERE root_key = ?1)")?
                .query_row([root.key], |r| r.get(0))?;
            if created || partial {
                let mut st = tx.prepare_cached(
                    "INSERT OR IGNORE INTO root_selection (root_key, relative_path) VALUES (?1, ?2)",
                )?;
                for rel in relative_paths {
                    st.execute(params![root.key, rel])?;
                }
            }
            Ok(root)
        })
    }

    pub fn roots(&self) -> Result<Vec<Root>> {
        self.read(|c| {
            let mut st = c.prepare_cached("SELECT key, id, volume_id, path, last_scanned_at FROM root ORDER BY key")?;
            let rows = st.query_map([], root_from_row)?.collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    /// Resolves persistent `file.id` UUIDs (from a `.mirume` / `.imagelancer`
    /// project document's materialized `membership` table) to local `file.key`s.
    pub fn file_keys_for_ids(&self, file_ids: &[String]) -> Result<HashSet<i64>> {
        if file_ids.is_empty() {
            return Ok(HashSet::new());
        }
        self.read(|c| {
            let mut out = HashSet::with_capacity(file_ids.len());
            for chunk in file_ids.chunks(500) {
                let placeholders = std::iter::repeat_n("?", chunk.len()).collect::<Vec<_>>().join(",");
                let sql = format!("SELECT key FROM file WHERE id IN ({placeholders})");
                let mut st = c.prepare(&sql)?;
                let mut rows = st.query(rusqlite::params_from_iter(chunk.iter()))?;
                while let Some(r) = rows.next()? {
                    out.insert(r.get::<_, i64>(0)?);
                }
            }
            Ok(out)
        })
    }

    /// Removes a root and every file under it in bounded transactions of `batch_size`
    /// files so huge removals never starve interactive writes on `Library.writer`.
    /// Returns `(root_removed, deleted_file_keys)` so callers can also prune orphaned
    /// thumbnails from `thumbs.sqlite`.
    pub fn remove_root_chunked(
        &self,
        key: i64,
        batch_size: usize,
        mut on_progress: impl FnMut(usize, usize),
    ) -> Result<(bool, Vec<i64>)> {
        let batch_size = batch_size.max(1);
        let total: usize = self.read(|c| {
            let n: i64 = c.query_row("SELECT COUNT(*) FROM file WHERE root_key = ?1", [key], |r| r.get(0))?;
            Ok(n.max(0) as usize)
        })?;
        let mut deleted_keys = Vec::with_capacity(total);
        let removed = loop {
            let (batch, done_root) = self.write(|tx| {
                let mut sel = tx.prepare_cached("SELECT key FROM file WHERE root_key = ?1 LIMIT ?2")?;
                let keys: Vec<i64> = sel
                    .query_map(params![key, batch_size as i64], |r| r.get(0))?
                    .collect::<std::result::Result<_, _>>()?;
                for chunk in keys.chunks(500) {
                    let placeholders = std::iter::repeat_n("?", chunk.len()).collect::<Vec<_>>().join(",");
                    let sql = format!("DELETE FROM file WHERE key IN ({placeholders})");
                    tx.execute(&sql, rusqlite::params_from_iter(chunk.iter()))?;
                }
                if keys.len() < batch_size {
                    tx.execute("DELETE FROM root_selection WHERE root_key = ?1", [key])?;
                    let root_deleted = tx.execute("DELETE FROM root WHERE key = ?1", [key])? > 0;
                    Ok((keys, Some(root_deleted)))
                } else {
                    Ok((keys, None))
                }
            })?;
            if !batch.is_empty() {
                deleted_keys.extend_from_slice(&batch);
                on_progress(deleted_keys.len(), total.max(deleted_keys.len()));
            }
            if let Some(root_deleted) = done_root {
                break root_deleted;
            }
            std::thread::yield_now();
        };
        Ok((removed, deleted_keys))
    }

    /// Removes a root and every file under it (metadata goes by cascade).
    pub fn remove_root(&self, key: i64) -> Result<bool> {
        self.remove_root_chunked(key, 2_000, |_, _| {}).map(|(removed, _)| removed)
    }

    /// Deletes arbitrary `file.key` rows in bounded transactions so bulk catalog removals
    /// never starve interactive writes.
    pub fn delete_files_chunked(&self, keys: &[i64], batch_size: usize) -> Result<usize> {
        if keys.is_empty() {
            return Ok(0);
        }
        let batch_size = batch_size.max(1);
        let mut deleted = 0usize;
        for batch in keys.chunks(batch_size) {
            deleted += self.write(|tx| {
                let mut n = 0usize;
                for chunk in batch.chunks(500) {
                    let placeholders = std::iter::repeat_n("?", chunk.len()).collect::<Vec<_>>().join(",");
                    let sql = format!("DELETE FROM file WHERE key IN ({placeholders})");
                    n += tx.execute(&sql, rusqlite::params_from_iter(chunk.iter()))?;
                }
                Ok(n)
            })?;
            if keys.len() > batch_size {
                std::thread::yield_now();
            }
        }
        Ok(deleted)
    }

    /// The paths, relative to the root, that a partial root reads; `None` for a
    /// whole-folder root (PLAN.md, "Adding single files in place").
    pub fn root_selection(&self, root_key: i64) -> Result<Option<Vec<String>>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT relative_path FROM root_selection WHERE root_key = ?1 ORDER BY relative_path",
            )?;
            let rows: Vec<String> = st.query_map([root_key], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
            Ok((!rows.is_empty()).then_some(rows))
        })
    }

    /// Every partial root's key and the number of paths it names.
    pub fn partial_roots(&self) -> Result<HashMap<i64, usize>> {
        self.read(|c| {
            let mut st =
                c.prepare_cached("SELECT root_key, COUNT(*) FROM root_selection GROUP BY root_key")?;
            let rows = st
                .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)? as usize)))?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    /// Adds `relative_paths` to a root's selection. Only meaningful for a root
    /// that is already partial or was created for this drop: adding a name to
    /// a whole-folder root would narrow it, so callers check first.
    pub fn add_root_selection(&self, root_key: i64, relative_paths: &[String]) -> Result<usize> {
        if relative_paths.is_empty() {
            return Ok(0);
        }
        self.write(|tx| {
            let mut st = tx.prepare_cached(
                "INSERT OR IGNORE INTO root_selection (root_key, relative_path) VALUES (?1, ?2)",
            )?;
            let mut n = 0usize;
            for rel in relative_paths {
                n += st.execute(params![root_key, rel])?;
            }
            Ok(n)
        })
    }

    /// Makes a partial root whole: its next scan reads the entire folder.
    pub fn clear_root_selection(&self, root_key: i64) -> Result<bool> {
        self.write(|tx| Ok(tx.execute("DELETE FROM root_selection WHERE root_key = ?1", [root_key])? > 0))
    }

    pub fn mark_scanned(&self, root_key: i64, at: f64) -> Result<()> {
        self.write(|tx| {
            tx.execute("UPDATE root SET last_scanned_at = ?2 WHERE key = ?1", params![root_key, at])?;
            Ok(())
        })
    }

    /// Records a newly probed volume ID for a root whose `volume_id` was previously empty.
    pub fn record_root_volume(&self, root_key: i64, volume: &mirume_fsio::Volume) -> Result<()> {
        self.write(|tx| {
            let t = now();
            tx.execute(
                "INSERT INTO volume (id, mount_point, name, is_local, supports_persistent_ids, first_seen_at, last_seen_at)
                 VALUES (?1, ?2, NULL, ?3, 0, ?4, ?4)
                 ON CONFLICT(id) DO UPDATE SET mount_point = excluded.mount_point, is_local = excluded.is_local,
                   last_seen_at = excluded.last_seen_at",
                params![volume.id, volume.mount_point.to_string_lossy(), volume.is_local, t],
            )?;
            tx.execute("UPDATE root SET volume_id = ?2 WHERE key = ?1", params![root_key, volume.id])?;
            tx.execute("UPDATE file SET volume_id = ?2 WHERE root_key = ?1", params![root_key, volume.id])?;
            Ok(())
        })
    }

    // ---- Scanning ----

    /// What the library already knows about a root, keyed by relative path:
    /// the base a scan compares its listing against.
    pub fn known_files(&self, root_key: i64) -> Result<HashMap<String, Known>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT f.relative_path, f.key, f.size, f.modification_date, f.missing_since IS NOT NULL,
                        m.source_size, m.source_modification_date
                 FROM file f LEFT JOIN file_metadata m ON m.file_key = f.key
                 WHERE f.root_key = ?1",
            )?;
            let mut out = HashMap::new();
            let mut rows = st.query([root_key])?;
            while let Some(r) = rows.next()? {
                let size: i64 = r.get(2)?;
                let modified: Option<f64> = r.get(3)?;
                let msize: Option<i64> = r.get(5)?;
                let mmod: Option<f64> = r.get(6)?;
                let metadata_current = msize == Some(size) && same_date(mmod, modified);
                out.insert(
                    r.get::<_, String>(0)?,
                    Known { key: r.get(1)?, size: size as u64, modified, missing: r.get(4)?, metadata_current },
                );
            }
            Ok(out)
        })
    }

    /// Writes one batch of a listing: new files are inserted, changed ones
    /// updated (size, date; a missing file is present again). Returns the
    /// keys of the inserted files, in the batch's order.
    pub fn apply_listing(
        &self,
        root_key: i64,
        volume_id: &str,
        inserts: &[ObservedFile],
        updates: &[(i64, ObservedFile)],
    ) -> Result<Vec<i64>> {
        if inserts.is_empty() && updates.is_empty() {
            return Ok(Vec::new());
        }
        self.write(|tx| {
            let t = now();
            let mut keys = Vec::with_capacity(inserts.len());
            {
                let mut ins = tx.prepare_cached(
                    "INSERT INTO file (id, root_key, relative_path, filename, filename_lower, file_extension, kind,
                        volume_id, size, modification_date, first_seen_at, last_seen_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)",
                )?;
                for f in inserts {
                    let name = f.name();
                    ins.execute(params![
                        new_id(),
                        root_key,
                        f.rel,
                        name,
                        name.to_lowercase(),
                        f.extension(),
                        kind_text(f.kind),
                        volume_id,
                        f.size as i64,
                        f.modified,
                        t
                    ])?;
                    keys.push(tx.last_insert_rowid());
                }
            }
            let mut upd = tx.prepare_cached(
                "UPDATE file SET size = ?2, modification_date = ?3, kind = ?4, last_seen_at = ?5, missing_since = NULL
                 WHERE key = ?1",
            )?;
            for (key, f) in updates {
                upd.execute(params![key, f.size as i64, f.modified, kind_text(f.kind), t])?;
            }
            Ok(keys)
        })
    }

    /// Marks files the listing no longer found. They stay in the library
    /// (ratings, albums) until the user removes them; an unmounted volume
    /// never gets here, because its root cannot be listed.
    pub fn mark_missing(&self, keys: &[i64]) -> Result<()> {
        if keys.is_empty() {
            return Ok(());
        }
        self.write(|tx| {
            let t = now();
            let mut st = tx.prepare_cached("UPDATE file SET missing_since = ?2 WHERE key = ?1 AND missing_since IS NULL")?;
            for k in keys {
                st.execute(params![k, t])?;
            }
            Ok(())
        })
    }

    /// Stores Pass B's results. `source` is the size and modification date
    /// the file had when read: the row's validity key.
    pub fn write_metadata(&self, rows: &[(i64, FileMetadata)]) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        self.write(|tx| {
            let t = now();
            let mut st = tx.prepare_cached(
                "INSERT INTO file_metadata (file_key, capture_date, capture_date_source, utc_offset_seconds, camera_make,
                    camera_model, lens_model, pixel_width, pixel_height, orientation, iso, exposure_time_seconds,
                    f_number, focal_length_mm, duration_seconds, codec_four_cc, source_size, source_modification_date,
                    extracted_at, origin)
                 SELECT key, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, size, modification_date, ?17, 0
                 FROM file WHERE key = ?1
                 ON CONFLICT(file_key) DO UPDATE SET
                    capture_date = excluded.capture_date, capture_date_source = excluded.capture_date_source,
                    utc_offset_seconds = excluded.utc_offset_seconds, camera_make = excluded.camera_make,
                    camera_model = excluded.camera_model, lens_model = excluded.lens_model,
                    pixel_width = excluded.pixel_width, pixel_height = excluded.pixel_height,
                    orientation = excluded.orientation, iso = excluded.iso,
                    exposure_time_seconds = excluded.exposure_time_seconds, f_number = excluded.f_number,
                    focal_length_mm = excluded.focal_length_mm, duration_seconds = excluded.duration_seconds,
                    codec_four_cc = excluded.codec_four_cc, source_size = excluded.source_size,
                    source_modification_date = excluded.source_modification_date, extracted_at = excluded.extracted_at",
            )?;
            for (key, m) in rows {
                st.execute(params![
                    key,
                    m.capture_date,
                    m.capture_date_source,
                    m.utc_offset_seconds,
                    m.camera_make,
                    m.camera_model,
                    m.lens_model,
                    m.pixel_width,
                    m.pixel_height,
                    m.orientation,
                    m.iso,
                    m.exposure_time_seconds,
                    m.f_number,
                    m.focal_length_mm,
                    m.duration_seconds,
                    m.codec_four_cc,
                    t
                ])?;
            }
            Ok(())
        })
    }

    /// Stores an item's star rating (`None` clears to unrated, `Some(1..=5)`
    /// sets stars) in the `rating` table (matching Swift's `rating` table and
    /// firing team triggers when in a team).
    pub fn set_rating(&self, file_key: i64, rating: Option<u8>) -> Result<()> {
        let r = rating.map(|v| i64::from(v.min(5)));
        self.write(|tx| {
            let t = now();
            tx.execute(
                "INSERT INTO rating (file_key, stars, is_rejected, label, updated_at)
                 VALUES (?1, ?2, 0, NULL, ?3)
                 ON CONFLICT(file_key) DO UPDATE SET stars = excluded.stars, updated_at = excluded.updated_at",
                params![file_key, r, t],
            )?;
            Ok(())
        })
    }

    pub fn set_rejected(&self, file_key: i64, rejected: bool) -> Result<()> {
        self.write(|tx| {
            let t = now();
            tx.execute(
                "INSERT INTO rating (file_key, stars, is_rejected, label, updated_at)
                 VALUES (?1, NULL, ?2, NULL, ?3)
                 ON CONFLICT(file_key) DO UPDATE SET is_rejected = excluded.is_rejected, updated_at = excluded.updated_at",
                params![file_key, rejected, t],
            )?;
            Ok(())
        })
    }

    pub fn set_label(&self, file_key: i64, label: Option<&str>) -> Result<()> {
        self.write(|tx| {
            let t = now();
            tx.execute(
                "INSERT INTO rating (file_key, stars, is_rejected, label, updated_at)
                 VALUES (?1, NULL, 0, ?2, ?3)
                 ON CONFLICT(file_key) DO UPDATE SET label = excluded.label, updated_at = excluded.updated_at",
                params![file_key, label, t],
            )?;
            Ok(())
        })
    }

    pub fn rating(&self, file_key: i64) -> Result<Option<RatingRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT file_key, stars, is_rejected, label, updated_at FROM rating WHERE file_key = ?1",
            )?;
            Ok(st
                .query_row([file_key], |r| {
                    let stars: Option<i64> = r.get(1)?;
                    Ok(RatingRecord {
                        file_key: r.get(0)?,
                        stars: stars.and_then(|v| (0..=5).contains(&v).then_some(v as u8)),
                        is_rejected: r.get::<_, bool>(2)?,
                        label: r.get(3)?,
                        updated_at: r.get(4)?,
                    })
                })
                .optional()?)
        })
    }

    pub fn set_content_hash(&self, file_key: i64, algo_version: i32, digest: &[u8]) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "UPDATE file SET content_hash = ?2, hash_algo_version = ?3 WHERE key = ?1",
                params![file_key, digest, algo_version],
            )?;
            Ok(())
        })
    }

    // ---- Albums, groups & smart albums ----

    pub fn album_groups(&self) -> Result<Vec<AlbumGroupRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT key, id, name, parent_key, created_at FROM album_group ORDER BY name COLLATE NOCASE, key",
            )?;
            let rows = st
                .query_map([], |r| {
                    Ok(AlbumGroupRecord {
                        key: r.get(0)?,
                        id: r.get(1)?,
                        name: r.get(2)?,
                        parent_key: r.get(3)?,
                        created_at: r.get(4)?,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn albums(&self) -> Result<Vec<AlbumRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT a.key, a.id, a.name, a.parent_key, a.created_at,
                        COUNT(CASE WHEN f.key IS NOT NULL AND b.file_key IS NULL THEN 1 END)
                 FROM album a
                 LEFT JOIN album_member m ON m.album_key = a.key
                 LEFT JOIN file f ON f.key = m.file_key AND f.missing_since IS NULL
                 LEFT JOIN file_bin b ON b.file_key = f.key
                 GROUP BY a.key, a.id, a.name, a.parent_key, a.created_at
                 ORDER BY a.name COLLATE NOCASE, a.key",
            )?;
            let rows = st
                .query_map([], |r| {
                    Ok(AlbumRecord {
                        key: r.get(0)?,
                        id: r.get(1)?,
                        name: r.get(2)?,
                        parent_key: r.get(3)?,
                        created_at: r.get(4)?,
                        member_count: r.get(5)?,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn album_members(&self, album_key: i64) -> Result<Vec<i64>> {
        self.read(|c| {
            let mut st = c.prepare_cached("SELECT file_key FROM album_member WHERE album_key = ?1 ORDER BY file_key")?;
            let rows = st.query_map([album_key], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn create_album(&self, name: &str, parent_key: Option<i64>) -> Result<AlbumRecord> {
        let id = new_id();
        let created_at = now();
        self.write(|tx| {
            tx.execute(
                "INSERT INTO album (id, name, created_at, parent_key) VALUES (?1, ?2, ?3, ?4)",
                params![id, name, created_at, parent_key],
            )?;
            let key = tx.last_insert_rowid();
            Ok(AlbumRecord { key, id, name: name.to_owned(), parent_key, created_at, member_count: 0 })
        })
    }

    pub fn add_to_album(&self, album_key: i64, file_key: i64) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "INSERT OR IGNORE INTO album_member (album_key, file_key) VALUES (?1, ?2)",
                params![album_key, file_key],
            )?;
            Ok(())
        })
    }

    pub fn add_to_album_batch(&self, album_key: i64, file_keys: &[i64]) -> Result<()> {
        if file_keys.is_empty() {
            return Ok(());
        }
        self.write(|tx| {
            let mut st = tx.prepare_cached(
                "INSERT OR IGNORE INTO album_member (album_key, file_key) VALUES (?1, ?2)",
            )?;
            for &fk in file_keys {
                st.execute(params![album_key, fk])?;
            }
            Ok(())
        })
    }

    pub fn remove_from_album(&self, album_key: i64, file_key: i64) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "DELETE FROM album_member WHERE album_key = ?1 AND file_key = ?2",
                params![album_key, file_key],
            )?;
            Ok(())
        })
    }

    pub fn remove_from_album_batch(&self, album_key: i64, file_keys: &[i64]) -> Result<()> {
        if file_keys.is_empty() {
            return Ok(());
        }
        self.write(|tx| {
            let mut st = tx.prepare_cached(
                "DELETE FROM album_member WHERE album_key = ?1 AND file_key = ?2",
            )?;
            for &fk in file_keys {
                st.execute(params![album_key, fk])?;
            }
            Ok(())
        })
    }

    pub fn delete_album(&self, album_key: i64) -> Result<()> {
        self.write(|tx| {
            tx.execute("DELETE FROM album_member WHERE album_key = ?1", [album_key])?;
            tx.execute("DELETE FROM album WHERE key = ?1", [album_key])?;
            Ok(())
        })
    }

    pub fn rename_album(&self, album_key: i64, name: &str) -> Result<()> {
        self.write(|tx| {
            tx.execute("UPDATE album SET name = ?2 WHERE key = ?1", params![album_key, name])?;
            Ok(())
        })
    }

    pub fn all_album_memberships(&self) -> Result<HashMap<i64, Vec<i64>>> {
        self.read(|c| {
            let mut st = c.prepare_cached("SELECT album_key, file_key FROM album_member ORDER BY album_key, file_key")?;
            let mut out: HashMap<i64, Vec<i64>> = HashMap::new();
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                let album_key: i64 = r.get(0)?;
                let file_key: i64 = r.get(1)?;
                out.entry(album_key).or_default().push(file_key);
            }
            Ok(out)
        })
    }

    pub fn smart_albums(&self) -> Result<Vec<SmartAlbumRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT key, id, name, parent_key, predicate_json, created_at, updated_at
                 FROM smart_album ORDER BY name COLLATE NOCASE, key",
            )?;
            let rows = st
                .query_map([], |r| {
                    Ok(SmartAlbumRecord {
                        key: r.get(0)?,
                        id: r.get(1)?,
                        name: r.get(2)?,
                        parent_key: r.get(3)?,
                        predicate_json: r.get(4)?,
                        created_at: r.get(5)?,
                        updated_at: r.get(6)?,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    // ---- Edits, virtual copies, snapshots, styles, notes, tags, bin ----

    pub fn file_edit(&self, file_key: i64) -> Result<Option<FileEditRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached("SELECT file_key, recipe, recipe_hash, updated_at FROM file_edit WHERE file_key = ?1")?;
            Ok(st
                .query_row([file_key], |r| {
                    Ok(FileEditRecord {
                        file_key: r.get(0)?,
                        recipe: r.get(1)?,
                        recipe_hash: r.get(2)?,
                        updated_at: r.get(3)?,
                    })
                })
                .optional()?)
        })
    }

    pub fn set_file_edit(&self, file_key: i64, recipe: &[u8], recipe_hash: &str) -> Result<()> {
        self.write(|tx| {
            let t = now();
            tx.execute(
                "INSERT INTO file_edit (file_key, recipe, recipe_hash, updated_at) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(file_key) DO UPDATE SET recipe = excluded.recipe, recipe_hash = excluded.recipe_hash,
                   updated_at = excluded.updated_at",
                params![file_key, recipe, recipe_hash, t],
            )?;
            Ok(())
        })
    }

    pub fn delete_file_edit(&self, file_key: i64) -> Result<()> {
        self.write(|tx| {
            tx.execute("DELETE FROM file_edit WHERE file_key = ?1", [file_key])?;
            Ok(())
        })
    }

    pub fn virtual_copies(&self, file_key: i64) -> Result<Vec<VirtualCopyRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT id, file_key, number, created_at, stars, is_rejected, label, note,
                        log_override, log_profile, edit_recipe, edit_recipe_hash, edit_updated_at, binned_at
                 FROM virtual_copy WHERE file_key = ?1 ORDER BY number",
            )?;
            let rows = st.query_map([file_key], virtual_copy_from_row)?.collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn all_virtual_copies(&self) -> Result<Vec<VirtualCopyRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT id, file_key, number, created_at, stars, is_rejected, label, note,
                        log_override, log_profile, edit_recipe, edit_recipe_hash, edit_updated_at, binned_at
                 FROM virtual_copy ORDER BY file_key, number",
            )?;
            let rows = st.query_map([], virtual_copy_from_row)?.collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn create_virtual_copy(
        &self,
        file_key: i64,
        recipe: Option<&[u8]>,
        recipe_hash: Option<&str>,
    ) -> Result<VirtualCopyRecord> {
        let id = new_id();
        let created_at = now();
        let edit_updated_at = recipe.map(|_| created_at);
        self.write(|tx| {
            let number: i64 = tx.query_row(
                "SELECT COALESCE(MAX(number), 0) + 1 FROM virtual_copy WHERE file_key = ?1",
                [file_key],
                |r| r.get(0),
            )?;
            tx.execute(
                "INSERT INTO virtual_copy (id, file_key, number, created_at, edit_recipe, edit_recipe_hash, edit_updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![id, file_key, number, created_at, recipe, recipe_hash, edit_updated_at],
            )?;
            Ok(VirtualCopyRecord {
                id,
                file_key,
                number,
                created_at,
                stars: None,
                is_rejected: false,
                label: None,
                note: None,
                log_override: false,
                log_profile: None,
                edit_recipe: recipe.map(<[u8]>::to_vec),
                edit_recipe_hash: recipe_hash.map(str::to_owned),
                edit_updated_at,
                binned_at: None,
            })
        })
    }

    pub fn delete_virtual_copy(&self, id: &str) -> Result<()> {
        self.write(|tx| {
            tx.execute("DELETE FROM virtual_copy WHERE id = ?1", [id])?;
            Ok(())
        })
    }

    pub fn delete_virtual_copies_batch(&self, ids: &[String]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        self.write(|tx| {
            let mut st = tx.prepare_cached("DELETE FROM virtual_copy WHERE id = ?1")?;
            for id in ids {
                st.execute([id])?;
            }
            Ok(())
        })
    }

    /// Persists master and/or virtual-copy edit recipes in a single transaction.
    pub fn set_file_edits_batch(
        &self,
        master_edits: &[MasterEditBatchEntry<'_>],
        copy_edits: &[CopyEditBatchEntry<'_>],
    ) -> Result<()> {
        if master_edits.is_empty() && copy_edits.is_empty() {
            return Ok(());
        }
        self.write(|tx| {
            let t = now();
            let mut ins_master = tx.prepare_cached(
                "INSERT INTO file_edit (file_key, recipe, recipe_hash, updated_at) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(file_key) DO UPDATE SET recipe = excluded.recipe, recipe_hash = excluded.recipe_hash,
                   updated_at = excluded.updated_at",
            )?;
            let mut del_master = tx.prepare_cached("DELETE FROM file_edit WHERE file_key = ?1")?;
            for &(file_key, edit_opt) in master_edits {
                match edit_opt {
                    Some((bytes, hash)) => {
                        ins_master.execute(params![file_key, bytes, hash, t])?;
                    }
                    None => {
                        del_master.execute([file_key])?;
                    }
                }
            }
            let mut upd_vc = tx.prepare_cached(
                "UPDATE virtual_copy
                 SET edit_recipe = ?2, edit_recipe_hash = ?3, edit_updated_at = ?4
                 WHERE id = ?1",
            )?;
            for &(copy_id, edit_opt) in copy_edits {
                match edit_opt {
                    Some((bytes, hash)) => {
                        upd_vc.execute(params![copy_id, Some(bytes), Some(hash), Some(t)])?;
                    }
                    None => {
                        upd_vc.execute(params![copy_id, Option::<&[u8]>::None, Option::<&str>::None, Option::<f64>::None])?;
                    }
                }
            }
            Ok(())
        })
    }

    /// Persists rating, rejected flag, color label, and bin state for masters and virtual copies
    /// in a single transaction instead of 4 separate transactions per item.
    pub fn set_triage_batch(
        &self,
        masters: &[MasterTriageBatchEntry<'_>],
        copies: &[CopyTriageBatchEntry<'_>],
    ) -> Result<()> {
        if masters.is_empty() && copies.is_empty() {
            return Ok(());
        }
        self.write(|tx| {
            let t = now();
            if !masters.is_empty() {
                let mut ups_rating = tx.prepare_cached(
                    "INSERT INTO rating (file_key, stars, is_rejected, label, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(file_key) DO UPDATE SET
                        stars = excluded.stars,
                        is_rejected = excluded.is_rejected,
                        label = excluded.label,
                        updated_at = excluded.updated_at",
                )?;
                let mut ins_bin = tx.prepare_cached(
                    "INSERT INTO file_bin (file_key, binned_at) VALUES (?1, ?2)
                     ON CONFLICT(file_key) DO UPDATE SET binned_at = excluded.binned_at",
                )?;
                let mut del_bin = tx.prepare_cached("DELETE FROM file_bin WHERE file_key = ?1")?;
                for &(file_key, rating, is_rejected, label, is_binned) in masters {
                    let stars = rating.filter(|&v| v > 0).map(|v| i64::from(v.min(5)));
                    let clean_label = label.map(str::trim).filter(|s| !s.is_empty());
                    ups_rating.execute(params![file_key, stars, is_rejected, clean_label, t])?;
                    if is_binned {
                        ins_bin.execute(params![file_key, t])?;
                    } else {
                        del_bin.execute([file_key])?;
                    }
                }
            }
            if !copies.is_empty() {
                let mut upd_vc = tx.prepare_cached(
                    "UPDATE virtual_copy
                     SET stars = ?2, is_rejected = ?3, label = ?4, rating_updated_at = ?5, binned_at = ?6
                     WHERE id = ?1",
                )?;
                for &(cid, rating, is_rejected, label, is_binned) in copies {
                    let stars = rating.filter(|&v| v > 0).map(|v| i64::from(v.min(5)));
                    let clean_label = label.map(str::trim).filter(|s| !s.is_empty());
                    let binned_at = is_binned.then_some(t);
                    upd_vc.execute(params![cid, stars, is_rejected, clean_label, t, binned_at])?;
                }
            }
            Ok(())
        })
    }

    pub fn set_virtual_copy_edit(&self, id: &str, recipe: Option<&[u8]>, recipe_hash: Option<&str>) -> Result<()> {
        self.write(|tx| {
            let edit_updated_at = recipe.map(|_| now());
            tx.execute(
                "UPDATE virtual_copy
                 SET edit_recipe = ?2, edit_recipe_hash = ?3, edit_updated_at = ?4
                 WHERE id = ?1",
                params![id, recipe, recipe_hash, edit_updated_at],
            )?;
            Ok(())
        })
    }

    pub fn set_virtual_copy_rating(&self, id: &str, rating: Option<u8>) -> Result<()> {
        let stars = rating.filter(|&v| v > 0).map(|v| i64::from(v.min(5)));
        self.write(|tx| {
            tx.execute(
                "UPDATE virtual_copy SET stars = ?2, rating_updated_at = ?3 WHERE id = ?1",
                params![id, stars, now()],
            )?;
            Ok(())
        })
    }

    pub fn set_virtual_copy_rejected(&self, id: &str, rejected: bool) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "UPDATE virtual_copy SET is_rejected = ?2, rating_updated_at = ?3 WHERE id = ?1",
                params![id, rejected, now()],
            )?;
            Ok(())
        })
    }

    pub fn set_virtual_copy_label(&self, id: &str, label: Option<&str>) -> Result<()> {
        let cleaned = label.map(str::trim).filter(|s| !s.is_empty());
        self.write(|tx| {
            tx.execute(
                "UPDATE virtual_copy SET label = ?2, rating_updated_at = ?3 WHERE id = ?1",
                params![id, cleaned, now()],
            )?;
            Ok(())
        })
    }

    pub fn set_virtual_copy_binned(&self, id: &str, binned: bool) -> Result<()> {
        let binned_at = binned.then(now);
        self.write(|tx| {
            tx.execute("UPDATE virtual_copy SET binned_at = ?2 WHERE id = ?1", params![id, binned_at])?;
            Ok(())
        })
    }

    pub fn set_virtual_copy_note(&self, id: &str, body: Option<&str>) -> Result<()> {
        let trimmed = body.map(str::trim).filter(|s| !s.is_empty());
        let note_updated_at = trimmed.map(|_| now());
        self.write(|tx| {
            tx.execute(
                "UPDATE virtual_copy SET note = ?2, note_updated_at = ?3 WHERE id = ?1",
                params![id, trimmed, note_updated_at],
            )?;
            Ok(())
        })
    }

    pub fn edit_snapshots(&self, file_key: i64) -> Result<Vec<EditSnapshotRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT id, file_key, copy_id, name, recipe, created_at
                 FROM edit_snapshot WHERE file_key = ?1 ORDER BY created_at",
            )?;
            let rows = st
                .query_map([file_key], |r| {
                    Ok(EditSnapshotRecord {
                        id: r.get(0)?,
                        file_key: r.get(1)?,
                        copy_id: r.get(2)?,
                        name: r.get(3)?,
                        recipe: r.get(4)?,
                        created_at: r.get(5)?,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn create_edit_snapshot(
        &self,
        file_key: i64,
        copy_id: Option<&str>,
        name: &str,
        recipe: Option<&[u8]>,
    ) -> Result<EditSnapshotRecord> {
        let id = new_id();
        let created_at = now();
        self.write(|tx| {
            tx.execute(
                "INSERT INTO edit_snapshot (id, file_key, copy_id, name, recipe, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![id, file_key, copy_id, name, recipe, created_at],
            )?;
            Ok(EditSnapshotRecord {
                id,
                file_key,
                copy_id: copy_id.map(str::to_owned),
                name: name.to_owned(),
                recipe: recipe.map(<[u8]>::to_vec),
                created_at,
            })
        })
    }

    pub fn delete_edit_snapshot(&self, id: &str) -> Result<()> {
        self.write(|tx| {
            tx.execute("DELETE FROM edit_snapshot WHERE id = ?1", [id])?;
            Ok(())
        })
    }

    pub fn edit_styles(&self) -> Result<Vec<EditStyleRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT id, name, kind, recipe, sort_index, created_at FROM edit_style ORDER BY sort_index, created_at",
            )?;
            let rows = st
                .query_map([], |r| {
                    Ok(EditStyleRecord {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        kind: r.get(2)?,
                        recipe: r.get(3)?,
                        sort_index: r.get(4)?,
                        created_at: r.get(5)?,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn create_edit_style(&self, name: &str, kind: &str, recipe: &[u8]) -> Result<EditStyleRecord> {
        self.create_edit_style_typed(name, EditStyleKind::normalize(kind), recipe)
    }

    pub fn create_edit_style_typed(&self, name: &str, kind: EditStyleKind, recipe: &[u8]) -> Result<EditStyleRecord> {
        let id = new_id();
        let created_at = now();
        let kind_str = kind.as_str();
        self.write(|tx| {
            let sort_index: i64 =
                tx.query_row("SELECT COALESCE(MAX(sort_index) + 1, 0) FROM edit_style", [], |r| r.get(0))?;
            tx.execute(
                "INSERT INTO edit_style (id, name, kind, recipe, sort_index, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![id, name, kind_str, recipe, sort_index, created_at],
            )?;
            Ok(EditStyleRecord {
                id,
                name: name.to_owned(),
                kind: kind_str.to_owned(),
                recipe: recipe.to_vec(),
                sort_index,
                created_at,
            })
        })
    }

    pub fn delete_edit_style(&self, id: &str) -> Result<()> {
        self.write(|tx| {
            tx.execute("DELETE FROM edit_style WHERE id = ?1", [id])?;
            Ok(())
        })
    }

    pub fn note(&self, file_key: i64) -> Result<Option<String>> {
        self.read(|c| {
            let mut st = c.prepare_cached("SELECT body FROM file_note WHERE file_key = ?1")?;
            Ok(st.query_row([file_key], |r| r.get(0)).optional()?)
        })
    }

    pub fn set_note(&self, file_key: i64, body: Option<&str>) -> Result<()> {
        let trimmed = body.map(str::trim).filter(|s| !s.is_empty());
        self.write(|tx| {
            match trimmed {
                Some(text) => {
                    tx.execute(
                        "INSERT INTO file_note (file_key, body, updated_at) VALUES (?1, ?2, ?3)
                         ON CONFLICT(file_key) DO UPDATE SET body = excluded.body, updated_at = excluded.updated_at",
                        params![file_key, text, now()],
                    )?;
                }
                None => {
                    tx.execute("DELETE FROM file_note WHERE file_key = ?1", [file_key])?;
                }
            }
            Ok(())
        })
    }

    pub fn user_tags(&self, file_key: i64) -> Result<Vec<String>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT t.name FROM file_tag ft JOIN tag t ON t.key = ft.tag_key
                 WHERE ft.file_key = ?1 AND ft.source IN (0, 1) ORDER BY t.name COLLATE NOCASE",
            )?;
            let rows = st.query_map([file_key], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn all_user_tags(&self) -> Result<Vec<(String, i64)>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT t.name, COUNT(ft.file_key)
                 FROM tag t
                 JOIN file_tag ft ON ft.tag_key = t.key AND ft.source IN (0, 1)
                 JOIN file f ON f.key = ft.file_key
                 LEFT JOIN file_bin b ON b.file_key = f.key
                 WHERE f.missing_since IS NULL
                   AND b.file_key IS NULL
                 GROUP BY t.key, t.name
                 HAVING COUNT(ft.file_key) > 0
                 ORDER BY t.name COLLATE NOCASE",
            )?;
            let rows = st
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn file_keys_with_tag(&self, tag_name: &str) -> Result<Vec<i64>> {
        let key = tag_name.trim().to_lowercase();
        if key.is_empty() {
            return Ok(Vec::new());
        }
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT ft.file_key
                 FROM file_tag ft
                 JOIN tag t ON t.key = ft.tag_key
                 WHERE t.name_key = ?1 AND ft.source IN (0, 1)
                 ORDER BY ft.file_key",
            )?;
            let rows = st.query_map([&key], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn all_file_tags(&self) -> Result<HashMap<i64, Vec<String>>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT ft.file_key, t.name
                 FROM file_tag ft
                 JOIN tag t ON t.key = ft.tag_key
                 WHERE ft.source IN (0, 1)
                 ORDER BY ft.file_key, t.name COLLATE NOCASE",
            )?;
            let mut out: HashMap<i64, Vec<String>> = HashMap::new();
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                let file_key: i64 = r.get(0)?;
                let name: String = r.get(1)?;
                out.entry(file_key).or_default().push(name);
            }
            Ok(out)
        })
    }

    pub fn set_user_tag(&self, file_key: i64, name: &str, present: bool) -> Result<()> {
        self.set_user_tag_batch(&[file_key], name, present)
    }

    pub fn set_user_tag_batch(&self, file_keys: &[i64], name: &str, present: bool) -> Result<()> {
        if file_keys.is_empty() {
            return Ok(());
        }
        let trimmed = name.trim();
        let key = trimmed.to_lowercase();
        if key.is_empty() {
            return Ok(());
        }
        self.write(|tx| {
            let t = now();
            if present {
                tx.execute(
                    "INSERT OR IGNORE INTO tag (id, name, name_key, created_at) VALUES (?1, ?2, ?3, ?4)",
                    params![new_id(), trimmed, key, t],
                )?;
                let tag_key: i64 = tx.query_row("SELECT key FROM tag WHERE name_key = ?1", [&key], |r| r.get(0))?;
                let mut st = tx.prepare_cached(
                    "INSERT INTO file_tag (file_key, tag_key, source, updated_at) VALUES (?1, ?2, 1, ?3)
                     ON CONFLICT(file_key, tag_key) DO UPDATE SET source = 1, updated_at = excluded.updated_at",
                )?;
                for &file_key in file_keys {
                    st.execute(params![file_key, tag_key, t])?;
                }
            } else {
                let tag_key_opt: Option<i64> = tx
                    .prepare_cached("SELECT key FROM tag WHERE name_key = ?1")?
                    .query_row([&key], |r| r.get(0))
                    .optional()?;
                if let Some(tag_key) = tag_key_opt {
                    let mut del = tx.prepare_cached(
                        "DELETE FROM file_tag WHERE file_key = ?1 AND tag_key = ?2",
                    )?;
                    for &file_key in file_keys {
                        del.execute(params![file_key, tag_key])?;
                    }
                    let remaining: i64 = tx.query_row(
                        "SELECT EXISTS (SELECT 1 FROM file_tag WHERE tag_key = ?1)",
                        [tag_key],
                        |r| r.get(0),
                    )?;
                    if remaining == 0 {
                        tx.execute("DELETE FROM tag WHERE key = ?1", [tag_key])?;
                    }
                }
            }
            Ok(())
        })
    }

    /// Populates initial rating, rejection, color label, and `dc:subject` tags (`source = 0`)
    /// extracted read-only from sibling `.xmp` sidecars during scan without overwriting any
    /// existing user ratings or tags in SQLite.
    pub fn import_xmp_sidecar_metadata(&self, entries: &[XmpIngestEntry]) -> Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        self.write(|tx| {
            let t = now();
            let mut upd_meta = tx.prepare_cached(
                "UPDATE file_metadata SET external_rating = ?2, external_label = ?3 WHERE file_key = ?1",
            )?;
            let mut has_rating = tx.prepare_cached("SELECT 1 FROM rating WHERE file_key = ?1")?;
            let mut ins_rating = tx.prepare_cached(
                "INSERT OR IGNORE INTO rating (file_key, stars, is_rejected, label, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            let mut has_tags = tx.prepare_cached("SELECT 1 FROM file_tag WHERE file_key = ?1 LIMIT 1")?;
            let mut ins_tag = tx.prepare_cached(
                "INSERT OR IGNORE INTO tag (id, name, name_key, created_at) VALUES (?1, ?2, ?3, ?4)",
            )?;
            let mut sel_tag = tx.prepare_cached("SELECT key FROM tag WHERE name_key = ?1")?;
            let mut ins_file_tag = tx.prepare_cached(
                "INSERT OR IGNORE INTO file_tag (file_key, tag_key, source, updated_at) VALUES (?1, ?2, 0, ?3)",
            )?;

            for entry in entries {
                let ext_rating: Option<i64> = if entry.is_rejected {
                    Some(-1)
                } else {
                    entry.stars.map(i64::from)
                };
                // Store scanned sidecar rating/label in `file_metadata.external_*` only —
                // never insert into `rating`, which would fire `team_rating_insert` and
                // falsely broadcast scanned sidecars as new user edits.
                upd_meta.execute(params![entry.file_key, ext_rating, entry.label])?;

                let _ = (&mut has_rating, &mut ins_rating);

                if !entry.keywords.is_empty()
                    && has_tags.query_row([entry.file_key], |_| Ok(true)).optional()?.is_none()
                {
                    for kw in &entry.keywords {
                        let trimmed = kw.trim();
                        let name_key = trimmed.to_lowercase();
                        if name_key.is_empty() {
                            continue;
                        }
                        ins_tag.execute(params![new_id(), trimmed, name_key, t])?;
                        let tag_key: i64 = sel_tag.query_row([&name_key], |r| r.get(0))?;
                        ins_file_tag.execute(params![entry.file_key, tag_key, t])?;
                    }
                }
            }
            Ok(())
        })
    }

    // ---- Non-mutating foreign XMP acknowledgement ----

    pub fn dismissed_foreign_xmp_hash(&self, file_key: i64) -> Result<Option<String>> {
        self.read(|c| {
            Ok(c.prepare_cached("SELECT crs_hash FROM dismissed_foreign_xmp WHERE file_key = ?1")?
                .query_row([file_key], |r| r.get(0))
                .optional()?)
        })
    }

    pub fn set_dismissed_foreign_xmp_hash(&self, file_key: i64, crs_hash: &str) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO dismissed_foreign_xmp (file_key, crs_hash, updated_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(file_key) DO UPDATE SET crs_hash = excluded.crs_hash, updated_at = excluded.updated_at",
                params![file_key, crs_hash, now()],
            )?;
            Ok(())
        })
    }

    pub fn clear_dismissed_foreign_xmp_hash(&self, file_key: i64) -> Result<()> {
        self.write(|tx| {
            tx.execute("DELETE FROM dismissed_foreign_xmp WHERE file_key = ?1", [file_key])?;
            Ok(())
        })
    }

    /// Resolves `file.key` for an absolute media path (matching literal or canonical root path).
    pub fn file_key_for_path(&self, path: &Path) -> Result<Option<i64>> {
        let roots = self.roots()?;
        if roots.is_empty() {
            return Ok(None);
        }
        let canon = path.canonicalize().ok();
        for r in &roots {
            let root_p = Path::new(&r.path);
            let rel_opt = path
                .strip_prefix(root_p)
                .ok()
                .map(Path::to_path_buf)
                .or_else(|| {
                    let rc = root_p.canonicalize().ok()?;
                    canon.as_ref()?.strip_prefix(&rc).ok().map(Path::to_path_buf)
                });
            if let Some(rel_buf) = rel_opt {
                let rel_str = rel_buf.to_string_lossy().replace('\\', "/");
                if let Some(fk) = self.read(|c| {
                    Ok(c.prepare_cached("SELECT key FROM file WHERE root_key = ?1 AND relative_path = ?2")?
                        .query_row(params![r.key, rel_str], |row| row.get::<_, i64>(0))
                        .optional()?)
                })? {
                    return Ok(Some(fk));
                }
            }
        }
        Ok(None)
    }

    pub fn is_binned(&self, file_key: i64) -> Result<bool> {
        self.read(|c| {
            let mut st = c.prepare_cached("SELECT 1 FROM file_bin WHERE file_key = ?1")?;
            Ok(st.query_row([file_key], |_| Ok(true)).optional()?.unwrap_or(false))
        })
    }

    pub fn set_binned(&self, file_key: i64, binned: bool) -> Result<()> {
        self.set_binned_batch(&[file_key], binned)
    }

    pub fn set_binned_batch(&self, file_keys: &[i64], binned: bool) -> Result<()> {
        if file_keys.is_empty() {
            return Ok(());
        }
        self.write(|tx| {
            if binned {
                let t = now();
                let mut st = tx.prepare_cached(
                    "INSERT INTO file_bin (file_key, binned_at) VALUES (?1, ?2)
                     ON CONFLICT(file_key) DO UPDATE SET binned_at = excluded.binned_at",
                )?;
                for &fk in file_keys {
                    st.execute(params![fk, t])?;
                }
            } else {
                let mut st = tx.prepare_cached("DELETE FROM file_bin WHERE file_key = ?1")?;
                for &fk in file_keys {
                    st.execute([fk])?;
                }
            }
            Ok(())
        })
    }

    // ---- Log detection & per-camera log overrides ----

    /// Stores a clip's log detection (user choice or automatic). Always overwrites.
    pub fn set_log_detection(
        &self,
        file_key: i64,
        profile: Option<&str>,
        confidence: i64,
        origin: &str,
    ) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO log_detection (file_key, profile, confidence, origin, detected_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(file_key) DO UPDATE SET
                     profile = excluded.profile,
                     confidence = excluded.confidence,
                     origin = excluded.origin,
                     detected_at = excluded.detected_at",
                params![file_key, profile, confidence, origin, now()],
            )?;
            Ok(())
        })
    }

    /// Stores an automatic log detection result without overwriting any user
    /// choice (`origin IN ('userPerClip', 'userPerCameraModel')`).
    pub fn record_auto_log_detection(
        &self,
        file_key: i64,
        profile: Option<&str>,
        confidence: i64,
        origin: &str,
    ) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO log_detection (file_key, profile, confidence, origin, detected_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(file_key) DO UPDATE SET
                     profile = excluded.profile,
                     confidence = excluded.confidence,
                     origin = excluded.origin,
                     detected_at = excluded.detected_at
                 WHERE log_detection.origin NOT IN ('userPerClip', 'userPerCameraModel')",
                params![file_key, profile, confidence, origin, now()],
            )?;
            Ok(())
        })
    }

    pub fn log_detection(&self, file_key: i64) -> Result<Option<LogDetectionRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT file_key, profile, confidence, origin, detected_at FROM log_detection WHERE file_key = ?1",
            )?;
            Ok(st
                .query_row([file_key], |r| {
                    Ok(LogDetectionRecord {
                        file_key: r.get(0)?,
                        profile: r.get(1)?,
                        confidence: r.get(2)?,
                        origin: r.get(3)?,
                        detected_at: r.get(4)?,
                    })
                })
                .optional()?)
        })
    }

    pub fn clear_log_detection(&self, file_key: i64) -> Result<()> {
        self.write(|tx| {
            tx.execute("DELETE FROM log_detection WHERE file_key = ?1", [file_key])?;
            Ok(())
        })
    }

    /// Sets a per-camera-model log override (`profile = None` explicitly records
    /// "this camera body is not log", distinct from removing the override).
    pub fn set_camera_log_override(
        &self,
        camera_model: &str,
        camera_make: Option<&str>,
        profile: Option<&str>,
    ) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO camera_log_override (camera_model, camera_make, profile, updated_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(camera_model) DO UPDATE SET
                     camera_make = COALESCE(excluded.camera_make, camera_log_override.camera_make),
                     profile = excluded.profile,
                     updated_at = excluded.updated_at",
                params![camera_model, camera_make, profile, now()],
            )?;
            Ok(())
        })
    }

    pub fn camera_log_overrides(&self) -> Result<Vec<CameraLogOverrideRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT camera_model, camera_make, profile, updated_at
                 FROM camera_log_override ORDER BY camera_model COLLATE NOCASE",
            )?;
            let rows = st
                .query_map([], |r| {
                    Ok(CameraLogOverrideRecord {
                        camera_model: r.get(0)?,
                        camera_make: r.get(1)?,
                        profile: r.get(2)?,
                        updated_at: r.get(3)?,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn clear_camera_log_override(&self, camera_model: &str) -> Result<()> {
        self.write(|tx| {
            tx.execute("DELETE FROM camera_log_override WHERE camera_model = ?1", [camera_model])?;
            Ok(())
        })
    }

    // ---- Export folders ----

    /// Registers an export subfolder under `root_key` so scans skip it and
    /// exports never re-enter the library as source media.
    pub fn register_export_folder(&self, root_key: i64, relative_path: &str) -> Result<ExportFolderRecord> {
        let rel = relative_path.replace('\\', "/").trim_matches('/').to_owned();
        if rel.is_empty() {
            return Err(DbError::Refused("export folder relative path cannot be empty".into()));
        }
        let created_at = now();
        self.write(|tx| {
            tx.execute(
                "INSERT INTO export_folder (root_key, relative_path, created_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(root_key, relative_path) DO NOTHING",
                params![root_key, rel, created_at],
            )?;
            let stored_at: f64 = tx.query_row(
                "SELECT created_at FROM export_folder WHERE root_key = ?1 AND relative_path = ?2",
                params![root_key, rel],
                |r| r.get(0),
            )?;
            Ok(ExportFolderRecord { root_key, relative_path: rel, created_at: stored_at })
        })
    }

    pub fn unregister_export_folder(&self, root_key: i64, relative_path: &str) -> Result<bool> {
        let rel = relative_path.replace('\\', "/").trim_matches('/').to_owned();
        self.write(|tx| {
            Ok(tx.execute(
                "DELETE FROM export_folder WHERE root_key = ?1 AND relative_path = ?2",
                params![root_key, rel],
            )? > 0)
        })
    }

    pub fn export_folders(&self) -> Result<Vec<ExportFolderRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT root_key, relative_path, created_at FROM export_folder ORDER BY root_key, relative_path",
            )?;
            let rows = st
                .query_map([], |r| {
                    Ok(ExportFolderRecord {
                        root_key: r.get(0)?,
                        relative_path: r.get(1)?,
                        created_at: r.get(2)?,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn export_folder_paths(&self) -> Result<Vec<String>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT r.path, e.relative_path FROM export_folder e JOIN root r ON r.key = e.root_key
                 ORDER BY r.path, e.relative_path",
            )?;
            let rows = st
                .query_map([], |r| {
                    let base: String = r.get(0)?;
                    let rel: String = r.get(1)?;
                    Ok(format!("{}/{}", base.trim_end_matches('/'), rel.trim_start_matches('/')))
                })?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn compat_counts(&self) -> Result<CompatCounts> {
        self.read(|c| {
            Ok(c.query_row(
                "SELECT (SELECT count(*) FROM rating),
                        (SELECT count(*) FROM album),
                        (SELECT count(*) FROM album_member),
                        (SELECT count(*) FROM file_edit),
                        (SELECT count(*) FROM virtual_copy),
                        (SELECT count(*) FROM edit_snapshot),
                        (SELECT count(*) FROM edit_style),
                        (SELECT count(*) FROM file_note),
                        (SELECT count(*) FROM file_tag WHERE source = 1),
                        (SELECT count(*) FROM file_bin)",
                [],
                |r| {
                    Ok(CompatCounts {
                        ratings: r.get(0)?,
                        albums: r.get(1)?,
                        album_members: r.get(2)?,
                        file_edits: r.get(3)?,
                        virtual_copies: r.get(4)?,
                        edit_snapshots: r.get(5)?,
                        edit_styles: r.get(6)?,
                        notes: r.get(7)?,
                        user_tags: r.get(8)?,
                        binned: r.get(9)?,
                    })
                },
            )?)
        })
    }

    // ---- The grid ----

    /// Every present file, in grid order: modification date, then name, then
    /// key. One walk of `rust_file_on_grid_order`.
    pub fn grid_rows(&self) -> Result<Vec<GridRow>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT f.key, f.root_key, f.relative_path, f.kind, f.size, f.modification_date,
                        m.capture_date, m.pixel_width, m.pixel_height, m.orientation,
                        (CASE WHEN r.file_key IS NOT NULL THEN r.stars WHEN m.external_rating > 0 THEN m.external_rating ELSE NULL END),
                        (CASE WHEN r.file_key IS NOT NULL THEN COALESCE(r.is_rejected, 0) WHEN m.external_rating = -1 THEN 1 ELSE 0 END),
                        (CASE WHEN r.file_key IS NOT NULL THEN r.label ELSE m.external_label END),
                        m.camera_make, m.camera_model,
                        (e.file_key IS NOT NULL),
                        (n.file_key IS NOT NULL),
                        (b.file_key IS NOT NULL),
                        m.duration_seconds
                 FROM file f INDEXED BY rust_file_on_grid_order
                 LEFT JOIN file_metadata m ON m.file_key = f.key
                 LEFT JOIN rating r ON r.file_key = f.key
                 LEFT JOIN file_edit e ON e.file_key = f.key
                 LEFT JOIN file_note n ON n.file_key = f.key
                 LEFT JOIN file_bin b ON b.file_key = f.key
                 WHERE f.missing_since IS NULL
                   AND f.kind != 'companion'
                   AND NOT EXISTS (SELECT 1 FROM immich_asset ia WHERE ia.file_key = f.key AND ia.visibility = 'locked')
                 ORDER BY f.modification_date, f.filename_lower, f.key",
            )?;
            let rows = st.query_map([], grid_row_from_row)?.collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    /// Capture-date-ordered grid projection returning BOTH original present files
    /// (`copy_id == None`, `copy_number == 0`) AND their virtual copies
    /// (`copy_id == Some(id)`, `copy_number >= 1`), with `file_metadata` joined
    /// strictly on validity (`m.source_size = f.size AND m.source_modification_date IS f.modification_date`)
    /// and ordered by `COALESCE(m.capture_date, f.modification_date) ASC, f.key ASC, copy_number ASC`.
    pub fn rich_grid_rows(&self) -> Result<Vec<RichGridRow>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT file_key, copy_id, copy_number, root_key, relative_path, kind, size, modification_date,
                        capture_date, pixel_width, pixel_height, orientation,
                        stars, is_rejected, label, camera_make, camera_model,
                        has_edit, has_note, is_binned, duration_seconds
                 FROM (
                     SELECT f.key AS file_key,
                            NULL AS copy_id,
                            0 AS copy_number,
                            f.root_key,
                            f.relative_path,
                            f.kind,
                            f.size,
                            f.modification_date,
                            m.capture_date,
                            m.pixel_width,
                            m.pixel_height,
                            m.orientation,
                            (CASE WHEN r.file_key IS NOT NULL THEN r.stars WHEN m.external_rating > 0 THEN m.external_rating ELSE NULL END) AS stars,
                            (CASE WHEN r.file_key IS NOT NULL THEN COALESCE(r.is_rejected, 0) WHEN m.external_rating = -1 THEN 1 ELSE 0 END) AS is_rejected,
                            (CASE WHEN r.file_key IS NOT NULL THEN r.label ELSE m.external_label END) AS label,
                            m.camera_make,
                            m.camera_model,
                            (e.file_key IS NOT NULL) AS has_edit,
                            (n.file_key IS NOT NULL) AS has_note,
                            (b.file_key IS NOT NULL) AS is_binned,
                            m.duration_seconds,
                            COALESCE(m.capture_date, f.modification_date) AS sort_date
                     FROM file f
                     LEFT JOIN file_metadata m
                            ON m.file_key = f.key
                           AND m.source_size = f.size
                           AND m.source_modification_date IS f.modification_date
                     LEFT JOIN rating r ON r.file_key = f.key
                     LEFT JOIN file_edit e ON e.file_key = f.key
                     LEFT JOIN file_note n ON n.file_key = f.key
                     LEFT JOIN file_bin b ON b.file_key = f.key
                     WHERE f.missing_since IS NULL
                       AND f.kind != 'companion'
                       AND NOT EXISTS (SELECT 1 FROM immich_asset ia WHERE ia.file_key = f.key AND ia.visibility = 'locked')

                     UNION ALL

                     SELECT f.key AS file_key,
                            vc.id AS copy_id,
                            vc.number AS copy_number,
                            f.root_key,
                            f.relative_path,
                            f.kind,
                            f.size,
                            f.modification_date,
                            m.capture_date,
                            m.pixel_width,
                            m.pixel_height,
                            m.orientation,
                            vc.stars AS stars,
                            COALESCE(vc.is_rejected, 0) AS is_rejected,
                            vc.label AS label,
                            m.camera_make,
                            m.camera_model,
                            (vc.edit_recipe IS NOT NULL) AS has_edit,
                            (vc.note IS NOT NULL AND vc.note <> '') AS has_note,
                            (vc.binned_at IS NOT NULL) AS is_binned,
                            m.duration_seconds,
                            COALESCE(m.capture_date, f.modification_date) AS sort_date
                     FROM virtual_copy vc
                     JOIN file f ON f.key = vc.file_key
                     LEFT JOIN file_metadata m
                            ON m.file_key = f.key
                           AND m.source_size = f.size
                           AND m.source_modification_date IS f.modification_date
                     WHERE f.missing_since IS NULL
                       AND f.kind != 'companion'
                       AND NOT EXISTS (SELECT 1 FROM immich_asset ia WHERE ia.file_key = f.key AND ia.visibility = 'locked')
                 )
                 ORDER BY sort_date ASC, file_key ASC, copy_number ASC",
            )?;
            let rows = st.query_map([], rich_grid_row_from_row)?.collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    /// Returns every `virtual_copy` row for present files joined with `file` and
    /// valid `file_metadata`, ordered by `COALESCE(m.capture_date, f.modification_date) ASC, f.key ASC, vc.number ASC`.
    pub fn virtual_copy_grid_rows(&self) -> Result<Vec<VirtualCopyGridRow>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT vc.id, vc.file_key, vc.number, f.root_key, f.relative_path, f.kind, f.size, f.modification_date,
                        m.capture_date, m.pixel_width, m.pixel_height, m.orientation,
                        vc.stars, COALESCE(vc.is_rejected, 0), vc.label,
                        m.camera_make, m.camera_model,
                        (vc.edit_recipe IS NOT NULL),
                        (vc.note IS NOT NULL AND vc.note <> ''),
                        (vc.binned_at IS NOT NULL),
                        m.duration_seconds
                 FROM virtual_copy vc
                 JOIN file f ON f.key = vc.file_key
                 LEFT JOIN file_metadata m
                        ON m.file_key = f.key
                       AND m.source_size = f.size
                       AND m.source_modification_date IS f.modification_date
                 WHERE f.missing_since IS NULL
                   AND f.kind != 'companion'
                   AND NOT EXISTS (SELECT 1 FROM immich_asset ia WHERE ia.file_key = f.key AND ia.visibility = 'locked')
                 ORDER BY COALESCE(m.capture_date, f.modification_date) ASC, f.key ASC, vc.number ASC",
            )?;
            let rows = st
                .query_map([], virtual_copy_grid_row_from_row)?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    /// Every missing file (`missing_since IS NOT NULL`), using the same
    /// enriched [`GridRow`] projection as [`Self::grid_rows`].
    pub fn missing_rows(&self) -> Result<Vec<GridRow>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT f.key, f.root_key, f.relative_path, f.kind, f.size, f.modification_date,
                        m.capture_date, m.pixel_width, m.pixel_height, m.orientation,
                        (CASE WHEN r.file_key IS NOT NULL THEN r.stars WHEN m.external_rating > 0 THEN m.external_rating ELSE NULL END),
                        (CASE WHEN r.file_key IS NOT NULL THEN COALESCE(r.is_rejected, 0) WHEN m.external_rating = -1 THEN 1 ELSE 0 END),
                        (CASE WHEN r.file_key IS NOT NULL THEN r.label ELSE m.external_label END),
                        m.camera_make, m.camera_model,
                        (e.file_key IS NOT NULL),
                        (n.file_key IS NOT NULL),
                        (b.file_key IS NOT NULL),
                        m.duration_seconds
                 FROM file f
                 LEFT JOIN file_metadata m ON m.file_key = f.key
                 LEFT JOIN rating r ON r.file_key = f.key
                 LEFT JOIN file_edit e ON e.file_key = f.key
                 LEFT JOIN file_note n ON n.file_key = f.key
                 LEFT JOIN file_bin b ON b.file_key = f.key
                 WHERE f.missing_since IS NOT NULL
                   AND f.kind != 'companion'
                   AND NOT EXISTS (SELECT 1 FROM immich_asset ia WHERE ia.file_key = f.key AND ia.visibility = 'locked')
                 ORDER BY f.missing_since DESC, f.filename_lower, f.key",
            )?;
            let rows = st.query_map([], grid_row_from_row)?.collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn metadata(&self, key: i64) -> Result<Option<FileMetadata>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT capture_date, capture_date_source, utc_offset_seconds, camera_make, camera_model, lens_model,
                        pixel_width, pixel_height, orientation, iso, exposure_time_seconds, f_number, focal_length_mm,
                        duration_seconds, codec_four_cc
                 FROM file_metadata WHERE file_key = ?1",
            )?;
            Ok(st
                .query_row([key], |r| {
                    Ok(FileMetadata {
                        capture_date: r.get(0)?,
                        capture_date_source: r.get(1)?,
                        utc_offset_seconds: r.get(2)?,
                        camera_make: r.get(3)?,
                        camera_model: r.get(4)?,
                        lens_model: r.get(5)?,
                        pixel_width: r.get(6)?,
                        pixel_height: r.get(7)?,
                        orientation: r.get(8)?,
                        iso: r.get(9)?,
                        exposure_time_seconds: r.get(10)?,
                        f_number: r.get(11)?,
                        focal_length_mm: r.get(12)?,
                        duration_seconds: r.get(13)?,
                        codec_four_cc: r.get(14)?,
                    })
                })
                .optional()?)
        })
    }

    /// Loads `file_metadata` rows for `keys` in chunked `IN (...)` queries instead of one
    /// round-trip per key.
    pub fn metadata_batch(&self, keys: &[i64]) -> Result<HashMap<i64, FileMetadata>> {
        if keys.is_empty() {
            return Ok(HashMap::new());
        }
        self.read(|c| {
            let mut out = HashMap::with_capacity(keys.len());
            for chunk in keys.chunks(500) {
                let placeholders = std::iter::repeat_n("?", chunk.len()).collect::<Vec<_>>().join(",");
                let sql = format!(
                    "SELECT file_key, capture_date, capture_date_source, utc_offset_seconds, camera_make, camera_model,
                            lens_model, pixel_width, pixel_height, orientation, iso, exposure_time_seconds, f_number,
                            focal_length_mm, duration_seconds, codec_four_cc
                     FROM file_metadata WHERE file_key IN ({placeholders})"
                );
                let mut st = c.prepare(&sql)?;
                let mut rows = st.query(rusqlite::params_from_iter(chunk.iter()))?;
                while let Some(r) = rows.next()? {
                    let fk: i64 = r.get(0)?;
                    out.insert(
                        fk,
                        FileMetadata {
                            capture_date: r.get(1)?,
                            capture_date_source: r.get(2)?,
                            utc_offset_seconds: r.get(3)?,
                            camera_make: r.get(4)?,
                            camera_model: r.get(5)?,
                            lens_model: r.get(6)?,
                            pixel_width: r.get(7)?,
                            pixel_height: r.get(8)?,
                            orientation: r.get(9)?,
                            iso: r.get(10)?,
                            exposure_time_seconds: r.get(11)?,
                            f_number: r.get(12)?,
                            focal_length_mm: r.get(13)?,
                            duration_seconds: r.get(14)?,
                            codec_four_cc: r.get(15)?,
                        },
                    );
                }
            }
            Ok(out)
        })
    }

    pub fn counts(&self) -> Result<Counts> {
        self.read(|c| {
            Ok(c.query_row(
                "SELECT (SELECT count(*) FROM root),
                        (SELECT count(*) FROM file WHERE missing_since IS NULL),
                        (SELECT count(*) FROM file WHERE missing_since IS NOT NULL),
                        (SELECT count(*) FROM file_metadata)",
                [],
                |r| Ok(Counts { roots: r.get(0)?, present: r.get(1)?, missing: r.get(2)?, with_metadata: r.get(3)? }),
            )?)
        })
    }
}

fn configure(c: &Connection, writer: bool) -> Result<()> {
    c.busy_timeout(std::time::Duration::from_secs(5))?;
    c.pragma_update(None, "foreign_keys", "ON")?;
    c.pragma_update(None, "cache_size", -20_000)?;
    if writer {
        c.pragma_update(None, "synchronous", "NORMAL")?;
        // Checkpoint every ~40 MB of WAL instead of ~4 MB: a 300,000-file
        // first scan spent 5.6–6.8 s listing and writing at the default,
        // 3.1–3.4 s with this (M2 Max, SSD).
        c.pragma_update(None, "wal_autocheckpoint", 10_000)?;
    }
    // A 1 GiB map made the Swift library's count pass about twice as fast;
    // the library is always on a local disk.
    c.pragma_update(None, "mmap_size", 1_073_741_824_i64)?;
    c.set_prepared_statement_cache_capacity(64);
    Ok(())
}

/// Dates from the listing and from a stored row agree to the microsecond
/// (the `DOUBLE` encoding cannot hold nanoseconds at today's epoch).
fn same_date(a: Option<f64>, b: Option<f64>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => (x - y).abs() < 1e-6,
        _ => false,
    }
}

pub fn dates_equal(a: Option<f64>, b: Option<f64>) -> bool {
    same_date(a, b)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Root {
    pub key: i64,
    pub id: String,
    pub volume_id: String,
    pub path: String,
    pub last_scanned_at: Option<f64>,
}

fn root_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Root> {
    Ok(Root { key: r.get(0)?, id: r.get(1)?, volume_id: r.get(2)?, path: r.get(3)?, last_scanned_at: r.get(4)? })
}

/// Inserts a root (and its volume) unless one with `path` exists; returns it
/// and whether it was created.
fn insert_root(tx: &Connection, path: &str, volume: &mirume_fsio::Volume) -> Result<(Root, bool)> {
    if let Some(r) = root_by_path(tx, path)? {
        return Ok((r, false));
    }
    let t = now();
    tx.execute(
        "INSERT INTO volume (id, mount_point, name, is_local, supports_persistent_ids, first_seen_at, last_seen_at)
         VALUES (?1, ?2, NULL, ?3, 0, ?4, ?4)
         ON CONFLICT(id) DO UPDATE SET mount_point = excluded.mount_point, is_local = excluded.is_local,
           last_seen_at = excluded.last_seen_at",
        params![volume.id, volume.mount_point.to_string_lossy(), volume.is_local, t],
    )?;
    tx.execute(
        "INSERT INTO root (id, volume_id, path, added_at) VALUES (?1, ?2, ?3, ?4)",
        params![new_id(), volume.id, path, t],
    )?;
    let root = root_by_path(tx, path)?.ok_or(DbError::Sqlite(rusqlite::Error::QueryReturnedNoRows))?;
    Ok((root, true))
}

fn root_by_path(c: &Connection, path: &str) -> rusqlite::Result<Option<Root>> {
    c.prepare_cached("SELECT key, id, volume_id, path, last_scanned_at FROM root WHERE path = ?1")?
        .query_row([path], root_from_row)
        .optional()
}

fn virtual_copy_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<VirtualCopyRecord> {
    let stars: Option<i64> = r.get(4)?;
    Ok(VirtualCopyRecord {
        id: r.get(0)?,
        file_key: r.get(1)?,
        number: r.get(2)?,
        created_at: r.get(3)?,
        stars: stars.and_then(|v| (0..=5).contains(&v).then_some(v as u8)),
        is_rejected: r.get(5)?,
        label: r.get(6)?,
        note: r.get(7)?,
        log_override: r.get(8)?,
        log_profile: r.get(9)?,
        edit_recipe: r.get(10)?,
        edit_recipe_hash: r.get(11)?,
        edit_updated_at: r.get(12)?,
        binned_at: r.get(13)?,
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Known {
    pub key: i64,
    pub size: u64,
    pub modified: Option<f64>,
    pub missing: bool,
    /// A metadata row exists and was read from this size and date.
    pub metadata_current: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GridRow {
    pub key: i64,
    pub root_key: i64,
    pub rel: String,
    pub kind: MediaKind,
    pub size: u64,
    pub modified: Option<f64>,
    pub capture_date: Option<f64>,
    pub pixel_width: Option<u32>,
    pub pixel_height: Option<u32>,
    pub orientation: Option<u16>,
    pub rating: Option<u8>,
    pub is_rejected: bool,
    pub label: Option<String>,
    pub camera_make: Option<String>,
    pub camera_model: Option<String>,
    pub has_edit: bool,
    pub has_note: bool,
    pub is_binned: bool,
    pub duration_seconds: Option<f64>,
}

/// Capture-date-ordered grid row covering both original files (`copy_id == None`)
/// and virtual copies (`copy_id == Some(id)`, `copy_number >= 1`).
#[derive(Clone, Debug, PartialEq)]
pub struct RichGridRow {
    pub key: i64,
    pub copy_id: Option<String>,
    pub copy_number: i64,
    pub root_key: i64,
    pub rel: String,
    pub kind: MediaKind,
    pub size: u64,
    pub modified: Option<f64>,
    pub capture_date: Option<f64>,
    pub pixel_width: Option<u32>,
    pub pixel_height: Option<u32>,
    pub orientation: Option<u16>,
    pub rating: Option<u8>,
    pub is_rejected: bool,
    pub label: Option<String>,
    pub camera_make: Option<String>,
    pub camera_model: Option<String>,
    pub has_edit: bool,
    pub has_note: bool,
    pub is_binned: bool,
    pub duration_seconds: Option<f64>,
}

/// Enriched grid projection for a [`virtual_copy`] row joined with its parent `file` and `file_metadata`.
#[derive(Clone, Debug, PartialEq)]
pub struct VirtualCopyGridRow {
    pub id: String,
    pub file_key: i64,
    pub number: i64,
    pub root_key: i64,
    pub rel: String,
    pub kind: MediaKind,
    pub size: u64,
    pub modified: Option<f64>,
    pub capture_date: Option<f64>,
    pub pixel_width: Option<u32>,
    pub pixel_height: Option<u32>,
    pub orientation: Option<u16>,
    pub stars: Option<u8>,
    pub is_rejected: bool,
    pub label: Option<String>,
    pub camera_make: Option<String>,
    pub camera_model: Option<String>,
    pub has_edit: bool,
    pub has_note: bool,
    pub is_binned: bool,
    pub duration_seconds: Option<f64>,
}

/// Metadata extracted read-only from a sibling `.xmp` sidecar during scan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XmpIngestEntry {
    pub file_key: i64,
    pub stars: Option<u8>,
    pub is_rejected: bool,
    pub label: Option<String>,
    pub keywords: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub roots: i64,
    pub present: i64,
    pub missing: i64,
    pub with_metadata: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CompatCounts {
    pub ratings: i64,
    pub albums: i64,
    pub album_members: i64,
    pub file_edits: i64,
    pub virtual_copies: i64,
    pub edit_snapshots: i64,
    pub edit_styles: i64,
    pub notes: i64,
    pub user_tags: i64,
    pub binned: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RatingRecord {
    pub file_key: i64,
    pub stars: Option<u8>,
    pub is_rejected: bool,
    pub label: Option<String>,
    pub updated_at: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AlbumGroupRecord {
    pub key: i64,
    pub id: String,
    pub name: String,
    pub parent_key: Option<i64>,
    pub created_at: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AlbumRecord {
    pub key: i64,
    pub id: String,
    pub name: String,
    pub parent_key: Option<i64>,
    pub created_at: f64,
    pub member_count: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SmartAlbumRecord {
    pub key: i64,
    pub id: String,
    pub name: String,
    pub parent_key: Option<i64>,
    pub predicate_json: String,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FileEditRecord {
    pub file_key: i64,
    pub recipe: Vec<u8>,
    pub recipe_hash: String,
    pub updated_at: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct VirtualCopyRecord {
    pub id: String,
    pub file_key: i64,
    pub number: i64,
    pub created_at: f64,
    pub stars: Option<u8>,
    pub is_rejected: bool,
    pub label: Option<String>,
    pub note: Option<String>,
    pub log_override: bool,
    pub log_profile: Option<String>,
    pub edit_recipe: Option<Vec<u8>>,
    pub edit_recipe_hash: Option<String>,
    pub edit_updated_at: Option<f64>,
    pub binned_at: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EditSnapshotRecord {
    pub id: String,
    pub file_key: i64,
    pub copy_id: Option<String>,
    pub name: String,
    pub recipe: Option<Vec<u8>>,
    pub created_at: f64,
}

fn grid_row_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<GridRow> {
    let kind: String = r.get(3)?;
    let rating: Option<i64> = r.get(10)?;
    Ok(GridRow {
        key: r.get(0)?,
        root_key: r.get(1)?,
        rel: r.get(2)?,
        kind: kind_from_text(&kind).unwrap_or(MediaKind::Image),
        size: r.get::<_, i64>(4)? as u64,
        modified: r.get(5)?,
        capture_date: r.get(6)?,
        pixel_width: r.get(7)?,
        pixel_height: r.get(8)?,
        orientation: r.get(9)?,
        rating: rating.and_then(|v| (1..=5).contains(&v).then_some(v as u8)),
        is_rejected: r.get(11)?,
        label: r.get(12)?,
        camera_make: r.get(13)?,
        camera_model: r.get(14)?,
        has_edit: r.get(15)?,
        has_note: r.get(16)?,
        is_binned: r.get(17)?,
        duration_seconds: r.get(18)?,
    })
}

fn rich_grid_row_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RichGridRow> {
    let kind: String = r.get(5)?;
    let rating: Option<i64> = r.get(12)?;
    Ok(RichGridRow {
        key: r.get(0)?,
        copy_id: r.get(1)?,
        copy_number: r.get(2)?,
        root_key: r.get(3)?,
        rel: r.get(4)?,
        kind: kind_from_text(&kind).unwrap_or(MediaKind::Image),
        size: r.get::<_, i64>(6)? as u64,
        modified: r.get(7)?,
        capture_date: r.get(8)?,
        pixel_width: r.get(9)?,
        pixel_height: r.get(10)?,
        orientation: r.get(11)?,
        rating: rating.and_then(|v| (1..=5).contains(&v).then_some(v as u8)),
        is_rejected: r.get(13)?,
        label: r.get(14)?,
        camera_make: r.get(15)?,
        camera_model: r.get(16)?,
        has_edit: r.get(17)?,
        has_note: r.get(18)?,
        is_binned: r.get(19)?,
        duration_seconds: r.get(20)?,
    })
}

fn virtual_copy_grid_row_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<VirtualCopyGridRow> {
    let kind: String = r.get(5)?;
    let stars: Option<i64> = r.get(12)?;
    Ok(VirtualCopyGridRow {
        id: r.get(0)?,
        file_key: r.get(1)?,
        number: r.get(2)?,
        root_key: r.get(3)?,
        rel: r.get(4)?,
        kind: kind_from_text(&kind).unwrap_or(MediaKind::Image),
        size: r.get::<_, i64>(6)? as u64,
        modified: r.get(7)?,
        capture_date: r.get(8)?,
        pixel_width: r.get(9)?,
        pixel_height: r.get(10)?,
        orientation: r.get(11)?,
        stars: stars.and_then(|v| (1..=5).contains(&v).then_some(v as u8)),
        is_rejected: r.get(13)?,
        label: r.get(14)?,
        camera_make: r.get(15)?,
        camera_model: r.get(16)?,
        has_edit: r.get(17)?,
        has_note: r.get(18)?,
        is_binned: r.get(19)?,
        duration_seconds: r.get(20)?,
    })
}

/// Typed `edit_style.kind` matching SQLite `CHECK (kind IN ('style', 'preset'))`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EditStyleKind {
    Style,
    Preset,
}

impl EditStyleKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Style => "style",
            Self::Preset => "preset",
        }
    }

    /// Normalizes legacy/UI labels (`"user"`, `"style"`) safely to [`Self::Style`]
    /// so the SQLite `CHECK (kind IN ('style', 'preset'))` constraint never fails.
    pub fn normalize(raw: &str) -> Self {
        if raw.trim().eq_ignore_ascii_case("preset") { Self::Preset } else { Self::Style }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct EditStyleRecord {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub recipe: Vec<u8>,
    pub sort_index: i64,
    pub created_at: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LogDetectionRecord {
    pub file_key: i64,
    pub profile: Option<String>,
    pub confidence: i64,
    pub origin: String,
    pub detected_at: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CameraLogOverrideRecord {
    pub camera_model: String,
    pub camera_make: Option<String>,
    pub profile: Option<String>,
    pub updated_at: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExportFolderRecord {
    pub root_key: i64,
    pub relative_path: String,
    pub created_at: f64,
}

#[cfg(test)]
mod tests;
