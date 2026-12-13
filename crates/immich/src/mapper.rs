//! External Libraries path mapping (NFC/NFD normalized) and `"Find Mine"`
//! local mount auto-discovery.
//!
//! Mirrors `Sources/MirumeImmich/ImmichPathMapper.swift` and adds `"Find Mine"`
//! discovery probing local mounted roots against server `originalPath` samples.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use mirume_fsio::{EntryKind, SourceFs};
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

/// One `server_prefix <-> local_prefix` mapping for an Immich external library
/// or media root.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalPathMapping {
    pub server_prefix: String,
    pub local_prefix: String,
    pub library_id: Option<String>,
    /// `"external"` or `"mediaRoot"`.
    pub kind: String,
}

impl ExternalPathMapping {
    pub fn external(server_prefix: impl Into<String>, local_prefix: impl Into<String>, library_id: Option<String>) -> Self {
        Self {
            server_prefix: server_prefix.into(),
            local_prefix: local_prefix.into(),
            library_id,
            kind: "external".to_owned(),
        }
    }

    pub fn media_root(server_prefix: impl Into<String>, local_prefix: impl Into<String>) -> Self {
        Self {
            server_prefix: server_prefix.into(),
            local_prefix: local_prefix.into(),
            library_id: None,
            kind: "mediaRoot".to_owned(),
        }
    }
}

#[derive(Clone, Debug)]
struct CompiledMapping {
    /// NFC-normalized server path components for comparison.
    server_components: Vec<String>,
    /// NFC-normalized local path components for inverse lookup.
    local_components: Vec<String>,
    /// Local prefix without trailing slash (`""` means `"/"`).
    local_prefix: String,
}

/// Maps container/server absolute paths to mounted local macOS/SMB/NAS paths
/// and back.
///
/// - Matching is by whole path component (`/mnt/photos` never matches `/mnt/photos2/x`).
/// - Longest matching prefix wins (first mapping breaks exact ties).
/// - Compares path components in Unicode NFC so NFD macOS paths and NFC Linux
///   container paths match identically.
#[derive(Clone, Debug, Default)]
pub struct ImmichPathMapper {
    mappings: Vec<CompiledMapping>,
}

impl ImmichPathMapper {
    pub fn new(mappings: &[ExternalPathMapping]) -> Self {
        let pairs: Vec<(&str, &str)> = mappings
            .iter()
            .map(|m| (m.server_prefix.as_str(), m.local_prefix.as_str()))
            .collect();
        Self::from_pairs(&pairs)
    }

    pub fn from_pairs(pairs: &[(&str, &str)]) -> Self {
        let compiled = pairs
            .iter()
            .map(|(server, local)| {
                let mut local_clean = (*local).to_owned();
                while local_clean.len() > 1 && local_clean.ends_with('/') {
                    local_clean.pop();
                }
                if local_clean == "/" {
                    local_clean.clear();
                }
                let server_components = split_components(server).into_iter().map(to_nfc).collect();
                let local_components = split_components(local).into_iter().map(to_nfc).collect();
                CompiledMapping { server_components, local_components, local_prefix: local_clean }
            })
            .collect();
        Self { mappings: compiled }
    }

    /// Maps an Immich server `originalPath` to its local path, or `None` if unmapped.
    ///
    /// Suffix components after the prefix are kept verbatim from `server_path`.
    pub fn local_path_for_server_path(&self, server_path: &str) -> Option<String> {
        let parts = split_components(server_path);
        let mut best: Option<(&CompiledMapping, usize)> = None;
        for m in &self.mappings {
            let depth = m.server_components.len();
            if depth > parts.len() {
                continue;
            }
            if let Some((_, best_depth)) = best
                && depth <= best_depth
            {
                continue;
            }
            let matches = m
                .server_components
                .iter()
                .zip(parts.iter())
                .all(|(sc, p)| to_nfc(p) == *sc);
            if matches {
                best = Some((m, depth));
            }
        }
        let (mapping, depth) = best?;
        let rest = parts[depth..].join("/");
        if rest.is_empty() {
            return Some(if mapping.local_prefix.is_empty() {
                "/".to_owned()
            } else {
                mapping.local_prefix.clone()
            });
        }
        Some(format!("{}/{rest}", mapping.local_prefix))
    }

    /// Maps a local path back to its Immich server path, or `None` if unmapped.
    pub fn server_path_for_local_path(&self, local_path: &str) -> Option<String> {
        let parts = split_components(local_path);
        let mut best: Option<(&CompiledMapping, usize)> = None;
        for m in &self.mappings {
            let depth = m.local_components.len();
            if depth > parts.len() {
                continue;
            }
            if let Some((_, best_depth)) = best
                && depth <= best_depth
            {
                continue;
            }
            let matches = m
                .local_components
                .iter()
                .zip(parts.iter())
                .all(|(lc, p)| to_nfc(p) == *lc);
            if matches {
                best = Some((m, depth));
            }
        }
        let (mapping, depth) = best?;
        let rest = parts[depth..].join("/");
        let prefix = format!("/{}", mapping.server_components.join("/"));
        if rest.is_empty() {
            return Some(prefix);
        }
        if prefix == "/" {
            Some(format!("/{rest}"))
        } else {
            Some(format!("{prefix}/{rest}"))
        }
    }
}

/// Normalizes a local path into NFC without trailing slashes (matching Swift `ImmichPaths.normalize`).
pub fn normalize_local_path(path: &str) -> String {
    let mut p = to_nfc(path);
    while p.len() > 1 && p.ends_with('/') {
        p.pop();
    }
    p
}

/// Result of `"Find Mine"` local mount discovery for one inferred prefix pair.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredMapping {
    pub mapping: ExternalPathMapping,
    pub matched_samples: usize,
    pub total_samples: usize,
}

/// `"Find Mine"` auto-discovery: probes mounted local roots against a sample of
/// Immich server `originalPath`s to infer `server_prefix -> local_prefix` mappings.
///
/// For each candidate `local_root` and each `server_path`, tests every suffix
/// split `(server_prefix, rel_suffix)` (e.g. `("/mnt/media", "2026/IMG_0001.ARW")`)
/// by verifying that `local_root / rel_suffix` exists through `fs` — matching
/// components in Unicode NFC so NFD macOS/SMB directory entries still match NFC
/// Linux container paths.
pub fn discover_local_mounts(
    candidate_roots: &[PathBuf],
    sample_server_paths: &[String],
    fs: &dyn SourceFs,
) -> Vec<DiscoveredMapping> {
    if candidate_roots.is_empty() || sample_server_paths.is_empty() {
        return Vec::new();
    }

    // Keyed by (server_prefix_nfc, local_prefix_clean) -> matched sample count.
    let mut hits: BTreeMap<(String, String), usize> = BTreeMap::new();

    for root in candidate_roots {
        let local_prefix = normalize_local_path(&root.to_string_lossy());
        for server_path in sample_server_paths {
            let comps = split_components(server_path);
            if comps.len() < 2 {
                continue;
            }
            // Prefer deeper relative suffixes (most specific match = longest suffix under local_root,
            // i.e., smallest server prefix that still exists on disk).
            for split_idx in 1..comps.len() {
                let suffix = &comps[split_idx..];
                if path_exists_nfc(fs, root, suffix) {
                    let server_prefix = format!("/{}", comps[..split_idx].iter().map(|s| to_nfc(s)).collect::<Vec<_>>().join("/"));
                    *hits.entry((server_prefix, local_prefix.clone())).or_insert(0) += 1;
                    break;
                }
            }
        }
    }

    let total_samples = sample_server_paths.len();
    let mut discovered: Vec<DiscoveredMapping> = hits
        .into_iter()
        .map(|((server_prefix, local_prefix), matched_samples)| {
            let is_media_root = path_has_media_root_marker(fs, Path::new(&local_prefix));
            let mapping = if is_media_root {
                ExternalPathMapping::media_root(server_prefix, local_prefix)
            } else {
                ExternalPathMapping::external(server_prefix, local_prefix, None)
            };
            DiscoveredMapping { mapping, matched_samples, total_samples }
        })
        .collect();

    // Highest match count first, then longest server_prefix for determinism.
    discovered.sort_by(|a, b| {
        b.matched_samples
            .cmp(&a.matched_samples)
            .then_with(|| b.mapping.server_prefix.len().cmp(&a.mapping.server_prefix.len()))
            .then_with(|| a.mapping.local_prefix.cmp(&b.mapping.local_prefix))
    });
    discovered
}

fn path_has_media_root_marker(fs: &dyn SourceFs, root: &Path) -> bool {
    let Ok(entries) = fs.list_dir(root) else {
        return false;
    };
    entries.iter().any(|e| {
        e.kind == EntryKind::Dir
            && matches!(e.name.to_str(), Some("thumbs") | Some("upload") | Some("library"))
    })
}

/// Checks if `root / suffix[0] / suffix[1] / ...` exists as a regular file,
/// first trying a fast direct `SourceFs::open` and falling back to NFC-compared
/// directory traversal when macOS/SMB stores decomposed NFD names.
fn path_exists_nfc(fs: &dyn SourceFs, root: &Path, suffix: &[&str]) -> bool {
    if suffix.is_empty() {
        return false;
    }
    let mut direct = root.to_path_buf();
    for seg in suffix {
        direct.push(seg);
    }
    if fs.open(&direct).is_ok() {
        return true;
    }

    // Fallback: walk component by component comparing in NFC (handles NFC vs NFD mismatches).
    let mut current = root.to_path_buf();
    for (idx, seg) in suffix.iter().enumerate() {
        let want_nfc = to_nfc(seg);
        let is_last = idx + 1 == suffix.len();
        let Ok(entries) = fs.list_dir(&current) else {
            return false;
        };
        let found = entries.into_iter().find(|e| {
            let kind_ok = if is_last { e.kind == EntryKind::File } else { e.kind == EntryKind::Dir };
            kind_ok && e.name.to_str().is_some_and(|n| to_nfc(n) == want_nfc)
        });
        match found {
            Some(entry) => current.push(entry.name),
            None => return false,
        }
    }
    fs.open(&current).is_ok()
}

fn split_components(path: &str) -> Vec<&str> {
    path.split('/').filter(|s| !s.is_empty()).collect()
}

fn to_nfc(s: &str) -> String {
    s.nfc().collect()
}
