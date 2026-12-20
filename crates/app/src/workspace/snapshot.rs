use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use mirume_core::MediaKind;
use mirume_db::{EditStyleRecord, Library, RichGridRow, Root};
use mirume_media::ThumbnailStore;
use mirume_session::{Item as SessionItem, ScanStats, smart_album_matching_keys};
use mirume_ui::chrome::{CopyRailRole, ImmichAlbumUi, SidebarData, StyleEntry, TeamStatusUi};

use super::filter_sort::{CollapsedJpegCompanion, assign_copy_rail_roles_for_run, compute_raw_jpg_collapse};
use super::sidebar::build_sidebar_data;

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
    /// Master RAW `file.key` -> hidden collapsed companion JPEG metadata so Bin, Restore,
    /// Undo/Redo, Empty Bin, and Move to OS Trash operate atomically on both halves.
    pub collapsed_raw_to_jpeg: HashMap<i64, CollapsedJpegCompanion>,
    /// Reverse O(1) index: hidden collapsed companion JPEG `file.key` -> paired master RAW `file.key`.
    pub collapsed_jpeg_to_raw: HashMap<i64, i64>,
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

    /// O(1) lookup of a collapsed companion JPEG omitted from `self.items`.
    pub fn collapsed_jpeg_by_key(&self, jpg_key: i64) -> Option<&CollapsedJpegCompanion> {
        let raw_key = self.collapsed_jpeg_to_raw.get(&jpg_key)?;
        self.collapsed_raw_to_jpeg.get(raw_key)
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
            self.collapsed_raw_to_jpeg
                .retain(|rk, c| !removed_keys.contains(rk) && c.root_key != root_key);
            self.collapsed_jpeg_to_raw
                .retain(|_, rk| self.collapsed_raw_to_jpeg.contains_key(rk));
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
            } else if let Some(&raw_key) = self.collapsed_jpeg_to_raw.get(&patch.item_key)
                && let Some(comp) = self.collapsed_raw_to_jpeg.get_mut(&raw_key)
            {
                comp.rating = patch.rating;
                comp.is_rejected = patch.is_rejected;
                comp.label = patch.label.clone();
                comp.is_binned = patch.is_binned;
            }
        }
        if bin_changed {
            self.recompute_sidebar_item_counts();
        }
    }

    /// Updates `has_edit` flags in place on `self.items`.
    /// Updates both `has_edit` on `self.items` and `self.edit_recipe_hashes` in place so
    /// immediate Grid returns never see a stale/missing recipe hash before `DbWriter` +
    /// `SnapshotWorker` finish reloading from SQLite.
    pub fn patch_edit_in_memory(&mut self, updates: &[(i64, bool, Option<String>)]) {
        for (item_key, has_edit, recipe_hash) in updates {
            if let Some(it) = self.item_by_key_mut(*item_key) {
                it.has_edit = *has_edit;
            }
            if *has_edit {
                if let Some(hash) = recipe_hash {
                    self.edit_recipe_hashes.insert(*item_key, hash.clone());
                }
            } else {
                self.edit_recipe_hashes.remove(item_key);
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
        let mut binned_bytes = 0u64;
        let mut root_counts: HashMap<i64, usize> = HashMap::new();
        let mut camera_counts: HashMap<String, usize> = HashMap::new();
        let mut unknown_camera_count = 0usize;
        for it in self.items.iter() {
            if it.is_binned {
                binned_count += 1;
                binned_bytes = binned_bytes.saturating_add(it.size);
                continue;
            }
            all_count += 1;
            *root_counts.entry(it.root_key).or_default() += 1;
            match item_camera_label(it) {
                Some(cam) => *camera_counts.entry(cam).or_default() += 1,
                None => unknown_camera_count += 1,
            }
        }
        for comp in self.collapsed_raw_to_jpeg.values().filter(|c| c.is_binned) {
            binned_bytes = binned_bytes.saturating_add(comp.size);
        }
        self.sidebar_data.all_count = all_count;
        self.sidebar_data.binned_count = binned_count;
        self.sidebar_data.binned_bytes = binned_bytes;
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
    let collapsed_raw_to_jpeg = collapse.collapsed_raw_to_jpeg;
    let collapsed_jpeg_to_raw: HashMap<i64, i64> = collapsed_raw_to_jpeg
        .iter()
        .map(|(&raw_key, comp)| (comp.key, raw_key))
        .collect();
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
    for comp in collapsed_raw_to_jpeg.values().filter(|c| c.is_binned) {
        sidebar_data.binned_bytes = sidebar_data.binned_bytes.saturating_add(comp.size);
    }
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
        collapsed_raw_to_jpeg,
        collapsed_jpeg_to_raw,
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
