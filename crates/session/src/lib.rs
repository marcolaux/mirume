//! The session: what a window shows, independent of any window.
//!
//! Every [`Scope::Session`](mirume_core::Scope::Session) command has its
//! handler here, so the app, the headless runner (`mirume-cli`) and the tests
//! drive exactly the same code.
//!
//! M0 keeps the items in memory and reads only the first bytes of each file
//! (a stand-in for Pass B). M1 replaces both with `ingest` and `db`.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use mirume_core::{CommandError, MediaKind, Outcome, Registry, catalog};
use mirume_fsio::write::WriteGate;
use mirume_fsio::{SourceFs, walk};
use serde_json::json;

/// How many bytes the M0 scan reads from the start of each file, standing in
/// for Pass B's metadata read.
pub const HEAD_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug)]
pub struct Item {
    pub path: PathBuf,
    pub kind: MediaKind,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

#[derive(Clone, Debug, Default)]
pub struct ScanStats {
    pub files_seen: usize,
    pub items: usize,
    pub sidecars: usize,
    pub unreadable_dirs: usize,
    pub unreadable_files: usize,
    pub bytes_read: u64,
    pub seconds: f64,
}

pub struct Session {
    fs: Arc<dyn SourceFs>,
    gate: Arc<WriteGate>,
    roots: Vec<PathBuf>,
    items: Vec<Item>,
    selected: Option<usize>,
    viewing: bool,
    last_scan: Option<ScanStats>,
    /// Bumped on every change, so a UI knows when to rebuild.
    revision: u64,
}

impl Session {
    pub fn new(fs: Arc<dyn SourceFs>, gate: Arc<WriteGate>) -> Self {
        Self { fs, gate, roots: Vec::new(), items: Vec::new(), selected: None, viewing: false, last_scan: None, revision: 0 }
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
        // A new root that holds existing ones replaces them.
        self.roots.retain(|r| !r.starts_with(&folder));
        // Protect before anything else touches it: nothing below may be written.
        self.gate.protect(&folder).map_err(|e| CommandError::Failed(e.to_string()))?;
        self.roots.push(folder);
        self.revision += 1;
        Ok(true)
    }

    fn remove_folder(&mut self, folder: &Path) -> bool {
        let folder = folder.canonicalize().unwrap_or_else(|_| folder.to_path_buf());
        let before = self.roots.len();
        self.roots.retain(|r| *r != folder);
        let removed = self.roots.len() != before;
        if removed {
            self.items.retain(|i| !i.path.starts_with(&folder));
            self.selected = None;
            self.revision += 1;
        }
        removed
    }

    /// Lists every root, keeps media items sorted by modification date, and
    /// reads the head of each file.
    pub fn scan(&mut self) -> ScanStats {
        let t0 = Instant::now();
        let mut stats = ScanStats::default();
        let mut items = Vec::new();
        let mut buf = vec![0u8; HEAD_BYTES];
        for root in &self.roots {
            let (found, unreadable) = match walk(self.fs.as_ref(), root) {
                Ok(r) => r,
                Err(_) => {
                    stats.unreadable_dirs += 1;
                    continue;
                }
            };
            stats.unreadable_dirs += unreadable;
            stats.files_seen += found.len();
            for f in found {
                let Some(kind) = f.path.file_name().and_then(|n| n.to_str()).and_then(MediaKind::from_name) else {
                    continue;
                };
                match read_head(self.fs.as_ref(), &f.path, &mut buf) {
                    Ok(n) => stats.bytes_read += n as u64,
                    Err(_) => {
                        stats.unreadable_files += 1;
                        continue;
                    }
                }
                if kind.is_item() {
                    items.push(Item { path: f.path, kind, size: f.size, modified: f.modified });
                } else {
                    stats.sidecars += 1;
                }
            }
        }
        // Oldest first by modification date; the path breaks ties so the order is stable.
        items.sort_by(|a, b| a.modified.cmp(&b.modified).then_with(|| a.path.cmp(&b.path)));
        let previous = self.selected.and_then(|i| self.items.get(i)).map(|i| i.path.clone());
        self.items = items;
        self.selected = previous.and_then(|p| self.items.iter().position(|i| i.path == p));
        stats.items = self.items.len();
        stats.seconds = t0.elapsed().as_secs_f64();
        self.last_scan = Some(stats.clone());
        self.revision += 1;
        stats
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

fn read_head(fs: &dyn SourceFs, path: &Path, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut file = fs.open(path)?;
    let mut total = 0;
    while total < buf.len() {
        let n = file.read(&mut buf[total..])?;
        if n == 0 {
            break;
        }
        total += n;
    }
    Ok(total)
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
        "bytes_read": s.bytes_read,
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
        let removed = s.remove_folder(&one_path(a)?);
        Ok(Outcome::data(json!({ "removed": removed, "roots": s.roots.len() })))
    });
    r.on(catalog::LIBRARY_SCAN, |s, a| {
        no_args(a)?;
        let stats = s.scan();
        Ok(Outcome::data(stats_json(&stats)))
    });
    r.on(catalog::LIBRARY_STATUS, |s, a| {
        no_args(a)?;
        Ok(Outcome::data(json!({
            "roots": s.roots,
            "items": s.items.len(),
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
}
