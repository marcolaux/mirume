//! Safe move-to-Trash gate (`TrashGate`), mirroring `Sources/MirumeCoordinator/BinTrash.swift`.
//!
//! Never uses any external `trash` crate and NEVER unlinks/deletes a file when
//! the system Trash is unavailable (e.g. a Trash-less network share). On macOS,
//! moves files exclusively via `NSFileManager::defaultManager().trashItemAtURL_resultingItemURL_error`.
//! Refuses card mounts, protected folders, volume mismatches, and handles
//! companion `.xmp` sidecars safely (only trashing `<stem>.xmp` when no sibling
//! media file still shares `<stem>`).

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};

use crate::volume;

/// One file moved to the Trash, kept for Undo (`put_back`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrashedMove {
    pub original: PathBuf,
    pub trashed: PathBuf,
}

/// One binned item submitted to [`TrashGate::move_to_trash`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrashCandidate {
    pub file_key: i64,
    pub path: PathBuf,
    pub root_path: PathBuf,
    pub expected_volume_id: String,
    /// False for Immich-owned / remote-only placements that this bin must refuse.
    pub is_local_placement: bool,
}

/// One trashed primary media file plus any `.xmp` sidecars moved alongside it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrashedGroup {
    pub file_key: i64,
    pub primary: TrashedMove,
    pub sidecars: Vec<TrashedMove>,
}

/// Result of a [`TrashGate::move_to_trash`] batch.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrashOutcome {
    /// File keys trashed (or already gone from an online matching volume).
    pub forgotten: Vec<i64>,
    /// Originals and sidecars moved to Trash, with their destinations for `put_back`.
    pub moves: Vec<TrashedMove>,
    /// Per-file grouped moves (primary media file + its companion `.xmp` sidecars).
    pub groups: Vec<TrashedGroup>,
    /// Offline roots or volumes without a Trash (file left untouched).
    pub failed: usize,
    /// Refused safety checks: card mount, protected folder, Immich root, or wrong volume.
    pub refused: usize,
}

/// Platform / test backend for moving a single path to Trash and probing its volume ID.
pub trait TrashBackend {
    fn volume_id(&self, path: &Path) -> Option<String>;
    fn trash_item(&self, path: &Path) -> io::Result<PathBuf>;
}

/// Live OS backend: `NSFileManager::trashItemAtURL:resultingItemURL:error:` on
/// macOS, explicit refusal on other platforms (never permanently deletes).
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemTrashBackend;

impl TrashBackend for SystemTrashBackend {
    fn volume_id(&self, path: &Path) -> Option<String> {
        volume::probe(path).ok().map(|v| v.id)
    }

    #[cfg(target_os = "macos")]
    fn trash_item(&self, path: &Path) -> io::Result<PathBuf> {
        macos_trash_item(path)
    }

    #[cfg(not(target_os = "macos"))]
    fn trash_item(&self, _path: &Path) -> io::Result<PathBuf> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "refused: native Trash is unavailable on this platform; files are never permanently deleted",
        ))
    }
}

#[cfg(target_os = "macos")]
fn macos_trash_item(path: &Path) -> io::Result<PathBuf> {
    use objc2::rc::Retained;
    use objc2_foundation::{NSFileManager, NSString, NSURL};

    let path_str = path
        .to_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path is not valid UTF-8"))?;
    let ns_path = NSString::from_str(path_str);
    let url = NSURL::fileURLWithPath(&ns_path);
    let fm = NSFileManager::defaultManager();
    let mut resulting: Option<Retained<NSURL>> = None;
    fm.trashItemAtURL_resultingItemURL_error(&url, Some(&mut resulting)).map_err(|err| {
        let msg = err.localizedDescription().to_string();
        io::Error::other(format!("trashItemAtURL failed (file preserved): {msg}"))
    })?;
    let dest = resulting
        .and_then(|u| u.path())
        .map(|p| PathBuf::from(p.to_string()))
        .ok_or_else(|| io::Error::other("trashItemAtURL did not return resulting Trash path"))?;
    Ok(dest)
}

/// Safe move-to-Trash gate with card, protected-folder, volume-identity, and
/// companion-sidecar guards.
#[derive(Clone, Debug, Default)]
pub struct TrashGate {
    protected_folders: Vec<String>,
    card_volumes: HashSet<String>,
}

impl TrashGate {
    pub fn new(protected_folders: impl IntoIterator<Item = PathBuf>, card_volumes: impl IntoIterator<Item = String>) -> Self {
        let protected_folders = protected_folders.into_iter().map(|p| canonical_lower(&p)).collect();
        let card_volumes = card_volumes.into_iter().collect();
        Self { protected_folders, card_volumes }
    }

    /// Moves each eligible candidate to the system Trash via [`SystemTrashBackend`].
    pub fn move_to_trash(&self, candidates: &[TrashCandidate]) -> TrashOutcome {
        self.move_to_trash_with(candidates, &SystemTrashBackend)
    }

    /// Moves each eligible candidate using a custom [`TrashBackend`] (used by tests
    /// so unit tests never touch the user's real Trash).
    pub fn move_to_trash_with(&self, candidates: &[TrashCandidate], backend: &dyn TrashBackend) -> TrashOutcome {
        let mut outcome = TrashOutcome::default();
        let mut stems_by_folder: HashMap<PathBuf, HashSet<String>> = HashMap::new();
        let mut volume_cache: HashMap<PathBuf, Option<String>> = HashMap::new();

        let mut probe_vol = |folder: &Path| -> Option<String> {
            if let Some(cached) = volume_cache.get(folder) {
                return cached.clone();
            }
            let id = backend.volume_id(folder);
            volume_cache.insert(folder.to_path_buf(), id.clone());
            id
        };

        // Remember `(folder, stem) -> group index` so lone `<stem>.xmp` sidecars
        // attach to their owning `TrashedGroup`.
        let mut group_idx_by_folder_stem: HashMap<(PathBuf, String), usize> = HashMap::new();
        for item in candidates {
            if !item.is_local_placement || is_inside_any(&item.path, &self.protected_folders) {
                outcome.refused += 1;
                continue;
            }
            if !item.root_path.exists() {
                outcome.failed += 1;
                continue;
            }
            let folder = item.path.parent().unwrap_or(&item.root_path);
            let probe_target = if folder.exists() { folder } else { &item.root_path };
            let Some(mounted_vol) = probe_vol(probe_target) else {
                outcome.refused += 1;
                continue;
            };
            if mounted_vol != item.expected_volume_id
                || self.card_volumes.contains(&mounted_vol)
                || has_immich_marker_above(probe_target)
            {
                outcome.refused += 1;
                continue;
            }
            if !item.path.exists() {
                outcome.forgotten.push(item.file_key);
                continue;
            }
            let group_idx = match backend.trash_item(&item.path) {
                Ok(trashed) => {
                    let mv = TrashedMove { original: item.path.clone(), trashed };
                    outcome.moves.push(mv.clone());
                    let idx = outcome.groups.len();
                    outcome.groups.push(TrashedGroup {
                        file_key: item.file_key,
                        primary: mv,
                        sidecars: Vec::new(),
                    });
                    outcome.forgotten.push(item.file_key);
                    idx
                }
                Err(_) => {
                    outcome.failed += 1;
                    continue;
                }
            };

            // `<filename>.xmp` (e.g. `IMG_0001.ARW.xmp`) belongs strictly to this file.
            let mut full_xmp_os = item.path.as_os_str().to_os_string();
            full_xmp_os.push(".xmp");
            let full_xmp = PathBuf::from(full_xmp_os);
            if full_xmp.exists()
                && let Ok(trashed) = backend.trash_item(&full_xmp)
            {
                let mv = TrashedMove { original: full_xmp, trashed };
                outcome.moves.push(mv.clone());
                outcome.groups[group_idx].sidecars.push(mv);
            }

            if let Some(stem) = item.path.file_stem().and_then(|s| s.to_str()) {
                stems_by_folder.entry(folder.to_path_buf()).or_default().insert(stem.to_owned());
                group_idx_by_folder_stem
                    .entry((folder.to_path_buf(), stem.to_lowercase()))
                    .or_insert(group_idx);
            }
        }

        // One directory listing per touched folder: trash `<stem>.xmp` ONLY if no
        // non-XMP sibling media file still shares `<stem>`.
        for (folder, stems) in stems_by_folder {
            let Ok(entries) = std::fs::read_dir(&folder) else { continue };
            let siblings: Vec<String> = entries
                .filter_map(|e| e.ok())
                .filter_map(|e| e.file_name().into_string().ok())
                .collect();

            for stem in stems {
                let stem_lower = stem.to_lowercase();
                let shared = siblings.iter().any(|name| {
                    let p = Path::new(name);
                    let is_xmp = p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("xmp"));
                    if is_xmp {
                        return false;
                    }
                    p.file_stem()
                        .and_then(|s| s.to_str())
                        .is_some_and(|s| s.to_lowercase() == stem_lower)
                });
                if shared {
                    continue;
                }
                let wanted_lower = format!("{stem_lower}.xmp");
                for name in &siblings {
                    if name.to_lowercase() == wanted_lower {
                        let sidecar = folder.join(name);
                        if let Ok(trashed) = backend.trash_item(&sidecar) {
                            let mv = TrashedMove { original: sidecar, trashed };
                            outcome.moves.push(mv.clone());
                            if let Some(&gidx) = group_idx_by_folder_stem.get(&(folder.clone(), stem_lower.clone())) {
                                outcome.groups[gidx].sidecars.push(mv);
                            }
                        }
                    }
                }
            }
        }

        outcome
    }

    /// Undo after [`Self::move_to_trash`]: puts each trashed item back at its
    /// original path unless something now occupies that path. Returns any moves
    /// that could not be restored.
    pub fn put_back(moves: &[TrashedMove]) -> Vec<TrashedMove> {
        let mut failed = Vec::new();
        for mv in moves {
            if mv.original.exists() {
                failed.push(mv.clone());
                continue;
            }
            if std::fs::rename(&mv.trashed, &mv.original).is_err() {
                failed.push(mv.clone());
            }
        }
        failed
    }
}

fn canonical_lower(path: &Path) -> String {
    let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let mut s = resolved.to_string_lossy().into_owned();
    while s.len() > 1 && s.ends_with('/') {
        s.pop();
    }
    s.to_lowercase()
}

fn is_inside_any(path: &Path, protected_lower: &[String]) -> bool {
    let p = canonical_lower(path);
    protected_lower.iter().any(|base| p == *base || p.starts_with(&format!("{base}/")))
}

fn has_immich_marker_above(dir: &Path) -> bool {
    let mut cur = Some(dir);
    let mut hops = 0usize;
    while let Some(d) = cur {
        if hops > 32 {
            break;
        }
        if d.join(".immich").is_file() {
            return true;
        }
        cur = d.parent();
        hops += 1;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempTrashBackend {
        trash_dir: PathBuf,
        vol_id: String,
        fail_trash: bool,
    }

    impl TrashBackend for TempTrashBackend {
        fn volume_id(&self, _path: &Path) -> Option<String> {
            Some(self.vol_id.clone())
        }

        fn trash_item(&self, path: &Path) -> io::Result<PathBuf> {
            if self.fail_trash {
                return Err(io::Error::new(io::ErrorKind::Unsupported, "network share has no Trash"));
            }
            let name = path.file_name().ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
            let dest = self.trash_dir.join(format!("{}-{}", uuid::Uuid::new_v4().hyphenated(), name.to_string_lossy()));
            std::fs::rename(path, &dest)?;
            Ok(dest)
        }
    }

    #[test]
    fn trashes_with_companion_xmp_rules_and_puts_back() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("shoot");
        let trash = dir.path().join("fake-trash");
        std::fs::create_dir_all(&root).expect("mkdir root");
        std::fs::create_dir_all(&trash).expect("mkdir trash");

        // Pair sharing stem `IMG_0001`: ARW + JPG + IMG_0001.xmp + IMG_0001.ARW.xmp
        let arw = root.join("IMG_0001.ARW");
        let jpg = root.join("IMG_0001.JPG");
        let shared_xmp = root.join("IMG_0001.xmp");
        let own_xmp = root.join("IMG_0001.ARW.xmp");
        std::fs::write(&arw, b"raw-bytes").expect("write arw");
        std::fs::write(&jpg, b"jpg-bytes").expect("write jpg");
        std::fs::write(&shared_xmp, b"<xmp>shared</xmp>").expect("write shared xmp");
        std::fs::write(&own_xmp, b"<xmp>own</xmp>").expect("write own xmp");

        // Lone file `IMG_0002.ARW` + `IMG_0002.xmp`
        let lone = root.join("IMG_0002.ARW");
        let lone_xmp = root.join("IMG_0002.xmp");
        std::fs::write(&lone, b"lone-raw").expect("write lone");
        std::fs::write(&lone_xmp, b"<xmp>lone</xmp>").expect("write lone xmp");

        let backend = TempTrashBackend { trash_dir: trash, vol_id: "VOL-1".into(), fail_trash: false };
        let gate = TrashGate::new([], []);

        let out = gate.move_to_trash_with(
            &[
                TrashCandidate {
                    file_key: 1,
                    path: arw.clone(),
                    root_path: root.clone(),
                    expected_volume_id: "VOL-1".into(),
                    is_local_placement: true,
                },
                TrashCandidate {
                    file_key: 2,
                    path: lone.clone(),
                    root_path: root.clone(),
                    expected_volume_id: "VOL-1".into(),
                    is_local_placement: true,
                },
            ],
            &backend,
        );

        assert_eq!(out.forgotten, vec![1, 2]);
        assert_eq!(out.refused, 0);
        assert_eq!(out.failed, 0);
        assert!(!arw.exists());
        assert!(!own_xmp.exists());
        assert!(jpg.exists(), "sibling JPG must stay untouched");
        assert!(shared_xmp.exists(), "shared <stem>.xmp must stay while sibling JPG exists");
        assert!(!lone.exists());
        assert!(!lone_xmp.exists(), "lone <stem>.xmp must be trashed when no sibling remains");

        // Undo via put_back restores everything cleanly.
        let remaining = TrashGate::put_back(&out.moves);
        assert!(remaining.is_empty());
        assert_eq!(std::fs::read(&arw).expect("read arw"), b"raw-bytes");
        assert_eq!(std::fs::read(&own_xmp).expect("read own"), b"<xmp>own</xmp>");
        assert_eq!(std::fs::read(&lone).expect("read lone"), b"lone-raw");
        assert_eq!(std::fs::read(&lone_xmp).expect("read lone xmp"), b"<xmp>lone</xmp>");
    }

    #[test]
    fn refuses_cards_protected_folders_volume_mismatch_and_trashless_shares() {
        let dir = tempfile::tempdir().expect("tempdir");
        let protected = dir.path().join("immich");
        let card = dir.path().join("card");
        let normal = dir.path().join("normal");
        let trash = dir.path().join("fake-trash");
        for d in [&protected, &card, &normal, &trash] {
            std::fs::create_dir_all(d).expect("mkdir");
        }
        let f_prot = protected.join("a.jpg");
        let f_card = card.join("b.jpg");
        let f_norm = normal.join("c.jpg");
        for f in [&f_prot, &f_card, &f_norm] {
            std::fs::write(f, b"precious").expect("write");
        }

        let gate = TrashGate::new([protected.clone()], ["CARD-VOL".into()]);
        let card_backend = TempTrashBackend { trash_dir: trash.clone(), vol_id: "CARD-VOL".into(), fail_trash: false };
        let res_card = gate.move_to_trash_with(
            &[
                TrashCandidate {
                    file_key: 10,
                    path: f_prot.clone(),
                    root_path: protected.clone(),
                    expected_volume_id: "CARD-VOL".into(),
                    is_local_placement: true,
                },
                TrashCandidate {
                    file_key: 11,
                    path: f_card.clone(),
                    root_path: card.clone(),
                    expected_volume_id: "CARD-VOL".into(),
                    is_local_placement: true,
                },
            ],
            &card_backend,
        );
        assert_eq!(res_card.refused, 2);
        assert!(f_prot.exists() && f_card.exists());

        // Trash-less share fails without deleting the original.
        let no_trash = TempTrashBackend { trash_dir: trash, vol_id: "NAS-1".into(), fail_trash: true };
        let res_nas = gate.move_to_trash_with(
            &[TrashCandidate {
                file_key: 12,
                path: f_norm.clone(),
                root_path: normal.clone(),
                expected_volume_id: "NAS-1".into(),
                is_local_placement: true,
            }],
            &no_trash,
        );
        assert_eq!(res_nas.failed, 1);
        assert!(res_nas.forgotten.is_empty());
        assert_eq!(std::fs::read(&f_norm).expect("read"), b"precious");
    }
}
