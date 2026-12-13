//! The session: what a window shows, independent of any window.
//!
//! Every [`Scope::Session`](mirume_core::Scope::Session) command has its
//! handler here, so the app, the headless runner (`mirume-cli`) and the tests
//! drive exactly the same code.
//!
//! The session is also where ingest and the library meet (the Swift app's
//! `MirumeCoordinator`): a scan lists each root (Pass A), writes what changed
//! to the library, marks what went missing, then reads metadata for new and
//! changed files on the root's volume queue (Pass B). The items a window
//! shows are the library's grid rows.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use mirume_core::{CommandError, MediaKind, ObservedFile, Outcome, Registry, catalog};
use mirume_db::{DbError, Library};
use mirume_fsio::SourceFs;
use mirume_fsio::write::WriteGate;
use mirume_ingest::pass_b::{self, Job};
use mirume_ingest::{ListOptions, Scheduler, priority};
use mirume_media::{ThumbJob, ThumbOptions, ThumbStats, ThumbnailStore};
use serde_json::json;

/// Listing and metadata batches written per transaction.
const BATCH: usize = 2048;

#[derive(Clone, Debug)]
pub struct Item {
    /// The library's `file.key`.
    pub key: i64,
    pub path: PathBuf,
    pub kind: MediaKind,
    pub size: u64,
    pub modified: Option<SystemTime>,
    /// Modification date in seconds since 1970 (matches `file.modification_date`).
    pub modified_secs: Option<f64>,
    pub pixel_size: Option<(u32, u32)>,
    pub orientation: Option<u16>,
    pub rating: Option<u8>,
}

#[derive(Clone, Debug, Default)]
pub struct ScanStats {
    pub files_seen: usize,
    pub items: usize,
    pub sidecars: usize,
    pub unreadable_dirs: usize,
    pub unreadable_files: usize,
    pub new: usize,
    pub changed: usize,
    pub missing: usize,
    pub metadata_read: usize,
    pub bytes_read: u64,
    /// Pass A, including the library writes.
    pub list_seconds: f64,
    /// Pass B, including the library writes.
    pub metadata_seconds: f64,
    pub seconds: f64,
}

pub struct Session {
    fs: Arc<dyn SourceFs>,
    gate: Arc<WriteGate>,
    library: Arc<Library>,
    thumbs: Arc<ThumbnailStore>,
    scheduler: Scheduler,
    roots: Vec<PathBuf>,
    items: Vec<Item>,
    selected: Option<usize>,
    viewing: bool,
    last_scan: Option<ScanStats>,
    /// Bumped on every change, so a UI knows when to rebuild.
    revision: u64,
}

impl Session {
    /// A session over a library that lives in memory only.
    pub fn new(fs: Arc<dyn SourceFs>, gate: Arc<WriteGate>) -> Self {
        let library = Library::open_in_memory().unwrap_or_else(|e| panic!("an in-memory library cannot fail to open: {e}"));
        Self::with_library(fs, gate, library)
    }

    /// A session over an opened library with an in-memory thumbnail store.
    /// Its roots are protected at once, and the items it already holds are
    /// shown before any scan.
    pub fn with_library(fs: Arc<dyn SourceFs>, gate: Arc<WriteGate>, library: Library) -> Self {
        let thumbs = ThumbnailStore::open_in_memory()
            .unwrap_or_else(|e| panic!("an in-memory thumbnail store cannot fail to open: {e}"));
        Self::with_library_and_thumbs(fs, gate, library, thumbs)
    }

    /// A session over an opened library and thumbnail cache (`thumbs.sqlite`).
    pub fn with_library_and_thumbs(
        fs: Arc<dyn SourceFs>,
        gate: Arc<WriteGate>,
        library: Library,
        thumbs: ThumbnailStore,
    ) -> Self {
        Self::with_shared(fs, gate, Arc::new(library), Arc::new(thumbs))
    }

    /// A session sharing `Arc<Library>` and `Arc<ThumbnailStore>` so the UI
    /// thread can read via WAL readers without blocking on a running scan.
    pub fn with_shared(
        fs: Arc<dyn SourceFs>,
        gate: Arc<WriteGate>,
        library: Arc<Library>,
        thumbs: Arc<ThumbnailStore>,
    ) -> Self {
        let mut s = Self {
            fs,
            gate,
            library,
            thumbs,
            scheduler: Scheduler::new(),
            roots: Vec::new(),
            items: Vec::new(),
            selected: None,
            viewing: false,
            last_scan: None,
            revision: 0,
        };
        for r in s.library.roots().unwrap_or_default() {
            let path = PathBuf::from(&r.path);
            if s.gate.protect(&path).is_ok() {
                s.roots.push(path);
            }
        }
        s.reload_items();
        s
    }

    pub fn library(&self) -> &Library {
        &self.library
    }
    pub fn library_arc(&self) -> Arc<Library> {
        Arc::clone(&self.library)
    }
    pub fn thumbnails(&self) -> &ThumbnailStore {
        &self.thumbs
    }
    pub fn thumbnails_arc(&self) -> Arc<ThumbnailStore> {
        Arc::clone(&self.thumbs)
    }
    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }
    pub fn items(&self) -> &[Item] {
        &self.items
    }
    pub fn selected(&self) -> Option<usize> {
        self.selected
    }
    pub fn viewing(&self) -> bool {
        self.viewing
    }
    pub fn last_scan(&self) -> Option<&ScanStats> {
        self.last_scan.as_ref()
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }

    fn select(&mut self, index: Option<usize>) {
        let index = index.filter(|&i| i < self.items.len());
        if index != self.selected {
            self.selected = index;
            self.revision += 1;
        }
    }

    fn add_folder(&mut self, folder: &Path) -> Result<bool, CommandError> {
        let folder = folder.canonicalize().map_err(|e| CommandError::Failed(format!("{}: {e}", folder.display())))?;
        if !folder.is_dir() {
            return Err(CommandError::BadArguments(format!("{} is not a folder", folder.display())));
        }
        if self.roots.iter().any(|r| folder.starts_with(r)) {
            return Ok(false);
        }
        if let Some(lib) = self.library.path() {
            let lib_dir = lib.parent().unwrap_or(lib);
            if lib.starts_with(&folder) || folder.starts_with(lib_dir) {
                return Err(CommandError::BadArguments(format!(
                    "{} holds the library, or lies inside its folder; pick another folder",
                    folder.display()
                )));
            }
        }
        let path_text = folder
            .to_str()
            .ok_or_else(|| CommandError::BadArguments(format!("{} is not a Unicode path", folder.display())))?
            .to_owned();
        // Protect before anything else touches it: nothing below may be written.
        self.gate.protect(&folder).map_err(|e| CommandError::Failed(e.to_string()))?;
        let volume = mirume_fsio::probe(&folder).map_err(|e| CommandError::Failed(e.to_string()))?;
        self.library.add_root(&path_text, &volume).map_err(db_error)?;
        // Roots inside the new one stay roots of their own (their files keep
        // their rows); the new root's listing skips them.
        self.roots.push(folder);
        self.revision += 1;
        Ok(true)
    }

    fn remove_folder(&mut self, folder: &Path) -> Result<bool, CommandError> {
        let folder = folder.canonicalize().unwrap_or_else(|_| folder.to_path_buf());
        let Some(pos) = self.roots.iter().position(|r| *r == folder) else { return Ok(false) };
        let text = folder.to_string_lossy();
        for r in self.library.roots().map_err(db_error)? {
            if r.path == text {
                self.library.remove_root(r.key).map_err(db_error)?;
            }
        }
        self.roots.remove(pos);
        self.reload_items();
        Ok(true)
    }

    /// Rebuilds the item list from the library, keeping the selection on the
    /// same file where it is still shown.
    fn reload_items(&mut self) {
        let previous = self.selected.and_then(|i| self.items.get(i)).map(|i| i.key);
        let roots: std::collections::HashMap<i64, PathBuf> =
            self.library.roots().unwrap_or_default().into_iter().map(|r| (r.key, PathBuf::from(r.path))).collect();
        self.items = self
            .library
            .grid_rows()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|r| {
                let root = roots.get(&r.root_key)?;
                Some(Item {
                    key: r.key,
                    path: root.join(&r.rel),
                    kind: r.kind,
                    size: r.size,
                    modified: r.modified.and_then(to_system_time),
                    modified_secs: r.modified,
                    pixel_size: r.pixel_width.zip(r.pixel_height),
                    orientation: r.orientation,
                    rating: r.rating,
                })
            })
            .collect();
        self.selected = previous.and_then(|k| self.items.iter().position(|i| i.key == k));
        if self.selected.is_none() {
            self.viewing = false;
        }
        self.revision += 1;
    }

    /// Scans every root: Pass A into the library, missing files marked,
    /// then Pass B for new and changed files.
    pub fn scan(&mut self) -> ScanStats {
        let t0 = Instant::now();
        let mut stats = ScanStats::default();
        let roots = self.library.roots().unwrap_or_default();
        for root in &roots {
            let root_path = PathBuf::from(&root.path);
            let Ok(volume) = mirume_fsio::probe(&root_path) else {
                // Unreachable (an unmounted NAS): its files are offline, not missing.
                stats.unreadable_dirs += 1;
                continue;
            };
            let t_list = Instant::now();
            let known = match self.library.known_files(root.key) {
                Ok(k) => k,
                Err(_) => continue,
            };
            let options = ListOptions {
                threads: if volume.is_local { 8 } else { 16 },
                excluded: self.roots.iter().filter(|r| **r != root_path && r.starts_with(&root_path)).cloned().collect(),
                batch: BATCH,
            };
            let mut seen: HashSet<String> = HashSet::with_capacity(known.len());
            let mut jobs: Vec<Job> = Vec::new();
            let mut write_error = None;
            let listed = mirume_ingest::list_root(Arc::clone(&self.fs), &root_path, &options, |batch| {
                let mut inserts: Vec<ObservedFile> = Vec::new();
                let mut updates = Vec::new();
                for f in batch {
                    match known.get(&f.rel) {
                        None => inserts.push(f),
                        Some(k) => {
                            let changed = k.size != f.size || !mirume_db::dates_equal(k.modified, f.modified);
                            if changed || k.missing {
                                stats.changed += usize::from(changed);
                                updates.push((k.key, f.clone()));
                            }
                            if changed || !k.metadata_current {
                                jobs.push(Job { key: k.key, path: root_path.join(&f.rel), kind: f.kind });
                            }
                            seen.insert(f.rel);
                        }
                    }
                }
                match self.library.apply_listing(root.key, &root.volume_id, &inserts, &updates) {
                    Ok(keys) => {
                        stats.new += keys.len();
                        for (key, f) in keys.into_iter().zip(inserts) {
                            jobs.push(Job { key, path: root_path.join(&f.rel), kind: f.kind });
                            seen.insert(f.rel);
                        }
                    }
                    Err(e) => write_error = Some(e),
                }
            });
            let listing = match listed {
                Ok(l) => l,
                Err(_) => {
                    stats.unreadable_dirs += 1;
                    continue;
                }
            };
            stats.files_seen += listing.files_seen as usize;
            stats.sidecars += listing.sidecars as usize;
            stats.unreadable_dirs += listing.unreadable_dirs as usize;
            if write_error.is_some() {
                continue;
            }
            // Only a complete listing may mark files missing: a folder that
            // could not be read is not evidence that its files are gone.
            if listing.unreadable_dirs == 0 {
                let gone: Vec<i64> =
                    known.iter().filter(|(rel, k)| !k.missing && !seen.contains(*rel)).map(|(_, k)| k.key).collect();
                stats.missing += gone.len();
                let _ = self.library.mark_missing(&gone);
            }
            stats.list_seconds += t_list.elapsed().as_secs_f64();

            let t_meta = Instant::now();
            let queue = self.scheduler.queue(&volume);
            let library = &self.library;
            let b = pass_b::run(Arc::clone(&self.fs), &queue, jobs, priority::SCAN, None, BATCH, |done| {
                let rows: Vec<_> = done.into_iter().filter_map(|d| Some((d.key, d.meta?))).collect();
                let _ = library.write_metadata(&rows);
            });
            stats.metadata_read += (b.files - b.unreadable) as usize;
            stats.unreadable_files += b.unreadable as usize;
            stats.bytes_read += b.bytes_read;
            stats.metadata_seconds += t_meta.elapsed().as_secs_f64();
            let _ = self.library.mark_scanned(root.key, mirume_db::now());
        }
        self.reload_items();
        stats.items = self.items.len();
        stats.seconds = t0.elapsed().as_secs_f64();
        self.last_scan = Some(stats.clone());
        stats
    }

    /// Generates thumbnails for every present library item whose thumbnail is
    /// missing or stale, scheduled per volume and stored in `thumbs.sqlite`.
    pub fn generate_thumbnails(&mut self) -> Result<ThumbStats, CommandError> {
        self.generate_thumbnails_with_progress(|_, _| {})
    }

    /// Like [`Self::generate_thumbnails`], calling `on_batch(done, total)`
    /// right after each batch commits to `thumbs.sqlite`.
    pub fn generate_thumbnails_with_progress(
        &mut self,
        mut on_batch: impl FnMut(u64, u64),
    ) -> Result<ThumbStats, CommandError> {
        let roots = self.library.roots().map_err(db_error)?;
        let rows = self.library.grid_rows().map_err(db_error)?;
        let mut by_root: HashMap<i64, Vec<ThumbJob>> = HashMap::new();
        let root_paths: HashMap<i64, PathBuf> = roots.iter().map(|r| (r.key, PathBuf::from(&r.path))).collect();
        for row in rows {
            let Some(root_path) = root_paths.get(&row.root_key) else { continue };
            by_root.entry(row.root_key).or_default().push(ThumbJob {
                key: row.key,
                path: root_path.join(&row.rel),
                kind: row.kind,
                size: row.size,
                modified: row.modified,
                orientation: row.orientation,
            });
        }
        let mut total = ThumbStats::default();
        for root in &roots {
            let Some(jobs) = by_root.remove(&root.key) else { continue };
            let root_path = PathBuf::from(&root.path);
            let Ok(volume) = mirume_fsio::probe(&root_path) else { continue };
            let queue = self.scheduler.queue(&volume);
            let st = mirume_media::generate_into_store_with_progress(
                Arc::clone(&self.fs),
                &queue,
                &self.thumbs,
                jobs,
                priority::SCAN,
                None,
                ThumbOptions::default(),
                &mut on_batch,
            )
            .map_err(|e| CommandError::Failed(e.to_string()))?;
            total.requested += st.requested;
            total.generated += st.generated;
            total.skipped += st.skipped;
            total.failed += st.failed;
            total.bytes_read += st.bytes_read;
            total.reads += st.reads;
        }
        Ok(total)
    }

    /// Sets the star rating (`0` clears, `1..=5` sets stars) on `index`,
    /// writing ONLY to the adjacent `.xmp` sidecar through [`WriteGate`]
    /// (invariant 3: never touches the original media file) and persisting the
    /// rating in `library.sqlite`.
    pub fn rate_item(&mut self, index: usize, rating: u8) -> Result<PathBuf, CommandError> {
        if rating > 5 {
            return Err(CommandError::BadArguments(format!("rating {rating} must be 0..=5")));
        }
        let item = self
            .items
            .get(index)
            .ok_or_else(|| CommandError::BadArguments(format!("index {index} out of range")))?
            .clone();
        let sidecar = mirume_media::xmp::sidecar_path_for(&item.path);
        let existing = match self.fs.open(&sidecar) {
            Ok(mut f) => {
                use std::io::Read;
                let mut buf = String::new();
                f.read_to_string(&mut buf)
                    .map_err(|e| CommandError::Failed(format!("read {}: {e}", sidecar.display())))?;
                Some(buf)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(CommandError::Failed(format!("open {}: {e}", sidecar.display()))),
        };
        let xmp_rating = (rating > 0).then_some(rating as i8);
        if let Some(updated) = mirume_media::xmp::merge_rating(existing.as_deref(), xmp_rating, None)
            .map_err(|e| CommandError::Failed(e.to_string()))?
        {
            self.gate
                .write_xmp_sidecar(&item.path, &sidecar, updated.as_bytes())
                .map_err(|e| CommandError::Failed(e.to_string()))?;
        }
        let db_rating = (rating > 0).then_some(rating);
        self.library.set_rating(item.key, db_rating).map_err(db_error)?;
        if let Some(slot) = self.items.get_mut(index) {
            slot.rating = db_rating;
        }
        self.revision += 1;
        Ok(sidecar)
    }

    fn step(&mut self, delta: isize) {
        if self.items.is_empty() {
            return;
        }
        let last = self.items.len() as isize - 1;
        let next = match self.selected {
            None if delta >= 0 => 0,
            None => last,
            Some(i) => (i as isize + delta).clamp(0, last),
        };
        self.select(Some(next as usize));
    }

    fn selection_json(&self) -> serde_json::Value {
        match self.selected {
            Some(i) => json!({ "index": i, "path": self.items[i].path, "viewing": self.viewing }),
            None => json!({ "index": null, "viewing": self.viewing }),
        }
    }
}

fn db_error(e: DbError) -> CommandError {
    CommandError::Failed(e.to_string())
}

fn to_system_time(secs: f64) -> Option<SystemTime> {
    if !secs.is_finite() {
        return None;
    }
    if secs >= 0.0 {
        SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs_f64(secs))
    } else {
        SystemTime::UNIX_EPOCH.checked_sub(Duration::from_secs_f64(-secs))
    }
}

fn one_path(args: &[String]) -> Result<PathBuf, CommandError> {
    match args {
        [p] => Ok(PathBuf::from(p)),
        _ => Err(CommandError::BadArguments("expected one folder".into())),
    }
}

fn no_args(args: &[String]) -> Result<(), CommandError> {
    if args.is_empty() { Ok(()) } else { Err(CommandError::BadArguments("takes no arguments".into())) }
}

fn stats_json(s: &ScanStats) -> serde_json::Value {
    json!({
        "files_seen": s.files_seen,
        "items": s.items,
        "sidecars": s.sidecars,
        "unreadable_dirs": s.unreadable_dirs,
        "unreadable_files": s.unreadable_files,
        "new": s.new,
        "changed": s.changed,
        "missing": s.missing,
        "metadata_read": s.metadata_read,
        "bytes_read": s.bytes_read,
        "list_seconds": s.list_seconds,
        "metadata_seconds": s.metadata_seconds,
        "seconds": s.seconds,
    })
}

/// The registry with every session command's handler.
pub fn registry() -> Registry<Session> {
    let mut r: Registry<Session> = Registry::new();
    r.on(catalog::LIBRARY_ADD_FOLDER, |s, a| {
        let added = s.add_folder(&one_path(a)?)?;
        Ok(Outcome::data(json!({ "added": added, "roots": s.roots.len() })))
    });
    r.on(catalog::LIBRARY_REMOVE_FOLDER, |s, a| {
        let removed = s.remove_folder(&one_path(a)?)?;
        Ok(Outcome::data(json!({ "removed": removed, "roots": s.roots.len() })))
    });
    r.on(catalog::LIBRARY_SCAN, |s, a| {
        no_args(a)?;
        let stats = s.scan();
        Ok(Outcome::data(stats_json(&stats)))
    });
    r.on(catalog::LIBRARY_THUMBNAILS, |s, a| {
        no_args(a)?;
        let st = s.generate_thumbnails()?;
        let cached = s.thumbs.count().unwrap_or(0);
        Ok(Outcome::data(json!({
            "requested": st.requested,
            "generated": st.generated,
            "skipped": st.skipped,
            "failed": st.failed,
            "bytes_read": st.bytes_read,
            "reads": st.reads,
            "cached": cached,
        })))
    });
    r.on(catalog::LIBRARY_STATUS, |s, a| {
        no_args(a)?;
        Ok(Outcome::data(json!({
            "roots": s.roots,
            "items": s.items.len(),
            "library": s.library.counts().ok().map(|c| json!({
                "roots": c.roots, "present": c.present, "missing": c.missing, "with_metadata": c.with_metadata,
            })),
            "selection": s.selection_json(),
            "last_scan": s.last_scan.as_ref().map(stats_json),
        })))
    });
    let select = |delta: Option<isize>, to_end: Option<bool>| {
        move |s: &mut Session, a: &[String]| {
            no_args(a)?;
            match (delta, to_end) {
                (Some(d), _) => s.step(d),
                (None, Some(false)) => s.select((!s.items.is_empty()).then_some(0)),
                (None, Some(true)) => s.select(s.items.len().checked_sub(1)),
                (None, None) => {}
            }
            Ok(Outcome::data(s.selection_json()))
        }
    };
    r.on(catalog::SELECT_NEXT, select(Some(1), None));
    r.on(catalog::SELECT_PREVIOUS, select(Some(-1), None));
    r.on(catalog::SELECT_FIRST, select(None, Some(false)));
    r.on(catalog::SELECT_LAST, select(None, Some(true)));
    r.on(catalog::SELECT_INDEX, |s, a| {
        let index: usize = match a {
            [i] => i.parse().map_err(|_| CommandError::BadArguments(format!("{i} is not an index")))?,
            _ => return Err(CommandError::BadArguments("expected one index".into())),
        };
        if index >= s.items.len() {
            return Err(CommandError::BadArguments(format!("index {index} is past the last item")));
        }
        s.select(Some(index));
        Ok(Outcome::data(s.selection_json()))
    });
    r.on(catalog::ITEM_RATE, |s, a| {
        let rating: u8 = match a {
            [v] => v.parse().map_err(|_| CommandError::BadArguments(format!("{v} is not a rating 0..=5")))?,
            _ => return Err(CommandError::BadArguments("expected rating 0..=5".into())),
        };
        let Some(idx) = s.selected else {
            return Err(CommandError::Failed("no item selected".into()));
        };
        let sidecar = s.rate_item(idx, rating)?;
        Ok(Outcome::data(json!({
            "index": idx,
            "rating": rating,
            "sidecar": sidecar,
        })))
    });
    r.on(catalog::VIEW_OPEN_SELECTED, |s, a| {
        no_args(a)?;
        if s.selected.is_some() {
            s.viewing = !s.viewing;
            s.revision += 1;
        }
        Ok(Outcome::data(s.selection_json()))
    });
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use mirume_core::Scope;
    use mirume_fsio::LocalFs;
    use std::time::Duration;

    #[test]
    fn every_session_command_has_a_handler() {
        let r = registry();
        for spec in r.specs() {
            assert_eq!(r.has_handler(spec.id.0), spec.scope == Scope::Session, "{}", spec.id);
        }
    }

    #[test]
    fn scans_sorted_and_navigates() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for (name, secs) in [("b.jpg", 300), ("a.mov", 100), ("c.arw", 200), ("c.arw.xmp", 50), ("readme.txt", 1)] {
            let p = root.join(name);
            std::fs::write(&p, name).unwrap();
            let f = std::fs::File::options().write(true).open(&p).unwrap();
            f.set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000 + secs)).unwrap();
        }
        let mut s = Session::new(Arc::new(LocalFs), Arc::new(WriteGate::new()));
        let r = registry();
        let arg = vec![root.to_string_lossy().into_owned()];
        r.run(&mut s, "library.add-folder", &arg).unwrap();
        r.run(&mut s, "library.scan", &[]).unwrap();
        let names: Vec<_> = s.items().iter().map(|i| i.path.file_name().unwrap().to_str().unwrap()).collect();
        assert_eq!(names, ["a.mov", "c.arw", "b.jpg"]);
        assert_eq!(s.last_scan().unwrap().sidecars, 1);
        r.run(&mut s, "select.last", &[]).unwrap();
        r.run(&mut s, "select.next", &[]).unwrap();
        assert_eq!(s.selected(), Some(2));
        r.run(&mut s, "select.previous", &[]).unwrap();
        assert_eq!(s.selected(), Some(1));
        // Adding a folder inside a root is a no-op.
        std::fs::create_dir(root.join("sub")).unwrap();
        let sub = vec![root.join("sub").to_string_lossy().into_owned()];
        assert_eq!(r.run(&mut s, "library.add-folder", &sub).unwrap().data["added"], false);
    }

    fn set_mtime(p: &Path, secs: u64) {
        let f = std::fs::File::options().write(true).open(p).unwrap();
        f.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(secs)).unwrap();
    }

    #[test]
    fn rescans_incrementally_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        let photos = dir.path().join("photos");
        let own = dir.path().join("own");
        std::fs::create_dir_all(photos.join("day1")).unwrap();
        std::fs::create_dir_all(&own).unwrap();
        for i in 0..5u64 {
            let p = photos.join(format!("day1/{i}.jpg"));
            let date = format!("2024:01:0{} 10:00:00", i + 1);
            std::fs::write(&p, mirume_ingest::fixtures::jpeg_with_exif(&date, None, "Make", "Model", 4000, 3000, 1)).unwrap();
            set_mtime(&p, 1_700_000_000 + i);
        }
        let gate = Arc::new(WriteGate::new());
        gate.allow(&own).unwrap();
        let lib_path = own.join("library.sqlite");
        let r = registry();
        let arg = vec![photos.to_string_lossy().into_owned()];
        {
            let lib = Library::open(&lib_path, &gate).unwrap();
            let mut s = Session::with_library(Arc::new(LocalFs), Arc::clone(&gate), lib);
            r.run(&mut s, "library.add-folder", &arg).unwrap();
            let st = s.scan();
            assert_eq!((st.new, st.changed, st.missing, st.metadata_read), (5, 0, 0, 5));
            assert_eq!(s.items()[0].pixel_size, Some((4000, 3000)));
            // Nothing changed: nothing written, nothing read.
            let st = s.scan();
            assert_eq!((st.new, st.changed, st.missing, st.metadata_read, st.bytes_read), (0, 0, 0, 0, 0));
            // The library refuses to be a source, and a source cannot hold it.
            let own_arg = vec![own.to_string_lossy().into_owned()];
            assert!(r.run(&mut s, "library.add-folder", &own_arg).is_err());
        }
        // Change one, remove one, add one; reopen from disk.
        set_mtime(&photos.join("day1/0.jpg"), 1_800_000_000);
        std::fs::remove_file(photos.join("day1/1.jpg")).unwrap();
        std::fs::write(photos.join("day1/new.mov"), mirume_ingest::fixtures::quicktime(1_600_000_000, 600, 600, 1920, 1080, b"avc1", true)).unwrap();
        let lib = Library::open(&lib_path, &gate).unwrap();
        let mut s = Session::with_library(Arc::new(LocalFs), Arc::clone(&gate), lib);
        assert_eq!(s.roots().len(), 1);
        assert_eq!(s.items().len(), 5, "shown from the library before any scan");
        let st = s.scan();
        assert_eq!((st.new, st.changed, st.missing, st.metadata_read), (1, 1, 1, 2));
        assert_eq!(s.items().len(), 5);
        let last = s.items().last().unwrap();
        assert!(last.path.ends_with("day1/0.jpg"), "newest modification date last");
        let c = s.library().counts().unwrap();
        assert_eq!((c.present, c.missing, c.with_metadata), (5, 1, 6));
    }
}
