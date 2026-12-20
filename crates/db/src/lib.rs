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
mod edits;
mod grid_queries;
pub mod immich;
pub mod models;
pub mod project;
pub mod relink;
mod roots;
pub mod schema;
pub mod smart_album;
pub mod team;
pub mod trash;
mod triage;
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
pub use models::{
    AlbumGroupRecord, AlbumRecord, CameraLogOverrideRecord, CompatCounts, CopyEditBatchEntry, CopyTriageBatchEntry,
    Counts, EditSnapshotRecord, EditStyleKind, EditStyleRecord, ExportFolderRecord, FileEditRecord, GridRow, Known,
    LogDetectionRecord, MasterEditBatchEntry, MasterTriageBatchEntry, RatingRecord, RichGridRow, Root,
    SmartAlbumRecord, VirtualCopyGridRow, VirtualCopyRecord, XmpIngestEntry,
};
pub use project::{CanvasItemRecord, ProjectCollectionRecord, ProjectDocument, ProjectLockHolder, ProjectRootRecord};
pub use relink::{RelinkAssessment, RelinkEvidence, RelinkMatch, RelinkReport};
pub use smart_album::{CompiledSql, SmartAlbumSqlCompiler};
pub use team::{TeamApplyReport, TeamMembership, TeamRootMappedBy, TeamRootState};
pub use trash::{NewTrashEntry, TrashHistoryRecord, TrashedCompanion};
pub use upgrade::UpgradeReport;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use mirume_core::MediaKind;
use mirume_fsio::write::WriteGate;
use rusqlite::hooks::Action;
use rusqlite::{Connection, OpenFlags, Transaction};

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

/// Dates from the listing and from a stored row agree to the microsecond
/// (the `DOUBLE` encoding cannot hold nanoseconds at today's epoch).
pub(crate) fn same_date(a: Option<f64>, b: Option<f64>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => (x - y).abs() < 1e-6,
        _ => false,
    }
}

pub fn dates_equal(a: Option<f64>, b: Option<f64>) -> bool {
    same_date(a, b)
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

#[cfg(test)]
mod tests;
