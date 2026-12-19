//! Per-library snapshot, sidebar folder tree, workspace tabs, scope/filter/sort
//! pipeline, selective recipe paste, XMP rating helper, and gated batch/resized export.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use mirume_core::MediaKind;
use mirume_db::{AlbumGroupRecord, AlbumRecord, EditStyleRecord, Library, RichGridRow, Root, SmartAlbumRecord};
use mirume_develop::lut::LutResolver;
use mirume_develop::masks::ExternalMaskProvider;
use mirume_develop::{
    EditRecipe, ExportDevelopContext, ExportFormat, ExportOptions, TileImage, export_tiled_image_with_context,
};
use mirume_fsio::SourceFs;
use mirume_fsio::write::WriteGate;
use mirume_gpu::GpuContext;
use mirume_grid::{PlaceAnchor, SortOrder};
use mirume_media::{DecoderScratch, PreviewPurpose, ThumbnailStore};
use mirume_session::{Item as SessionItem, ScanStats, smart_album_matching_keys};
use mirume_ui::chrome::{
    AlbumEntry, AlbumGroupEntry, CompareChoice, CopyRailRole, ExportFormatChoice, ExportResizeChoice, FocusDirection,
    FolderNode, GridFilter, ImmichAlbumUi, KindFilter, MultiExifSummaryUi, PaneContentKind, PasteEditsState,
    PasteToolGroup, RatingFilter, RootEntry, SidebarData, SidebarScope, SmartAlbumEntry, SortMode, StyleEntry,
    SurroundBg, TabHeader, TabKind, TeamStatusUi, WorkspaceLeafTab, WorkspaceNodeUi, WorkspaceSplitAxis,
    WorkspaceTreeUi,
};
use mirume_ui::i18n::Tr;
use mirume_viewer::{CompareMode, ViewerBackground};
use serde::{Deserialize, Serialize};

/// In-memory triage state patch for `LibrarySnapshot::patch_triage_in_memory`.
pub struct TriagePatch {
    pub item_key: i64,
    pub rating: Option<u8>,
    pub is_rejected: bool,
    pub label: Option<String>,
    pub is_binned: bool,
}

/// Read-only snapshot of the library pulled off WAL readers for non-blocking UI frames.
#[derive(Default)]
pub struct LibrarySnapshot {
    pub roots: Vec<PathBuf>,
    pub items: Arc<[SessionItem]>,
    /// O(1) `item.key -> index` lookup into `items` (eliminates O(N) linear scans on huge libraries).
    pub key_to_index: HashMap<i64, usize>,
    pub missing_items: Vec<SessionItem>,
    /// Synthetic negative virtual-copy item key -> `(master_file_key, copy_id, copy_number)`.
    pub virtual_copy_map: HashMap<i64, (i64, String, i64)>,
    pub album_memberships: HashMap<i64, HashSet<i64>>,
    pub smart_album_memberships: HashMap<i64, HashSet<i64>>,
    pub smart_album_counts: HashMap<i64, usize>,
    pub offline_roots: HashSet<i64>,
    pub raw_jpg_paired_keys: HashSet<i64>,
    /// Pre-shared `Arc` copy of `raw_jpg_paired_keys` for O(1) pointer-checked handoff to `GridModel`.
    pub raw_jpg_paired_arc: Arc<HashSet<i64>>,
    pub raw_to_jpeg_companion: HashMap<i64, PathBuf>,
    /// Companion JPEG master key -> paired RAW master key for expanded RAW+JPEG pairs
    /// (`ad9b104`: pairs expand whenever either the RAW or JPEG half is edited, staying
    /// anchored contiguously in display order and linked by `CopyRailRole` rails).
    pub expanded_pair_anchor: HashMap<i64, i64>,
    /// Persisted `recipe_hash` per edited `item.key` (masters and virtual copies) so the
    /// edited-thumbnail seeder can invalidate stale renders after Team Sync or DB refresh.
    pub edit_recipe_hashes: HashMap<i64, String>,
    /// Full-library Virtual Copy & expanded RAW+JPEG rail roles. The grid renders
    /// per-tab roles from `compute_visible_copy_rail_roles`; this snapshot-wide map backs tests.
    #[cfg_attr(not(test), allow(dead_code))]
    pub copy_group_positions: HashMap<i64, CopyRailRole>,
    pub immich_connected: bool,
    pub immich_all_count: usize,
    pub immich_bin_count: usize,
    pub immich_albums: Vec<ImmichAlbumUi>,
    pub immich_all_keys: HashSet<i64>,
    pub immich_bin_keys: HashSet<i64>,
    pub immich_album_keys: HashMap<String, HashSet<i64>>,
    /// Unlinked remote Immich assets (`immich_asset.file_key IS NULL`) displayed
    /// in Immich scopes using deterministic negative synthetic keys (`root_key == IMMICH_REMOTE_ROOT_KEY`).
    pub immich_remote_items: Vec<SessionItem>,
    /// Synthetic negative key -> Immich `asset_id` for remote-only Immich assets.
    pub immich_remote_asset_ids: HashMap<i64, String>,
    /// Whether `immich_remote_items` was populated for this snapshot (loaded on demand when an Immich scope is active).
    pub immich_remote_loaded: bool,
    pub file_tags: HashMap<i64, Vec<String>>,
    pub styles: Vec<EditStyleRecord>,
    pub style_entries: Vec<StyleEntry>,
    pub sidebar_data: SidebarData,
    pub team_status: TeamStatusUi,
    pub thumb_sizes: HashMap<i64, (u32, u32)>,
    pub cache_bytes: u64,
    pub last_scan: Option<ScanStats>,
}

impl std::fmt::Debug for LibrarySnapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LibrarySnapshot")
            .field("roots", &self.roots.len())
            .field("items", &self.items.len())
            .finish()
    }
}

impl LibrarySnapshot {
    /// Resolves any item key (master `file.key > 0` or synthetic virtual copy `< 0`)
    /// to its underlying master `file.key`.
    pub fn master_file_key(&self, item_key: i64) -> i64 {
        self.virtual_copy_map
            .get(&item_key)
            .map_or(item_key, |&(master_key, _, _)| master_key)
    }

    /// Returns `(master_file_key, Option<&str /* copy_id */>, copy_number)` for `item_key`.
    pub fn resolve_item_target(&self, item_key: i64) -> (i64, Option<&str>, i64) {
        match self.virtual_copy_map.get(&item_key) {
            Some((mk, cid, num)) => (*mk, Some(cid.as_str()), *num),
            None => (item_key, None, 0),
        }
    }

    /// Map of `vc_synthetic_key -> master_file_key` for base thumbnail readers.
    pub fn virtual_copy_masters(&self) -> HashMap<i64, i64> {
        self.virtual_copy_map
            .iter()
            .map(|(&vc_key, &(master_key, _, _))| (vc_key, master_key))
            .collect()
    }

    /// Returns the contiguous display/rail group anchor key for `item_key`.
    /// Virtual copies anchor to their master; an expanded RAW+JPEG companion
    /// (and its virtual copies) anchors to the paired RAW master so the pair
    /// stays contiguous in display order and linked by `CopyRailRole` rails.
    pub fn display_group_anchor_key(&self, item_key: i64) -> i64 {
        let mk = self.master_file_key(item_key);
        self.expanded_pair_anchor.get(&mk).copied().unwrap_or(mk)
    }

    /// Returns `(group_half, copy_number)` ordering within a contiguous rail group:
    /// RAW master = `(0, 0)`, RAW virtual copies = `(0, copy_num)`,
    /// expanded JPEG master = `(1, 0)`, expanded JPEG virtual copies = `(1, copy_num)`.
    pub fn display_group_member_rank(&self, item_key: i64) -> (u8, i64) {
        let (mk, _, copy_num) = self.resolve_item_target(item_key);
        let half = u8::from(self.expanded_pair_anchor.contains_key(&mk));
        (half, copy_num)
    }

    /// O(1) lookup of an item in `self.items` by `item.key`.
    pub fn item_by_key(&self, item_key: i64) -> Option<&SessionItem> {
        self.key_to_index.get(&item_key).and_then(|&idx| self.items.get(idx))
    }

    /// Mutable access to the backing `items` slice (zero-copy when unshared,
    /// copy-on-write if another `Arc<[SessionItem]>` clone is live).
    pub fn items_mut_slice(&mut self) -> &mut [SessionItem] {
        if Arc::get_mut(&mut self.items).is_none() {
            let owned: Vec<SessionItem> = self.items.to_vec();
            self.items = Arc::from(owned);
        }
        Arc::get_mut(&mut self.items).expect("uniquely owned items Arc")
    }

    /// O(1) mutable lookup of an item in `self.items` by `item.key`.
    pub fn item_by_key_mut(&mut self, item_key: i64) -> Option<&mut SessionItem> {
        let idx = *self.key_to_index.get(&item_key)?;
        self.items_mut_slice().get_mut(idx)
    }

    /// Rebuilds `self.key_to_index` after `self.items` is filtered or reordered.
    pub fn rebuild_key_index(&mut self) {
        self.key_to_index.clear();
        self.key_to_index.reserve(self.items.len());
        for (idx, it) in self.items.iter().enumerate() {
            self.key_to_index.insert(it.key, idx);
        }
    }

    /// Optimistically removes `root_key` and all of its items from the in-memory snapshot
    /// so the UI responds immediately while chunked SQLite deletion runs off-thread.
    pub fn remove_root_in_memory(&mut self, root_key: i64) {
        let removed_path = self
            .sidebar_data
            .roots
            .iter()
            .find(|r| r.key == root_key)
            .map(|r| r.path.clone());
        self.sidebar_data.roots.retain(|r| r.key != root_key);
        if let Some(p) = removed_path {
            self.roots.retain(|rp| *rp != p);
        }
        self.offline_roots.remove(&root_key);
        let mut removed_keys: HashSet<i64> = HashSet::new();
        let kept: Vec<SessionItem> = self
            .items
            .iter()
            .filter_map(|it| {
                if it.root_key == root_key {
                    removed_keys.insert(it.key);
                    None
                } else {
                    Some(it.clone())
                }
            })
            .collect();
        self.items = Arc::from(kept);
        self.missing_items.retain(|it| it.root_key != root_key);
        self.virtual_copy_map.retain(|k, _| !removed_keys.contains(k));
        if !removed_keys.is_empty() {
            self.raw_jpg_paired_keys.retain(|k| !removed_keys.contains(k));
            self.raw_jpg_paired_arc = Arc::new(self.raw_jpg_paired_keys.clone());
            self.raw_to_jpeg_companion.retain(|k, _| !removed_keys.contains(k));
            self.expanded_pair_anchor
                .retain(|k, v| !removed_keys.contains(k) && !removed_keys.contains(v));
            self.edit_recipe_hashes.retain(|k, _| !removed_keys.contains(k));
            for members in self.album_memberships.values_mut() {
                members.retain(|k| !removed_keys.contains(k));
            }
            for (sa_key, members) in &mut self.smart_album_memberships {
                members.retain(|k| !removed_keys.contains(k));
                self.smart_album_counts.insert(*sa_key, members.len());
            }
        }
        self.rebuild_key_index();
        self.recompute_sidebar_item_counts();
    }

    /// Applies triage changes (`rating`, `is_rejected`, `label`, `is_binned`) in memory so
    /// interactive rating/binning reflects instantly without a full 300k-row SQLite reload.
    pub fn patch_triage_in_memory(&mut self, updates: &[TriagePatch]) {
        let mut bin_changed = false;
        for patch in updates {
            if let Some(it) = self.item_by_key_mut(patch.item_key) {
                if it.is_binned != patch.is_binned {
                    bin_changed = true;
                }
                it.rating = patch.rating;
                it.is_rejected = patch.is_rejected;
                it.label = patch.label.clone();
                it.is_binned = patch.is_binned;
            }
        }
        if bin_changed {
            self.recompute_sidebar_item_counts();
        }
    }

    /// Updates `has_edit` flags in place on `self.items`.
    pub fn patch_has_edit_in_memory(&mut self, updates: &[(i64, bool)]) {
        for &(item_key, has_edit) in updates {
            if let Some(it) = self.item_by_key_mut(item_key) {
                it.has_edit = has_edit;
            }
        }
    }

    /// Updates `has_note` flag in place on `self.items`.
    pub fn patch_has_note_in_memory(&mut self, item_key: i64, has_note: bool) {
        if let Some(it) = self.item_by_key_mut(item_key) {
            it.has_note = has_note;
        }
    }

    /// Updates `file_tags` and sidebar tag counts in place for a batch tag add/remove.
    pub fn patch_tag_in_memory(&mut self, master_keys: &[i64], tag: &str, add: bool) {
        let key_lower = tag.to_lowercase();
        for &mk in master_keys {
            let entry = self.file_tags.entry(mk).or_default();
            if add {
                if !entry.iter().any(|t| t.to_lowercase() == key_lower) {
                    entry.push(tag.to_owned());
                    entry.sort_by_key(|a| a.to_lowercase());
                }
            } else {
                entry.retain(|t| t.to_lowercase() != key_lower);
                if entry.is_empty() {
                    self.file_tags.remove(&mk);
                }
            }
        }
    }

    /// Updates `album_memberships` and sidebar album counts in place for a batch add/remove.
    pub fn patch_album_members_in_memory(&mut self, album_key: i64, master_keys: &[i64], add: bool) {
        let key_to_index = &self.key_to_index;
        let items = &self.items;
        let set = self.album_memberships.entry(album_key).or_default();
        if add {
            for &mk in master_keys {
                set.insert(mk);
            }
        } else {
            for &mk in master_keys {
                set.remove(&mk);
            }
        }
        let present_count = set
            .iter()
            .filter(|&&mk| key_to_index.get(&mk).and_then(|&idx| items.get(idx)).is_some_and(|it| !it.is_binned))
            .count();
        if let Some(alb) = self.sidebar_data.albums.iter_mut().find(|a| a.key == album_key) {
            alb.count = present_count;
        }
    }

    fn recompute_sidebar_item_counts(&mut self) {
        let mut all_count = 0usize;
        let mut binned_count = 0usize;
        let mut root_counts: HashMap<i64, usize> = HashMap::new();
        let mut camera_counts: HashMap<String, usize> = HashMap::new();
        let mut unknown_camera_count = 0usize;
        for it in self.items.iter() {
            if it.is_binned {
                binned_count += 1;
                continue;
            }
            all_count += 1;
            *root_counts.entry(it.root_key).or_default() += 1;
            match item_camera_label(it) {
                Some(cam) => *camera_counts.entry(cam).or_default() += 1,
                None => unknown_camera_count += 1,
            }
        }
        self.sidebar_data.all_count = all_count;
        self.sidebar_data.binned_count = binned_count;
        self.sidebar_data.missing_count = self.missing_items.len();
        self.sidebar_data.unknown_camera_count = unknown_camera_count;
        for r in &mut self.sidebar_data.roots {
            r.count = root_counts.get(&r.key).copied().unwrap_or(0);
        }
        let mut cameras: Vec<(String, usize)> = camera_counts.into_iter().collect();
        cameras.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())));
        self.sidebar_data.cameras = cameras;
    }
}

/// Deterministic negative synthetic key for a virtual copy (`< 0`, never collides with `file.key >= 1`).
pub fn synthetic_virtual_copy_key(master_file_key: i64, copy_id: &str, copy_number: i64) -> i64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in master_file_key.to_le_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    for b in copy_id.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    for b in copy_number.to_le_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    let mag = ((h & 0x3FFF_FFFF_FFFF_FFFF).max(1)) as i64;
    -mag
}

/// Sentinel negative `root_key` for remote-only (unlinked) Immich assets.
pub const IMMICH_REMOTE_ROOT_KEY: i64 = -100;

/// Deterministic negative synthetic key for an unlinked Immich asset (`< 0`, distinct domain from virtual copies).
pub fn synthetic_immich_asset_key(asset_id: &str) -> i64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in b"immich-asset:".iter().chain(asset_id.as_bytes()) {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    let mag = ((h & 0x3FFF_FFFF_FFFF_FFFF).max(1)) as i64;
    -mag
}

/// Active `.mirume` / legacy `.imagelancer` project filter passed into snapshot builds.
///
/// Matches library roots by stored `project_root.id`, exact/descendant/ancestor root paths
/// (so subfolder project roots inside a broader library root still load), and materialized
/// `membership` `file.id` UUIDs (so old macOS projects open instantly against upgraded
/// libraries even when a root was unmounted or removed from `project_root`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ActiveProjectScope {
    pub roots: Vec<PathBuf>,
    pub root_ids: HashSet<String>,
    pub member_file_keys: HashSet<i64>,
}

fn normalize_scope_path(p: &Path) -> PathBuf {
    if let Ok(canon) = p.canonicalize() {
        return canon;
    }
    let s = p.to_string_lossy();
    let cleaned = if s.len() > 1 { s.trim_end_matches(['/', '\\']) } else { &s };
    PathBuf::from(cleaned)
}

#[cfg(test)]
pub fn read_snapshot(library: &Library, thumbs: &ThumbnailStore, last_scan: Option<ScanStats>) -> LibrarySnapshot {
    read_snapshot_with_project(library, thumbs, last_scan, None)
}

#[cfg(test)]
pub fn read_snapshot_with_project(
    library: &Library,
    thumbs: &ThumbnailStore,
    last_scan: Option<ScanStats>,
    active_project: Option<&ActiveProjectScope>,
) -> LibrarySnapshot {
    read_snapshot_with_options(library, thumbs, last_scan, active_project, true)
}

#[cfg(test)]
pub fn read_snapshot_with_options(
    library: &Library,
    thumbs: &ThumbnailStore,
    last_scan: Option<ScanStats>,
    active_project: Option<&ActiveProjectScope>,
    load_immich_remote: bool,
) -> LibrarySnapshot {
    read_snapshot_with_exclusions(library, thumbs, last_scan, active_project, load_immich_remote, &HashSet::new())
}

pub fn read_snapshot_with_exclusions(
    library: &Library,
    thumbs: &ThumbnailStore,
    last_scan: Option<ScanStats>,
    active_project: Option<&ActiveProjectScope>,
    load_immich_remote: bool,
    excluded_root_keys: &HashSet<i64>,
) -> LibrarySnapshot {
    let all_db_roots: Vec<Root> = library
        .roots()
        .unwrap_or_default()
        .into_iter()
        .filter(|r| !excluded_root_keys.contains(&r.key))
        .collect();
    let all_root_paths: HashMap<i64, PathBuf> =
        all_db_roots.iter().map(|r| (r.key, PathBuf::from(&r.path))).collect();
    let all_root_norm_paths: HashMap<i64, PathBuf> =
        all_db_roots.iter().map(|r| (r.key, normalize_scope_path(Path::new(&r.path)))).collect();

    let (full_root_keys, ancestor_root_keys, proj_norm_roots): (
        Option<HashSet<i64>>,
        HashSet<i64>,
        Vec<PathBuf>,
    ) = match active_project {
        Some(scope) => {
            let proj_norms: Vec<PathBuf> = scope.roots.iter().map(|p| normalize_scope_path(p)).collect();
            let mut full = HashSet::new();
            let mut ancestors = HashSet::new();
            for r in &all_db_roots {
                let Some(rn) = all_root_norm_paths.get(&r.key) else { continue };
                if scope.root_ids.contains(&r.id)
                    || proj_norms.iter().any(|pn| rn == pn || rn.starts_with(pn))
                {
                    full.insert(r.key);
                } else if proj_norms.iter().any(|pn| pn.starts_with(rn)) {
                    ancestors.insert(r.key);
                }
            }
            (Some(full), ancestors, proj_norms)
        }
        None => (None, HashSet::new(), Vec::new()),
    };

    let row_in_project = |file_key: i64, root_key: i64, rel: &str| -> bool {
        let Some(scope) = active_project else { return true };
        if full_root_keys.as_ref().is_some_and(|s| s.contains(&root_key)) {
            return true;
        }
        if scope.member_file_keys.contains(&file_key) {
            return true;
        }
        if ancestor_root_keys.contains(&root_key)
            && let Some(rn) = all_root_norm_paths.get(&root_key)
        {
            let full = rn.join(rel);
            return proj_norm_roots.iter().any(|pn| full.starts_with(pn));
        }
        false
    };

    let (
        (rich_rows_raw, missing_rows_raw),
        (album_groups, albums, album_memberships, file_tags, user_tags, styles, team_status, thumb_sizes_raw, cache_bytes),
        (smart_albums, smart_album_raw_keys),
        (offline_roots_all, immich_base),
    ) = std::thread::scope(|s| {
        let h_rows = s.spawn(|| {
            let rich = library.rich_grid_rows().unwrap_or_default();
            let missing = library.missing_rows().unwrap_or_default();
            (rich, missing)
        });

        let h_aux = s.spawn(|| {
            let album_groups = library.album_groups().unwrap_or_default();
            let albums = library.albums().unwrap_or_default();
            let album_memberships: HashMap<i64, HashSet<i64>> = library
                .all_album_memberships()
                .unwrap_or_default()
                .into_iter()
                .map(|(k, v)| (k, v.into_iter().collect()))
                .collect();
            let file_tags = library.all_file_tags().unwrap_or_default();
            let user_tags = library.all_user_tags().unwrap_or_default();
            let styles = library.edit_styles().unwrap_or_default();
            let team_status = match library.team_membership().ok().flatten() {
                Some(m) => TeamStatusUi {
                    connected: true,
                    team_name: m.team_name,
                    author: m.author,
                    folder: Some(PathBuf::from(m.folder_path)),
                    pending_ops: library.team_outbox_count().unwrap_or(0),
                    synced_roots: library.team_roots().map_or(0, |r| r.len()),
                    last_message: None,
                },
                None => TeamStatusUi::default(),
            };
            let thumb_sizes = thumbs.dimensions().unwrap_or_default();
            let cache_bytes = thumbs.total_bytes().unwrap_or(0);
            (
                album_groups,
                albums,
                album_memberships,
                file_tags,
                user_tags,
                styles,
                team_status,
                thumb_sizes,
                cache_bytes,
            )
        });

        let h_smart = s.spawn(|| {
            let smart_albums = library.smart_albums().unwrap_or_default();
            // Evaluate smart albums across up to 2 parallel reader threads so large
            // libraries with 10+ smart albums don't serialize all full-table scans.
            let raw_keys: Vec<(i64, HashSet<i64>)> = if smart_albums.len() <= 2 {
                smart_albums
                    .iter()
                    .map(|sa| (sa.key, smart_album_matching_keys(library, sa.key)))
                    .collect()
            } else {
                let mid = smart_albums.len() / 2;
                let (left, right) = smart_albums.split_at(mid);
                std::thread::scope(|s2| {
                    let h_r = s2.spawn(|| {
                        right
                            .iter()
                            .map(|sa| (sa.key, smart_album_matching_keys(library, sa.key)))
                            .collect::<Vec<_>>()
                    });
                    let mut out: Vec<(i64, HashSet<i64>)> = left
                        .iter()
                        .map(|sa| (sa.key, smart_album_matching_keys(library, sa.key)))
                        .collect();
                    out.extend(h_r.join().unwrap_or_default());
                    out
                })
            };
            (smart_albums, raw_keys)
        });

        let offline: HashSet<i64> = all_db_roots
            .iter()
            .filter(|r| !Path::new(&r.path).exists())
            .map(|r| r.key)
            .collect();
        let (immich_connected, immich_account_id, immich_all_count, immich_bin_count, immich_albums) =
            read_immich_snapshot(library);
        let immich_all_keys = if immich_connected { library.immich_all_file_keys() } else { HashSet::new() };
        let immich_bin_keys = if immich_connected { library.immich_trashed_file_keys() } else { HashSet::new() };
        let immich_unlinked = if immich_connected && load_immich_remote {
            immich_account_id
                .as_deref()
                .and_then(|acc_id| library.immich_unlinked_assets(acc_id).ok())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let immich_album_raw: Vec<(String, HashSet<i64>, Vec<String>)> = if immich_connected {
            immich_albums
                .iter()
                .map(|alb| {
                    let keys = library.immich_album_file_keys(&alb.id);
                    let unlinked_ids = if load_immich_remote {
                        library.immich_album_unlinked_asset_ids(&alb.id)
                    } else {
                        Vec::new()
                    };
                    (alb.id.clone(), keys, unlinked_ids)
                })
                .collect()
        } else {
            Vec::new()
        };

        (
            h_rows.join().unwrap_or_default(),
            h_aux.join().unwrap_or_default(),
            h_smart.join().unwrap_or_default(),
            (
                offline,
                (
                    immich_connected,
                    immich_all_count,
                    immich_bin_count,
                    immich_albums,
                    immich_all_keys,
                    immich_bin_keys,
                    immich_unlinked,
                    immich_album_raw,
                ),
            ),
        )
    });

    let rich_rows: Vec<RichGridRow> = rich_rows_raw
        .into_iter()
        .filter(|r| all_root_paths.contains_key(&r.root_key) && row_in_project(r.key, r.root_key, &r.rel))
        .collect();

    let missing_rows_raw: Vec<_> = missing_rows_raw
        .into_iter()
        .filter(|r| all_root_paths.contains_key(&r.root_key) && row_in_project(r.key, r.root_key, &r.rel))
        .collect();

    let db_roots: Vec<Root> = match active_project {
        Some(_) => {
            let mut keep_keys: HashSet<i64> = full_root_keys.unwrap_or_default();
            keep_keys.extend(ancestor_root_keys.iter().copied());
            for r in &rich_rows {
                keep_keys.insert(r.root_key);
            }
            for r in &missing_rows_raw {
                keep_keys.insert(r.root_key);
            }
            all_db_roots.into_iter().filter(|r| keep_keys.contains(&r.key)).collect()
        }
        None => all_db_roots,
    };

    let offline_roots: HashSet<i64> = db_roots
        .iter()
        .filter(|r| offline_roots_all.contains(&r.key))
        .map(|r| r.key)
        .collect();
    let root_paths: HashMap<i64, PathBuf> = db_roots.iter().map(|r| (r.key, PathBuf::from(&r.path))).collect();
    let roots: Vec<PathBuf> = db_roots.iter().map(|r| PathBuf::from(&r.path)).collect();

    // Collapse RAW+JPEG stem pairs in the same folder:
    // keep the RAW row (tagged with `RAW+JPG` badge + companion path for `J` toggle)
    // and omit the companion JPEG master row when BOTH halves are unedited (and the JPEG has no VCs).
    // When EITHER the RAW or the JPEG half is edited (or the JPEG has VCs), expand the pair
    // contiguously in display order and connect them with `CopyRailRole` rails (`ad9b104`).
    let collapse = compute_raw_jpg_collapse(&rich_rows, &root_paths);
    let paired_raw_masters = collapse.paired_raws;
    let raw_master_to_jpg_path = collapse.raw_to_jpg;
    let collapsed_jpeg_master_keys = collapse.collapsed_jpegs;
    let expanded_pair_anchor = collapse.expanded_jpeg_to_raw;

    let mut virtual_copy_map: HashMap<i64, (i64, String, i64)> = HashMap::new();
    let mut items: Vec<SessionItem> = Vec::with_capacity(rich_rows.len());
    type FamilyRunEntry = ((u8, i64), i64);
    let mut family_runs_unbinned: HashMap<i64, Vec<FamilyRunEntry>> = HashMap::new();
    let mut family_runs_binned: HashMap<i64, Vec<FamilyRunEntry>> = HashMap::new();

    for r in rich_rows {
        if r.copy_id.is_none() && collapsed_jpeg_master_keys.contains(&r.key) {
            continue;
        }
        let Some(root) = root_paths.get(&r.root_key) else {
            continue;
        };
        let eff_date = r.capture_date.or(r.modified);
        let copy_num = r.copy_number;
        let item_key = if let Some(cid) = r.copy_id {
            let mut sk = synthetic_virtual_copy_key(r.key, &cid, r.copy_number);
            while virtual_copy_map
                .get(&sk)
                .is_some_and(|(_, existing_cid, _)| existing_cid != &cid)
            {
                sk = sk.saturating_sub(1);
            }
            virtual_copy_map.insert(sk, (r.key, cid, r.copy_number));
            sk
        } else {
            r.key
        };

        let anchor_key = expanded_pair_anchor.get(&r.key).copied().unwrap_or(r.key);
        let member_rank = (u8::from(expanded_pair_anchor.contains_key(&r.key)), copy_num);
        if r.is_binned {
            family_runs_binned.entry(anchor_key).or_default().push((member_rank, item_key));
        } else {
            family_runs_unbinned.entry(anchor_key).or_default().push((member_rank, item_key));
        }

        items.push(SessionItem {
            key: item_key,
            root_key: r.root_key,
            path: root.join(&r.rel),
            rel_path: r.rel,
            kind: r.kind,
            size: r.size,
            modified: eff_date.and_then(to_system_time),
            modified_secs: eff_date,
            pixel_size: r.pixel_width.zip(r.pixel_height),
            orientation: r.orientation,
            rating: r.rating,
            is_rejected: r.is_rejected,
            label: r.label,
            camera_make: r.camera_make,
            camera_model: r.camera_model,
            has_edit: r.has_edit,
            has_note: r.has_note,
            is_binned: r.is_binned,
            duration_seconds: r.duration_seconds,
        });
    }

    let mut raw_jpg_paired_keys = paired_raw_masters;
    let mut raw_to_jpeg_companion = raw_master_to_jpg_path;
    for (&vc_key, &(master_key, _, _)) in &virtual_copy_map {
        if let Some(jpg_path) = raw_to_jpeg_companion.get(&master_key).cloned() {
            raw_jpg_paired_keys.insert(vc_key);
            raw_to_jpeg_companion.insert(vc_key, jpg_path);
        }
    }

    let mut copy_group_positions: HashMap<i64, CopyRailRole> = HashMap::new();
    for group in family_runs_unbinned.values_mut().chain(family_runs_binned.values_mut()) {
        if group.len() >= 2 {
            group.sort_unstable_by_key(|&(rank, k)| (rank, k));
            let keys: Vec<i64> = group.iter().map(|&(_, k)| k).collect();
            assign_copy_rail_roles_for_run(&keys, &mut copy_group_positions);
        }
    }

    // Load recipe hashes for edited masters & virtual copies so edited thumbnails
    // invalidate cleanly whenever a photo's recipe changes (e.g. via Team Sync).
    let mut edit_recipe_hashes: HashMap<i64, String> = HashMap::new();
    if let Ok((master_hashes, vc_hashes)) = library.read(|c| {
        let mut st_m = c.prepare_cached("SELECT file_key, recipe_hash FROM file_edit")?;
        let masters: Vec<(i64, String)> = st_m
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let mut st_v = c.prepare_cached(
            "SELECT id, edit_recipe_hash FROM virtual_copy WHERE edit_recipe_hash IS NOT NULL",
        )?;
        let vcs: Vec<(String, String)> = st_v
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        Ok((masters, vcs))
    }) {
        edit_recipe_hashes.reserve(master_hashes.len() + vc_hashes.len());
        for (fk, hash) in master_hashes {
            edit_recipe_hashes.insert(fk, hash);
        }
        if !vc_hashes.is_empty() {
            let mut copy_id_to_vc_key: HashMap<&str, i64> = HashMap::with_capacity(virtual_copy_map.len());
            for (&vc_key, (_, cid, _)) in &virtual_copy_map {
                copy_id_to_vc_key.insert(cid.as_str(), vc_key);
            }
            for (cid, hash) in vc_hashes {
                if let Some(&vc_key) = copy_id_to_vc_key.get(cid.as_str()) {
                    edit_recipe_hashes.insert(vc_key, hash);
                }
            }
        }
    }

    let missing_items: Vec<SessionItem> = missing_rows_raw
        .into_iter()
        .filter_map(|r| {
            let root = root_paths.get(&r.root_key)?;
            let eff_date = r.capture_date.or(r.modified);
            Some(SessionItem {
                key: r.key,
                root_key: r.root_key,
                path: root.join(&r.rel),
                rel_path: r.rel,
                kind: r.kind,
                size: r.size,
                modified: eff_date.and_then(to_system_time),
                modified_secs: eff_date,
                pixel_size: r.pixel_width.zip(r.pixel_height),
                orientation: r.orientation,
                rating: r.rating,
                is_rejected: r.is_rejected,
                label: r.label,
                camera_make: r.camera_make,
                camera_model: r.camera_model,
                has_edit: r.has_edit,
                has_note: r.has_note,
                is_binned: r.is_binned,
                duration_seconds: r.duration_seconds,
            })
        })
        .collect();

    let present_master_keys: HashSet<i64> = items
        .iter()
        .filter(|it| !it.is_binned)
        .map(|it| virtual_copy_map.get(&it.key).map_or(it.key, |&(mk, _, _)| mk))
        .collect();

    let mut smart_album_memberships: HashMap<i64, HashSet<i64>> = HashMap::with_capacity(smart_albums.len());
    let mut smart_album_counts: HashMap<i64, usize> = HashMap::with_capacity(smart_albums.len());
    for (sa_key, mut keys) in smart_album_raw_keys {
        if active_project.is_some() {
            keys.retain(|k| present_master_keys.contains(k));
        }
        smart_album_counts.insert(sa_key, keys.len());
        smart_album_memberships.insert(sa_key, keys);
    }
    let missing_count = missing_items.len();

    let (
        immich_connected,
        immich_all_count,
        immich_bin_count,
        immich_albums,
        mut immich_all_keys,
        mut immich_bin_keys,
        immich_unlinked,
        immich_album_raw,
    ) = immich_base;
    let mut immich_album_keys = HashMap::with_capacity(immich_album_raw.len());
    let mut immich_remote_items = Vec::new();
    let mut immich_remote_asset_ids = HashMap::new();
    let immich_remote_loaded = immich_connected && load_immich_remote;
    if immich_connected {
        let mut asset_id_to_key: HashMap<String, i64> = HashMap::new();
        if load_immich_remote && !immich_unlinked.is_empty() {
            immich_remote_items.reserve(immich_unlinked.len());
            for a in immich_unlinked {
                let mut sk = synthetic_immich_asset_key(&a.asset_id);
                while virtual_copy_map.contains_key(&sk) || immich_remote_asset_ids.contains_key(&sk) {
                    sk = sk.saturating_sub(1);
                }
                immich_remote_asset_ids.insert(sk, a.asset_id.clone());
                asset_id_to_key.insert(a.asset_id.clone(), sk);
                if a.is_trashed {
                    immich_bin_keys.insert(sk);
                } else {
                    immich_all_keys.insert(sk);
                }
                let kind = if a.asset_type.eq_ignore_ascii_case("VIDEO") {
                    MediaKind::Video
                } else {
                    let fname = Path::new(&a.original_path)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("");
                    match MediaKind::from_name(fname) {
                        Some(k) if k != MediaKind::Sidecar => k,
                        _ => MediaKind::Image,
                    }
                };
                let eff_date = a
                    .date_time_original
                    .or_else(|| (a.file_created_at > 0.0).then_some(a.file_created_at))
                    .or_else(|| (a.file_modified_at > 0.0).then_some(a.file_modified_at))
                    .or(Some(a.updated_at));
                let pixel_size = a
                    .width
                    .and_then(|w| u32::try_from(w).ok())
                    .filter(|&w| w > 0)
                    .zip(a.height.and_then(|h| u32::try_from(h).ok()).filter(|&h| h > 0));
                let display_path = a.local_path.as_deref().unwrap_or(&a.original_path);
                let rel_path = Path::new(display_path)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| a.asset_id.clone());
                immich_remote_items.push(SessionItem {
                    key: sk,
                    root_key: IMMICH_REMOTE_ROOT_KEY,
                    path: PathBuf::from(display_path),
                    rel_path,
                    kind,
                    size: 0,
                    modified: eff_date.and_then(to_system_time),
                    modified_secs: eff_date,
                    pixel_size,
                    orientation: None,
                    rating: a.rating.and_then(|r| u8::try_from(r).ok()),
                    is_rejected: false,
                    label: None,
                    camera_make: a.make,
                    camera_model: a.model,
                    has_edit: false,
                    has_note: a.description.as_deref().is_some_and(|d| !d.trim().is_empty()),
                    is_binned: a.is_trashed,
                    duration_seconds: a.duration_ms.map(|ms| ms as f64 / 1000.0),
                });
            }
        }
        for (alb_id, mut keys, unlinked_ids) in immich_album_raw {
            if load_immich_remote {
                for aid in unlinked_ids {
                    if let Some(&sk) = asset_id_to_key.get(&aid) {
                        keys.insert(sk);
                    }
                }
            }
            immich_album_keys.insert(alb_id, keys);
        }
    }

    let style_entries: Vec<StyleEntry> = styles
        .iter()
        .map(|s| StyleEntry { id: s.id.clone(), name: s.name.clone(), kind: s.kind.clone() })
        .collect();

    let mut sidebar_data =
        build_sidebar_data(&db_roots, &items, &album_groups, &albums, &smart_albums, &user_tags, missing_count);
    let partial_roots = library.partial_roots().unwrap_or_default();
    for root in &mut sidebar_data.roots {
        root.partial = partial_roots.contains_key(&root.key);
    }

    let mut thumb_sizes = thumb_sizes_raw;
    for (&vc_key, &(master_key, _, _)) in &virtual_copy_map {
        if let Some(&sz) = thumb_sizes.get(&master_key) {
            thumb_sizes.insert(vc_key, sz);
        }
    }

    let mut key_to_index = HashMap::with_capacity(items.len());
    for (idx, it) in items.iter().enumerate() {
        key_to_index.insert(it.key, idx);
    }
    let items: Arc<[SessionItem]> = Arc::from(items);
    let raw_jpg_paired_arc = Arc::new(raw_jpg_paired_keys.clone());

    LibrarySnapshot {
        roots,
        items,
        key_to_index,
        missing_items,
        virtual_copy_map,
        album_memberships,
        smart_album_memberships,
        smart_album_counts,
        offline_roots,
        raw_jpg_paired_keys,
        raw_jpg_paired_arc,
        raw_to_jpeg_companion,
        expanded_pair_anchor,
        edit_recipe_hashes,
        copy_group_positions,
        immich_connected,
        immich_all_count,
        immich_bin_count,
        immich_albums,
        immich_all_keys,
        immich_bin_keys,
        immich_album_keys,
        immich_remote_items,
        immich_remote_asset_ids,
        immich_remote_loaded,
        file_tags,
        styles,
        style_entries,
        sidebar_data,
        team_status,
        thumb_sizes,
        cache_bytes,
        last_scan,
    }
}

pub fn assign_copy_rail_roles_for_run(run_keys: &[i64], out: &mut HashMap<i64, CopyRailRole>) {
    if run_keys.len() < 2 {
        return;
    }
    let last = run_keys.len() - 1;
    for (idx, &k) in run_keys.iter().enumerate() {
        let role = if idx == 0 {
            CopyRailRole::Leading
        } else if idx == last {
            CopyRailRole::Trailing
        } else {
            CopyRailRole::Middle
        };
        out.insert(k, role);
    }
}

/// Computes `CopyRailRole::{Leading, Middle, Trailing}` across consecutive items in a sorted/filtered
/// grid slice that share the same display group anchor (virtual copies of the same master,
/// or an expanded RAW+JPEG pair anchored on the RAW master).
pub fn compute_visible_copy_rail_roles(
    snap: &LibrarySnapshot,
    items: &[SessionItem],
) -> HashMap<i64, CopyRailRole> {
    let mut out = HashMap::new();
    let mut i = 0usize;
    while i < items.len() {
        let anchor = snap.display_group_anchor_key(items[i].key);
        let start = i;
        i += 1;
        while i < items.len() && snap.display_group_anchor_key(items[i].key) == anchor {
            i += 1;
        }
        if i - start >= 2 {
            let run: Vec<i64> = items[start..i].iter().map(|it| it.key).collect();
            assign_copy_rail_roles_for_run(&run, &mut out);
        }
    }
    out
}

type JpegStemKey = (i64, String, String, bool);

/// Splits `rel` into `(dir_slice, filename_slice)` without allocating.
#[inline]
fn split_rel_dir_file(rel: &str) -> (&str, &str) {
    match rel.rfind(['/', '\\']) {
        Some(idx) => (&rel[..idx], &rel[idx + 1..]),
        None => ("", rel),
    }
}

/// Normalises directory path separators (`\` -> `/`) and ASCII-lowercases into a
/// compact key, allocating only once.
#[inline]
fn norm_dir_key(dir: &str) -> String {
    if dir.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(dir.len());
    for ch in dir.chars() {
        if ch == '\\' {
            out.push('/');
        } else if ch.is_ascii() {
            out.push(ch.to_ascii_lowercase());
        } else {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
        }
    }
    out
}

struct RawJpgCollapseResult {
    paired_raws: HashSet<i64>,
    raw_to_jpg: HashMap<i64, PathBuf>,
    collapsed_jpegs: HashSet<i64>,
    expanded_jpeg_to_raw: HashMap<i64, i64>,
}

fn compute_raw_jpg_collapse(
    rows: &[RichGridRow],
    root_paths: &HashMap<i64, PathBuf>,
) -> RawJpgCollapseResult {
    let mut jpegs_by_stem: HashMap<JpegStemKey, (i64, usize, bool)> = HashMap::new();
    let mut jpeg_vc_masters: HashSet<i64> = HashSet::new();
    let mut raw_edited_vc_masters: HashSet<i64> = HashSet::new();
    for r in rows {
        if r.copy_id.is_some() {
            if r.kind == MediaKind::Image {
                jpeg_vc_masters.insert(r.key);
            } else if r.kind == MediaKind::Raw && r.has_edit {
                raw_edited_vc_masters.insert(r.key);
            }
        }
    }
    for (row_idx, r) in rows.iter().enumerate() {
        if r.copy_id.is_none()
            && r.kind == MediaKind::Image
            && root_paths.contains_key(&r.root_key)
        {
            let (dir, fname) = split_rel_dir_file(&r.rel);
            if let Some((stem, ext)) = fname.rsplit_once('.')
                && (ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg"))
                && !stem.is_empty()
            {
                let jpeg_edited_or_vc = r.has_edit || jpeg_vc_masters.contains(&r.key);
                jpegs_by_stem.insert(
                    (r.root_key, norm_dir_key(dir), stem.to_lowercase(), r.is_binned),
                    (r.key, row_idx, jpeg_edited_or_vc),
                );
            }
        }
    }

    let mut paired_raws = HashSet::new();
    let mut raw_to_jpg = HashMap::new();
    let mut collapsed_jpegs = HashSet::new();
    let mut expanded_jpeg_to_raw = HashMap::new();

    if jpegs_by_stem.is_empty() {
        return RawJpgCollapseResult {
            paired_raws,
            raw_to_jpg,
            collapsed_jpegs,
            expanded_jpeg_to_raw,
        };
    }

    for r in rows {
        if r.copy_id.is_none()
            && r.kind == MediaKind::Raw
            && let Some(root) = root_paths.get(&r.root_key)
        {
            let (dir, fname) = split_rel_dir_file(&r.rel);
            let stem = fname.rsplit_once('.').map_or(fname, |(s, _)| s);
            if !stem.is_empty()
                && let Some(&(jpg_key, jpg_row_idx, jpeg_edited_or_vc)) =
                    jpegs_by_stem.get(&(r.root_key, norm_dir_key(dir), stem.to_lowercase(), r.is_binned))
            {
                paired_raws.insert(r.key);
                raw_to_jpg.insert(r.key, root.join(&rows[jpg_row_idx].rel));
                let raw_edited = r.has_edit || raw_edited_vc_masters.contains(&r.key);
                if raw_edited || jpeg_edited_or_vc {
                    expanded_jpeg_to_raw.insert(jpg_key, r.key);
                } else {
                    collapsed_jpegs.insert(jpg_key);
                }
            }
        }
    }

    RawJpgCollapseResult {
        paired_raws,
        raw_to_jpg,
        collapsed_jpegs,
        expanded_jpeg_to_raw,
    }
}

#[allow(dead_code)]
fn compute_raw_jpg_pairs(items: &[SessionItem]) -> (HashSet<i64>, HashMap<i64, PathBuf>) {
    let mut jpegs_by_stem: HashMap<(i64, String, String), PathBuf> = HashMap::new();
    for it in items {
        if it.kind == MediaKind::Image
            && let Some(ext) = it.path.extension().and_then(|e| e.to_str())
            && (ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg"))
            && let Some(stem) = it.path.file_stem().and_then(|s| s.to_str())
        {
            let dir = it.rel_path.rsplit_once('/').map_or(String::new(), |(d, _)| d.to_lowercase());
            jpegs_by_stem.insert((it.root_key, dir, stem.to_lowercase()), it.path.clone());
        }
    }
    let mut paired = HashSet::new();
    let mut map = HashMap::new();
    for it in items {
        if it.kind == MediaKind::Raw
            && let Some(stem) = it.path.file_stem().and_then(|s| s.to_str())
        {
            let dir = it.rel_path.rsplit_once('/').map_or(String::new(), |(d, _)| d.to_lowercase());
            if let Some(jpg) = jpegs_by_stem.get(&(it.root_key, dir, stem.to_lowercase())) {
                paired.insert(it.key);
                map.insert(it.key, jpg.clone());
            }
        }
    }
    (paired, map)
}

/// Picks the primary Immich account when multiple rows exist (e.g. a real
/// upgraded Swift account with synced/linked assets and albums alongside a
/// newer empty `"default"` row). Prefers the account with the most linked
/// assets, then total synced assets, then non-empty `user_id`, then most
/// recent `last_sync_at`.
pub fn primary_immich_account(library: &Library) -> Option<mirume_db::ImmichAccountRecord> {
    let accounts = library.immich_accounts().unwrap_or_default();
    if accounts.len() <= 1 {
        return accounts.into_iter().next();
    }
    let counts: HashMap<String, (i64, i64)> = library
        .read(|c| {
            let mut st = c.prepare_cached(
                "SELECT account_id, COUNT(file_key), COUNT(*) FROM immich_asset GROUP BY account_id",
            )?;
            let mut out = HashMap::new();
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                out.insert(r.get::<_, String>(0)?, (r.get::<_, i64>(1)?, r.get::<_, i64>(2)?));
            }
            Ok(out)
        })
        .unwrap_or_default();
    accounts.into_iter().max_by(|a, b| {
        let (la, ta) = counts.get(&a.id).copied().unwrap_or((0, 0));
        let (lb, tb) = counts.get(&b.id).copied().unwrap_or((0, 0));
        (ta > 0)
            .cmp(&(tb > 0))
            .then_with(|| la.cmp(&lb))
            .then_with(|| ta.cmp(&tb))
            .then_with(|| (!a.user_id.is_empty()).cmp(&!b.user_id.is_empty()))
            .then_with(|| {
                a.last_sync_at
                    .unwrap_or(0.0)
                    .total_cmp(&b.last_sync_at.unwrap_or(0.0))
            })
    })
}

fn read_immich_snapshot(library: &Library) -> (bool, Option<String>, usize, usize, Vec<ImmichAlbumUi>) {
    let Some(acct) = primary_immich_account(library) else {
        return (false, None, 0, 0, Vec::new());
    };
    let (all_count, bin_count) = library
        .read(|c| {
            let all: i64 = c.query_row(
                "SELECT COUNT(*) FROM immich_asset WHERE account_id = ?1 AND is_trashed = 0",
                [&acct.id],
                |r| r.get(0),
            )?;
            let bin: i64 = c.query_row(
                "SELECT COUNT(*) FROM immich_asset WHERE account_id = ?1 AND is_trashed = 1",
                [&acct.id],
                |r| r.get(0),
            )?;
            Ok((all.max(0) as usize, bin.max(0) as usize))
        })
        .unwrap_or((0, 0));
    let albums = library
        .read(|c| {
            let mut st = c.prepare_cached(
                "SELECT id, name, asset_count, is_shared, role FROM immich_album WHERE account_id = ?1 ORDER BY name COLLATE NOCASE",
            )?;
            let rows = st
                .query_map([&acct.id], |r| {
                    let role: String = r.get(4)?;
                    Ok(ImmichAlbumUi {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        count: r.get::<_, i64>(2)?.max(0) as usize,
                        shared: r.get(3)?,
                        read_only_viewer: role.eq_ignore_ascii_case("viewer"),
                    })
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .unwrap_or_default();
    (true, Some(acct.id.clone()), all_count, bin_count, albums)
}

pub fn to_system_time(secs: f64) -> Option<SystemTime> {
    if !secs.is_finite() {
        return None;
    }
    if secs >= 0.0 {
        SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs_f64(secs))
    } else {
        SystemTime::UNIX_EPOCH.checked_sub(Duration::from_secs_f64(-secs))
    }
}

/// Clean Swift-parity camera display name: model name directly (`ILCE-7M4`,
/// `LEICA Q3`, `X-T5`, `iPhone 16 Pro`), falling back to make if model is empty.
pub fn item_camera_label(item: &SessionItem) -> Option<String> {
    let model = item.camera_model.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let make = item.camera_make.as_deref().map(str::trim).filter(|s| !s.is_empty());
    model.or(make).map(str::to_owned)
}

#[derive(Default)]
struct FolderBuilder {
    count: usize,
    children: HashMap<String, FolderBuilder>,
}

impl FolderBuilder {
    /// Zero-allocation folder insertion for existing folder segments.
    fn insert_dir_path(&mut self, dir: &str) {
        let mut node = self;
        for seg in dir.split(['/', '\\']) {
            if seg.is_empty() {
                continue;
            }
            if !node.children.contains_key(seg) {
                node.children.insert(seg.to_owned(), FolderBuilder::default());
            }
            let child = node.children.get_mut(seg).expect("just inserted");
            child.count += 1;
            node = child;
        }
    }

    fn finish(self, root_key: i64, prefix: &str) -> Vec<FolderNode> {
        let mut nodes: Vec<FolderNode> = self
            .children
            .into_iter()
            .map(|(name, child)| {
                let rel_prefix = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
                let count = child.count;
                let children = child.finish(root_key, &rel_prefix);
                FolderNode { root_key, name, rel_prefix, count, children }
            })
            .collect();
        nodes.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.name.cmp(&b.name)));
        nodes
    }
}

pub fn build_sidebar_data(
    db_roots: &[Root],
    items: &[SessionItem],
    album_groups: &[AlbumGroupRecord],
    albums: &[AlbumRecord],
    smart_albums: &[SmartAlbumRecord],
    user_tags: &[(String, i64)],
    missing_count: usize,
) -> SidebarData {
    let mut all_count = 0usize;
    let mut binned_count = 0usize;
    let mut root_counts: HashMap<i64, usize> = HashMap::new();
    let mut root_trees: HashMap<i64, FolderBuilder> = HashMap::new();
    let mut camera_counts: HashMap<String, usize> = HashMap::new();
    let mut unknown_camera_count = 0usize;

    for it in items {
        if it.is_binned {
            binned_count += 1;
            continue;
        }
        all_count += 1;
        *root_counts.entry(it.root_key).or_default() += 1;

        let (dir, _) = split_rel_dir_file(&it.rel_path);
        if !dir.is_empty() {
            root_trees.entry(it.root_key).or_default().insert_dir_path(dir);
        }

        match item_camera_label(it) {
            Some(cam) => *camera_counts.entry(cam).or_default() += 1,
            None => unknown_camera_count += 1,
        }
    }

    let roots = db_roots
        .iter()
        .map(|r| {
            let path = PathBuf::from(&r.path);
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| r.path.clone());
            let folders = root_trees.remove(&r.key).map(|b| b.finish(r.key, "")).unwrap_or_default();
            RootEntry {
                key: r.key,
                name,
                path,
                count: root_counts.get(&r.key).copied().unwrap_or(0),
                folders,
                partial: false,
            }
        })
        .collect();

    let album_group_entries = album_groups
        .iter()
        .map(|g| AlbumGroupEntry { key: g.key, name: g.name.clone(), parent_key: g.parent_key })
        .collect();

    let album_entries = albums
        .iter()
        .map(|a| AlbumEntry {
            key: a.key,
            name: a.name.clone(),
            parent_key: a.parent_key,
            count: a.member_count.max(0) as usize,
        })
        .collect();

    let smart_album_entries = smart_albums
        .iter()
        .map(|s| SmartAlbumEntry { key: s.key, name: s.name.clone(), parent_key: s.parent_key })
        .collect();

    let mut cameras: Vec<(String, usize)> = camera_counts.into_iter().collect();
    cameras.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())));

    let tags = user_tags.iter().map(|(n, c)| (n.clone(), (*c).max(0) as usize)).collect();

    SidebarData {
        all_count,
        binned_count,
        missing_count,
        roots,
        album_groups: album_group_entries,
        albums: album_entries,
        smart_albums: smart_album_entries,
        cameras,
        unknown_camera_count,
        tags,
    }
}

/// Serializable representation of [`mirume_grid::PlaceAnchor`] for per-tab and per-scope scroll restoration.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum SerializedPlaceAnchor {
    Top,
    Bottom,
    Item { id: i64, fraction: f32 },
    ItemAtTop { id: i64 },
}

impl From<PlaceAnchor> for SerializedPlaceAnchor {
    fn from(anchor: PlaceAnchor) -> Self {
        match anchor {
            PlaceAnchor::Top => Self::Top,
            PlaceAnchor::Bottom => Self::Bottom,
            PlaceAnchor::Item { id, fraction } => Self::Item { id, fraction },
            PlaceAnchor::ItemAtTop { id } => Self::ItemAtTop { id },
        }
    }
}

impl From<SerializedPlaceAnchor> for PlaceAnchor {
    fn from(anchor: SerializedPlaceAnchor) -> Self {
        match anchor {
            SerializedPlaceAnchor::Top => Self::Top,
            SerializedPlaceAnchor::Bottom => Self::Bottom,
            SerializedPlaceAnchor::Item { id, fraction } => Self::Item { id, fraction },
            SerializedPlaceAnchor::ItemAtTop { id } => Self::ItemAtTop { id },
        }
    }
}

/// Canonical string key for storing per-scope scroll anchors in [`WorkspaceTab::scope_anchors`].
pub fn scope_anchor_key(scope: &SidebarScope) -> String {
    serde_json::to_string(scope).unwrap_or_else(|_| format!("{scope:?}"))
}

/// One browser/viewer workspace tab inside a window pane.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkspaceTab {
    pub id: u64,
    pub scope: SidebarScope,
    pub multi_scopes: Vec<SidebarScope>,
    pub filter: GridFilter,
    pub viewing: bool,
    pub split: bool,
    pub selected_key: Option<i64>,
    #[serde(default)]
    pub selected_keys: Vec<i64>,
    #[serde(default)]
    pub scroll_anchor: Option<SerializedPlaceAnchor>,
    #[serde(default)]
    pub scope_anchors: HashMap<String, SerializedPlaceAnchor>,
    #[serde(default)]
    pub custom_title: Option<String>,
    #[serde(default)]
    custom_title_scope: Option<SidebarScope>,
}

impl Default for WorkspaceTab {
    fn default() -> Self {
        Self::new(0, SidebarScope::AllMedia)
    }
}

impl WorkspaceTab {
    pub fn new(id: u64, scope: SidebarScope) -> Self {
        Self {
            id,
            scope,
            multi_scopes: Vec::new(),
            filter: GridFilter::default(),
            viewing: false,
            split: false,
            selected_key: None,
            selected_keys: Vec::new(),
            scroll_anchor: None,
            scope_anchors: HashMap::new(),
            custom_title: None,
            custom_title_scope: None,
        }
    }

    pub fn save_scroll_anchor(&mut self, anchor: PlaceAnchor) {
        let ser: SerializedPlaceAnchor = anchor.into();
        self.scroll_anchor = Some(ser);
        self.scope_anchors.insert(scope_anchor_key(&self.scope), ser);
    }

    pub fn restore_scope_anchor(&mut self) -> Option<PlaceAnchor> {
        let ser = self.scope_anchors.get(&scope_anchor_key(&self.scope)).copied();
        self.scroll_anchor = ser;
        ser.map(Into::into)
    }

    pub fn pane_kind(&self) -> PaneContentKind {
        if self.viewing { PaneContentKind::Viewer } else { PaneContentKind::Grid }
    }

    pub fn kind(&self) -> TabKind {
        if self.split {
            TabKind::Split
        } else if self.viewing {
            TabKind::Viewer
        } else {
            TabKind::Grid
        }
    }

    #[allow(dead_code)]
    pub fn title(&self, sidebar: &SidebarData, tr: &Tr) -> String {
        self.title_with_items(sidebar, &[], &[], tr)
    }

    #[allow(dead_code)]
    pub fn title_with_immich(&self, sidebar: &SidebarData, immich_albums: &[ImmichAlbumUi], tr: &Tr) -> String {
        self.title_with_items(sidebar, immich_albums, &[], tr)
    }

    pub fn title_with_snapshot(&self, snap: &LibrarySnapshot, tr: &Tr) -> String {
        if self.viewing
            && let Some(key) = self.selected_key
            && let Some(name) = snap
                .item_by_key(key)
                .and_then(|it| it.path.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
        {
            return name;
        }
        self.title_without_item_scan(&snap.sidebar_data, &snap.immich_albums, tr)
    }

    pub fn title_with_items(
        &self,
        sidebar: &SidebarData,
        immich_albums: &[ImmichAlbumUi],
        items: &[SessionItem],
        tr: &Tr,
    ) -> String {
        if self.viewing
            && let Some(key) = self.selected_key
            && let Some(name) = item_filename_by_key(items, key)
        {
            return name;
        }
        self.title_without_item_scan(sidebar, immich_albums, tr)
    }

    fn title_without_item_scan(&self, sidebar: &SidebarData, immich_albums: &[ImmichAlbumUi], tr: &Tr) -> String {
        if let Some(custom) = self.custom_title.as_deref().filter(|s| !s.is_empty())
            && (self.viewing || self.custom_title_scope.as_ref() == Some(&self.scope))
        {
            return custom.to_owned();
        }
        match &self.scope {
            SidebarScope::AllMedia => tr.t("sidebar-all-media"),
            SidebarScope::Bin => tr.t("sidebar-bin"),
            SidebarScope::MissingFiles => tr.t("sidebar-missing"),
            SidebarScope::UnknownCamera => tr.t("sidebar-unknown-camera"),
            SidebarScope::Camera(cam) => cam.clone(),
            SidebarScope::Root(key) => sidebar
                .roots
                .iter()
                .find(|r| r.key == *key)
                .map(|r| r.name.clone())
                .unwrap_or_else(|| tr.t("sidebar-sources")),
            SidebarScope::Folder { rel_prefix, .. } => {
                rel_prefix.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(rel_prefix).to_owned()
            }
            SidebarScope::Album(key) => sidebar
                .albums
                .iter()
                .find(|a| a.key == *key)
                .map(|a| a.name.clone())
                .unwrap_or_else(|| tr.t("sidebar-albums")),
            SidebarScope::SmartAlbum(key) => sidebar
                .smart_albums
                .iter()
                .find(|a| a.key == *key)
                .map(|a| a.name.clone())
                .unwrap_or_else(|| tr.t("sidebar-albums")),
            SidebarScope::CameraCard(p) => p
                .file_name()
                .map_or_else(|| "Card".to_owned(), |n| n.to_string_lossy().into_owned()),
            SidebarScope::ImmichAll => "Immich".to_owned(),
            SidebarScope::ImmichAlbum(id) => immich_albums
                .iter()
                .find(|a| a.id == *id)
                .map_or_else(|| id.clone(), |a| a.name.clone()),
            SidebarScope::ImmichBin => "Immich Bin".to_owned(),
        }
    }

    #[allow(dead_code)]
    pub fn header(&self, active: bool, sidebar: &SidebarData, tr: &Tr) -> TabHeader {
        self.header_with_items(active, sidebar, &[], &[], tr)
    }

    #[allow(dead_code)]
    pub fn header_with_immich(
        &self,
        active: bool,
        sidebar: &SidebarData,
        immich_albums: &[ImmichAlbumUi],
        tr: &Tr,
    ) -> TabHeader {
        self.header_with_items(active, sidebar, immich_albums, &[], tr)
    }

    pub fn header_with_snapshot(&self, active: bool, snap: &LibrarySnapshot, tr: &Tr) -> TabHeader {
        TabHeader {
            id: self.id,
            title: self.title_with_snapshot(snap, tr),
            kind: self.kind(),
            active,
            filtered: self.filter.has_active_filters(),
        }
    }

    pub fn header_with_items(
        &self,
        active: bool,
        sidebar: &SidebarData,
        immich_albums: &[ImmichAlbumUi],
        items: &[SessionItem],
        tr: &Tr,
    ) -> TabHeader {
        TabHeader {
            id: self.id,
            title: self.title_with_items(sidebar, immich_albums, items, tr),
            kind: self.kind(),
            active,
            filtered: self.filter.has_active_filters(),
        }
    }
}

fn item_filename_by_key(items: &[SessionItem], key: i64) -> Option<String> {
    items
        .iter()
        .find(|it| it.key == key)
        .and_then(|it| it.path.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
}

/// Filters and sorts `snap.items` for the given `scope` and `filter`, returning
/// `(items, grid_sort_order)`.
#[allow(dead_code)]
pub fn filter_and_sort_items(
    snap: &LibrarySnapshot,
    scope: &SidebarScope,
    filter: &GridFilter,
) -> (Vec<SessionItem>, SortOrder) {
    filter_and_sort_items_multi(snap, scope, &[], filter)
}

/// Borrowed camera label (model, else make) for scope matching without allocating.
fn item_camera_label_ref(item: &SessionItem) -> Option<&str> {
    let model = item.camera_model.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let make = item.camera_make.as_deref().map(str::trim).filter(|s| !s.is_empty());
    model.or(make)
}

/// True when `rel` (either separator) equals `prefix` or lies under it, without allocating.
fn rel_under_prefix(rel: &str, prefix: &str) -> bool {
    let prefix = prefix.trim_end_matches('/');
    if rel.len() < prefix.len() {
        return false;
    }
    let (head, tail) = rel.as_bytes().split_at(prefix.len());
    let head_ok = head
        .iter()
        .zip(prefix.as_bytes())
        .all(|(&a, &b)| a == b || (a == b'\\' && b == b'/'));
    head_ok && (tail.is_empty() || tail[0] == b'/' || tail[0] == b'\\')
}

/// ASCII-case-insensitive substring test; `needle` must already be ASCII-lowercased.
fn contains_ascii_ci(hay: &str, needle: &str) -> bool {
    let (h, n) = (hay.as_bytes(), needle.as_bytes());
    if n.is_empty() {
        return true;
    }
    if !needle.is_ascii() {
        return hay.to_lowercase().contains(needle);
    }
    h.len() >= n.len() && h.windows(n.len()).any(|w| w.iter().zip(n).all(|(&a, &b)| a.to_ascii_lowercase() == b))
}

fn item_matches_scope(snap: &LibrarySnapshot, it: &SessionItem, scope: &SidebarScope) -> bool {
    let master_key = || snap.master_file_key(it.key);
    match scope {
        SidebarScope::Bin => it.is_binned,
        SidebarScope::MissingFiles => false,
        SidebarScope::AllMedia => !it.is_binned,
        SidebarScope::Root(rk) => !it.is_binned && it.root_key == *rk,
        SidebarScope::Folder { root_key, rel_prefix } => {
            !it.is_binned && it.root_key == *root_key && rel_under_prefix(&it.rel_path, rel_prefix)
        }
        SidebarScope::Album(ak) => {
            !it.is_binned && snap.album_memberships.get(ak).is_some_and(|s| s.contains(&master_key()))
        }
        SidebarScope::SmartAlbum(sk) => {
            !it.is_binned && snap.smart_album_memberships.get(sk).is_some_and(|s| s.contains(&master_key()))
        }
        SidebarScope::Camera(cam) => !it.is_binned && item_camera_label_ref(it) == Some(cam.as_str()),
        SidebarScope::UnknownCamera => !it.is_binned && item_camera_label_ref(it).is_none(),
        SidebarScope::CameraCard(mount) => !it.is_binned && it.path.starts_with(mount),
        SidebarScope::ImmichAll => !it.is_binned && snap.immich_all_keys.contains(&master_key()),
        SidebarScope::ImmichAlbum(id) => {
            !it.is_binned && snap.immich_album_keys.get(id).is_some_and(|s| s.contains(&master_key()))
        }
        SidebarScope::ImmichBin => snap.immich_bin_keys.contains(&master_key()),
    }
}

/// Zero-allocation ASCII-case-insensitive filename comparator, falling back to
/// Unicode `to_lowercase()` only when non-ASCII bytes are present.
fn cmp_filename_case_insensitive(a: &Path, b: &Path) -> std::cmp::Ordering {
    let sa = a.file_name().and_then(|n| n.to_str());
    let sb = b.file_name().and_then(|n| n.to_str());
    match (sa, sb) {
        (Some(xa), Some(xb)) if xa.is_ascii() && xb.is_ascii() => {
            for (ba, bb) in xa.bytes().zip(xb.bytes()) {
                let ord = ba.to_ascii_lowercase().cmp(&bb.to_ascii_lowercase());
                if ord != std::cmp::Ordering::Equal {
                    return ord;
                }
            }
            xa.len().cmp(&xb.len())
        }
        _ => {
            let na = a.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
            let nb = b.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
            na.cmp(&nb)
        }
    }
}

/// The scope and filter predicate of one grid, built once per refilter and reusable per item
/// (e.g. to decide whether a rating change can alter what a grid shows).
pub struct ItemPredicate<'a> {
    filter: &'a GridFilter,
    query: String,
    scope_groups: [Vec<&'a SidebarScope>; 5],
    include_missing: bool,
    include_immich_remote: bool,
}

impl<'a> ItemPredicate<'a> {
    pub fn new(primary_scope: &'a SidebarScope, multi_scopes: &'a [SidebarScope], filter: &'a GridFilter) -> Self {
        let scopes: Vec<&SidebarScope> =
            if multi_scopes.is_empty() { vec![primary_scope] } else { multi_scopes.iter().collect() };
        // Multi-scope algebra (Swift `LibraryScopeFilter` parity):
        // Union within the same category (e.g. Folder A OR Folder B, Camera A OR Camera B)
        // and intersect across distinct categories (e.g. (Folder A OR Folder B) AND Camera Sony).
        let scope_category = |s: &SidebarScope| -> usize {
            match s {
                SidebarScope::AllMedia | SidebarScope::Root(_) | SidebarScope::Folder { .. } | SidebarScope::CameraCard(_) => 0,
                SidebarScope::Album(_) | SidebarScope::SmartAlbum(_) => 1,
                SidebarScope::Camera(_) | SidebarScope::UnknownCamera => 2,
                SidebarScope::Bin | SidebarScope::MissingFiles => 3,
                SidebarScope::ImmichAll | SidebarScope::ImmichAlbum(_) | SidebarScope::ImmichBin => 4,
            }
        };
        let mut scope_groups: [Vec<&SidebarScope>; 5] = Default::default();
        for s in &scopes {
            scope_groups[scope_category(s)].push(*s);
        }
        Self {
            filter,
            query: filter.search.trim().to_ascii_lowercase(),
            include_missing: scopes.iter().any(|s| matches!(s, SidebarScope::MissingFiles)),
            include_immich_remote: scopes.iter().any(|s| {
                matches!(s, SidebarScope::ImmichAll | SidebarScope::ImmichAlbum(_) | SidebarScope::ImmichBin)
            }),
            scope_groups,
        }
    }

    /// Whether the sort order depends on an item's rating (so a rating change can reorder the grid).
    pub fn sort_depends_on_rating(&self) -> bool {
        self.filter.sort == SortMode::Rating
    }

    fn matches_scope(&self, snap: &LibrarySnapshot, it: &SessionItem) -> bool {
        self.scope_groups
            .iter()
            .filter(|g| !g.is_empty())
            .all(|group| group.iter().any(|s| item_matches_scope(snap, it, s)))
    }

    fn matches_filter(&self, snap: &LibrarySnapshot, it: &SessionItem) -> bool {
        let filter = self.filter;
        let rating_ok = match filter.rating {
            RatingFilter::Any => true,
            RatingFilter::AtLeast(n) => it.rating.unwrap_or(0) >= n,
            RatingFilter::Unrated => it.rating.is_none(),
            RatingFilter::RejectedOnly => it.is_rejected,
        };
        if !rating_ok {
            return false;
        }
        if filter.hide_rejected && filter.rating != RatingFilter::RejectedOnly && it.is_rejected {
            return false;
        }
        let kind_ok = match filter.kind {
            KindFilter::All => true,
            KindFilter::PhotosOnly => matches!(it.kind, MediaKind::Image | MediaKind::Raw),
            KindFilter::RawOnly => it.kind == MediaKind::Raw,
            KindFilter::VideosOnly => it.kind == MediaKind::Video,
        };
        if !kind_ok {
            return false;
        }
        if !filter.labels.is_empty() {
            let matched = it
                .label
                .as_deref()
                .is_some_and(|l| filter.labels.iter().any(|want| want.eq_ignore_ascii_case(l)));
            if !matched {
                return false;
            }
        }
        if !filter.tags.is_empty() {
            let master_key = snap.master_file_key(it.key);
            let matched = snap.file_tags.get(&master_key).is_some_and(|item_tags| {
                filter.tags.iter().all(|want| item_tags.iter().any(|t| t.eq_ignore_ascii_case(want)))
            });
            if !matched {
                return false;
            }
        }
        if filter.edited_only && !it.has_edit {
            return false;
        }
        if !self.query.is_empty() {
            let rel_match = contains_ascii_ci(&it.rel_path, &self.query);
            let name_match = || {
                it.path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| contains_ascii_ci(n, &self.query))
            };
            if !rel_match && !name_match() {
                return false;
            }
        }
        true
    }

    /// Whether a library item (from `snap.items` or Immich remote items) belongs in this grid.
    /// Missing items are handled by the scope, not here.
    pub fn passes(&self, snap: &LibrarySnapshot, it: &SessionItem) -> bool {
        self.matches_scope(snap, it) && self.matches_filter(snap, it)
    }
}

/// Filters and sorts `snap.items` (and `snap.missing_items` when `MissingFiles` is selected)
/// for `primary_scope` unioned with any `multi_scopes`.
///
/// Filters by reference, sorts small precomputed keys, and clones only the survivors in their
/// final order (300k items: ~100 ms → a few tens of ms, see `refilter_bench`).
pub fn filter_and_sort_items_multi(
    snap: &LibrarySnapshot,
    primary_scope: &SidebarScope,
    multi_scopes: &[SidebarScope],
    filter: &GridFilter,
) -> (Vec<SessionItem>, SortOrder) {
    let pred = ItemPredicate::new(primary_scope, multi_scopes, filter);

    let source_iter = snap
        .items
        .iter()
        .chain(if pred.include_immich_remote { snap.immich_remote_items.iter() } else { [].iter() })
        .filter(|it| pred.matches_scope(snap, it))
        .chain(if pred.include_missing { snap.missing_items.iter() } else { [].iter() });

    // Duplicate keys only arise when several sources are chained.
    let needs_dedup = pred.include_immich_remote || pred.include_missing;
    let mut seen_keys = HashSet::new();
    let refs: Vec<&SessionItem> = source_iter
        .filter(|it| !needs_dedup || seen_keys.insert(it.key))
        .filter(|it| pred.matches_filter(snap, it))
        .collect();

    // (anchor_key, (half, copy_number)) once per item instead of twice per comparison.
    let has_groups = !snap.virtual_copy_map.is_empty() || !snap.expanded_pair_anchor.is_empty();
    let meta: Vec<(i64, (u8, i64))> = refs
        .iter()
        .map(|it| {
            if has_groups {
                (snap.display_group_anchor_key(it.key), snap.display_group_member_rank(it.key))
            } else {
                (it.key, (0, 0))
            }
        })
        .collect();
    // Map only active group anchors (masters with VCs or expanded RAW+JPEG pairs) -> index in `refs`
    // so grouped tiles stay strictly contiguous under every sort mode without O(N) overhead on ungrouped libraries.
    let anchor_idx: HashMap<i64, usize> = if has_groups {
        let mut needed: HashSet<i64> =
            HashSet::with_capacity(snap.virtual_copy_map.len() + snap.expanded_pair_anchor.len());
        for &(mk, _, _) in snap.virtual_copy_map.values() {
            needed.insert(snap.expanded_pair_anchor.get(&mk).copied().unwrap_or(mk));
        }
        for &raw_key in snap.expanded_pair_anchor.values() {
            needed.insert(raw_key);
        }
        let mut map = HashMap::with_capacity(needed.len());
        for (i, it) in refs.iter().enumerate() {
            if meta[i].1 == (0, 0) && needed.contains(&it.key) {
                map.insert(it.key, i);
            }
        }
        map
    } else {
        HashMap::new()
    };
    let anchor_ref_idx = |i: usize| -> usize {
        if meta[i].1 == (0, 0) {
            i
        } else {
            anchor_idx.get(&meta[i].0).copied().unwrap_or(i)
        }
    };
    let date = |i: usize| refs[anchor_ref_idx(i)].modified_secs.unwrap_or(f64::NEG_INFINITY);
    let mut order_idx: Vec<u32> = (0..refs.len() as u32).collect();

    let order = match filter.sort {
        SortMode::DateOldest => {
            let keys: Vec<(f64, i64, (u8, i64))> =
                (0..refs.len()).map(|i| (date(i), meta[i].0, meta[i].1)).collect();
            order_idx.sort_unstable_by(|&a, &b| {
                let (ka, kb) = (&keys[a as usize], &keys[b as usize]);
                ka.0.total_cmp(&kb.0).then(ka.1.cmp(&kb.1)).then(ka.2.cmp(&kb.2)).then(a.cmp(&b))
            });
            SortOrder::OldestFirst
        }
        SortMode::DateNewest => {
            // Keep `[RAW, copy_1, ..., JPG, ...]` in `[Leading, Middle, Trailing]` order left-to-right!
            let keys: Vec<(f64, i64, (u8, i64))> =
                (0..refs.len()).map(|i| (date(i), meta[i].0, meta[i].1)).collect();
            order_idx.sort_unstable_by(|&a, &b| {
                let (ka, kb) = (&keys[a as usize], &keys[b as usize]);
                kb.0.total_cmp(&ka.0).then(kb.1.cmp(&ka.1)).then(ka.2.cmp(&kb.2)).then(a.cmp(&b))
            });
            SortOrder::NewestFirst
        }
        SortMode::Filename => {
            order_idx.sort_by(|&a, &b| {
                let (ia, ib) = (a as usize, b as usize);
                let (aa, ab) = (anchor_ref_idx(ia), anchor_ref_idx(ib));
                cmp_filename_case_insensitive(&refs[aa].path, &refs[ab].path)
                    .then(meta[ia].0.cmp(&meta[ib].0))
                    .then(meta[ia].1.cmp(&meta[ib].1))
            });
            SortOrder::OldestFirst
        }
        SortMode::Size => {
            order_idx.sort_unstable_by(|&a, &b| {
                let (ia, ib) = (a as usize, b as usize);
                let (aa, ab) = (anchor_ref_idx(ia), anchor_ref_idx(ib));
                refs[ab]
                    .size
                    .cmp(&refs[aa].size)
                    .then(meta[ia].0.cmp(&meta[ib].0))
                    .then(meta[ia].1.cmp(&meta[ib].1))
                    .then(a.cmp(&b))
            });
            SortOrder::OldestFirst
        }
        SortMode::Rating => {
            // Sort by the group anchor's rating so virtual copies & expanded RAW+JPEG pairs stay contiguous!
            let keys: Vec<(u8, f64)> = (0..refs.len())
                .map(|i| {
                    let ai = anchor_ref_idx(i);
                    let r = refs[ai].rating.unwrap_or(0);
                    (r, refs[ai].modified_secs.unwrap_or(f64::NEG_INFINITY))
                })
                .collect();
            order_idx.sort_unstable_by(|&a, &b| {
                let (ia, ib) = (a as usize, b as usize);
                let (ka, kb) = (&keys[ia], &keys[ib]);
                kb.0.cmp(&ka.0)
                    .then(kb.1.total_cmp(&ka.1))
                    .then(meta[ia].0.cmp(&meta[ib].0))
                    .then(meta[ia].1.cmp(&meta[ib].1))
                    .then(a.cmp(&b))
            });
            SortOrder::OldestFirst
        }
    };

    let out: Vec<SessionItem> = order_idx.into_iter().map(|i| refs[i as usize].clone()).collect();
    (out, order)
}

/// Counts user tags strictly across `selected_items` (never leaking global library tags).
pub fn compute_multi_tag_counts(snap: &LibrarySnapshot, selected_items: &[SessionItem]) -> Vec<(String, usize)> {
    let mut counts: HashMap<String, (String, usize)> = HashMap::new();
    for it in selected_items {
        let master_key = snap.master_file_key(it.key);
        if let Some(tags) = snap.file_tags.get(&master_key) {
            let mut seen_on_item = HashSet::new();
            for tag in tags {
                let low = tag.to_lowercase();
                if seen_on_item.insert(low.clone()) {
                    let entry = counts.entry(low).or_insert_with(|| (tag.clone(), 0));
                    entry.1 += 1;
                }
            }
        }
    }
    let mut out: Vec<(String, usize)> = counts.into_values().collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())));
    out
}

fn format_shutter_speed(secs: f64) -> String {
    if !secs.is_finite() || secs <= 0.0 {
        return String::new();
    }
    if secs >= 1.0 {
        if (secs - secs.round()).abs() < 0.05 {
            format!("{:.0} s", secs.round())
        } else {
            format!("{secs:.1} s")
        }
    } else {
        let denom = (1.0 / secs).round().max(1.0) as u64;
        format!("1/{denom} s")
    }
}

/// Aggregates focal length, aperture, shutter, ISO, cameras, lenses, and date span
/// across `selected_items` using `library.metadata(master_key)`.
pub fn compute_multi_exif_summary(
    library: &Library,
    snap: &LibrarySnapshot,
    selected_items: &[SessionItem],
) -> Option<MultiExifSummaryUi> {
    if selected_items.len() < 2 {
        return None;
    }
    let mut min_focal: Option<f64> = None;
    let mut max_focal: Option<f64> = None;
    let mut min_fnum: Option<f64> = None;
    let mut max_fnum: Option<f64> = None;
    let mut min_exp: Option<f64> = None;
    let mut max_exp: Option<f64> = None;
    let mut min_iso: Option<u32> = None;
    let mut max_iso: Option<u32> = None;
    let mut min_date: Option<f64> = None;
    let mut max_date: Option<f64> = None;

    let mut cameras = Vec::new();
    let mut camera_seen = BTreeSet::new();
    let mut lenses = Vec::new();
    let mut lens_seen = BTreeSet::new();

    // Collect unique master keys once and fetch EXIF metadata in a single batched SQLite query
    // (capped to avoid stalling on gigantic 100k+ Cmd+A selections).
    const MAX_EXIF_SUMMARY_ITEMS: usize = 2_048;
    let mut unique_masters: Vec<i64> = Vec::with_capacity(selected_items.len().min(MAX_EXIF_SUMMARY_ITEMS));
    let mut seen_masters: HashSet<i64> = HashSet::with_capacity(selected_items.len().min(MAX_EXIF_SUMMARY_ITEMS));
    for it in selected_items.iter().take(MAX_EXIF_SUMMARY_ITEMS) {
        let mk = snap.master_file_key(it.key);
        if seen_masters.insert(mk) {
            unique_masters.push(mk);
        }
    }
    let meta_map = library.metadata_batch(&unique_masters).unwrap_or_default();

    for it in selected_items.iter().take(MAX_EXIF_SUMMARY_ITEMS) {
        if let Some(cam) = item_camera_label(it) {
            let key = cam.to_ascii_lowercase();
            if camera_seen.insert(key) {
                cameras.push(cam);
            }
        }
        if let Some(d) = it.modified_secs.filter(|v| v.is_finite()) {
            min_date = Some(min_date.map_or(d, |m| m.min(d)));
            max_date = Some(max_date.map_or(d, |m| m.max(d)));
        }
        let mk = snap.master_file_key(it.key);
        if let Some(meta) = meta_map.get(&mk) {
            if let Some(cd) = meta.capture_date.filter(|v| v.is_finite()) {
                min_date = Some(min_date.map_or(cd, |m| m.min(cd)));
                max_date = Some(max_date.map_or(cd, |m| m.max(cd)));
            }
            if let Some(fl) = meta.focal_length_mm.filter(|v| v.is_finite() && *v > 0.0) {
                min_focal = Some(min_focal.map_or(fl, |m| m.min(fl)));
                max_focal = Some(max_focal.map_or(fl, |m| m.max(fl)));
            }
            if let Some(fnm) = meta.f_number.filter(|v| v.is_finite() && *v > 0.0) {
                min_fnum = Some(min_fnum.map_or(fnm, |m| m.min(fnm)));
                max_fnum = Some(max_fnum.map_or(fnm, |m| m.max(fnm)));
            }
            if let Some(ex) = meta.exposure_time_seconds.filter(|v| v.is_finite() && *v > 0.0) {
                min_exp = Some(min_exp.map_or(ex, |m| m.min(ex)));
                max_exp = Some(max_exp.map_or(ex, |m| m.max(ex)));
            }
            if let Some(iso) = meta.iso.filter(|v| *v > 0) {
                min_iso = Some(min_iso.map_or(iso, |m| m.min(iso)));
                max_iso = Some(max_iso.map_or(iso, |m| m.max(iso)));
            }
            if let Some(lens) = meta.lens_model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let key = lens.to_ascii_lowercase();
                if lens_seen.insert(key) {
                    lenses.push(lens.to_owned());
                }
            }
        }
    }

    let focal_range = min_focal.zip(max_focal).map(|(lo, hi)| {
        if (hi - lo).abs() < 0.2 {
            format!("{lo:.0} mm")
        } else {
            format!("{lo:.0}–{hi:.0} mm")
        }
    });
    let aperture_range = min_fnum.zip(max_fnum).map(|(lo, hi)| {
        if (hi - lo).abs() < 0.05 {
            format!("f/{lo:.1}")
        } else {
            format!("f/{lo:.1}–f/{hi:.1}")
        }
    });
    let shutter_range = min_exp.zip(max_exp).map(|(lo, hi)| {
        let a = format_shutter_speed(lo);
        let b = format_shutter_speed(hi);
        if a == b { a } else { format!("{a} – {b}") }
    });
    let iso_range = min_iso.zip(max_iso).map(|(lo, hi)| {
        if lo == hi {
            format!("ISO {lo}")
        } else {
            format!("ISO {lo}–{hi}")
        }
    });
    let date_range = min_date.zip(max_date).map(|(lo, hi)| {
        let d0 = mirume_ui::chrome::format_day((lo / 86_400.0).floor() as i32);
        let d1 = mirume_ui::chrome::format_day((hi / 86_400.0).floor() as i32);
        if d0 == d1 { d0 } else { format!("{d0} – {d1}") }
    });

    Some(MultiExifSummaryUi {
        focal_range,
        aperture_range,
        shutter_range,
        iso_range,
        cameras,
        lenses,
        date_range,
    })
}

/// Applies selected tool groups from `src` onto `dst` across all 28 tool groups,
/// returning the normalized merged recipe.
pub fn apply_selective_paste(dst: &EditRecipe, src: &EditRecipe, opts: &PasteEditsState) -> EditRecipe {
    let mut out = dst.clone();
    if !opts.use_tool_mask {
        if opts.include_wb {
            out.white_balance = src.white_balance;
        }
        if opts.include_tone {
            out.exposure = src.exposure;
        }
        if opts.include_hdr {
            out.high_dynamic_range = src.high_dynamic_range;
        }
        if opts.include_clarity {
            out.clarity = src.clarity;
        }
        if opts.include_color_bw {
            out.levels = src.levels;
            out.curves = src.curves.clone();
            out.curves_extra = src.curves_extra.clone();
            out.black_and_white = src.black_and_white;
        }
        if opts.include_effects {
            out.dehaze = src.dehaze;
            out.vignette = src.vignette;
            out.grain = src.grain;
        }
        if opts.include_masks {
            out.layers = src.layers.clone();
            out.mask_layers = src.mask_layers.clone();
        }
        return out.normalized();
    }

    for group in PasteToolGroup::ALL {
        if !opts.is_checked(group) {
            continue;
        }
        match group {
            PasteToolGroup::BaseCharacteristics => out.base = src.base,
            PasteToolGroup::Crop => {
                let src_crop = src.geometry.as_ref().and_then(|g| g.crop);
                if src_crop.is_some() || out.geometry.is_some() {
                    let mut geo = out.geometry.unwrap_or_default();
                    geo.crop = src_crop;
                    out.geometry = Some(geo);
                }
            }
            PasteToolGroup::RotationFlip => {
                let s = src.geometry.unwrap_or_default();
                if s.angle.abs() > 1e-6
                    || s.quarter_turns != 0
                    || s.flip_horizontal
                    || s.flip_vertical
                    || out.geometry.is_some()
                {
                    let mut geo = out.geometry.unwrap_or_default();
                    geo.angle = s.angle;
                    geo.quarter_turns = s.quarter_turns;
                    geo.flip_horizontal = s.flip_horizontal;
                    geo.flip_vertical = s.flip_vertical;
                    out.geometry = Some(geo);
                }
            }
            PasteToolGroup::Keystone => out.keystone = src.keystone,
            PasteToolGroup::LensCorrection => out.lens = src.lens,
            PasteToolGroup::WhiteBalance => out.white_balance = src.white_balance,
            PasteToolGroup::Exposure => out.exposure = src.exposure,
            PasteToolGroup::Hdr => out.high_dynamic_range = src.high_dynamic_range,
            PasteToolGroup::AdaptiveTone => out.adaptive_tone = src.adaptive_tone,
            PasteToolGroup::Levels => out.levels = src.levels,
            PasteToolGroup::ToneCurve => {
                out.curves = src.curves.clone();
                out.curves_extra = src.curves_extra.clone();
            }
            PasteToolGroup::Clarity => out.clarity = src.clarity,
            PasteToolGroup::Dehaze => out.dehaze = src.dehaze,
            PasteToolGroup::ColorBalance => out.color_balance = src.color_balance,
            PasteToolGroup::ColorEditor => out.color_editor = src.color_editor.clone(),
            PasteToolGroup::BlackAndWhite => out.black_and_white = src.black_and_white,
            PasteToolGroup::Monochrome => out.monochrome = src.monochrome,
            PasteToolGroup::FilmLuts => out.luts = src.luts.clone(),
            PasteToolGroup::Vignette => {
                out.vignette = src.vignette;
                out.vignette_geometry = src.vignette_geometry;
            }
            PasteToolGroup::BurnEdges => out.burn_edges = src.burn_edges,
            PasteToolGroup::FilmGrain => {
                out.grain = src.grain;
                out.grain_style = src.grain_style;
            }
            PasteToolGroup::Sharpening => out.sharpening = src.sharpening,
            PasteToolGroup::NoiseReduction => out.noise_reduction = src.noise_reduction,
            PasteToolGroup::Smoothing => out.smoothing = src.smoothing,
            PasteToolGroup::Defringe => out.purple_fringe = src.purple_fringe,
            PasteToolGroup::Moire => out.moire = src.moire,
            PasteToolGroup::HighlightProtection => out.protection = src.protection,
            PasteToolGroup::MaskLayers => {
                out.mask_layers = src.mask_layers.clone();
                out.layers = src.layers.clone();
            }
        }
    }
    out.normalized()
}

pub fn to_viewer_compare(choice: CompareChoice) -> CompareMode {
    match choice {
        CompareChoice::Off => CompareMode::Off,
        CompareChoice::Before => CompareMode::Before,
        CompareChoice::Split(p) => CompareMode::Split { position: p }.clamped(),
        CompareChoice::SideBySide => CompareMode::SideBySide,
    }
}

pub fn to_viewer_bg(bg: SurroundBg) -> ViewerBackground {
    match bg {
        SurroundBg::Black => ViewerBackground::Black,
        SurroundBg::Dark => ViewerBackground::Dark,
        SurroundBg::MidGrey => ViewerBackground::MidGrey,
        SurroundBg::LightGrey => ViewerBackground::LightGrey,
        SurroundBg::White => ViewerBackground::White,
    }
}

/// One item queued inside an export job.
pub struct ExportItemSpec {
    pub source_path: PathBuf,
    pub kind: MediaKind,
    pub orientation: Option<u16>,
    pub recipe: EditRecipe,
    pub output_filename: String,
    pub external_masks: Option<Arc<ExternalMaskProvider>>,
    pub as_shot_wb: Option<(f64, f64)>,
}

/// Parameters for a single- or multi-item non-destructive tiled export job.
pub struct ExportRequest {
    pub protected_roots: Vec<PathBuf>,
    pub items: Vec<ExportItemSpec>,
    pub format: ExportFormatChoice,
    pub quality: u8,
    pub resize: ExportResizeChoice,
    pub resize_px: u32,
    pub resize_percent: u8,
    pub destination: PathBuf,
    pub lut_resolver: Option<Arc<dyn LutResolver>>,
    pub library: Option<Arc<Library>>,
}

fn target_dimensions(w: u32, h: u32, resize: ExportResizeChoice, px: u32, pct: u8) -> (u32, u32) {
    if w == 0 || h == 0 {
        return (w, h);
    }
    match resize {
        ExportResizeChoice::Original => (w, h),
        ExportResizeChoice::LongEdge => {
            let cap = px.max(64);
            let long = w.max(h);
            if long <= cap {
                (w, h)
            } else {
                let s = f64::from(cap) / f64::from(long);
                (((f64::from(w) * s).round() as u32).max(1), ((f64::from(h) * s).round() as u32).max(1))
            }
        }
        ExportResizeChoice::ShortEdge => {
            let cap = px.max(64);
            let short = w.min(h);
            if short <= cap {
                (w, h)
            } else {
                let s = f64::from(cap) / f64::from(short);
                (((f64::from(w) * s).round() as u32).max(1), ((f64::from(h) * s).round() as u32).max(1))
            }
        }
        ExportResizeChoice::Percent => {
            let scale = f64::from(pct.clamp(10, 100)) / 100.0;
            (((f64::from(w) * scale).round() as u32).max(1), ((f64::from(h) * scale).round() as u32).max(1))
        }
    }
}

/// Registers `dest_dir` with `gate` (using `allow_export_folder` + `library.register_export_folder`
/// when `dest_dir` is a dedicated subfolder inside a protected library root, or `gate.allow` otherwise).
pub fn allow_and_register_export_dir(
    gate: &WriteGate,
    library: Option<&Library>,
    protected_roots: &[PathBuf],
    dest_dir: &Path,
) -> Result<(), String> {
    if !dest_dir.exists()
        && let Some(parent) = dest_dir.parent()
    {
        // Check whether `dest_dir` lies strictly inside any protected root.
        let parent_canon = parent.canonicalize().unwrap_or_else(|_| parent.to_path_buf());
        let target_inside_root = protected_roots.iter().find_map(|root| {
            let rc = root.canonicalize().unwrap_or_else(|_| root.clone());
            if parent_canon.starts_with(&rc) {
                let rel_parent = parent_canon.strip_prefix(&rc).ok()?;
                let leaf = dest_dir.file_name()?;
                let rel = if rel_parent.as_os_str().is_empty() {
                    PathBuf::from(leaf)
                } else {
                    rel_parent.join(leaf)
                };
                Some((root.clone(), rc, rel))
            } else {
                None
            }
        });
        if let Some((orig_root, _, rel)) = target_inside_root {
            gate.allow_export_folder(dest_dir)
                .map_err(|e| format!("destination error: {e}"))?;
            let _ = gate.create_allowed_root(dest_dir);
            if let Some(lib) = library
                && let Ok(db_roots) = lib.roots()
            {
                let orig_canon = orig_root.canonicalize().unwrap_or_else(|_| orig_root.clone());
                for r in db_roots {
                    let rp = PathBuf::from(&r.path);
                    let rc = rp.canonicalize().unwrap_or(rp);
                    if rc == orig_canon {
                        let _ = lib.register_export_folder(r.key, &rel.to_string_lossy());
                    }
                }
            }
            return Ok(());
        }
    }

    let dest_canon = dest_dir.canonicalize().unwrap_or_else(|_| dest_dir.to_path_buf());
    for root in protected_roots {
        let rc = root.canonicalize().unwrap_or_else(|_| root.clone());
        if dest_canon.starts_with(&rc) && dest_canon != rc {
            gate.allow_export_folder(dest_dir)
                .map_err(|e| format!("destination error: {e}"))?;
            if !dest_dir.exists() {
                let _ = gate.create_allowed_root(dest_dir);
            }
            if let Some(lib) = library
                && let Ok(rel) = dest_canon.strip_prefix(&rc)
                && let Ok(db_roots) = lib.roots()
            {
                for r in db_roots {
                    let rp = PathBuf::from(&r.path);
                    if rp.canonicalize().unwrap_or(rp) == rc {
                        let _ = lib.register_export_folder(r.key, &rel.to_string_lossy());
                    }
                }
            }
            return Ok(());
        }
    }

    gate.allow(dest_dir).map_err(|e| format!("destination error: {e}"))?;
    if !dest_dir.exists() {
        let _ = gate.create_allowed_root(dest_dir);
    }
    Ok(())
}

/// Runs a non-destructive tiled export (single or batch) strictly through a
/// fresh [`WriteGate`] protecting every library source root and allowing only `req.destination`.
pub fn run_export_job(
    fs: &dyn SourceFs,
    req: &ExportRequest,
    gpu: Option<&GpuContext>,
) -> Result<String, String> {
    if req.items.is_empty() {
        return Err("nothing selected to export".into());
    }
    let gate = WriteGate::new();
    for root in &req.protected_roots {
        let _ = gate.protect(root);
    }
    allow_and_register_export_dir(&gate, req.library.as_deref(), &req.protected_roots, &req.destination)?;

    let export_fmt = match req.format {
        ExportFormatChoice::Jpeg => ExportFormat::Jpeg { quality: req.quality },
        ExportFormatChoice::Png8 => ExportFormat::Png8,
        ExportFormatChoice::Png16 => ExportFormat::Png16,
        ExportFormatChoice::Tiff16 => ExportFormat::Tiff16,
    };

    let mut scratch = DecoderScratch::default();
    let mut total_bytes = 0usize;
    let mut last_summary = String::new();

    for spec in &req.items {
        let clean_name = Path::new(spec.output_filename.trim())
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("export.{}", req.format.extension()));
        let mut dest_path = req.destination.join(&clean_name);
        if dest_path.extension().is_none() {
            dest_path.set_extension(req.format.extension());
        }

        let (decoded, _) = scratch
            .load_preview(fs, &spec.source_path, spec.kind, PreviewPurpose::Viewer, u32::MAX, spec.orientation)
            .map_err(|e| format!("decode failed: {e}"))?;
        let (tw, th) = target_dimensions(decoded.width, decoded.height, req.resize, req.resize_px, req.resize_percent);
        let resized = scratch
            .resize_exact(decoded.width, decoded.height, decoded.rgba, tw, th)
            .map_err(|e| format!("resize failed: {e}"))?;
        let tiles = TileImage::from_rgba8_srgb(resized.width, resized.height, &resized.rgba);

        let dev_ctx = ExportDevelopContext::default()
            .with_lut_resolver(req.lut_resolver.clone())
            .with_external_masks(spec.external_masks.clone())
            .with_is_raw(spec.kind == MediaKind::Raw)
            .with_as_shot_wb(spec.as_shot_wb);

        let outcome = export_tiled_image_with_context(
            &tiles,
            1,
            &spec.recipe,
            &dest_path,
            &ExportOptions { format: export_fmt },
            &gate,
            gpu,
            &dev_ctx,
        )
        .map_err(|e| e.to_string())?;
        total_bytes += outcome.bytes_written;
        last_summary = format!(
            "Exported {} ({}x{}, {:.1} KB)",
            outcome.output_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            outcome.width,
            outcome.height,
            outcome.bytes_written as f64 / 1024.0
        );
    }

    if req.items.len() == 1 {
        Ok(last_summary)
    } else {
        Ok(format!("Exported {} photos ({:.1} MB)", req.items.len(), total_bytes as f64 / (1024.0 * 1024.0)))
    }
}

// ---- Recursive Multi-Pane Workspace Tree (`WorkspaceManager`) --------------------

const MAX_CLOSED_TABS: usize = 10;

/// Internal recursive pane node owning live [`WorkspaceTab`] state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum PaneNode {
    Leaf {
        pane_id: u64,
        tabs: Vec<WorkspaceTab>,
        active_tab_id: u64,
        #[serde(default)]
        linked_peer: Option<u64>,
    },
    Split {
        split_id: u64,
        axis: WorkspaceSplitAxis,
        ratio: f32,
        first: Box<PaneNode>,
        second: Box<PaneNode>,
    },
}

impl Default for PaneNode {
    fn default() -> Self {
        Self::Leaf {
            pane_id: 1,
            tabs: vec![WorkspaceTab::new(1, SidebarScope::AllMedia)],
            active_tab_id: 1,
            linked_peer: None,
        }
    }
}

impl PaneNode {
    fn leaf_ids(&self, out: &mut Vec<u64>) {
        match self {
            Self::Leaf { pane_id, .. } => out.push(*pane_id),
            Self::Split { first, second, .. } => {
                first.leaf_ids(out);
                second.leaf_ids(out);
            }
        }
    }

    fn find_leaf(&self, target: u64) -> Option<&Self> {
        match self {
            Self::Leaf { pane_id, .. } if *pane_id == target => Some(self),
            Self::Leaf { .. } => None,
            Self::Split { first, second, .. } => first.find_leaf(target).or_else(|| second.find_leaf(target)),
        }
    }

    fn find_leaf_mut(&mut self, target: u64) -> Option<&mut Self> {
        match self {
            Self::Leaf { pane_id, .. } if *pane_id == target => Some(self),
            Self::Leaf { .. } => None,
            Self::Split { first, second, .. } => first.find_leaf_mut(target).or_else(|| second.find_leaf_mut(target)),
        }
    }

    fn contains_leaf(&self, target: u64) -> bool {
        self.find_leaf(target).is_some()
    }

    fn first_leaf_id(&self) -> u64 {
        match self {
            Self::Leaf { pane_id, .. } => *pane_id,
            Self::Split { first, .. } => first.first_leaf_id(),
        }
    }

    fn last_leaf_id(&self) -> u64 {
        match self {
            Self::Leaf { pane_id, .. } => *pane_id,
            Self::Split { second, .. } => second.last_leaf_id(),
        }
    }

    #[allow(dead_code)]
    fn to_ui(&self, sidebar: &SidebarData, tr: &Tr) -> WorkspaceNodeUi {
        self.to_ui_with_items(sidebar, &[], &[], tr)
    }

    #[allow(dead_code)]
    fn to_ui_with_immich(&self, sidebar: &SidebarData, immich_albums: &[ImmichAlbumUi], tr: &Tr) -> WorkspaceNodeUi {
        self.to_ui_with_items(sidebar, immich_albums, &[], tr)
    }

    fn to_ui_with_snapshot(&self, snap: &LibrarySnapshot, tr: &Tr) -> WorkspaceNodeUi {
        match self {
            Self::Leaf { pane_id, tabs, active_tab_id, linked_peer } => WorkspaceNodeUi::Leaf {
                pane_id: *pane_id,
                tabs: tabs
                    .iter()
                    .map(|t| WorkspaceLeafTab {
                        id: t.id,
                        title: t.title_with_snapshot(snap, tr),
                        kind: t.pane_kind(),
                        scope: t.scope.clone(),
                        filtered: t.filter.has_active_filters(),
                    })
                    .collect(),
                active_tab_id: *active_tab_id,
                linked_peer: *linked_peer,
            },
            Self::Split { split_id, axis, ratio, first, second } => WorkspaceNodeUi::Split {
                split_id: *split_id,
                axis: *axis,
                ratio: *ratio,
                first: Box::new(first.to_ui_with_snapshot(snap, tr)),
                second: Box::new(second.to_ui_with_snapshot(snap, tr)),
            },
        }
    }

    #[allow(dead_code)]
    fn to_ui_with_items(
        &self,
        sidebar: &SidebarData,
        immich_albums: &[ImmichAlbumUi],
        items: &[SessionItem],
        tr: &Tr,
    ) -> WorkspaceNodeUi {
        match self {
            Self::Leaf { pane_id, tabs, active_tab_id, linked_peer } => WorkspaceNodeUi::Leaf {
                pane_id: *pane_id,
                tabs: tabs
                    .iter()
                    .map(|t| WorkspaceLeafTab {
                        id: t.id,
                        title: t.title_with_items(sidebar, immich_albums, items, tr),
                        kind: t.pane_kind(),
                        scope: t.scope.clone(),
                        filtered: t.filter.has_active_filters(),
                    })
                    .collect(),
                active_tab_id: *active_tab_id,
                linked_peer: *linked_peer,
            },
            Self::Split { split_id, axis, ratio, first, second } => WorkspaceNodeUi::Split {
                split_id: *split_id,
                axis: *axis,
                ratio: *ratio,
                first: Box::new(first.to_ui_with_items(sidebar, immich_albums, items, tr)),
                second: Box::new(second.to_ui_with_items(sidebar, immich_albums, items, tr)),
            },
        }
    }

    fn set_split_ratio(&mut self, target_split_id: u64, new_ratio: f32) -> bool {
        match self {
            Self::Leaf { .. } => false,
            Self::Split { split_id, ratio, first, second, .. } => {
                if *split_id == target_split_id {
                    *ratio = new_ratio.clamp(0.15, 0.85);
                    true
                } else {
                    first.set_split_ratio(target_split_id, new_ratio)
                        || second.set_split_ratio(target_split_id, new_ratio)
                }
            }
        }
    }

    fn split_leaf(
        &mut self,
        target_pane_id: u64,
        split_id: u64,
        axis: WorkspaceSplitAxis,
        new_leaf: PaneNode,
    ) -> bool {
        self.split_leaf_ordered(target_pane_id, split_id, axis, new_leaf, false)
    }

    fn split_leaf_ordered(
        &mut self,
        target_pane_id: u64,
        split_id: u64,
        axis: WorkspaceSplitAxis,
        new_leaf: PaneNode,
        insert_first: bool,
    ) -> bool {
        match self {
            Self::Leaf { pane_id, .. } if *pane_id == target_pane_id => {
                let placeholder = Self::Leaf {
                    pane_id: 0,
                    tabs: Vec::new(),
                    active_tab_id: 0,
                    linked_peer: None,
                };
                let current = std::mem::replace(self, placeholder);
                let (first, second) = if insert_first {
                    (Box::new(new_leaf), Box::new(current))
                } else {
                    (Box::new(current), Box::new(new_leaf))
                };
                *self = Self::Split {
                    split_id,
                    axis,
                    ratio: 0.5,
                    first,
                    second,
                };
                true
            }
            Self::Leaf { .. } => false,
            Self::Split { first, second, .. } => {
                first.split_leaf_ordered(target_pane_id, split_id, axis, new_leaf.clone(), insert_first)
                    || second.split_leaf_ordered(target_pane_id, split_id, axis, new_leaf, insert_first)
            }
        }
    }

    fn from_ui_node(
        node: &WorkspaceNodeUi,
        max_pane: &mut u64,
        max_split: &mut u64,
        max_tab: &mut u64,
    ) -> Option<Self> {
        match node {
            WorkspaceNodeUi::Leaf { pane_id, tabs, active_tab_id, linked_peer } => {
                if tabs.is_empty() {
                    return None;
                }
                let pid = if *pane_id == 0 {
                    *max_pane += 1;
                    *max_pane
                } else {
                    *max_pane = (*max_pane).max(*pane_id);
                    *pane_id
                };
                let mut built_tabs = Vec::with_capacity(tabs.len());
                for lt in tabs {
                    let tid = if lt.id == 0 {
                        *max_tab += 1;
                        *max_tab
                    } else {
                        *max_tab = (*max_tab).max(lt.id);
                        lt.id
                    };
                    let mut wt = WorkspaceTab::new(tid, lt.scope.clone());
                    wt.viewing = lt.kind == PaneContentKind::Viewer;
                    built_tabs.push(wt);
                }
                let active = if built_tabs.iter().any(|t| t.id == *active_tab_id) {
                    *active_tab_id
                } else {
                    built_tabs[0].id
                };
                Some(Self::Leaf {
                    pane_id: pid,
                    tabs: built_tabs,
                    active_tab_id: active,
                    linked_peer: *linked_peer,
                })
            }
            WorkspaceNodeUi::Split { split_id, axis, ratio, first, second } => {
                let sid = if *split_id == 0 {
                    *max_split += 1;
                    *max_split
                } else {
                    *max_split = (*max_split).max(*split_id);
                    *split_id
                };
                let f = Self::from_ui_node(first, max_pane, max_split, max_tab);
                let s = Self::from_ui_node(second, max_pane, max_split, max_tab);
                match (f, s) {
                    (Some(fn_), Some(sn)) => Some(Self::Split {
                        split_id: sid,
                        axis: *axis,
                        ratio: ratio.clamp(0.15, 0.85),
                        first: Box::new(fn_),
                        second: Box::new(sn),
                    }),
                    (Some(only), None) | (None, Some(only)) => Some(only),
                    (None, None) => None,
                }
            }
        }
    }

    #[allow(clippy::wrong_self_convention)]
    fn from_persisted_node(
        &self,
        max_pane: &mut u64,
        max_split: &mut u64,
        max_tab: &mut u64,
    ) -> Option<Self> {
        match self {
            Self::Leaf { pane_id, tabs, active_tab_id, linked_peer } => {
                if tabs.is_empty() {
                    return None;
                }
                let pid = if *pane_id == 0 {
                    *max_pane += 1;
                    *max_pane
                } else {
                    *max_pane = (*max_pane).max(*pane_id);
                    *pane_id
                };
                let mut restored_tabs = Vec::with_capacity(tabs.len());
                for t in tabs {
                    let mut wt = t.clone();
                    if wt.id == 0 {
                        *max_tab += 1;
                        wt.id = *max_tab;
                    } else {
                        *max_tab = (*max_tab).max(wt.id);
                    }
                    restored_tabs.push(wt);
                }
                let active = if restored_tabs.iter().any(|t| t.id == *active_tab_id) {
                    *active_tab_id
                } else {
                    restored_tabs[0].id
                };
                Some(Self::Leaf {
                    pane_id: pid,
                    tabs: restored_tabs,
                    active_tab_id: active,
                    linked_peer: *linked_peer,
                })
            }
            Self::Split { split_id, axis, ratio, first, second } => {
                let sid = if *split_id == 0 {
                    *max_split += 1;
                    *max_split
                } else {
                    *max_split = (*max_split).max(*split_id);
                    *split_id
                };
                let f = first.from_persisted_node(max_pane, max_split, max_tab);
                let s = second.from_persisted_node(max_pane, max_split, max_tab);
                match (f, s) {
                    (Some(fn_), Some(sn)) => Some(Self::Split {
                        split_id: sid,
                        axis: *axis,
                        ratio: if ratio.is_finite() { ratio.clamp(0.15, 0.85) } else { 0.5 },
                        first: Box::new(fn_),
                        second: Box::new(sn),
                    }),
                    (Some(only), None) | (None, Some(only)) => Some(only),
                    (None, None) => None,
                }
            }
        }
    }

    fn sanitize_links(&mut self, valid_panes: &HashSet<u64>) {
        match self {
            Self::Leaf { pane_id, linked_peer, .. } => {
                if let Some(peer) = *linked_peer
                    && (peer == *pane_id || !valid_panes.contains(&peer))
                {
                    *linked_peer = None;
                }
            }
            Self::Split { first, second, .. } => {
                first.sanitize_links(valid_panes);
                second.sanitize_links(valid_panes);
            }
        }
    }

    fn remove_empty_leaves(&mut self) -> bool {
        match self {
            Self::Leaf { tabs, .. } => tabs.is_empty(),
            Self::Split { first, second, .. } => {
                let f_empty = first.remove_empty_leaves();
                let s_empty = second.remove_empty_leaves();
                if f_empty && s_empty {
                    return true;
                }
                if f_empty {
                    let keep = std::mem::replace(
                        second.as_mut(),
                        Self::Leaf { pane_id: 0, tabs: Vec::new(), active_tab_id: 0, linked_peer: None },
                    );
                    *self = keep;
                } else if s_empty {
                    let keep = std::mem::replace(
                        first.as_mut(),
                        Self::Leaf { pane_id: 0, tabs: Vec::new(), active_tab_id: 0, linked_peer: None },
                    );
                    *self = keep;
                }
                false
            }
        }
    }

    fn clear_links_to(&mut self, dead_pane_id: u64) {
        match self {
            Self::Leaf { linked_peer, .. } => {
                if *linked_peer == Some(dead_pane_id) {
                    *linked_peer = None;
                }
            }
            Self::Split { first, second, .. } => {
                first.clear_links_to(dead_pane_id);
                second.clear_links_to(dead_pane_id);
            }
        }
    }

    fn for_each_tab_mut(&mut self, f: &mut impl FnMut(&mut WorkspaceTab)) {
        match self {
            Self::Leaf { tabs, .. } => {
                for t in tabs {
                    f(t);
                }
            }
            Self::Split { first, second, .. } => {
                first.for_each_tab_mut(f);
                second.for_each_tab_mut(f);
            }
        }
    }

    fn focus_neighbor(&self, focused: u64, dir: FocusDirection) -> Option<u64> {
        match self {
            Self::Leaf { .. } => None,
            Self::Split { axis, first, second, .. } => {
                let in_first = first.contains_leaf(focused);
                let in_second = second.contains_leaf(focused);
                if in_first {
                    if let Some(inner) = first.focus_neighbor(focused, dir) {
                        return Some(inner);
                    }
                    let crosses = matches!(
                        (axis, dir),
                        (WorkspaceSplitAxis::Horizontal, FocusDirection::Right)
                            | (WorkspaceSplitAxis::Vertical, FocusDirection::Down)
                    );
                    if crosses {
                        return Some(second.first_leaf_id());
                    }
                } else if in_second {
                    if let Some(inner) = second.focus_neighbor(focused, dir) {
                        return Some(inner);
                    }
                    let crosses = matches!(
                        (axis, dir),
                        (WorkspaceSplitAxis::Horizontal, FocusDirection::Left)
                            | (WorkspaceSplitAxis::Vertical, FocusDirection::Up)
                    );
                    if crosses {
                        return Some(first.last_leaf_id());
                    }
                }
                None
            }
        }
    }
}

/// Full serializable workspace layout preserving every tab's `selected_key`, `filter`,
/// `viewing`, `multi_scopes`, `scroll_anchor`, and `scope_anchors` across relaunches.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PersistedWorkspace {
    pub root: PaneNode,
    pub focused_pane_id: u64,
}

impl Default for PersistedWorkspace {
    fn default() -> Self {
        Self {
            root: PaneNode::default(),
            focused_pane_id: 1,
        }
    }
}

/// Per-window recursive multi-pane workspace manager with 10-deep closed-tab stack
/// (`⇧⌘T`), Linked Grid↔Viewer (`⌥⌘L`), and Tear-Off Tab support.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceManager {
    pub root: PaneNode,
    pub focused_pane_id: u64,
    pub closed_tabs: Vec<WorkspaceTab>,
    next_pane_id: u64,
    next_split_id: u64,
    next_tab_id: u64,
}

impl Serialize for WorkspaceManager {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.to_persisted().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for WorkspaceManager {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let persisted = PersistedWorkspace::deserialize(deserializer)?;
        Ok(Self::from_persisted(&persisted))
    }
}

impl WorkspaceManager {
    pub fn new(initial_tab: WorkspaceTab) -> Self {
        let tid = initial_tab.id.max(1);
        let mut tab = initial_tab;
        tab.id = tid;
        Self {
            root: PaneNode::Leaf {
                pane_id: 1,
                tabs: vec![tab],
                active_tab_id: tid,
                linked_peer: None,
            },
            focused_pane_id: 1,
            closed_tabs: Vec::new(),
            next_pane_id: 2,
            next_split_id: 1,
            next_tab_id: tid + 1,
        }
    }

    pub fn to_persisted(&self) -> PersistedWorkspace {
        const MAX_PERSISTED_SELECTED_KEYS: usize = 64;
        let mut root = self.root.clone();
        root.for_each_tab_mut(&mut |tab| {
            if tab.selected_keys.len() > MAX_PERSISTED_SELECTED_KEYS {
                tab.selected_keys.truncate(MAX_PERSISTED_SELECTED_KEYS);
                if let Some(pk) = tab.selected_key
                    && !tab.selected_keys.contains(&pk)
                    && let Some(last) = tab.selected_keys.last_mut()
                {
                    *last = pk;
                }
            }
        });
        PersistedWorkspace {
            root,
            focused_pane_id: self.focused_pane_id,
        }
    }

    /// Reconstructs a live [`WorkspaceManager`] from a [`PersistedWorkspace`], preserving
    /// every tab's `selected_key`, `filter`, `viewing`, `scroll_anchor`, and `scope_anchors`.
    pub fn from_persisted(persisted: &PersistedWorkspace) -> Self {
        let mut max_pane = 0u64;
        let mut max_split = 0u64;
        let mut max_tab = 0u64;
        let Some(mut root) = persisted.root.from_persisted_node(&mut max_pane, &mut max_split, &mut max_tab) else {
            return Self::new(WorkspaceTab::new(1, SidebarScope::AllMedia));
        };
        let mut ids = Vec::new();
        root.leaf_ids(&mut ids);
        let valid_set: HashSet<u64> = ids.iter().copied().collect();
        root.sanitize_links(&valid_set);
        let focused_pane_id = if root.contains_leaf(persisted.focused_pane_id) {
            persisted.focused_pane_id
        } else {
            root.first_leaf_id()
        };
        Self {
            root,
            focused_pane_id,
            closed_tabs: Vec::new(),
            next_pane_id: max_pane.saturating_add(1).max(2),
            next_split_id: max_split.saturating_add(1).max(1),
            next_tab_id: max_tab.saturating_add(1).max(2),
        }
    }

    /// Reconstructs a live [`WorkspaceManager`] from a persisted [`WorkspaceTreeUi`].
    pub fn from_tree_ui(tree: &WorkspaceTreeUi) -> Self {
        let mut max_pane = 0u64;
        let mut max_split = 0u64;
        let mut max_tab = 0u64;
        let Some(mut root) = PaneNode::from_ui_node(&tree.root, &mut max_pane, &mut max_split, &mut max_tab) else {
            return Self::new(WorkspaceTab::new(1, SidebarScope::AllMedia));
        };
        let mut ids = Vec::new();
        root.leaf_ids(&mut ids);
        let valid_set: HashSet<u64> = ids.iter().copied().collect();
        root.sanitize_links(&valid_set);
        let focused_pane_id = if root.contains_leaf(tree.focused_pane_id) {
            tree.focused_pane_id
        } else {
            root.first_leaf_id()
        };
        Self {
            root,
            focused_pane_id,
            closed_tabs: Vec::new(),
            next_pane_id: max_pane.saturating_add(1).max(2),
            next_split_id: max_split.saturating_add(1).max(1),
            next_tab_id: max_tab.saturating_add(1).max(2),
        }
    }

    /// Returns `(active_tab, linked_peer)` for `pane_id`.
    pub fn pane_active_tab(&self, pane_id: u64) -> Option<(&WorkspaceTab, Option<u64>)> {
        if let Some(PaneNode::Leaf { tabs, active_tab_id, linked_peer, .. }) = self.root.find_leaf(pane_id) {
            let tab = tabs.iter().find(|t| t.id == *active_tab_id).or_else(|| tabs.first())?;
            Some((tab, *linked_peer))
        } else {
            None
        }
    }

    /// Returns mutable reference to the active tab of `pane_id`.
    pub fn pane_active_tab_mut(&mut self, pane_id: u64) -> Option<&mut WorkspaceTab> {
        if let Some(PaneNode::Leaf { tabs, active_tab_id, .. }) = self.root.find_leaf_mut(pane_id) {
            let aid = *active_tab_id;
            if let Some(pos) = tabs.iter().position(|t| t.id == aid) {
                tabs.get_mut(pos)
            } else {
                tabs.first_mut()
            }
        } else {
            None
        }
    }

    /// Returns `true` iff `pane_id` is linked to a peer leaf whose active tab is in Viewer mode.
    pub fn pane_has_linked_viewer(&self, pane_id: u64) -> bool {
        let Some((_, Some(peer_id))) = self.pane_active_tab(pane_id) else {
            return false;
        };
        self.pane_active_tab(peer_id)
            .is_some_and(|(tab, _)| tab.pane_kind() == PaneContentKind::Viewer)
    }

    /// Returns `Some(grid_pane_id)` iff `viewer_pane_id` is a Viewer pane linked to a Grid peer.
    pub fn linked_grid_for_viewer(&self, viewer_pane_id: u64) -> Option<u64> {
        let (tab, peer_opt) = self.pane_active_tab(viewer_pane_id)?;
        if tab.pane_kind() != PaneContentKind::Viewer {
            return None;
        }
        let peer_id = peer_opt?;
        let (peer_tab, _) = self.pane_active_tab(peer_id)?;
        (peer_tab.pane_kind() == PaneContentKind::Grid).then_some(peer_id)
    }

    /// Returns `true` when any leaf pane in the workspace is a Viewer pane not linked to a Grid.
    pub fn has_any_unlinked_viewer(&self) -> bool {
        self.leaf_ids().into_iter().any(|pid| {
            self.pane_active_tab(pid).is_some_and(|(tab, _)| {
                tab.pane_kind() == PaneContentKind::Viewer && self.linked_grid_for_viewer(pid).is_none()
            })
        })
    }

    /// Returns all Viewer pane IDs currently linked to a Grid pane with `>= 2` selected keys.
    #[allow(dead_code)]
    pub fn active_linked_multi_selection_viewer_panes(&self) -> Vec<u64> {
        self.leaf_ids()
            .into_iter()
            .filter(|&pid| {
                let Some(grid_pid) = self.linked_grid_for_viewer(pid) else {
                    return false;
                };
                let viewer_multi = self
                    .pane_active_tab(pid)
                    .is_some_and(|(t, _)| t.selected_keys.len() >= 2);
                let grid_multi = self
                    .pane_active_tab(grid_pid)
                    .is_some_and(|(t, _)| t.selected_keys.len() >= 2);
                viewer_multi || grid_multi
            })
            .collect()
    }

    pub fn leaf_ids(&self) -> Vec<u64> {
        let mut out = Vec::new();
        self.root.leaf_ids(&mut out);
        out
    }

    pub fn pane_count(&self) -> usize {
        self.leaf_ids().len()
    }

    pub fn has_split(&self) -> bool {
        self.pane_count() > 1
    }

    pub fn active_tab(&self) -> &WorkspaceTab {
        if let Some(PaneNode::Leaf { tabs, active_tab_id, .. }) = self.root.find_leaf(self.focused_pane_id) {
            if let Some(t) = tabs.iter().find(|t| t.id == *active_tab_id) {
                return t;
            }
            if let Some(first) = tabs.first() {
                return first;
            }
        }
        let first_id = self.root.first_leaf_id();
        if let Some(PaneNode::Leaf { tabs, .. }) = self.root.find_leaf(first_id)
            && let Some(t) = tabs.first()
        {
            return t;
        }
        unreachable!("workspace always keeps at least one tab")
    }

    pub fn active_tab_mut(&mut self) -> &mut WorkspaceTab {
        let pid = if self.root.contains_leaf(self.focused_pane_id) {
            self.focused_pane_id
        } else {
            let first_id = self.root.first_leaf_id();
            self.focused_pane_id = first_id;
            first_id
        };
        if let Some(PaneNode::Leaf { tabs, active_tab_id, .. }) = self.root.find_leaf_mut(pid) {
            let aid = *active_tab_id;
            let pos = tabs.iter().position(|t| t.id == aid).unwrap_or(0);
            return &mut tabs[pos];
        }
        unreachable!("workspace always keeps at least one tab")
    }

    pub fn focused_pane_tabs(&self) -> &[WorkspaceTab] {
        if let Some(PaneNode::Leaf { tabs, .. }) = self.root.find_leaf(self.focused_pane_id) {
            tabs
        } else {
            &[]
        }
    }

    pub fn focused_pane_active_tab_id(&self) -> u64 {
        self.active_tab().id
    }

    pub fn total_tab_count(&self) -> usize {
        fn count(node: &PaneNode) -> usize {
            match node {
                PaneNode::Leaf { tabs, .. } => tabs.len(),
                PaneNode::Split { first, second, .. } => count(first) + count(second),
            }
        }
        count(&self.root)
    }

    pub fn can_reopen_closed_tab(&self) -> bool {
        !self.closed_tabs.is_empty()
    }

    #[allow(dead_code)]
    pub fn to_tree_ui(&self, sidebar: &SidebarData, tr: &Tr) -> WorkspaceTreeUi {
        self.to_tree_ui_with_items(sidebar, &[], &[], tr)
    }

    #[allow(dead_code)]
    pub fn to_tree_ui_with_immich(
        &self,
        sidebar: &SidebarData,
        immich_albums: &[ImmichAlbumUi],
        tr: &Tr,
    ) -> WorkspaceTreeUi {
        self.to_tree_ui_with_items(sidebar, immich_albums, &[], tr)
    }

    pub fn to_tree_ui_with_snapshot(&self, snap: &LibrarySnapshot, tr: &Tr) -> WorkspaceTreeUi {
        WorkspaceTreeUi {
            root: self.root.to_ui_with_snapshot(snap, tr),
            focused_pane_id: self.focused_pane_id,
            closed_tabs_count: self.closed_tabs.len(),
        }
    }

    #[allow(dead_code)]
    pub fn to_tree_ui_with_items(
        &self,
        sidebar: &SidebarData,
        immich_albums: &[ImmichAlbumUi],
        items: &[SessionItem],
        tr: &Tr,
    ) -> WorkspaceTreeUi {
        WorkspaceTreeUi {
            root: self.root.to_ui_with_items(sidebar, immich_albums, items, tr),
            focused_pane_id: self.focused_pane_id,
            closed_tabs_count: self.closed_tabs.len(),
        }
    }

    #[allow(dead_code)]
    pub fn tab_headers_for_focused_pane(&self, sidebar: &SidebarData, tr: &Tr) -> Vec<TabHeader> {
        self.tab_headers_for_focused_pane_with_items(sidebar, &[], &[], tr)
    }

    #[allow(dead_code)]
    pub fn tab_headers_for_focused_pane_with_immich(
        &self,
        sidebar: &SidebarData,
        immich_albums: &[ImmichAlbumUi],
        tr: &Tr,
    ) -> Vec<TabHeader> {
        self.tab_headers_for_focused_pane_with_items(sidebar, immich_albums, &[], tr)
    }

    pub fn tab_headers_for_focused_pane_with_snapshot(&self, snap: &LibrarySnapshot, tr: &Tr) -> Vec<TabHeader> {
        let active_id = self.focused_pane_active_tab_id();
        self.focused_pane_tabs()
            .iter()
            .map(|t| t.header_with_snapshot(t.id == active_id, snap, tr))
            .collect()
    }

    #[allow(dead_code)]
    pub fn tab_headers_for_focused_pane_with_items(
        &self,
        sidebar: &SidebarData,
        immich_albums: &[ImmichAlbumUi],
        items: &[SessionItem],
        tr: &Tr,
    ) -> Vec<TabHeader> {
        let active_id = self.focused_pane_active_tab_id();
        self.focused_pane_tabs()
            .iter()
            .map(|t| t.header_with_items(t.id == active_id, sidebar, immich_albums, items, tr))
            .collect()
    }

    pub fn for_each_tab_mut(&mut self, mut f: impl FnMut(&mut WorkspaceTab)) {
        self.root.for_each_tab_mut(&mut f);
    }

    pub fn push_closed_tab(&mut self, tab: WorkspaceTab) {
        self.closed_tabs.push(tab);
        if self.closed_tabs.len() > MAX_CLOSED_TABS {
            let overflow = self.closed_tabs.len() - MAX_CLOSED_TABS;
            self.closed_tabs.drain(..overflow);
        }
    }

    pub fn pane_id_of_tab(&self, tab_id: u64) -> Option<u64> {
        fn walk(node: &PaneNode, tab_id: u64) -> Option<u64> {
            match node {
                PaneNode::Leaf { pane_id, tabs, .. } => tabs.iter().any(|t| t.id == tab_id).then_some(*pane_id),
                PaneNode::Split { first, second, .. } => walk(first, tab_id).or_else(|| walk(second, tab_id)),
            }
        }
        walk(&self.root, tab_id)
    }

    pub fn new_tab_in_pane(&mut self, pane_id: u64, scope: SidebarScope, title: String) -> Option<u64> {
        if !self.root.contains_leaf(pane_id) {
            return None;
        }
        let tid = self.next_tab_id;
        self.next_tab_id += 1;
        let mut tab = WorkspaceTab::new(tid, scope.clone());
        if !title.is_empty() {
            tab.custom_title = Some(title);
            tab.custom_title_scope = Some(scope);
        }
        if let Some(PaneNode::Leaf { tabs, active_tab_id, .. }) = self.root.find_leaf_mut(pane_id) {
            tabs.push(tab);
            *active_tab_id = tid;
            self.focused_pane_id = pane_id;
            return Some(tid);
        }
        None
    }

    pub fn new_tab(&mut self, scope: SidebarScope) -> u64 {
        let pid = if self.root.contains_leaf(self.focused_pane_id) {
            self.focused_pane_id
        } else {
            self.root.first_leaf_id()
        };
        self.new_tab_in_pane(pid, scope, String::new())
            .unwrap_or_else(|| self.focused_pane_active_tab_id())
    }

    pub fn duplicate_tab_in_pane(&mut self, pane_id: u64, tab_id: u64) -> Option<u64> {
        let PaneNode::Leaf { tabs, active_tab_id, .. } = self.root.find_leaf_mut(pane_id)? else {
            return None;
        };
        let mut dup = tabs.iter().find(|t| t.id == tab_id)?.clone();
        let tid = self.next_tab_id;
        self.next_tab_id += 1;
        dup.id = tid;
        tabs.push(dup);
        *active_tab_id = tid;
        self.focused_pane_id = pane_id;
        Some(tid)
    }

    pub fn duplicate_tab(&mut self, tab_id: u64) -> Option<u64> {
        let pane_id = self.pane_id_of_tab(tab_id)?;
        self.duplicate_tab_in_pane(pane_id, tab_id)
    }

    pub fn select_tab(&mut self, tab_id: u64) -> bool {
        fn walk(node: &mut PaneNode, tab_id: u64) -> Option<u64> {
            match node {
                PaneNode::Leaf { pane_id, tabs, active_tab_id, .. } => {
                    if tabs.iter().any(|t| t.id == tab_id) {
                        *active_tab_id = tab_id;
                        return Some(*pane_id);
                    }
                    None
                }
                PaneNode::Split { first, second, .. } => walk(first, tab_id).or_else(|| walk(second, tab_id)),
            }
        }
        if let Some(pid) = walk(&mut self.root, tab_id) {
            self.focused_pane_id = pid;
            true
        } else {
            false
        }
    }

    /// Selects the `index`-th tab in `focused_pane_id`, or the last tab when `index >= tabs.len()`
    /// (including `usize::MAX` for `⌘9`).
    pub fn select_tab_by_index(&mut self, index: usize) -> Option<u64> {
        let pid = self.focused_pane_id;
        let PaneNode::Leaf { tabs, active_tab_id, .. } = self.root.find_leaf_mut(pid)? else {
            return None;
        };
        if tabs.is_empty() {
            return None;
        }
        let target_idx = index.min(tabs.len() - 1);
        let tid = tabs[target_idx].id;
        *active_tab_id = tid;
        Some(tid)
    }

    pub fn select_relative_tab(&mut self, delta: isize) -> bool {
        let pid = self.focused_pane_id;
        let Some(PaneNode::Leaf { tabs, active_tab_id, .. }) = self.root.find_leaf_mut(pid) else {
            return false;
        };
        if tabs.len() <= 1 {
            return false;
        }
        let cur = tabs.iter().position(|t| t.id == *active_tab_id).unwrap_or(0) as isize;
        let len = tabs.len() as isize;
        let next = (cur + delta).rem_euclid(len) as usize;
        *active_tab_id = tabs[next].id;
        true
    }

    /// Removes `tab_id` from its pane (pushing onto the 10-deep `closed_tabs` stack) and prunes
    /// any emptied split leaf. Returns `false` if this is the last remaining tab in the window.
    pub fn close_tab(&mut self, tab_id: u64) -> bool {
        if self.total_tab_count() <= 1 {
            return false;
        }
        if let Some((removed, emptied_pane)) = self.extract_tab(tab_id) {
            self.push_closed_tab(removed);
            if let Some(dead) = emptied_pane {
                self.root.clear_links_to(dead);
            }
            if !self.root.contains_leaf(self.focused_pane_id) {
                self.focused_pane_id = self.root.first_leaf_id();
            }
            return true;
        }
        false
    }

    /// Closes every tab in `pane_id` except `keep_tab_id`, returning how many tabs were closed.
    /// If `pane_id` does not exist or `keep_tab_id` is NOT found inside `pane_id`, does nothing
    /// and returns `0` (never destroying tabs in another pane).
    pub fn close_other_tabs_in_pane(&mut self, pane_id: u64, keep_tab_id: u64) -> usize {
        let Some(PaneNode::Leaf { tabs, active_tab_id, .. }) = self.root.find_leaf_mut(pane_id) else {
            return 0;
        };
        if !tabs.iter().any(|t| t.id == keep_tab_id) || tabs.len() <= 1 {
            return 0;
        }
        let mut kept = Vec::with_capacity(1);
        let mut removed = Vec::with_capacity(tabs.len().saturating_sub(1));
        for tab in std::mem::take(tabs) {
            if tab.id == keep_tab_id {
                kept.push(tab);
            } else {
                removed.push(tab);
            }
        }
        *active_tab_id = kept[0].id;
        *tabs = kept;
        let closed_count = removed.len();
        for t in removed {
            self.push_closed_tab(t);
        }
        closed_count
    }

    pub fn close_other_tabs(&mut self, keep_tab_id: u64) -> bool {
        let Some(pane_id) = self.pane_id_of_tab(keep_tab_id) else {
            return false;
        };
        self.close_other_tabs_in_pane(pane_id, keep_tab_id) > 0
    }

    pub fn reopen_closed_tab(&mut self) -> Option<u64> {
        let mut tab = self.closed_tabs.pop()?;
        let tid = self.next_tab_id;
        self.next_tab_id += 1;
        tab.id = tid;
        let pid = self.focused_pane_id;
        if let Some(PaneNode::Leaf { tabs, active_tab_id, .. }) = self.root.find_leaf_mut(pid) {
            tabs.push(tab);
            *active_tab_id = tid;
            return Some(tid);
        }
        None
    }

    /// Removes `tab_id` from this window so the caller can spawn a secondary `winit` window with it.
    /// Returns `None` if it is the only remaining tab in this window.
    pub fn tear_off_tab(&mut self, tab_id: u64) -> Option<WorkspaceTab> {
        if self.total_tab_count() <= 1 {
            return None;
        }
        let (tab, emptied_pane) = self.extract_tab(tab_id)?;
        if let Some(dead) = emptied_pane {
            self.root.clear_links_to(dead);
        }
        if !self.root.contains_leaf(self.focused_pane_id) {
            self.focused_pane_id = self.root.first_leaf_id();
        }
        Some(tab)
    }

    /// Extracts `tab_id` from whichever pane owns it for cross-window transfer, collapsing empty
    /// splits cleanly. Matches [`Self::tear_off_tab`], returning `None` for the last tab in a window.
    pub fn take_tab_for_transfer(&mut self, tab_id: u64) -> Option<WorkspaceTab> {
        self.tear_off_tab(tab_id)
    }

    fn extract_tab(&mut self, tab_id: u64) -> Option<(WorkspaceTab, Option<u64>)> {
        fn walk(node: &mut PaneNode, tab_id: u64) -> Option<(WorkspaceTab, Option<u64>)> {
            match node {
                PaneNode::Leaf { pane_id, tabs, active_tab_id, .. } => {
                    let pos = tabs.iter().position(|t| t.id == tab_id)?;
                    let removed = tabs.remove(pos);
                    if tabs.is_empty() {
                        return Some((removed, Some(*pane_id)));
                    }
                    if *active_tab_id == tab_id {
                        let next_idx = pos.min(tabs.len() - 1);
                        *active_tab_id = tabs[next_idx].id;
                    }
                    Some((removed, None))
                }
                PaneNode::Split { first, second, .. } => walk(first, tab_id).or_else(|| walk(second, tab_id)),
            }
        }
        let (tab, emptied) = walk(&mut self.root, tab_id)?;
        if emptied.is_some() {
            let _ = self.root.remove_empty_leaves();
        }
        Some((tab, emptied))
    }

    /// Splits `pane_id` along `axis`, creating a new sibling leaf with a copy of `pane_id`'s
    /// active tab and focusing the new pane.
    pub fn split_pane(&mut self, pane_id: u64, axis: WorkspaceSplitAxis) -> Option<u64> {
        let (active, _) = self.pane_active_tab(pane_id)?;
        let mut new_tab = active.clone();
        new_tab.split = false;
        self.split_pane_with_tab(pane_id, axis, new_tab, false)
    }

    /// Splits `pane_id` along `axis`, placing `new_tab` in the newly created sibling pane and
    /// focusing it (optionally linking `pane_id` and the new pane).
    pub fn split_pane_with_tab(
        &mut self,
        pane_id: u64,
        axis: WorkspaceSplitAxis,
        mut new_tab: WorkspaceTab,
        link_to_source: bool,
    ) -> Option<u64> {
        if !self.root.contains_leaf(pane_id) {
            return None;
        }
        let new_pane_id = self.next_pane_id;
        self.next_pane_id += 1;
        let split_id = self.next_split_id;
        self.next_split_id += 1;
        let new_tab_id = self.next_tab_id;
        self.next_tab_id += 1;

        new_tab.id = new_tab_id;
        new_tab.split = false;

        let linked_peer = link_to_source.then_some(pane_id);
        let new_leaf = PaneNode::Leaf {
            pane_id: new_pane_id,
            tabs: vec![new_tab],
            active_tab_id: new_tab_id,
            linked_peer,
        };
        if self.root.split_leaf(pane_id, split_id, axis, new_leaf) {
            if link_to_source {
                let prev_src_peer = match self.root.find_leaf(pane_id) {
                    Some(PaneNode::Leaf { linked_peer, .. }) => *linked_peer,
                    _ => None,
                };
                if let Some(old_peer) = prev_src_peer
                    && old_peer != new_pane_id
                    && let Some(PaneNode::Leaf { linked_peer, .. }) = self.root.find_leaf_mut(old_peer)
                    && *linked_peer == Some(pane_id)
                {
                    *linked_peer = None;
                }
                if let Some(PaneNode::Leaf { linked_peer: src_link, .. }) = self.root.find_leaf_mut(pane_id) {
                    *src_link = Some(new_pane_id);
                }
            }
            self.focused_pane_id = new_pane_id;
            Some(new_pane_id)
        } else {
            None
        }
    }

    /// Splits the focused pane along `axis` (`⌘\` Horizontal / `⇧⌘\` Vertical), spawning a
    /// sibling pane (linked to the focused pane when `link_to_focused` is true).
    pub fn split_focused_pane(
        &mut self,
        axis: WorkspaceSplitAxis,
        new_viewing: bool,
        link_to_focused: bool,
    ) -> u64 {
        let src = self.active_tab().clone();
        let mut new_tab = src;
        new_tab.viewing = new_viewing;
        new_tab.split = false;
        self.split_focused_pane_with_tab(axis, new_tab, link_to_focused)
    }

    /// Splits the focused pane along `axis`, placing `new_tab` in the newly created sibling pane.
    pub fn split_focused_pane_with_tab(
        &mut self,
        axis: WorkspaceSplitAxis,
        new_tab: WorkspaceTab,
        link_to_focused: bool,
    ) -> u64 {
        let src_pane_id = if self.root.contains_leaf(self.focused_pane_id) {
            self.focused_pane_id
        } else {
            self.root.first_leaf_id()
        };
        self.split_pane_with_tab(src_pane_id, axis, new_tab, link_to_focused)
            .unwrap_or(src_pane_id)
    }

    /// Collapses any active split tree down to the focused leaf pane (`⌘D` toggle-off),
    /// pushing tabs from closed sibling panes onto `closed_tabs`.
    pub fn collapse_to_focused_pane(&mut self) -> bool {
        if !self.has_split() {
            return false;
        }
        let keep_pane = if self.root.contains_leaf(self.focused_pane_id) {
            self.focused_pane_id
        } else {
            self.root.first_leaf_id()
        };
        let Some(mut kept_leaf) = self.root.find_leaf(keep_pane).cloned() else {
            return false;
        };
        fn collect_other_tabs(node: &PaneNode, keep_pane: u64, out: &mut Vec<WorkspaceTab>) {
            match node {
                PaneNode::Leaf { pane_id, tabs, .. } => {
                    if *pane_id != keep_pane {
                        out.extend(tabs.iter().cloned());
                    }
                }
                PaneNode::Split { first, second, .. } => {
                    collect_other_tabs(first, keep_pane, out);
                    collect_other_tabs(second, keep_pane, out);
                }
            }
        }
        let mut closed = Vec::new();
        collect_other_tabs(&self.root, keep_pane, &mut closed);
        for t in closed {
            self.push_closed_tab(t);
        }
        if let PaneNode::Leaf { linked_peer, .. } = &mut kept_leaf {
            *linked_peer = None;
        }
        self.root = kept_leaf;
        self.focused_pane_id = keep_pane;
        true
    }

    pub fn set_split_ratio(&mut self, split_id: u64, ratio: f32) -> bool {
        self.root.set_split_ratio(split_id, ratio)
    }

    pub fn focus_pane(&mut self, pane_id: u64) -> bool {
        if self.root.contains_leaf(pane_id) {
            self.focused_pane_id = pane_id;
            true
        } else {
            false
        }
    }

    pub fn focus_pane_in_direction(&mut self, dir: FocusDirection) -> bool {
        let tree_ui = self.to_tree_ui(
            &mirume_ui::state::SidebarData::default(),
            &mirume_ui::i18n::Tr::new(mirume_ui::i18n::Language::English),
        );
        let unit_bounds = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(1000.0, 1000.0));
        if let Some(target) = mirume_ui::workspace_ui::adjacent_leaf(&tree_ui.root, self.focused_pane_id, dir, unit_bounds)
            .or_else(|| self.root.focus_neighbor(self.focused_pane_id, dir))
        {
            self.focused_pane_id = target;
            true
        } else {
            false
        }
    }

    pub fn focus_next_pane(&mut self, backwards: bool) -> bool {
        let ids = self.leaf_ids();
        if ids.len() <= 1 {
            return false;
        }
        let pos = ids.iter().position(|&id| id == self.focused_pane_id).unwrap_or(0) as isize;
        let delta = if backwards { -1 } else { 1 };
        let next = (pos + delta).rem_euclid(ids.len() as isize) as usize;
        self.focused_pane_id = ids[next];
        true
    }

    /// Toggles Linked Grid↔Viewer (`⌥⌘L`) on `pane_id`: links it to another pane if unlinked,
    /// or clears the link symmetrically if already linked.
    ///
    /// In 3+ pane workspaces, prefers an opposite-kind peer (`Viewer` ↔ `Grid`, unlinked first)
    /// before falling back to any other leaf, and clears any stale 3rd-pane link on the chosen peer.
    pub fn toggle_link_pane(&mut self, pane_id: u64) -> bool {
        let existing_peer = match self.root.find_leaf(pane_id) {
            Some(PaneNode::Leaf { linked_peer, .. }) => *linked_peer,
            _ => return false,
        };
        if let Some(peer) = existing_peer {
            if let Some(PaneNode::Leaf { linked_peer, .. }) = self.root.find_leaf_mut(pane_id) {
                *linked_peer = None;
            }
            if let Some(PaneNode::Leaf { linked_peer, .. }) = self.root.find_leaf_mut(peer)
                && *linked_peer == Some(pane_id)
            {
                *linked_peer = None;
            }
            return true;
        }
        let my_kind = self.pane_active_tab(pane_id).map(|(t, _)| t.pane_kind());
        let candidates: Vec<(u64, Option<PaneContentKind>, Option<u64>)> = self
            .leaf_ids()
            .into_iter()
            .filter(|&id| id != pane_id)
            .map(|id| {
                let info = self.pane_active_tab(id);
                (id, info.map(|(t, _)| t.pane_kind()), info.and_then(|(_, lp)| lp))
            })
            .collect();
        let peer_id = candidates
            .iter()
            .find(|(_, k, lp)| my_kind.is_some() && *k != my_kind && lp.is_none())
            .or_else(|| candidates.iter().find(|(_, k, _)| my_kind.is_some() && *k != my_kind))
            .or_else(|| candidates.iter().find(|(_, _, lp)| lp.is_none()))
            .or_else(|| candidates.first())
            .map(|(id, _, _)| *id);
        let Some(peer_id) = peer_id else {
            return false;
        };
        let old_peer = match self.root.find_leaf(peer_id) {
            Some(PaneNode::Leaf { linked_peer, .. }) => *linked_peer,
            _ => None,
        };
        if let Some(stale) = old_peer
            && stale != pane_id
            && let Some(PaneNode::Leaf { linked_peer, .. }) = self.root.find_leaf_mut(stale)
            && *linked_peer == Some(peer_id)
        {
            *linked_peer = None;
        }
        if let Some(PaneNode::Leaf { linked_peer, .. }) = self.root.find_leaf_mut(pane_id) {
            *linked_peer = Some(peer_id);
        }
        if let Some(PaneNode::Leaf { linked_peer, .. }) = self.root.find_leaf_mut(peer_id) {
            *linked_peer = Some(pane_id);
        }
        true
    }

    /// Propagates the active selection (`primary_key` and full `selected_keys`) from the focused
    /// pane to its linked peer (if any).
    pub fn sync_linked_selection(&mut self, primary_key: Option<i64>, selected_keys: &[i64]) -> bool {
        let peer = match self.root.find_leaf(self.focused_pane_id) {
            Some(PaneNode::Leaf { linked_peer, .. }) => *linked_peer,
            _ => None,
        };
        let Some(peer_id) = peer else { return false };
        let keys: Vec<i64> = if !selected_keys.is_empty() {
            selected_keys.to_vec()
        } else {
            primary_key.into_iter().collect()
        };
        if let Some(PaneNode::Leaf { tabs, active_tab_id, .. }) = self.root.find_leaf_mut(peer_id)
            && let Some(tab) = tabs.iter_mut().find(|t| t.id == *active_tab_id)
        {
            tab.selected_key = primary_key;
            tab.selected_keys = keys;
            return true;
        }
        false
    }

    /// Moves `tab_id` into `target_pane_id` (or splits `target_pane_id` if `split` is `Some`).
    pub fn move_tab_to_pane(
        &mut self,
        tab_id: u64,
        target_pane_id: u64,
        split: Option<WorkspaceSplitAxis>,
    ) -> bool {
        self.move_tab_to_pane_at(tab_id, target_pane_id, split.map(|a| (a, false)), None)
    }

    /// Moves or reorders `tab_id` into `target_pane_id`:
    /// - When `split == Some((axis, insert_first))`, splits `target_pane_id` along `axis`,
    ///   placing the moved tab's new leaf as `first` when `insert_first` is `true` (`Left` / `Top`)
    ///   or `second` when `false` (`Right` / `Bottom`).
    /// - When `split == None`, inserts `tab_id` into `target_pane_id`'s tab bar at
    ///   `index.map_or(tabs.len(), |i| i.min(tabs.len()))` (supporting same-pane reordering).
    pub fn move_tab_to_pane_at(
        &mut self,
        tab_id: u64,
        target_pane_id: u64,
        split: Option<(WorkspaceSplitAxis, bool)>,
        index: Option<usize>,
    ) -> bool {
        if split.is_none()
            && let Some(PaneNode::Leaf { tabs, active_tab_id, .. }) = self.root.find_leaf_mut(target_pane_id)
            && let Some(pos) = tabs.iter().position(|t| t.id == tab_id)
        {
            if tabs.len() <= 1 {
                *active_tab_id = tab_id;
                self.focused_pane_id = target_pane_id;
                return false;
            }
            let tab = tabs.remove(pos);
            let ins = index.map_or(tabs.len(), |i| i.min(tabs.len()));
            tabs.insert(ins, tab);
            *active_tab_id = tab_id;
            self.focused_pane_id = target_pane_id;
            return true;
        }

        if split.is_some()
            && let Some(PaneNode::Leaf { tabs, .. }) = self.root.find_leaf(target_pane_id)
            && tabs.len() == 1
            && tabs[0].id == tab_id
        {
            return false;
        }

        if self.total_tab_count() <= 1 {
            return false;
        }
        let Some((tab, emptied)) = self.extract_tab(tab_id) else {
            return false;
        };
        if let Some(dead) = emptied {
            self.root.clear_links_to(dead);
        }
        let target = if self.root.contains_leaf(target_pane_id) {
            target_pane_id
        } else {
            self.root.first_leaf_id()
        };
        self.insert_tab_into_target_at(tab, target, split, index)
    }

    fn insert_tab_into_target_at(
        &mut self,
        tab: WorkspaceTab,
        target: u64,
        split: Option<(WorkspaceSplitAxis, bool)>,
        index: Option<usize>,
    ) -> bool {
        let tid = tab.id;
        match split {
            Some((axis, insert_first)) => {
                let new_pane_id = self.next_pane_id;
                self.next_pane_id += 1;
                let split_id = self.next_split_id;
                self.next_split_id += 1;
                let leaf = PaneNode::Leaf {
                    pane_id: new_pane_id,
                    tabs: vec![tab],
                    active_tab_id: tid,
                    linked_peer: None,
                };
                self.root.split_leaf_ordered(target, split_id, axis, leaf, insert_first);
                self.focused_pane_id = new_pane_id;
                true
            }
            None => {
                if let Some(PaneNode::Leaf { tabs, active_tab_id, .. }) = self.root.find_leaf_mut(target) {
                    let ins = index.map_or(tabs.len(), |i| i.min(tabs.len()));
                    tabs.insert(ins, tab);
                    *active_tab_id = tid;
                    self.focused_pane_id = target;
                    true
                } else {
                    false
                }
            }
        }
    }

    /// Inserts an external/cross-window `tab` into `target_pane_id`, allocating a fresh unique
    /// `tab.id` in this [`WorkspaceManager`], either splitting along `(axis, insert_first)` or
    /// inserting at `index` inside `target_pane_id`'s tab bar. Focuses the destination pane and
    /// activates the transferred tab, returning its new `tab_id`.
    pub fn insert_external_tab_at(
        &mut self,
        mut tab: WorkspaceTab,
        target_pane_id: u64,
        split: Option<(WorkspaceSplitAxis, bool)>,
        index: Option<usize>,
    ) -> u64 {
        let tid = self.next_tab_id;
        self.next_tab_id += 1;
        tab.id = tid;
        tab.split = false;

        let target = if self.root.contains_leaf(target_pane_id) {
            target_pane_id
        } else if self.root.contains_leaf(self.focused_pane_id) {
            self.focused_pane_id
        } else {
            self.root.first_leaf_id()
        };

        let _ = self.insert_tab_into_target_at(tab, target, split, index);
        tid
    }

    /// Opens dropped `item_keys` in `target_pane_id`:
    /// - When `split.is_some()`, splits `target_pane_id` along `(axis, insert_first)` into a new Viewer pane.
    /// - When `index.is_some()`, inserts a new Viewer tab at `index` in `target_pane_id`'s tab bar.
    /// - When `split.is_none() && index.is_none()` (Center drop), switches `target_pane_id`'s active Viewer
    ///   tab to `item_keys.first().copied()`, or opens a new Viewer tab inside `target_pane_id` if its
    ///   active tab is currently a Grid tab.
    pub fn open_assets_in_pane_at(
        &mut self,
        item_keys: &[i64],
        scope: SidebarScope,
        title: String,
        target_pane_id: u64,
        split: Option<(WorkspaceSplitAxis, bool)>,
        index: Option<usize>,
    ) -> Option<u64> {
        if item_keys.is_empty() || !self.root.contains_leaf(target_pane_id) {
            return None;
        }
        let selected_key = item_keys.first().copied();
        if split.is_none()
            && index.is_none()
            && let Some(PaneNode::Leaf { tabs, active_tab_id, .. }) = self.root.find_leaf_mut(target_pane_id)
        {
            let aid = *active_tab_id;
            if let Some(active) = tabs.iter_mut().find(|t| t.id == aid)
                && active.viewing
            {
                active.selected_key = selected_key;
                active.selected_keys = selected_key.into_iter().collect();
                active.scope = scope;
                if !title.is_empty() {
                    active.custom_title = Some(title);
                    active.custom_title_scope = None;
                }
                self.focused_pane_id = target_pane_id;
                return Some(aid);
            }
        }
        let mut tab = WorkspaceTab::new(0, scope);
        tab.viewing = true;
        tab.selected_key = selected_key;
        tab.selected_keys = selected_key.into_iter().collect();
        if !title.is_empty() {
            tab.custom_title = Some(title);
        }
        Some(self.insert_external_tab_at(tab, target_pane_id, split, index))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mirume_develop::{Clarity, Exposure, WhiteBalance};

    fn make_item(key: i64, root_key: i64, rel: &str, rating: Option<u8>, is_binned: bool) -> SessionItem {
        SessionItem {
            key,
            root_key,
            path: PathBuf::from(format!("/root/{rel}")),
            rel_path: rel.to_owned(),
            kind: MediaKind::Image,
            size: 1024,
            modified: None,
            modified_secs: Some(1_700_000_000.0 + key as f64 * 100.0),
            pixel_size: Some((1000, 800)),
            orientation: Some(1),
            rating,
            is_rejected: false,
            label: None,
            camera_make: Some("SONY".into()),
            camera_model: Some("ILCE-7M4".into()),
            has_edit: false,
            has_note: false,
            is_binned,
            duration_seconds: None,
        }
    }

    #[test]
    fn sidebar_builds_nested_folder_tree_clean_camera_models_and_excludes_binned() {
        let roots = vec![Root {
            key: 1,
            id: "r1".into(),
            volume_id: "v1".into(),
            path: "/Volumes/Work/Shoot".into(),
            last_scanned_at: None,
        }];
        let items = vec![
            make_item(1, 1, "2026/Day1/a.jpg", Some(4), false),
            make_item(2, 1, "2026/Day1/b.jpg", Some(2), false),
            make_item(3, 1, "2026/Day2/c.jpg", None, false),
            make_item(4, 1, "2026/Day2/binned.jpg", None, true),
        ];
        let sd = build_sidebar_data(&roots, &items, &[], &[], &[], &[("Hero".into(), 2)], 1);
        assert_eq!(sd.all_count, 3);
        assert_eq!(sd.binned_count, 1);
        assert_eq!(sd.missing_count, 1);
        assert_eq!(sd.roots.len(), 1);
        assert_eq!(sd.roots[0].count, 3);
        assert_eq!(sd.roots[0].folders.len(), 1);
        assert_eq!(sd.roots[0].folders[0].name, "2026");
        assert_eq!(sd.roots[0].folders[0].children.len(), 2);
        assert_eq!(sd.cameras, vec![("ILCE-7M4".into(), 3)]);
    }

    #[test]
    fn selective_paste_copies_only_enabled_groups() {
        let src = EditRecipe {
            white_balance: Some(WhiteBalance { temperature: Some(5800.0), tint: Some(-4.0) }),
            exposure: Some(Exposure { exposure: 1.2, ..Default::default() }),
            clarity: Some(Clarity { amount: 0.35, structure: 0.2, ..Default::default() }),
            ..Default::default()
        };
        let dst = EditRecipe { exposure: Some(Exposure { exposure: -0.5, ..Default::default() }), ..Default::default() };

        let opts = PasteEditsState {
            open: false,
            include_wb: true,
            include_tone: false,
            include_hdr: false,
            include_clarity: true,
            include_color_bw: false,
            include_effects: false,
            include_masks: false,
            ..PasteEditsState::default()
        };
        let merged = apply_selective_paste(&dst, &src, &opts);
        assert_eq!(merged.white_balance, src.white_balance);
        assert_eq!(merged.exposure, dst.exposure);
        assert_eq!(merged.clarity, src.clarity);
    }

    #[test]
    fn filter_and_sort_respects_scope_multi_labels_and_rating() {
        let mut a = make_item(1, 1, "Day1/a.jpg", Some(2), false);
        a.label = Some("red".into());
        let mut b = make_item(2, 1, "Day1/b.jpg", Some(5), false);
        b.label = Some("green".into());
        let c = make_item(3, 1, "Day2/c.jpg", Some(5), true);
        let snap = LibrarySnapshot { items: Arc::from(vec![a, b, c]), ..Default::default() };

        let filter = GridFilter {
            rating: RatingFilter::AtLeast(4),
            labels: vec!["red".into(), "green".into()],
            sort: SortMode::Rating,
            ..Default::default()
        };
        let (items, _) = filter_and_sort_items(&snap, &SidebarScope::AllMedia, &filter);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].key, 2);

        let (binned, _) = filter_and_sort_items(&snap, &SidebarScope::Bin, &GridFilter::default());
        assert_eq!(binned.len(), 1);
        assert_eq!(binned[0].key, 3);
    }

    #[test]
    fn workspace_manager_splits_links_focuses_and_tears_off_tabs() {
        let mut ws = WorkspaceManager::new(WorkspaceTab::new(1, SidebarScope::AllMedia));
        assert_eq!(ws.pane_count(), 1);
        assert!(!ws.has_split());

        // Split Right (`⌘\`) with linked viewer pane
        let p2 = ws.split_focused_pane(WorkspaceSplitAxis::Horizontal, true, true);
        assert_eq!(ws.pane_count(), 2);
        assert_eq!(ws.focused_pane_id, p2);
        assert!(ws.active_tab().viewing);

        // Focus Left (`⌥⌘←`) back to pane 1 (Grid)
        assert!(ws.focus_pane_in_direction(FocusDirection::Left));
        assert_eq!(ws.focused_pane_id, 1);

        // Linked selection syncs to pane 2 (both primary and multi-selection keys)
        assert!(ws.pane_has_linked_viewer(1));
        assert_eq!(ws.linked_grid_for_viewer(p2), Some(1));
        assert!(ws.sync_linked_selection(Some(42), &[42, 43, 44]));
        assert!(ws.focus_pane(p2));
        assert_eq!(ws.active_tab().selected_key, Some(42));
        assert_eq!(ws.active_tab().selected_keys, vec![42, 43, 44]);
        assert_eq!(ws.active_linked_multi_selection_viewer_panes(), vec![p2]);

        // Toggle unlink (`⌥⌘L`)
        assert!(ws.toggle_link_pane(p2));
        assert!(!ws.pane_has_linked_viewer(1));
        assert_eq!(ws.linked_grid_for_viewer(p2), None);
        assert!(ws.has_any_unlinked_viewer());
        assert!(!ws.sync_linked_selection(Some(99), &[99]));

        // Open 12 tabs and close them -> 10-deep closed_tabs stack (`⇧⌘T`)
        for _ in 0..12 {
            let tid = ws.new_tab(SidebarScope::AllMedia);
            assert!(ws.close_tab(tid));
        }
        assert_eq!(ws.closed_tabs.len(), 10);
        assert!(ws.reopen_closed_tab().is_some());
        assert_eq!(ws.closed_tabs.len(), 9);

        // Tear-off tab extracts cleanly for a secondary winit window (p2 had 2 tabs after reopen)
        let tear_id = ws.active_tab().id;
        let torn = ws.tear_off_tab(tear_id).expect("tear off reopened tab");
        assert_eq!(torn.id, tear_id);
        assert_eq!(ws.pane_count(), 2);

        // Tearing off the last tab in p2 collapses the split back to 1 pane
        let last_p2_tab = ws.active_tab().id;
        let torn2 = ws.tear_off_tab(last_p2_tab).expect("tear off last tab in p2");
        assert_eq!(torn2.id, last_p2_tab);
        assert_eq!(ws.pane_count(), 1);
    }

    #[test]
    fn raw_jpg_pairing_and_multi_scope_union() {
        let raw = SessionItem {
            kind: MediaKind::Raw,
            ..make_item(1, 1, "Day1/DSC0001.ARW", Some(5), false)
        };
        let jpg = make_item(2, 1, "Day1/DSC0001.JPG", Some(3), false);
        let other = make_item(3, 2, "Other/IMG_2.JPG", Some(4), false);
        let (paired, map) = compute_raw_jpg_pairs(&[raw.clone(), jpg.clone(), other.clone()]);
        assert!(paired.contains(&1));
        assert_eq!(map.get(&1), Some(&jpg.path));

        let snap = LibrarySnapshot {
            items: Arc::from(vec![raw, jpg, other]),
            ..Default::default()
        };
        let (union, _) = filter_and_sort_items_multi(
            &snap,
            &SidebarScope::Root(1),
            &[SidebarScope::Root(1), SidebarScope::Root(2)],
            &GridFilter::default(),
        );
        assert_eq!(union.len(), 3);
    }

    #[test]
    fn capture_date_sorting_raw_jpg_collapse_and_virtual_copy_rail_roles() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root_path = dir.path().join("Shoot");
        std::fs::create_dir_all(&root_path).expect("create shoot dir");

        let lib = Library::open_in_memory().expect("in-memory library");
        let thumbs = ThumbnailStore::open_in_memory().expect("in-memory thumbs");
        let vol = mirume_fsio::Volume {
            id: "vol-test".into(),
            mount_point: dir.path().to_path_buf(),
            is_local: true,
            fs_type: "apfs".into(),
        };
        let root = lib.add_root(&root_path.to_string_lossy(), &vol).expect("add root");

        // DSC0001.ARW + DSC0001.JPG have late filesystem mtime (day 10) but early EXIF capture_date (day 1).
        // IMG_0002.JPG has early filesystem mtime (day 2) and no EXIF capture_date.
        let day_1 = 1_700_000_000.0;
        let day_2 = day_1 + 86_400.0;
        let day_10 = day_1 + 9.0 * 86_400.0;
        let inserted = lib
            .apply_listing(
                root.key,
                &vol.id,
                &[
                    mirume_core::ObservedFile {
                        rel: "Day1/DSC0001.ARW".into(),
                        kind: MediaKind::Raw,
                        size: 24_000_000,
                        modified: Some(day_10),
                    },
                    mirume_core::ObservedFile {
                        rel: "Day1/DSC0001.JPG".into(),
                        kind: MediaKind::Image,
                        size: 6_000_000,
                        modified: Some(day_10),
                    },
                    mirume_core::ObservedFile {
                        rel: "Day2/IMG_0002.JPG".into(),
                        kind: MediaKind::Image,
                        size: 5_000_000,
                        modified: Some(day_2),
                    },
                ],
                &[],
            )
            .expect("apply listing");
        let raw_key = inserted[0];
        let jpg_key = inserted[1];
        let img2_key = inserted[2];

        let exif_day_1 = mirume_core::FileMetadata {
            capture_date: Some(day_1),
            ..Default::default()
        };
        lib.write_metadata(&[(raw_key, exif_day_1.clone()), (jpg_key, exif_day_1)])
            .expect("write metadata");

        // Create two virtual copies on the RAW master -> [master, copy_1, copy_2]
        let vc1 = lib.create_virtual_copy(raw_key, None, None).expect("vc1");
        let vc2 = lib.create_virtual_copy(raw_key, None, None).expect("vc2");

        let snap = read_snapshot(&lib, &thumbs, None);

        // Companion JPEG is collapsed out of `snap.items`, leaving RAW + 2 virtual copies + IMG_0002.JPG = 4 items
        assert_eq!(snap.items.len(), 4);
        assert!(!snap.items.iter().any(|it| it.key == jpg_key));
        assert!(snap.raw_jpg_paired_keys.contains(&raw_key));
        assert_eq!(snap.raw_to_jpeg_companion.get(&raw_key), Some(&root_path.join("Day1/DSC0001.JPG")));

        let vc1_key = synthetic_virtual_copy_key(raw_key, &vc1.id, vc1.number);
        let vc2_key = synthetic_virtual_copy_key(raw_key, &vc2.id, vc2.number);
        assert!(vc1_key < 0 && vc2_key < 0);
        assert_eq!(snap.master_file_key(vc1_key), raw_key);
        assert_eq!(snap.master_file_key(vc2_key), raw_key);
        assert!(snap.raw_jpg_paired_keys.contains(&vc1_key));

        // Rail roles across [master, copy_1, copy_2] -> Leading, Middle, Trailing
        assert_eq!(snap.copy_group_positions.get(&raw_key), Some(&CopyRailRole::Leading));
        assert_eq!(snap.copy_group_positions.get(&vc1_key), Some(&CopyRailRole::Middle));
        assert_eq!(snap.copy_group_positions.get(&vc2_key), Some(&CopyRailRole::Trailing));
        assert_eq!(snap.copy_group_positions.get(&img2_key), None);

        // DateOldest sorts by EXIF capture_date (day_1 before day_2, ignoring day_10 mtime!)
        let oldest_filter = GridFilter { sort: SortMode::DateOldest, ..Default::default() };
        let (oldest, _) = filter_and_sort_items(&snap, &SidebarScope::AllMedia, &oldest_filter);
        let oldest_keys: Vec<i64> = oldest.iter().map(|it| it.key).collect();
        assert_eq!(oldest_keys, vec![raw_key, vc1_key, vc2_key, img2_key]);

        // DateNewest puts day_2 first, and keeps [master, copy_1, copy_2] in [Leading, Middle, Trailing] order!
        let newest_filter = GridFilter { sort: SortMode::DateNewest, ..Default::default() };
        let (newest, _) = filter_and_sort_items(&snap, &SidebarScope::AllMedia, &newest_filter);
        let newest_keys: Vec<i64> = newest.iter().map(|it| it.key).collect();
        assert_eq!(newest_keys, vec![img2_key, raw_key, vc1_key, vc2_key]);
        let visible_roles = compute_visible_copy_rail_roles(&snap, &newest);
        assert_eq!(visible_roles.get(&raw_key), Some(&CopyRailRole::Leading));
        assert_eq!(visible_roles.get(&vc1_key), Some(&CopyRailRole::Middle));
        assert_eq!(visible_roles.get(&vc2_key), Some(&CopyRailRole::Trailing));
    }

    #[test]
    fn selective_paste_covers_all_28_tool_groups() {
        use mirume_develop::{
            AdaptiveTone, BaseCharacteristics, BaseToneCurve, BlackAndWhite, BurnEdge, BurnEdges, Clarity,
            ColorAdjustment, ColorBalance, ColorBalanceZone, ColorBand, ColorEditor, CurvePoint, Dehaze, Exposure,
            Geometry, Grain, GrainKind, GrainStyle, HighDynamicRange, Keystone, LensCorrection, Levels, LevelsChannel,
            LutDomain, LutEntry, MaskComponent, MaskLayer, MaskShape, Moire, Monochrome, NoiseReduction,
            NormalizedRect, PurpleFringe, Sharpening, Smoothing, SwiftMask, TonalityProtection, ToneCurve, Vignette,
            VignetteGeometry, WhiteBalance,
        };

        let mut color_editor = ColorEditor::default();
        color_editor.set_band(ColorBand::Red, ColorAdjustment::new(12.0, 15.0, -5.0));

        let mut levels = Levels::default();
        levels.set_rgb(LevelsChannel {
            input_black: 0.05,
            input_white: 0.95,
            midtone: 1.1,
            output_black: 0.02,
            output_white: 0.98,
        });

        let src = EditRecipe {
            base: Some(BaseCharacteristics {
                tone_curve: BaseToneCurve::Linear,
                highlight_recovery: false,
                ..Default::default()
            }),
            geometry: Some(Geometry {
                crop: Some(NormalizedRect::new(0.1, 0.1, 0.8, 0.8)),
                angle: 2.5,
                quarter_turns: 1,
                flip_horizontal: true,
                flip_vertical: false,
            }),
            keystone: Some(Keystone { vertical: 15.0, horizontal: -10.0, ..Default::default() }),
            lens: Some(LensCorrection { distortion: 12.0, red_cyan: 5.0, ..Default::default() }),
            white_balance: Some(WhiteBalance { temperature: Some(5400.0), tint: Some(6.0) }),
            exposure: Some(Exposure { exposure: 0.75, contrast: 12.0, brightness: 4.0, saturation: 8.0 }),
            high_dynamic_range: Some(HighDynamicRange {
                highlights: 25.0,
                shadows: 30.0,
                whites: -10.0,
                blacks: 5.0,
            }),
            adaptive_tone: Some(AdaptiveTone { dynamic_brightness: 40.0, ..Default::default() }),
            levels: Some(levels),
            curves: Some(ToneCurve {
                points: vec![
                    CurvePoint::new(0.0, 0.0),
                    CurvePoint::new(0.5, 0.62),
                    CurvePoint::new(1.0, 1.0),
                ],
            }),
            clarity: Some(Clarity { amount: 22.0, structure: 14.0, ..Default::default() }),
            dehaze: Some(Dehaze { amount: 18.0 }),
            color_balance: Some(ColorBalance {
                shadows: ColorBalanceZone::new(210.0, 18.0, 0.0, 0.0),
                ..Default::default()
            }),
            color_editor: Some(color_editor),
            black_and_white: Some(BlackAndWhite { enabled: true, red: 20.0, ..Default::default() }),
            monochrome: Some(Monochrome { structure: 25.0, ..Default::default() }),
            luts: Some(vec![LutEntry {
                digest: "abc123".into(),
                name: "Portra 400".into(),
                input_domain: LutDomain::DisplaySrgb,
                intensity: 80.0,
                is_enabled: true,
            }]),
            vignette: Some(Vignette { amount: -25.0, ..Default::default() }),
            vignette_geometry: Some(VignetteGeometry { roundness: 15.0, center_x: 0.4, center_y: 0.6 }),
            burn_edges: Some(BurnEdges {
                top: BurnEdge::new(20.0, 25.0, 50.0),
                ..Default::default()
            }),
            grain: Some(Grain { amount: 30.0, size: 45.0, seed: 0 }),
            grain_style: Some(GrainStyle { kind: GrainKind::Film, hardness: 55.0 }),
            sharpening: Some(Sharpening { amount: 45.0, radius: 1.2, threshold: 2.0, halo_suppression: 0.0 }),
            noise_reduction: Some(NoiseReduction { luminance: Some(35.0), color: Some(25.0), detail: None }),
            smoothing: Some(Smoothing { amount: 30.0, texture: 50.0 }),
            purple_fringe: Some(PurpleFringe { amount: 40.0 }),
            moire: Some(Moire { amount: Some(25.0) }),
            protection: Some(TonalityProtection::new(15.0, 35.0)),
            mask_layers: Some(vec![MaskLayer::new(
                "Subject",
                SwiftMask {
                    components: vec![MaskComponent::new(MaskShape::Subject)],
                    feather: 0.0,
                },
                EditRecipe {
                    exposure: Some(Exposure { exposure: 0.5, ..Default::default() }),
                    ..Default::default()
                },
            )]),
            ..Default::default()
        }
        .normalized();

        let state_all = PasteEditsState::from_copied_recipe(&src);
        assert_eq!(PasteToolGroup::ALL.len(), 28);
        for group in PasteToolGroup::ALL {
            assert!(group.is_modified_in(&src), "expected {group:?} to be modified in src");
            assert!(state_all.is_checked(group), "expected {group:?} to be checked");

            // Paste ONLY this single tool group onto a blank destination recipe.
            let single = PasteEditsState {
                open: false,
                use_tool_mask: true,
                tool_mask: group.bit(),
                modified_mask: state_all.modified_mask,
                ..PasteEditsState::default()
            };
            let pasted = apply_selective_paste(&EditRecipe::default(), &src, &single);
            assert!(group.is_modified_in(&pasted), "expected {group:?} to be present after single paste");
            for other in PasteToolGroup::ALL {
                if other != group {
                    assert!(
                        !other.is_modified_in(&pasted),
                        "expected {other:?} to remain unmodified when pasting only {group:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn workspace_move_tab_to_pane_at_insert_first_index_and_from_tree_ui_roundtrip() {
        let mut ws = WorkspaceManager::new(WorkspaceTab::new(1, SidebarScope::AllMedia));
        let t2 = ws.new_tab(SidebarScope::Root(10));
        let t3 = ws.new_tab(SidebarScope::Album(20));

        // Reorder `t3` to index 0 within pane 1 (`split = None, index = Some(0)`)
        assert!(ws.move_tab_to_pane_at(t3, 1, None, Some(0)));
        let tab_ids: Vec<u64> = ws.focused_pane_tabs().iter().map(|t| t.id).collect();
        assert_eq!(tab_ids, vec![t3, 1, t2]);

        // Split pane 1 on the Left (`insert_first = true`) by moving `t2`
        assert!(ws.move_tab_to_pane_at(t2, 1, Some((WorkspaceSplitAxis::Horizontal, true)), None));
        assert_eq!(ws.pane_count(), 2);
        let new_left_pane = ws.focused_pane_id;
        assert_ne!(new_left_pane, 1);
        // Verify `new_left_pane` is `first` (leftmost leaf)!
        assert_eq!(ws.leaf_ids(), vec![new_left_pane, 1]);
        assert_eq!(ws.active_tab().scope, SidebarScope::Root(10));

        // Mark `new_left_pane`'s tab as Viewer, adjust split ratio, and round-trip through `WorkspaceTreeUi`
        ws.active_tab_mut().viewing = true;
        if let PaneNode::Split { split_id, .. } = &ws.root {
            let sid = *split_id;
            assert!(ws.set_split_ratio(sid, 0.35));
        }
        let sidebar = SidebarData::default();
        let tr = Tr::new(mirume_ui::i18n::Language::English);
        let tree_ui = ws.to_tree_ui(&sidebar, &tr);

        let restored = WorkspaceManager::from_tree_ui(&tree_ui);
        assert_eq!(restored.pane_count(), 2);
        assert_eq!(restored.leaf_ids(), vec![new_left_pane, 1]);
        assert_eq!(restored.focused_pane_id, new_left_pane);
        assert!(restored.active_tab().viewing);
        assert_eq!(restored.active_tab().scope, SidebarScope::Root(10));

        // Collapse split (`⌘D` toggle-off) keeps focused pane and pushes sibling tabs to `closed_tabs`
        let mut collapsed = restored;
        assert!(collapsed.collapse_to_focused_pane());
        assert_eq!(collapsed.pane_count(), 1);
        assert_eq!(collapsed.focused_pane_id, new_left_pane);
        assert_eq!(collapsed.closed_tabs.len(), 2);
    }

    #[test]
    fn unfocused_pane_tab_bar_actions_never_corrupt_focused_pane() {
        let mut ws = WorkspaceManager::new(WorkspaceTab::new(1, SidebarScope::AllMedia));
        let t2 = ws.new_tab_in_pane(1, SidebarScope::Root(1), "Root 1".into()).unwrap();
        let t3 = ws.new_tab_in_pane(1, SidebarScope::Album(2), "Album 2".into()).unwrap();
        assert_eq!(ws.focused_pane_id, 1);

        // Split pane 1 -> creates pane 2 and focuses it
        let p2 = ws.split_pane(1, WorkspaceSplitAxis::Horizontal).unwrap();
        assert_ne!(p2, 1);
        assert_eq!(ws.focused_pane_id, p2);
        let p2_t1 = ws.focused_pane_active_tab_id();
        let p2_t2 = ws.new_tab_in_pane(p2, SidebarScope::Bin, "Bin".into()).unwrap();
        let p2_dup = ws.duplicate_tab_in_pane(p2, p2_t1).unwrap();
        assert_ne!(p2_dup, p2_t1);

        // Focus pane 1 again and verify pane 2 stays untouched until targeted
        assert!(ws.focus_pane(1));
        assert_eq!(ws.focused_pane_tabs().len(), 3);

        // Bug #3 guard: wrong `keep_tab_id` in pane 2 must do NOTHING (returns 0, never touches pane 1!)
        assert_eq!(ws.close_other_tabs_in_pane(p2, t3), 0);
        assert_eq!(ws.focused_pane_tabs().len(), 3);
        assert_eq!(ws.total_tab_count(), 6);

        // Now close other tabs in unfocused pane 2 keeping `p2_t2` -> closes `p2_t1` & `p2_dup` ONLY
        assert_eq!(ws.close_other_tabs_in_pane(p2, p2_t2), 2);
        assert_eq!(ws.pane_active_tab(p2).unwrap().0.id, p2_t2);
        assert_eq!(ws.focused_pane_tabs().len(), 3);

        // Legacy `close_other_tabs` locates whichever pane owns `keep_id` cleanly
        assert!(ws.focus_pane(p2));
        assert!(ws.close_other_tabs(t2));
        assert_eq!(ws.pane_active_tab(1).unwrap().0.id, t2);
        assert_eq!(ws.total_tab_count(), 2);

        // `select_tab_by_index` (`⌘1`–`⌘9` where `usize::MAX` selects last tab)
        let _ta = ws.new_tab_in_pane(p2, SidebarScope::AllMedia, String::new()).unwrap();
        let _tb = ws.new_tab_in_pane(p2, SidebarScope::AllMedia, String::new()).unwrap();
        assert_eq!(ws.select_tab_by_index(0), Some(p2_t2));
        assert_eq!(ws.select_tab_by_index(usize::MAX), Some(_tb));
        assert_ne!(t3, t2);
    }

    #[test]
    fn same_pane_move_tab_to_pane_at_handles_rightward_and_leftward_reorders() {
        let mut ws = WorkspaceManager::new(WorkspaceTab::new(1, SidebarScope::AllMedia));
        let a = 1;
        let b = ws.new_tab(SidebarScope::Root(1));
        let c = ws.new_tab(SidebarScope::Album(2));
        let ids = |w: &WorkspaceManager| -> Vec<u64> { w.focused_pane_tabs().iter().map(|t| t.id).collect() };
        assert_eq!(ids(&ws), vec![a, b, c]);

        // Rightward move: `[A, B, C]` with `tab = A`, normalized `index = 1` -> `[B, A, C]`
        assert!(ws.move_tab_to_pane_at(a, 1, None, Some(1)));
        assert_eq!(ids(&ws), vec![b, a, c]);

        // Rightward move to end: `B` to `index = 2` -> `[A, C, B]`
        assert!(ws.move_tab_to_pane_at(b, 1, None, Some(2)));
        assert_eq!(ids(&ws), vec![a, c, b]);

        // Leftward move: `B` from index 2 to `index = 0` -> `[B, A, C]`
        assert!(ws.move_tab_to_pane_at(b, 1, None, Some(0)));
        assert_eq!(ids(&ws), vec![b, a, c]);

        // Leftward move to middle: `C` from index 2 to `index = 1` -> `[B, C, A]`
        assert!(ws.move_tab_to_pane_at(c, 1, None, Some(1)));
        assert_eq!(ids(&ws), vec![b, c, a]);
    }

    #[test]
    fn open_assets_and_cross_window_tab_transfer_preserve_state_and_allocate_fresh_ids() {
        let mut src = WorkspaceManager::new(WorkspaceTab::new(1, SidebarScope::AllMedia));
        let t_transfer = src.new_tab(SidebarScope::Album(77));
        src.active_tab_mut().selected_key = Some(999);

        // Single-tab window cannot transfer its sole tab; multi-tab window extracts cleanly
        let extracted = src.take_tab_for_transfer(t_transfer).expect("extract tab");
        assert_eq!(src.total_tab_count(), 1);
        assert!(src.take_tab_for_transfer(1).is_none());

        // Destination already has tabs `[1, 2]` -> colliding `extracted.id == 2` must get fresh ID!
        let mut dst = WorkspaceManager::new(WorkspaceTab::new(1, SidebarScope::AllMedia));
        let dst_t2 = dst.new_tab(SidebarScope::Bin);
        assert_eq!(extracted.id, dst_t2);
        let new_id = dst.insert_external_tab_at(extracted, 1, None, Some(1));
        assert_ne!(new_id, dst_t2);
        let tab_ids: Vec<u64> = dst.focused_pane_tabs().iter().map(|t| t.id).collect();
        assert_eq!(tab_ids, vec![1, new_id, dst_t2]);
        assert_eq!(dst.active_tab().selected_key, Some(999));

        // `open_assets_in_pane_at`: split right creates Viewer pane
        let v_tab_id = dst
            .open_assets_in_pane_at(
                &[42, 43],
                SidebarScope::Album(77),
                "DSCF0042.RAF".into(),
                1,
                Some((WorkspaceSplitAxis::Horizontal, false)),
                None,
            )
            .expect("split viewer pane");
        assert_eq!(dst.pane_count(), 2);
        let viewer_pane = dst.focused_pane_id;
        assert!(dst.active_tab().viewing);
        assert_eq!(dst.active_tab().selected_key, Some(42));
        assert_eq!(dst.active_tab().id, v_tab_id);

        // Center drop onto Viewer pane switches its active Viewer tab's `selected_key`
        let switched_id = dst
            .open_assets_in_pane_at(&[55], SidebarScope::Album(77), "DSCF0055.RAF".into(), viewer_pane, None, None)
            .expect("center drop updates viewer");
        assert_eq!(switched_id, v_tab_id);
        assert_eq!(dst.active_tab().selected_key, Some(55));

        // Tab-bar drop inserts a new Viewer tab at `index` in target pane
        let inserted_v_id = dst
            .open_assets_in_pane_at(&[66], SidebarScope::AllMedia, "DSCF0066.RAF".into(), 1, None, Some(0))
            .expect("tab bar drop inserts viewer tab");
        assert_eq!(dst.focused_pane_id, 1);
        assert_eq!(dst.focused_pane_tabs()[0].id, inserted_v_id);
        assert!(dst.focused_pane_tabs()[0].viewing);
        assert_eq!(dst.focused_pane_tabs()[0].selected_key, Some(66));
    }

    #[test]
    fn persisted_workspace_round_trips_selected_key_filter_viewing_and_scroll_anchors() {
        let mut ws = WorkspaceManager::new(WorkspaceTab::new(1, SidebarScope::AllMedia));
        {
            let tab = ws.active_tab_mut();
            tab.selected_key = Some(123);
            tab.filter = GridFilter {
                rating: RatingFilter::AtLeast(4),
                labels: vec!["pink".into()],
                sort: SortMode::DateNewest,
                search: "kyoto".into(),
                ..Default::default()
            };
            tab.save_scroll_anchor(PlaceAnchor::Item { id: 123, fraction: 0.42 });
        }
        let p2 = ws.split_pane(1, WorkspaceSplitAxis::Horizontal).unwrap();
        ws.active_tab_mut().viewing = true;
        ws.active_tab_mut().selected_key = Some(456);
        ws.active_tab_mut().save_scroll_anchor(PlaceAnchor::ItemAtTop { id: 456 });

        let persisted = ws.to_persisted();
        let json = serde_json::to_string(&persisted).expect("serialize persisted workspace");
        let decoded: PersistedWorkspace = serde_json::from_str(&json).expect("deserialize persisted workspace");
        let restored = WorkspaceManager::from_persisted(&decoded);

        assert_eq!(restored.pane_count(), 2);
        assert_eq!(restored.focused_pane_id, p2);
        let (p1_tab, _) = restored.pane_active_tab(1).unwrap();
        assert_eq!(p1_tab.selected_key, Some(123));
        assert_eq!(p1_tab.filter.rating, RatingFilter::AtLeast(4));
        assert_eq!(p1_tab.filter.labels, vec!["pink".to_owned()]);
        assert_eq!(p1_tab.filter.sort, SortMode::DateNewest);
        assert_eq!(p1_tab.filter.search, "kyoto");
        assert!(!p1_tab.viewing);
        assert_eq!(
            p1_tab.scroll_anchor,
            Some(SerializedPlaceAnchor::Item { id: 123, fraction: 0.42 })
        );
        let mut p1_copy = p1_tab.clone();
        assert_eq!(
            p1_copy.restore_scope_anchor(),
            Some(PlaceAnchor::Item { id: 123, fraction: 0.42 })
        );

        let (p2_tab, _) = restored.pane_active_tab(p2).unwrap();
        assert!(p2_tab.viewing);
        assert_eq!(p2_tab.selected_key, Some(456));
        assert_eq!(p2_tab.scroll_anchor, Some(SerializedPlaceAnchor::ItemAtTop { id: 456 }));

        // Backwards compatibility: older partial JSON without new fields deserializes cleanly
        let legacy_json = r#"{"root":{"Leaf":{"pane_id":1,"tabs":[{"id":1,"scope":"AllMedia"}],"active_tab_id":1}},"focused_pane_id":1}"#;
        let legacy: PersistedWorkspace = serde_json::from_str(legacy_json).expect("deserialize legacy workspace");
        let legacy_ws = WorkspaceManager::from_persisted(&legacy);
        assert_eq!(legacy_ws.active_tab().scroll_anchor, None);
        assert!(legacy_ws.active_tab().scope_anchors.is_empty());
        assert!(legacy_ws.active_tab().selected_keys.is_empty());
    }

    #[test]
    fn toggle_link_prefers_opposite_pane_kind_and_clears_stale_third_link() {
        // Pane 1: Grid, Pane 2: Grid (linked to Pane 3: Viewer? No — set up Grid1, Grid2, Viewer3).
        let mut ws = WorkspaceManager::new(WorkspaceTab::new(1, SidebarScope::AllMedia));
        let p2 = ws.split_focused_pane(WorkspaceSplitAxis::Horizontal, false, false);
        assert!(!ws.pane_has_linked_viewer(1));
        assert!(!ws.pane_has_linked_viewer(p2));

        // Add Pane 3 as Viewer (unlinked).
        let p3 = ws.split_focused_pane(WorkspaceSplitAxis::Vertical, true, false);
        assert_eq!(ws.pane_count(), 3);

        // Linking Grid pane 1 must prefer opposite-kind Viewer pane 3 (not Grid pane 2).
        assert!(ws.toggle_link_pane(1));
        assert_eq!(ws.pane_active_tab(1).unwrap().1, Some(p3));
        assert_eq!(ws.pane_active_tab(p3).unwrap().1, Some(1));
        assert_eq!(ws.pane_active_tab(p2).unwrap().1, None);
        assert!(ws.pane_has_linked_viewer(1));
        assert_eq!(ws.linked_grid_for_viewer(p3), Some(1));

        // Now link Grid pane 2: it prefers Viewer pane 3 (opposite kind), and must clear
        // Grid pane 1's stale link so no one-way link remains!
        assert!(ws.toggle_link_pane(p2));
        assert_eq!(ws.pane_active_tab(p2).unwrap().1, Some(p3));
        assert_eq!(ws.pane_active_tab(p3).unwrap().1, Some(p2));
        assert_eq!(ws.pane_active_tab(1).unwrap().1, None);
        assert!(!ws.pane_has_linked_viewer(1));
        assert!(ws.pane_has_linked_viewer(p2));
    }

    #[test]
    fn viewer_tab_title_resolves_filename_dynamically_and_reverts_to_scope_in_grid() {
        let sidebar = SidebarData::default();
        let tr = Tr::new(mirume_ui::i18n::Language::English);
        let items = vec![
            make_item(10, 1, "2026/Kyoto/DSCF0001.RAF", Some(5), false),
            make_item(11, 1, "2026/Kyoto/DSCF0002.RAF", Some(4), false),
        ];

        let mut tab = WorkspaceTab::new(
            1,
            SidebarScope::Folder { root_key: 1, rel_prefix: "2026/Kyoto".into() },
        );
        // Grid mode: title is the folder name.
        assert_eq!(tab.title_with_items(&sidebar, &[], &items, &tr), "Kyoto");

        // Enter Viewer on item 10: title becomes `DSCF0001.RAF`.
        tab.viewing = true;
        tab.selected_key = Some(10);
        assert_eq!(tab.title_with_items(&sidebar, &[], &items, &tr), "DSCF0001.RAF");

        // Step to item 11 while still in Viewer: title updates live to `DSCF0002.RAF`.
        tab.selected_key = Some(11);
        assert_eq!(tab.title_with_items(&sidebar, &[], &items, &tr), "DSCF0002.RAF");

        // Return to Grid (`viewing = false`): title cleanly reverts to folder name `Kyoto`.
        tab.viewing = false;
        assert_eq!(tab.title_with_items(&sidebar, &[], &items, &tr), "Kyoto");
    }

    #[test]
    fn switching_between_grid_tab_and_viewer_tab_preserves_independent_view_and_selection() {
        let sidebar = SidebarData::default();
        let tr = Tr::new(mirume_ui::i18n::Language::English);
        let items = vec![
            make_item(101, 1, "FolderA/A1.JPG", None, false),
            make_item(201, 1, "FolderB/B1.RAF", None, false),
        ];

        let scope_a = SidebarScope::Folder { root_key: 1, rel_prefix: "FolderA".into() };
        let scope_b = SidebarScope::Folder { root_key: 1, rel_prefix: "FolderB".into() };

        let mut tab1 = WorkspaceTab::new(1, scope_a.clone());
        tab1.selected_key = Some(101);
        tab1.selected_keys = vec![101];
        tab1.viewing = false;

        let mut ws = WorkspaceManager::new(tab1);
        let tab2_id = ws.new_tab(scope_b.clone());
        {
            let tab2 = ws.active_tab_mut();
            tab2.selected_key = Some(201);
            tab2.selected_keys = vec![201];
            tab2.viewing = true;
        }

        // Verify Tab 2 is Viewer on B1 with filename title, while Tab 1 remains Grid on A1.
        let headers = ws.tab_headers_for_focused_pane_with_items(&sidebar, &[], &items, &tr);
        assert_eq!(headers.len(), 2);
        assert_eq!(headers[0].title, "FolderA");
        assert_eq!(headers[0].kind, TabKind::Grid);
        assert!(!headers[0].active);
        assert_eq!(headers[1].title, "B1.RAF");
        assert_eq!(headers[1].kind, TabKind::Viewer);
        assert!(headers[1].active);

        // Switch back to Tab 1 -> Tab 1 has FolderA, Grid, selected_key = 101.
        assert!(ws.select_tab(1));
        assert_eq!(ws.active_tab().scope, scope_a);
        assert!(!ws.active_tab().viewing);
        assert_eq!(ws.active_tab().selected_key, Some(101));
        assert_eq!(ws.active_tab().selected_keys, vec![101]);

        // Switch back to Tab 2 -> Tab 2 still has FolderB, Viewer, selected_key = 201!
        assert!(ws.select_tab(tab2_id));
        assert_eq!(ws.active_tab().scope, scope_b);
        assert!(ws.active_tab().viewing);
        assert_eq!(ws.active_tab().selected_key, Some(201));
        assert_eq!(ws.active_tab().selected_keys, vec![201]);
    }

    #[test]
    fn project_scope_supports_subfolder_roots_and_materialized_membership() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path().canonicalize().expect("canon");
        let photos = base.join("Photos");
        let shoot_a = photos.join("ShootA");
        let shoot_b = photos.join("ShootB");
        std::fs::create_dir_all(&shoot_a).expect("mkdir a");
        std::fs::create_dir_all(&shoot_b).expect("mkdir b");

        let lib = Library::open_in_memory().expect("lib");
        let thumbs = ThumbnailStore::open_in_memory().expect("thumbs");
        let vol = mirume_fsio::Volume {
            id: "vol-test".into(),
            mount_point: base.clone(),
            is_local: true,
            fs_type: "apfs".into(),
        };
        let parent_root = lib.add_root(&photos.to_string_lossy(), &vol).expect("add parent root");
        let keys = lib
            .apply_listing(
                parent_root.key,
                &vol.id,
                &[
                    mirume_core::ObservedFile {
                        rel: "ShootA/a1.jpg".into(),
                        kind: MediaKind::Image,
                        size: 100,
                        modified: Some(10.0),
                    },
                    mirume_core::ObservedFile {
                        rel: "ShootB/b1.jpg".into(),
                        kind: MediaKind::Image,
                        size: 100,
                        modified: Some(20.0),
                    },
                ],
                &[],
            )
            .expect("listing");

        // 1. Subfolder project root inside an ancestor library root includes ONLY ShootA.
        let sub_scope = ActiveProjectScope {
            roots: vec![shoot_a.clone()],
            root_ids: HashSet::new(),
            member_file_keys: HashSet::new(),
        };
        let snap_sub = read_snapshot_with_project(&lib, &thumbs, None, Some(&sub_scope));
        assert_eq!(snap_sub.items.len(), 1);
        assert_eq!(snap_sub.items[0].key, keys[0]);

        // 2. Materialized `membership` matches files even when `project_root` is empty.
        let mem_scope = ActiveProjectScope {
            roots: Vec::new(),
            root_ids: HashSet::new(),
            member_file_keys: HashSet::from([keys[1]]),
        };
        let snap_mem = read_snapshot_with_project(&lib, &thumbs, None, Some(&mem_scope));
        assert_eq!(snap_mem.items.len(), 1);
        assert_eq!(snap_mem.items[0].key, keys[1]);
        assert_eq!(snap_mem.sidebar_data.roots.len(), 1);

        // 3. Classify legacy `.imagelancer` & `.imagelancerstyle` paths.
        assert_eq!(
            crate::wave3_actions::classify_opened_path(Path::new("/tmp/Old.imagelancer")),
            crate::wave3_actions::OpenedFileKind::Project
        );
        assert_eq!(
            crate::wave3_actions::classify_opened_path(Path::new("/tmp/Film.imagelancerstyle")),
            crate::wave3_actions::OpenedFileKind::Style
        );
    }

    #[test]
    fn unlinked_immich_assets_appear_in_immich_scopes_only() {
        let lib = Library::open_in_memory().expect("lib");
        let thumbs = ThumbnailStore::open_in_memory().expect("thumbs");
        lib.upsert_immich_account(&mirume_db::ImmichAccountRecord {
            id: "acc-uuid-1".into(),
            server_url: "https://photos.example.com".into(),
            user_id: "user-1".into(),
            display_name: "Marco".into(),
            is_admin: false,
            last_sync_at: Some(1_700_000_000.0),
            last_asset_updated_at: Some(1_700_000_000.0),
        })
        .expect("account");
        lib.upsert_immich_assets(&[
            mirume_db::ImmichAssetRecord {
                asset_id: "immich-asset-live-1".into(),
                account_id: "acc-uuid-1".into(),
                owner_id: "user-1".into(),
                library_id: None,
                original_path: "/usr/src/app/upload/2026/IMG_0001.HEIC".into(),
                local_path: None,
                checksum: None,
                asset_type: "IMAGE".into(),
                is_trashed: false,
                is_favorite: false,
                rating: Some(4),
                description: None,
                width: Some(4032),
                height: Some(3024),
                make: Some("Apple".into()),
                model: Some("iPhone 16 Pro".into()),
                lens_model: None,
                date_time_original: Some(1_700_000_100.0),
                time_zone: None,
                iso: None,
                f_number: None,
                exposure_time_s: None,
                focal_length_mm: None,
                duration_ms: None,
                file_created_at: 1_700_000_100.0,
                file_modified_at: 1_700_000_100.0,
                updated_at: 1_700_000_100.0,
                file_key: None,
                visibility: Some("timeline".into()),
            },
            mirume_db::ImmichAssetRecord {
                asset_id: "immich-asset-bin-1".into(),
                account_id: "acc-uuid-1".into(),
                owner_id: "user-1".into(),
                library_id: None,
                original_path: "/usr/src/app/upload/2026/TRASH.JPG".into(),
                local_path: None,
                checksum: None,
                asset_type: "IMAGE".into(),
                is_trashed: true,
                is_favorite: false,
                rating: None,
                description: None,
                width: Some(2000),
                height: Some(1500),
                make: None,
                model: None,
                lens_model: None,
                date_time_original: Some(1_700_000_200.0),
                time_zone: None,
                iso: None,
                f_number: None,
                exposure_time_s: None,
                focal_length_mm: None,
                duration_ms: None,
                file_created_at: 1_700_000_200.0,
                file_modified_at: 1_700_000_200.0,
                updated_at: 1_700_000_200.0,
                file_key: None,
                visibility: Some("timeline".into()),
            },
        ])
        .expect("assets");
        lib.upsert_immich_album(&mirume_db::ImmichAlbumRecord {
            id: "alb-1".into(),
            account_id: "acc-uuid-1".into(),
            name: "Kyoto".into(),
            owner_user_id: "user-1".into(),
            owner_name: "Marco".into(),
            role: "owner".into(),
            is_shared: false,
            asset_count: 1,
            updated_at: 1_700_000_100.0,
            last_modified_asset_at: Some(1_700_000_100.0),
        })
        .expect("album");
        lib.set_immich_album_assets("alb-1", &["immich-asset-live-1".into()]).expect("album members");

        let snap = read_snapshot_with_project(&lib, &thumbs, None, None);
        assert!(snap.immich_connected);
        assert_eq!(snap.immich_remote_items.len(), 2);
        assert_eq!(snap.immich_remote_asset_ids.len(), 2);

        let filter = GridFilter::default();
        // Local `AllMedia` stays empty (remote-only Immich items don't pollute local folders).
        let (all_local, _) = filter_and_sort_items(&snap, &SidebarScope::AllMedia, &filter);
        assert!(all_local.is_empty());

        // `ImmichAll` and `ImmichAlbum("alb-1")` show the live remote asset!
        let (immich_all, _) = filter_and_sort_items(&snap, &SidebarScope::ImmichAll, &filter);
        assert_eq!(immich_all.len(), 1);
        assert_eq!(
            snap.immich_remote_asset_ids.get(&immich_all[0].key).map(String::as_str),
            Some("immich-asset-live-1")
        );

        let (immich_alb, _) = filter_and_sort_items(&snap, &SidebarScope::ImmichAlbum("alb-1".into()), &filter);
        assert_eq!(immich_alb.len(), 1);
        assert_eq!(immich_alb[0].key, immich_all[0].key);

        // `ImmichBin` shows the trashed remote asset!
        let (immich_bin, _) = filter_and_sort_items(&snap, &SidebarScope::ImmichBin, &filter);
        assert_eq!(immich_bin.len(), 1);
        assert_eq!(
            snap.immich_remote_asset_ids.get(&immich_bin[0].key).map(String::as_str),
            Some("immich-asset-bin-1")
        );

        // Adding a newer empty `"default"` ("Immich") row must NOT shadow the real synced account!
        lib.upsert_immich_account(&mirume_db::ImmichAccountRecord {
            id: "default".into(),
            server_url: "https://photos.example.com".into(),
            user_id: String::new(),
            display_name: "Immich".into(),
            is_admin: false,
            last_sync_at: None,
            last_asset_updated_at: None,
        })
        .expect("default account");
        let primary = primary_immich_account(&lib).expect("primary account");
        assert_eq!(primary.id, "acc-uuid-1");
    }

    #[test]
    fn in_memory_root_removal_triage_patch_and_persisted_selection_cap() {
        let lib = Library::open_in_memory().expect("db");
        let thumbs = ThumbnailStore::open_in_memory().expect("thumbs");
        let vol = mirume_fsio::Volume {
            id: "vol-1".into(),
            mount_point: PathBuf::from("/"),
            is_local: true,
            fs_type: "apfs".into(),
        };
        let r1 = lib.add_root("/shoot-one", &vol).expect("r1");
        let r2 = lib.add_root("/shoot-two", &vol).expect("r2");
        let k1 = lib
            .apply_listing(
                r1.key,
                &vol.id,
                &[
                    mirume_core::ObservedFile { rel: "a.jpg".into(), kind: MediaKind::Image, size: 10, modified: Some(1.0) },
                    mirume_core::ObservedFile { rel: "b.jpg".into(), kind: MediaKind::Image, size: 20, modified: Some(2.0) },
                ],
                &[],
            )
            .expect("k1");
        let k2 = lib
            .apply_listing(
                r2.key,
                &vol.id,
                &[mirume_core::ObservedFile { rel: "c.jpg".into(), kind: MediaKind::Image, size: 30, modified: Some(3.0) }],
                &[],
            )
            .expect("k2");

        let mut snap = read_snapshot_with_project(&lib, &thumbs, None, None);
        assert_eq!(snap.items.len(), 3);
        assert_eq!(snap.sidebar_data.all_count, 3);
        assert_eq!(snap.sidebar_data.roots.len(), 2);

        // Instant in-memory triage patch updates rating + bin counts without reloading SQLite.
        snap.patch_triage_in_memory(&[TriagePatch {
            item_key: k2[0],
            rating: Some(5),
            is_rejected: false,
            label: Some("Green".into()),
            is_binned: true,
        }]);
        let patched = snap.item_by_key(k2[0]).expect("item_by_key");
        assert_eq!(patched.rating, Some(5));
        assert_eq!(patched.label.as_deref(), Some("Green"));
        assert!(patched.is_binned);
        assert_eq!(snap.sidebar_data.binned_count, 1);
        assert_eq!(snap.sidebar_data.all_count, 2);

        // Instant in-memory root removal hides r1 immediately while keeping r2 intact.
        snap.remove_root_in_memory(r1.key);
        assert_eq!(snap.items.len(), 1);
        assert!(snap.item_by_key(k1[0]).is_none());
        assert!(snap.item_by_key(k2[0]).is_some());
        assert_eq!(snap.sidebar_data.roots.len(), 1);
        assert_eq!(snap.sidebar_data.roots[0].key, r2.key);

        // Workspace persistence caps huge multi-selections (e.g. Cmd+A on 300k items) to 64 keys.
        let mut ws = WorkspaceManager::new(WorkspaceTab::new(1, SidebarScope::AllMedia));
        ws.active_tab_mut().selected_key = Some(999);
        ws.active_tab_mut().selected_keys = (1..=500).collect();
        let persisted = ws.to_persisted();
        let saved_keys = match &persisted.root {
            PaneNode::Leaf { tabs, .. } => &tabs[0].selected_keys,
            PaneNode::Split { .. } => panic!("expected leaf"),
        };
        assert_eq!(saved_keys.len(), 64);
        assert!(saved_keys.contains(&999), "primary selected_key must be preserved in persisted cap");
    }
}

/// Timing harness for the culling and search hot path on a 300k-item library.
/// Run with `cargo test -p mirume-app --release -- --ignored --nocapture refilter_bench`.
#[cfg(test)]
mod refilter_bench {
    use super::*;
    use std::time::Instant;

    fn big_snapshot(n: i64) -> LibrarySnapshot {
        let items: Vec<SessionItem> = (0..n)
            .map(|key| SessionItem {
                key,
                root_key: 1,
                path: PathBuf::from(format!("/Volumes/NAS/Photos/2026/{:03}/IMG_{key:07}.ARW", key / 500)),
                rel_path: format!("2026/{:03}/IMG_{key:07}.ARW", key / 500),
                kind: MediaKind::Raw,
                size: 24_000_000 + (key as u64 % 1000),
                modified: None,
                // Scan order roughly follows capture time, with local shuffles (bursts, two cameras).
                modified_secs: Some(1_700_000_000.0 + (key * 10) as f64 + ((key * 7919) % 97) as f64),
                pixel_size: Some((6000, 4000)),
                orientation: Some(1),
                rating: (key % 7 == 0).then_some(3),
                is_rejected: false,
                label: (key % 11 == 0).then(|| "red".to_owned()),
                camera_make: Some("SONY".into()),
                camera_model: Some("ILCE-7M4".into()),
                has_edit: false,
                has_note: false,
                is_binned: false,
                duration_seconds: None,
            })
            .collect();
        let mut snap = LibrarySnapshot { items: Arc::from(items), ..Default::default() };
        snap.rebuild_key_index();
        snap
    }

    /// The in-place culling path decides membership with `ItemPredicate::passes`; it must agree
    /// with the full refilter for every scope and filter, or a rating change could leave a stale grid.
    #[test]
    fn item_predicate_agrees_with_full_refilter() {
        let mut snap = big_snapshot(3_000);
        for it in snap.items_mut_slice().iter_mut() {
            it.is_binned = it.key % 13 == 0;
            it.is_rejected = it.key % 17 == 0;
            if it.key % 5 == 0 {
                it.camera_model = None;
            }
        }
        snap.rebuild_key_index();
        let scopes = [
            SidebarScope::AllMedia,
            SidebarScope::Bin,
            SidebarScope::Root(1),
            SidebarScope::Folder { root_key: 1, rel_prefix: "2026/003".into() },
            SidebarScope::Folder { root_key: 1, rel_prefix: "2026/003/".into() },
            SidebarScope::Camera("ILCE-7M4".into()),
            SidebarScope::UnknownCamera,
        ];
        let filters = [
            GridFilter::default(),
            GridFilter { rating: RatingFilter::AtLeast(3), ..Default::default() },
            GridFilter { rating: RatingFilter::Unrated, hide_rejected: true, ..Default::default() },
            GridFilter { rating: RatingFilter::RejectedOnly, ..Default::default() },
            GridFilter { labels: vec!["Red".into()], ..Default::default() },
            GridFilter { search: "IMG_00012".into(), ..Default::default() },
            GridFilter { search: "2026/004".into(), sort: SortMode::Rating, ..Default::default() },
        ];
        for scope in &scopes {
            for filter in &filters {
                let (full, _) = filter_and_sort_items_multi(&snap, scope, &[], filter);
                let mut full_keys: Vec<i64> = full.iter().map(|i| i.key).collect();
                full_keys.sort_unstable();
                let pred = ItemPredicate::new(scope, &[], filter);
                let pred_keys: Vec<i64> =
                    snap.items.iter().filter(|it| pred.passes(&snap, it)).map(|it| it.key).collect();
                assert_eq!(full_keys, pred_keys, "{scope:?} {filter:?}");
            }
        }
        // Folder scope with Windows separators and a sibling that only shares the prefix.
        assert!(rel_under_prefix("2026\\003\\a.jpg", "2026/003"));
        assert!(rel_under_prefix("2026/003", "2026/003/"));
        assert!(!rel_under_prefix("2026/0030/a.jpg", "2026/003"));
        assert!(contains_ascii_ci("2026/IMG_0001.ARW", "img_0001"));
        assert!(!contains_ascii_ci("IMG", "img_"));
    }

    #[test]
    fn raw_jpg_pair_expands_contiguously_with_rails_when_either_half_edited() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open_in_memory().unwrap();
        let thumbs = ThumbnailStore::open_in_memory().unwrap();
        let vol = mirume_fsio::Volume {
            id: "vol-pair".into(),
            mount_point: dir.path().to_path_buf(),
            is_local: true,
            fs_type: "apfs".into(),
        };
        let root_path = dir.path().join("Photos");
        let root = lib.add_root(&root_path.to_string_lossy(), &vol).unwrap();

        let t_earlier = 1_700_000_000.0;
        let t_pair = 1_700_050_000.0;
        let t_later = 1_700_100_000.0;
        let inserted = lib
            .apply_listing(
                root.key,
                &vol.id,
                &[
                    mirume_core::ObservedFile {
                        rel: "Day1/A_BEFORE.JPG".into(),
                        kind: MediaKind::Image,
                        size: 12_000_000,
                        modified: Some(t_earlier),
                    },
                    mirume_core::ObservedFile {
                        rel: "Day1/DSC0001.JPG".into(),
                        kind: MediaKind::Image,
                        size: 4_000_000,
                        modified: Some(t_pair + 2.0),
                    },
                    mirume_core::ObservedFile {
                        rel: "Day1/DSC0001.ARW".into(),
                        kind: MediaKind::Raw,
                        size: 48_000_000,
                        modified: Some(t_pair),
                    },
                    mirume_core::ObservedFile {
                        rel: "Day1/Z_AFTER.JPG".into(),
                        kind: MediaKind::Image,
                        size: 15_000_000,
                        modified: Some(t_later),
                    },
                ],
                &[],
            )
            .unwrap();
        let before_key = inserted[0];
        let jpg_key = inserted[1];
        let raw_key = inserted[2];
        let after_key = inserted[3];

        // (a) Unedited pair collapses: companion JPEG is omitted, RAW gets no rail.
        let snap_unedited = read_snapshot(&lib, &thumbs, None);
        assert_eq!(snap_unedited.items.len(), 3);
        assert!(!snap_unedited.items.iter().any(|it| it.key == jpg_key));
        assert!(snap_unedited.raw_jpg_paired_keys.contains(&raw_key));
        assert!(snap_unedited.expanded_pair_anchor.is_empty());
        assert_eq!(snap_unedited.copy_group_positions.get(&raw_key), None);

        // (b) Edited RAW expands pair contiguously with CopyRailRole rails across all sort modes!
        let edited_recipe = EditRecipe {
            exposure: Some(mirume_develop::Exposure { exposure: 0.75, ..Default::default() }),
            ..Default::default()
        };
        let recipe_bytes = edited_recipe.canonical_json_bytes().unwrap();
        let recipe_hash = edited_recipe.content_hash();
        lib.set_file_edit(raw_key, &recipe_bytes, &recipe_hash).unwrap();

        let snap_raw_edited = read_snapshot(&lib, &thumbs, None);
        assert_eq!(snap_raw_edited.items.len(), 4);
        assert!(snap_raw_edited.items.iter().any(|it| it.key == raw_key));
        assert!(snap_raw_edited.items.iter().any(|it| it.key == jpg_key));
        assert_eq!(snap_raw_edited.expanded_pair_anchor.get(&jpg_key), Some(&raw_key));
        assert_eq!(snap_raw_edited.copy_group_positions.get(&raw_key), Some(&CopyRailRole::Leading));
        assert_eq!(snap_raw_edited.copy_group_positions.get(&jpg_key), Some(&CopyRailRole::Trailing));
        assert_eq!(snap_raw_edited.edit_recipe_hashes.get(&raw_key).map(String::as_str), Some(recipe_hash.as_str()));

        for sort in [SortMode::DateOldest, SortMode::DateNewest, SortMode::Filename, SortMode::Size, SortMode::Rating] {
            let filter = GridFilter { sort, ..Default::default() };
            let (sorted, _) = filter_and_sort_items(&snap_raw_edited, &SidebarScope::AllMedia, &filter);
            let keys: Vec<i64> = sorted.iter().map(|it| it.key).collect();
            let raw_pos = keys.iter().position(|&k| k == raw_key).expect("RAW present");
            let jpg_pos = keys.iter().position(|&k| k == jpg_key).expect("JPG present");
            assert_eq!(jpg_pos, raw_pos + 1, "RAW and JPG must stay contiguous under {sort:?}: {keys:?}");
            let roles = compute_visible_copy_rail_roles(&snap_raw_edited, &sorted);
            assert_eq!(roles.get(&raw_key), Some(&CopyRailRole::Leading), "{sort:?}");
            assert_eq!(roles.get(&jpg_key), Some(&CopyRailRole::Trailing), "{sort:?}");
            assert_eq!(roles.get(&before_key), None);
            assert_eq!(roles.get(&after_key), None);
        }

        // (c) Clear RAW edit and edit ONLY the JPEG half -> pair also expands contiguously with rails!
        lib.delete_file_edit(raw_key).unwrap();
        lib.set_file_edit(jpg_key, &recipe_bytes, &recipe_hash).unwrap();

        let snap_jpg_edited = read_snapshot(&lib, &thumbs, None);
        assert_eq!(snap_jpg_edited.items.len(), 4);
        assert_eq!(snap_jpg_edited.expanded_pair_anchor.get(&jpg_key), Some(&raw_key));
        assert_eq!(snap_jpg_edited.copy_group_positions.get(&raw_key), Some(&CopyRailRole::Leading));
        assert_eq!(snap_jpg_edited.copy_group_positions.get(&jpg_key), Some(&CopyRailRole::Trailing));

        // Even under Size sort (where RAW=48MB, Z_AFTER=15MB, A_BEFORE=12MB, JPG=4MB),
        // the expanded JPEG stays anchored immediately after its RAW!
        let (by_size, _) = filter_and_sort_items(
            &snap_jpg_edited,
            &SidebarScope::AllMedia,
            &GridFilter { sort: SortMode::Size, ..Default::default() },
        );
        let size_keys: Vec<i64> = by_size.iter().map(|it| it.key).collect();
        assert_eq!(size_keys, vec![raw_key, jpg_key, after_key, before_key]);
        let size_roles = compute_visible_copy_rail_roles(&snap_jpg_edited, &by_size);
        assert_eq!(size_roles.get(&raw_key), Some(&CopyRailRole::Leading));
        assert_eq!(size_roles.get(&jpg_key), Some(&CopyRailRole::Trailing));
    }

    #[test]
    #[ignore = "timing harness, run explicitly in release"]
    fn refilter_bench() {
        let snap = big_snapshot(300_000);
        for (name, filter) in [
            ("all, date newest", GridFilter { sort: SortMode::DateNewest, ..Default::default() }),
            ("all, rating sort", GridFilter { sort: SortMode::Rating, ..Default::default() }),
            ("search 'img_01'", GridFilter { search: "img_01".into(), ..Default::default() }),
        ] {
            let mut best = f64::MAX;
            for _ in 0..5 {
                let t = Instant::now();
                let (items, _) = filter_and_sort_items_multi(&snap, &SidebarScope::AllMedia, &[], &filter);
                let roles = compute_visible_copy_rail_roles(&snap, &items);
                std::hint::black_box((&items, &roles));
                best = best.min(t.elapsed().as_secs_f64() * 1000.0);
            }
            println!("refilter_bench {name}: {best:.1} ms (best of 5)");
        }
    }
}
