//! Local library and thumbnail cache location under Application Support
//! (or `--library` / `--memory`). Every on-disk write passes through
//! [`WriteGate`].

use std::path::{Path, PathBuf};
use std::sync::Arc;

use mirume_db::Library;
use mirume_fsio::write::WriteGate;
use mirume_media::ThumbnailStore;

/// Default data folder for the Rust preview app, separate from the Swift app's
/// `Mirume` folder so Swift-era libraries are never touched before M3.
pub fn default_data_dir() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME")?;
        Some(PathBuf::from(home).join("Library/Application Support/Mirume Rust Preview"))
    }
    #[cfg(target_os = "windows")]
    {
        let base = std::env::var_os("LOCALAPPDATA")?;
        Some(PathBuf::from(base).join("Mirume Rust Preview"))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|s| !s.is_empty()) {
            return Some(PathBuf::from(xdg).join("mirume-rust-preview"));
        }
        let home = std::env::var_os("HOME")?;
        Some(PathBuf::from(home).join(".local/share/mirume-rust-preview"))
    }
}

/// Opens `library.sqlite` and `thumbs.sqlite` (or in-memory equivalents when
/// `memory` is true or disk open fails). Returns the library, thumbnail store,
/// and the on-disk `thumbs.sqlite` path when persisted.
pub fn open_storage(
    library_arg: Option<&Path>,
    memory: bool,
    gate: &WriteGate,
) -> (Arc<Library>, Arc<ThumbnailStore>, Option<PathBuf>) {
    if !memory
        && let Some((lib_path, dir)) = resolve_paths(library_arg)
    {
        match open_on_disk(&lib_path, &dir, gate) {
            Ok((lib, thumbs, thumbs_path)) => return (Arc::new(lib), Arc::new(thumbs), Some(thumbs_path)),
            Err(e) => eprintln!("mirume: falling back to in-memory library ({e})"),
        }
    }
    let lib = Library::open_in_memory().unwrap_or_else(|e| panic!("in-memory library: {e}"));
    let thumbs = ThumbnailStore::open_in_memory().unwrap_or_else(|e| panic!("in-memory thumbs: {e}"));
    (Arc::new(lib), Arc::new(thumbs), None)
}

fn resolve_paths(library_arg: Option<&Path>) -> Option<(PathBuf, PathBuf)> {
    match library_arg {
        Some(p) => {
            let dir = match p.parent() {
                Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
                _ => PathBuf::from("."),
            };
            Some((p.to_path_buf(), dir))
        }
        None => {
            let dir = default_data_dir()?;
            Some((dir.join("library.sqlite"), dir))
        }
    }
}

fn open_on_disk(lib_path: &Path, dir: &Path, gate: &WriteGate) -> Result<(Library, ThumbnailStore, PathBuf), String> {
    gate.allow(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if !dir.exists() {
        gate.create_allowed_root(dir).map_err(|e| e.to_string())?;
    }
    let (lib, upgrade) = Library::open_with_upgrade_report(lib_path, gate).map_err(|e| e.to_string())?;
    if let Some(report) = upgrade {
        eprintln!(
            "mirume: upgraded Swift-era library in {:.2} s (backup: {}, log: {})",
            report.seconds,
            report.backup.display(),
            report.log.display(),
        );
    }
    let thumbs_path = dir.join("thumbs.sqlite");
    let thumbs = ThumbnailStore::open(&thumbs_path, gate).map_err(|e| e.to_string())?;
    Ok((lib, thumbs, thumbs_path))
}
