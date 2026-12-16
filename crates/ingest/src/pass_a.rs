//! Pass A: list a root and classify every file by its extension.
//!
//! One bulk directory read per folder (`SourceFs::list_dir`), several folders
//! in flight at once (a NAS is latency bound), no file opened. Hidden entries
//! are skipped, symlinks are not followed, package bundles are not entered,
//! and excluded folders (our own export folders, `.mirume-team`) are never
//! entered. An unreadable folder is counted, never fatal, except the root.
//!
//! Names that are not UTF-8 cannot be stored in the library's TEXT columns and
//! are counted as `unrepresentable` instead of listed. macOS and Windows
//! names are always Unicode; only Linux can produce them (decision for M1,
//! revisit with the Linux beta).

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use mirume_core::{MediaKind, ObservedFile};
use mirume_fsio::{EntryKind, SourceFs};
use unicode_normalization::UnicodeNormalization;

use crate::scheduler::CancelToken;

#[derive(Clone, Debug)]
pub struct ListOptions {
    /// Folders listed at once. A local disk gains little past the cores; a
    /// NAS wants more, because each listing waits on a round trip.
    pub threads: usize,
    /// Absolute folders never entered.
    pub excluded: Vec<PathBuf>,
    /// Files per batch handed to the sink.
    pub batch: usize,
    /// For a partial root: the only paths, relative to the root, to list. A
    /// named folder is walked whole. Only the folders holding these names are
    /// read, so three files dropped from a 4,000-file card list one folder and
    /// never walk the card. `None` lists the whole tree.
    pub selection: Option<Vec<String>>,
}

impl Default for ListOptions {
    fn default() -> Self {
        Self { threads: 8, excluded: Vec::new(), batch: 2048, selection: None }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ListStats {
    pub dirs: u64,
    pub files_seen: u64,
    pub items: u64,
    pub sidecars: u64,
    pub other: u64,
    pub hidden_skipped: u64,
    pub symlinks_skipped: u64,
    pub packages_skipped: u64,
    pub unrepresentable: u64,
    pub unreadable_dirs: u64,
    /// NFC-normalized relative paths of `.xmp` sidecar files observed during Pass A,
    /// so callers only open sidecars that actually exist (no O(N) NAS probes).
    pub xmp_rel_paths: Vec<String>,
}

/// Folder extensions that are bundles (an app's own document), never entered.
const PACKAGES: &[&str] = &[
    "app", "bundle", "framework", "photoslibrary", "photolibrary", "aplibrary", "migratedphotolibrary", "fcpbundle",
    "fcpxml", "lrdata", "cosessiondb", "imovielibrary", "tvlibrary", "musiclibrary", "rtfd", "pages", "numbers", "key",
    "sparsebundle", "dvdmedia", "xcodeproj", "xcworkspace",
];

fn is_package(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, e)| PACKAGES.iter().any(|p| p.eq_ignore_ascii_case(e)))
}

/// A folder to list, its path relative to the root, and, for a partial root,
/// the only entry names in it to keep.
type DirJob = (PathBuf, String, Option<Arc<HashSet<String>>>);

struct Queue {
    dirs: VecDeque<DirJob>,
    /// Folders taken but not finished; the walk ends when this and the queue are empty.
    busy: usize,
    root_error: Option<std::io::Error>,
}

/// Lists every file under `root`. The sink receives batches on the calling
/// thread, in no particular order (folders are listed in parallel). Returns an
/// error only if the root itself cannot be listed.
pub fn list_root(
    fs: Arc<dyn SourceFs>,
    root: &Path,
    options: &ListOptions,
    sink: impl FnMut(Vec<ObservedFile>),
) -> std::io::Result<ListStats> {
    let (stats, _) = list_root_cancellable(fs, root, options, None, sink)?;
    Ok(stats)
}

/// Like [`list_root`], but cooperatively aborts in-flight directory walks when
/// `token` is cancelled, returning `(stats_so_far, was_cancelled)`.
pub fn list_root_cancellable(
    fs: Arc<dyn SourceFs>,
    root: &Path,
    options: &ListOptions,
    token: Option<&crate::scheduler::CancelToken>,
    mut sink: impl FnMut(Vec<ObservedFile>),
) -> std::io::Result<(ListStats, bool)> {
    if token.is_some_and(CancelToken::is_cancelled) {
        return Ok((ListStats::default(), true));
    }
    let shared = Arc::new((
        Mutex::new(Queue { dirs: initial_dirs(root, options.selection.as_deref()), busy: 0, root_error: None }),
        Condvar::new(),
    ));
    let (tx, rx) = mpsc::sync_channel::<(Vec<ObservedFile>, ListStats)>(64);
    let excluded_nfc: Arc<Vec<String>> = Arc::new(
        options
            .excluded
            .iter()
            .map(|p| p.to_string_lossy().nfc().collect::<String>())
            .collect(),
    );
    let threads = options.threads.max(1);
    let mut handles = Vec::with_capacity(threads);
    for _ in 0..threads {
        let shared = Arc::clone(&shared);
        let fs = Arc::clone(&fs);
        let tx = tx.clone();
        let excluded = options.excluded.clone();
        let excluded_nfc = Arc::clone(&excluded_nfc);
        let batch = options.batch.max(1);
        let root = root.to_path_buf();
        let worker_token = token.cloned();
        handles.push(std::thread::spawn(move || {
            worker(&*fs, &root, &shared, &tx, &excluded, &excluded_nfc, batch, worker_token.as_ref());
        }));
    }
    drop(tx);
    let mut stats = ListStats::default();
    for (files, s) in rx {
        add(&mut stats, s);
        if !files.is_empty() && !token.is_some_and(CancelToken::is_cancelled) {
            sink(files);
        }
    }
    for h in handles {
        let _ = h.join();
    }
    let (lock, _) = &*shared;
    let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(e) = q.root_error.take() {
        return Err(e);
    }
    let cancelled = token.is_some_and(CancelToken::is_cancelled);
    Ok((stats, cancelled))
}

/// The folders a listing starts from: the root itself, or for a partial root
/// each folder that holds a selected name, keeping only those names.
fn initial_dirs(root: &Path, selection: Option<&[String]>) -> VecDeque<DirJob> {
    let Some(selection) = selection else {
        return VecDeque::from([(root.to_path_buf(), String::new(), None)]);
    };
    let clean: HashSet<String> = selection
        .iter()
        .map(|rel| rel.replace('\\', "/").trim_matches('/').nfc().collect::<String>())
        .filter(|rel| !rel.is_empty() && !rel.split('/').any(|c| c.is_empty() || c == "." || c == ".."))
        .collect();
    let mut by_parent: BTreeMap<String, HashSet<String>> = BTreeMap::new();
    for rel in &clean {
        // A path inside a selected folder is already read by that folder's
        // walk; listing it again would report it twice.
        let inside_selected = rel.match_indices('/').any(|(i, _)| clean.contains(&rel[..i]));
        if inside_selected {
            continue;
        }
        let (parent, name) = rel.rsplit_once('/').unwrap_or(("", rel.as_str()));
        by_parent.entry(parent.to_owned()).or_default().insert(name.to_owned());
    }
    by_parent
        .into_iter()
        .map(|(parent, names)| {
            let dir = if parent.is_empty() { root.to_path_buf() } else { root.join(&parent) };
            (dir, parent, Some(Arc::new(names)))
        })
        .collect()
}

fn add(a: &mut ListStats, b: ListStats) {
    a.dirs += b.dirs;
    a.files_seen += b.files_seen;
    a.items += b.items;
    a.sidecars += b.sidecars;
    a.other += b.other;
    a.hidden_skipped += b.hidden_skipped;
    a.symlinks_skipped += b.symlinks_skipped;
    a.packages_skipped += b.packages_skipped;
    a.unrepresentable += b.unrepresentable;
    a.unreadable_dirs += b.unreadable_dirs;
    a.xmp_rel_paths.extend(b.xmp_rel_paths);
}

#[allow(clippy::too_many_arguments)]
fn worker(
    fs: &dyn SourceFs,
    root: &Path,
    shared: &(Mutex<Queue>, Condvar),
    tx: &mpsc::SyncSender<(Vec<ObservedFile>, ListStats)>,
    excluded: &[PathBuf],
    excluded_nfc: &[String],
    batch: usize,
    token: Option<&CancelToken>,
) {
    let is_cancelled = || token.is_some_and(CancelToken::is_cancelled);
    let (lock, cvar) = shared;
    let mut out = Vec::with_capacity(batch);
    let mut stats = ListStats::default();
    loop {
        let (dir, rel, only) = {
            let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if is_cancelled() {
                    q.dirs.clear();
                    cvar.notify_all();
                    drop(q);
                    if stats != ListStats::default() {
                        let _ = tx.send((Vec::new(), stats));
                    }
                    return;
                }
                if let Some(d) = q.dirs.pop_front() {
                    q.busy += 1;
                    break d;
                }
                if q.busy == 0 {
                    cvar.notify_all();
                    drop(q);
                    let _ = tx.send((std::mem::take(&mut out), stats));
                    return;
                }
                q = cvar.wait(q).unwrap_or_else(|e| e.into_inner());
            }
        };
        let mut subdirs = Vec::new();
        let mut cancelled_in_dir = false;
        match fs.list_dir(&dir) {
            Ok(entries) => {
                stats.dirs += 1;
                for (idx, e) in entries.into_iter().enumerate() {
                    if (idx & 63) == 0 && is_cancelled() {
                        cancelled_in_dir = true;
                        subdirs.clear();
                        break;
                    }
                    let bytes = e.name.as_encoded_bytes();
                    if bytes.first() == Some(&b'.') {
                        stats.hidden_skipped += 1;
                        continue;
                    }
                    let Some(name) = e.name.to_str() else {
                        stats.unrepresentable += 1;
                        continue;
                    };
                    let name: String = name.nfc().collect();
                    let child_rel = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
                    if let Some(only) = &only
                        && !only.contains(&name)
                    {
                        // A partial root keeps the sidecars beside its names: the
                        // `.xmp` reader only opens one that matches a kept file.
                        if e.kind == EntryKind::File
                            && name.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("xmp"))
                        {
                            stats.xmp_rel_paths.push(child_rel);
                        }
                        continue;
                    }
                    match e.kind {
                        EntryKind::Dir => {
                            let path = dir.join(&e.name);
                            if is_package(&name) {
                                stats.packages_skipped += 1;
                            } else {
                                let is_excl = excluded.contains(&path)
                                    || (!excluded_nfc.is_empty() && {
                                        let nfc_path: String = path.to_string_lossy().nfc().collect();
                                        excluded_nfc.contains(&nfc_path)
                                    });
                                if !is_excl {
                                    subdirs.push((path, child_rel, None));
                                }
                            }
                        }
                        EntryKind::File => {
                            stats.files_seen += 1;
                            match MediaKind::from_name(&name) {
                                Some(MediaKind::Sidecar) => {
                                    stats.sidecars += 1;
                                    if name.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("xmp")) {
                                        stats.xmp_rel_paths.push(child_rel);
                                    }
                                }
                                Some(kind) => {
                                    stats.items += 1;
                                    out.push(ObservedFile { rel: child_rel, kind, size: e.size, modified: e.modified.map(epoch) });
                                }
                                None => stats.other += 1,
                            }
                        }
                        EntryKind::Symlink => stats.symlinks_skipped += 1,
                        EntryKind::Other => {}
                    }
                }
            }
            Err(e) => {
                if dir == root {
                    lock.lock().unwrap_or_else(|p| p.into_inner()).root_error = Some(e);
                } else {
                    stats.unreadable_dirs += 1;
                }
            }
        }
        if cancelled_in_dir || is_cancelled() {
            subdirs.clear();
            let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
            q.busy -= 1;
            q.dirs.clear();
            cvar.notify_all();
            drop(q);
            if stats != ListStats::default() {
                let _ = tx.send((Vec::new(), stats));
            }
            return;
        }
        let send_failed = out.len() >= batch
            && tx.send((std::mem::take(&mut out), std::mem::take(&mut stats))).is_err();
        let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
        q.busy -= 1;
        if send_failed || is_cancelled() {
            q.dirs.clear();
            cvar.notify_all();
            drop(q);
            if !send_failed && stats != ListStats::default() {
                let _ = tx.send((Vec::new(), stats));
            }
            return;
        }
        q.dirs.extend(subdirs);
        cvar.notify_all();
    }
}

/// Seconds since 1970 as the library stores them.
pub fn epoch(t: SystemTime) -> f64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs_f64(),
        Err(e) => -e.duration().as_secs_f64(),
    }
}

/// Lists a root on the current thread and returns everything at once (tests
/// and small folders).
pub fn list_all(fs: Arc<dyn SourceFs>, root: &Path, options: &ListOptions) -> std::io::Result<(Vec<ObservedFile>, ListStats, f64)> {
    let t0 = Instant::now();
    let mut all = Vec::new();
    let stats = list_root(fs, root, options, |b| all.extend(b))?;
    all.sort_by(|a, b| a.rel.cmp(&b.rel));
    Ok((all, stats, t0.elapsed().as_secs_f64()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mirume_fsio::LocalFs;

    #[test]
    fn lists_nested_in_parallel() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for d in 0..20 {
            let sub = root.join(format!("d{d}/e"));
            std::fs::create_dir_all(&sub).unwrap();
            for f in 0..30 {
                std::fs::write(sub.join(format!("{f}.JPG")), b"x").unwrap();
            }
            std::fs::write(sub.join("a.arw.xmp"), b"x").unwrap();
            std::fs::write(sub.join("notes.txt"), b"x").unwrap();
        }
        std::fs::create_dir_all(root.join("Lib.photoslibrary/originals")).unwrap();
        std::fs::write(root.join("Lib.photoslibrary/originals/x.jpg"), b"x").unwrap();
        std::fs::create_dir_all(root.join("export")).unwrap();
        std::fs::write(root.join("export/y.jpg"), b"x").unwrap();
        std::fs::write(root.join(".hidden.jpg"), b"x").unwrap();
        // NFD on disk, NFC in the listing.
        std::fs::write(root.join("A\u{0308}.mov"), b"x").unwrap();
        let opts = ListOptions { threads: 4, excluded: vec![root.join("export")], batch: 7, selection: None };
        let (all, stats, _) = list_all(Arc::new(LocalFs), root, &opts).unwrap();
        assert_eq!(stats.items, 601);
        assert_eq!(all.len(), 601);
        assert_eq!(stats.sidecars, 20);
        assert_eq!(stats.other, 20);
        assert_eq!(stats.packages_skipped, 1);
        assert_eq!(stats.hidden_skipped, 1);
        assert!(all.iter().any(|l| l.rel == "\u{00C4}.mov" && l.kind == MediaKind::Video));
        assert!(all.iter().any(|l| l.rel == "d3/e/7.JPG" && l.extension() == "jpg"));
        assert!(!all.iter().any(|l| l.rel.starts_with("export")));
    }

    #[test]
    fn a_missing_root_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let r = list_root(Arc::new(LocalFs), &dir.path().join("nope"), &ListOptions::default(), |_| {});
        assert!(r.is_err());
    }

    #[test]
    fn list_root_cancellable_exits_promptly_before_and_during_walk() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for d in 0..24 {
            let sub = root.join(format!("dir_{d}/nested"));
            std::fs::create_dir_all(&sub).unwrap();
            for f in 0..120 {
                std::fs::write(sub.join(format!("img_{f:03}.JPG")), b"x").unwrap();
            }
        }
        let opts = ListOptions { threads: 8, excluded: Vec::new(), batch: 1, selection: None };

        // 1. Pre-cancelled token exits immediately without calling sink.
        let pre_cancelled = CancelToken::new();
        pre_cancelled.cancel();
        let mut pre_seen = 0usize;
        let (pre_stats, was_cancelled) =
            list_root_cancellable(Arc::new(LocalFs), root, &opts, Some(&pre_cancelled), |b| {
                pre_seen += b.len();
            })
            .unwrap();
        assert!(was_cancelled);
        assert_eq!(pre_seen, 0);
        assert_eq!(pre_stats, ListStats::default());

        // 2. Cancelled inside the sink callback on the very first batch (even with batch=1
        //    and 8 worker threads pushing into sync_channel): must drain cleanly without deadlocking.
        let mid_token = CancelToken::new();
        let mut mid_batches = 0usize;
        let mut mid_seen = 0usize;
        let (_mid_stats, mid_was_cancelled) =
            list_root_cancellable(Arc::new(LocalFs), root, &opts, Some(&mid_token), |b| {
                mid_batches += 1;
                mid_seen += b.len();
                mid_token.cancel();
            })
            .unwrap();
        assert!(mid_was_cancelled);
        assert_eq!(mid_batches, 1, "sink must not be invoked again once cancelled");
        assert!(mid_seen < 24 * 120, "walk must abort early instead of listing all files");
    }

    #[test]
    fn a_selection_lists_only_its_names() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for f in 0..50 {
            std::fs::write(root.join(format!("IMG_{f:04}.JPG")), b"x").unwrap();
        }
        std::fs::write(root.join("IMG_0003.JPG.xmp"), b"x").unwrap();
        std::fs::create_dir_all(root.join("sub/deep")).unwrap();
        std::fs::write(root.join("sub/a.ARW"), b"x").unwrap();
        std::fs::write(root.join("sub/b.ARW"), b"x").unwrap();
        std::fs::write(root.join("sub/deep/c.mov"), b"x").unwrap();
        std::fs::create_dir_all(root.join("whole/inner")).unwrap();
        std::fs::write(root.join("whole/d.jpg"), b"x").unwrap();
        std::fs::write(root.join("whole/inner/e.jpg"), b"x").unwrap();
        // NFD on disk; the selection names it in NFC.
        std::fs::write(root.join("A\u{0308}.mov"), b"x").unwrap();

        let selection = ["IMG_0003.JPG", "sub/b.ARW", "whole", "whole/d.jpg", "\u{00C4}.mov", "gone.jpg", "../x.jpg"];
        let opts = ListOptions {
            threads: 4,
            excluded: Vec::new(),
            batch: 3,
            selection: Some(selection.iter().map(|s| (*s).to_owned()).collect()),
        };
        let (all, stats, _) = list_all(Arc::new(LocalFs), root, &opts).unwrap();
        let mut rels: Vec<_> = all.iter().map(|f| f.rel.as_str()).collect();
        rels.sort_unstable();
        // `whole/d.jpg` comes once, from the walk of `whole`, not again from its own entry.
        assert_eq!(rels, ["IMG_0003.JPG", "sub/b.ARW", "whole/d.jpg", "whole/inner/e.jpg", "\u{00C4}.mov"]);
        assert_eq!(stats.xmp_rel_paths, ["IMG_0003.JPG.xmp"]);
        assert_eq!(stats.unreadable_dirs, 0);
    }

    #[test]
    fn a_selection_in_a_missing_subfolder_is_unreadable_not_fatal() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.jpg"), b"x").unwrap();
        let opts = ListOptions { selection: Some(vec!["a.jpg".into(), "gone/b.jpg".into()]), ..ListOptions::default() };
        let (all, stats, _) = list_all(Arc::new(LocalFs), dir.path(), &opts).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(stats.unreadable_dirs, 1, "an unreadable folder keeps the scan from marking anything missing");
    }
}
