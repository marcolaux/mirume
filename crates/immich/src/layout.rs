//! Immich server storage layout, preview file location, scanned-root coverage,
//! and initial monthly sync window planner.
//!
//! Mirrors `ImmichLayout.swift`, `ImmichPreviewLocator.swift`,
//! `ScannedRootCoverage.swift`, and `ImmichSyncPlanner.swift`.

use std::path::{Path, PathBuf};

use crate::dto::{civil_from_days, days_from_civil};

/// The server's `UPLOAD_LOCATION` and the asset owner's subfolder beneath it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaRoot {
    /// The server's `UPLOAD_LOCATION`, e.g. `"/data"` or `"/usr/src/app/upload"`.
    pub root: String,
    /// The owner's folder relative to `root`: `"upload/<userID>"` or `"library/<label>"`.
    pub own_folder: String,
}

/// Immich storage layout helpers.
pub struct ImmichLayout;

impl ImmichLayout {
    /// Extracts the media root and owner subfolder from an internal asset's `originalPath`.
    pub fn media_root_from_original_path(path: &str, owner_id: &str) -> Option<MediaRoot> {
        let upload_marker = format!("/upload/{owner_id}/");
        if let Some(pos) = path.rfind(&upload_marker) {
            let root = if pos == 0 { "/" } else { &path[..pos] };
            return Some(MediaRoot {
                root: root.to_owned(),
                own_folder: format!("upload/{owner_id}"),
            });
        }
        if let Some(pos) = path.rfind("/library/") {
            let rest = &path[pos + "/library/".len()..];
            let slash = rest.find('/')?;
            let label = &rest[..slash];
            if label.is_empty() {
                return None;
            }
            let root = if pos == 0 { "/" } else { &path[..pos] };
            return Some(MediaRoot {
                root: root.to_owned(),
                own_folder: format!("library/{label}"),
            });
        }
        None
    }

    /// Resolves the local Immich media root for a folder the user picked:
    /// either the root itself (containing `upload/`, `thumbs/`, or `library/`),
    /// or its `upload/` subfolder (returning its parent).
    pub fn local_media_root<F>(picked: &str, mut is_directory: F) -> Option<String>
    where
        F: FnMut(&str) -> bool,
    {
        let folder = trim_trailing_slashes(picked);
        let join = |sub: &str| {
            if folder == "/" { format!("/{sub}") } else { format!("{folder}/{sub}") }
        };
        if is_directory(&join("upload")) || is_directory(&join("thumbs")) || is_directory(&join("library")) {
            return Some(folder.to_owned());
        }
        if Path::new(folder).file_name().and_then(|n| n.to_str()) == Some("upload") {
            let parent = Path::new(folder)
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .filter(|p| !p.is_empty())
                .unwrap_or_else(|| "/".to_owned());
            return Some(parent);
        }
        None
    }

    /// Deepest directory common to every path, by whole path components.
    pub fn common_directory(paths: &[&str]) -> Option<String> {
        let first = *paths.first()?;
        let mut common: Vec<&str> = first.split('/').filter(|c| !c.is_empty()).collect();
        if common.is_empty() {
            return None;
        }
        common.pop();
        if common.is_empty() {
            return None;
        }
        for path in &paths[1..] {
            let mut comps: Vec<&str> = path.split('/').filter(|c| !c.is_empty()).collect();
            comps.pop();
            let shared = common.iter().zip(comps.iter()).take_while(|(a, b)| a == b).count();
            common.truncate(shared);
            if common.is_empty() {
                return None;
            }
        }
        Some(format!("/{}", common.join("/")))
    }
}

/// Locates Immich's pre-rendered 1440px preview on a mounted media root:
/// `<mount>/thumbs/<ownerId>/<id[0..2]>/<id[2..4]>/<id>_preview.<ext>`.
pub struct ImmichPreviewLocator;

impl ImmichPreviewLocator {
    /// Candidate preview paths on a mounted NAS media root, most likely first (`jpeg`, `webp`).
    pub fn candidates(media_root_local: &str, owner_id: &str, asset_id: &str) -> Vec<PathBuf> {
        if owner_id.is_empty() || asset_id.len() < 4 || !asset_id.is_ascii() {
            return Vec::new();
        }
        let first = &asset_id[0..2];
        let second = &asset_id[2..4];
        let dir = Path::new(trim_trailing_slashes(media_root_local))
            .join("thumbs")
            .join(owner_id)
            .join(first)
            .join(second);
        ["jpeg", "webp"]
            .into_iter()
            .map(|ext| dir.join(format!("{asset_id}_preview.{ext}")))
            .collect()
    }
}

/// Whether the library's scanned roots reach a local folder, and how completely.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoverageState {
    /// Some scanned root equals or is an ancestor of the folder.
    Covered,
    /// Some scanned root lies strictly inside the folder (and no root covers it).
    Partially,
    /// No scanned root touches the folder.
    NotCovered,
}

pub struct ScannedRootCoverage;

impl ScannedRootCoverage {
    /// Evaluates coverage of `folder_path` against `root_paths` by whole components.
    pub fn state(folder_path: &str, root_paths: &[String]) -> CoverageState {
        let folder = trim_trailing_slashes(folder_path);
        let folder_prefix = if folder == "/" { "/".to_owned() } else { format!("{folder}/") };
        let mut partial = false;
        for raw_root in root_paths {
            let root = trim_trailing_slashes(raw_root);
            let root_prefix = if root == "/" { "/".to_owned() } else { format!("{root}/") };
            if root == folder || folder.starts_with(&root_prefix) {
                return CoverageState::Covered;
            }
            if root.starts_with(&folder_prefix) {
                partial = true;
            }
        }
        if partial { CoverageState::Partially } else { CoverageState::NotCovered }
    }
}

/// Plans non-overlapping UTC calendar-month windows for initial asset sync, newest first.
pub struct ImmichSyncPlanner;

impl ImmichSyncPlanner {
    /// Returns `[start_unix, end_unix]` UTC month windows covering `[oldest_unix, newest_unix]`,
    /// ordered newest first. Each window ends 1 ms before the next month starts.
    pub fn initial_windows(newest_unix: f64, oldest_unix: f64) -> Vec<(f64, f64)> {
        if !newest_unix.is_finite() || !oldest_unix.is_finite() || newest_unix < oldest_unix {
            return Vec::new();
        }
        let newest_days = (newest_unix.floor() as i64).div_euclid(86_400);
        let oldest_days = (oldest_unix.floor() as i64).div_euclid(86_400);
        let (mut y, mut m, _) = civil_from_days(newest_days);
        let (oy, om, _) = civil_from_days(oldest_days);

        let mut windows = Vec::new();
        while (y, m) >= (oy, om) {
            let start_days = days_from_civil(y, m, 1);
            let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
            let next_days = days_from_civil(ny, nm, 1);
            let start_s = (start_days * 86_400) as f64;
            let end_s = (next_days * 86_400) as f64 - 0.001;
            windows.push((start_s, end_s));
            if m == 1 {
                y -= 1;
                m = 12;
            } else {
                m -= 1;
            }
        }
        windows
    }
}

pub(crate) fn trim_trailing_slashes(path: &str) -> &str {
    let mut s = path;
    while s.len() > 1 && s.ends_with('/') {
        s = &s[..s.len() - 1];
    }
    s
}
