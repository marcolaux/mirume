use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use mirume_core::MediaKind;
use mirume_db::RichGridRow;
use mirume_grid::SortOrder;
use mirume_session::Item as SessionItem;
use mirume_ui::chrome::{CopyRailRole, GridFilter, KindFilter, RatingFilter, SidebarScope, SortMode};

use super::snapshot::LibrarySnapshot;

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
pub(super) fn split_rel_dir_file(rel: &str) -> (&str, &str) {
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

/// Companion JPEG omitted from `LibrarySnapshot::items` while collapsed under its
/// paired master RAW tile. Retained so Bin, Restore, Undo/Redo, Empty Bin, and
/// Move to OS Trash operate atomically on both halves of a collapsed RAW+JPEG pair.
#[derive(Clone, Debug)]
pub struct CollapsedJpegCompanion {
    pub key: i64,
    pub root_key: i64,
    pub path: PathBuf,
    pub size: u64,
    pub rating: Option<u8>,
    pub is_rejected: bool,
    pub label: Option<String>,
    pub is_binned: bool,
}

pub(super) struct RawJpgCollapseResult {
    pub(super) paired_raws: HashSet<i64>,
    pub(super) raw_to_jpg: HashMap<i64, PathBuf>,
    pub(super) collapsed_jpegs: HashSet<i64>,
    pub(super) collapsed_raw_to_jpeg: HashMap<i64, CollapsedJpegCompanion>,
    pub(super) expanded_jpeg_to_raw: HashMap<i64, i64>,
}

pub(super) fn compute_raw_jpg_collapse(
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
    let mut collapsed_raw_to_jpeg = HashMap::new();
    let mut expanded_jpeg_to_raw = HashMap::new();

    if jpegs_by_stem.is_empty() {
        return RawJpgCollapseResult {
            paired_raws,
            raw_to_jpg,
            collapsed_jpegs,
            collapsed_raw_to_jpeg,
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
                let jpg_row = &rows[jpg_row_idx];
                let jpg_path = root.join(&jpg_row.rel);
                paired_raws.insert(r.key);
                raw_to_jpg.insert(r.key, jpg_path.clone());
                let raw_edited = r.has_edit || raw_edited_vc_masters.contains(&r.key);
                if raw_edited || jpeg_edited_or_vc {
                    expanded_jpeg_to_raw.insert(jpg_key, r.key);
                } else {
                    collapsed_jpegs.insert(jpg_key);
                    collapsed_raw_to_jpeg.insert(
                        r.key,
                        CollapsedJpegCompanion {
                            key: jpg_key,
                            root_key: jpg_row.root_key,
                            path: jpg_path,
                            size: jpg_row.size,
                            rating: jpg_row.rating,
                            is_rejected: jpg_row.is_rejected,
                            label: jpg_row.label.clone(),
                            is_binned: jpg_row.is_binned,
                        },
                    );
                }
            }
        }
    }

    RawJpgCollapseResult {
        paired_raws,
        raw_to_jpg,
        collapsed_jpegs,
        collapsed_raw_to_jpeg,
        expanded_jpeg_to_raw,
    }
}

#[allow(dead_code)]
pub(super) fn compute_raw_jpg_pairs(items: &[SessionItem]) -> (HashSet<i64>, HashMap<i64, PathBuf>) {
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

pub(super) fn item_filename_by_key(items: &[SessionItem], key: i64) -> Option<String> {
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
pub(super) fn rel_under_prefix(rel: &str, prefix: &str) -> bool {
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
pub(super) fn contains_ascii_ci(hay: &str, needle: &str) -> bool {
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
        SidebarScope::OsTrash | SidebarScope::MissingFiles => false,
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
                SidebarScope::Bin | SidebarScope::OsTrash | SidebarScope::MissingFiles => 3,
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

