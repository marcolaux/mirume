//! Per-library snapshot, sidebar folder tree, workspace tabs, scope/filter/sort
//! pipeline, selective recipe paste, XMP rating helper, and gated batch/resized export.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use mirume_core::MediaKind;
use mirume_db::{AlbumGroupRecord, AlbumRecord, EditStyleRecord, Library, Root, SmartAlbumRecord};
use mirume_develop::{EditRecipe, ExportFormat, ExportOptions, TileImage, export_tiled_image};
use mirume_fsio::SourceFs;
use mirume_fsio::write::WriteGate;
use mirume_gpu::GpuContext;
use mirume_grid::SortOrder;
use mirume_media::{DecoderScratch, PreviewPurpose, ThumbnailStore};
use mirume_session::{Item as SessionItem, ScanStats, smart_album_matching_keys};
use mirume_ui::chrome::{
    AlbumEntry, AlbumGroupEntry, CompareChoice, CopyRailRole, ExportFormatChoice, ExportResizeChoice, FocusDirection,
    FolderNode, GridFilter, ImmichAlbumUi, KindFilter, PaneContentKind, PasteEditsState, PasteToolGroup, RatingFilter,
    RootEntry, SidebarData, SidebarScope, SmartAlbumEntry, SortMode, StyleEntry, SurroundBg, TabHeader, TabKind,
    TeamStatusUi, WorkspaceLeafTab, WorkspaceNodeUi, WorkspaceSplitAxis, WorkspaceTreeUi,
};
use mirume_ui::i18n::Tr;
use mirume_viewer::{CompareMode, ViewerBackground};

/// Read-only snapshot of the library pulled off WAL readers for non-blocking UI frames.
#[derive(Default)]
pub struct LibrarySnapshot {
    pub roots: Vec<PathBuf>,
    pub items: Vec<SessionItem>,
    pub missing_items: Vec<SessionItem>,
    pub album_memberships: HashMap<i64, HashSet<i64>>,
    pub smart_album_memberships: HashMap<i64, HashSet<i64>>,
    pub raw_jpg_paired_keys: HashSet<i64>,
    pub raw_to_jpeg_companion: HashMap<i64, PathBuf>,
    pub copy_group_positions: HashMap<i64, CopyRailRole>,
    pub immich_connected: bool,
    pub immich_all_count: usize,
    pub immich_bin_count: usize,
    pub immich_albums: Vec<ImmichAlbumUi>,
    pub file_tags: HashMap<i64, Vec<String>>,
    pub styles: Vec<EditStyleRecord>,
    pub style_entries: Vec<StyleEntry>,
    pub sidebar_data: SidebarData,
    pub team_status: TeamStatusUi,
    pub thumb_sizes: HashMap<i64, (u32, u32)>,
    pub cache_bytes: u64,
    pub last_scan: Option<ScanStats>,
}

pub fn read_snapshot(library: &Library, thumbs: &ThumbnailStore, last_scan: Option<ScanStats>) -> LibrarySnapshot {
    let db_roots = library.roots().unwrap_or_default();
    let root_paths: HashMap<i64, PathBuf> = db_roots.iter().map(|r| (r.key, PathBuf::from(&r.path))).collect();
    let roots: Vec<PathBuf> = db_roots.iter().map(|r| PathBuf::from(&r.path)).collect();
    let items: Vec<SessionItem> = library
        .grid_rows()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|r| {
            let root = root_paths.get(&r.root_key)?;
            Some(SessionItem {
                key: r.key,
                root_key: r.root_key,
                path: root.join(&r.rel),
                rel_path: r.rel,
                kind: r.kind,
                size: r.size,
                modified: r.modified.and_then(to_system_time),
                modified_secs: r.modified,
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

    let missing_items: Vec<SessionItem> = library
        .missing_rows()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|r| {
            let root = root_paths.get(&r.root_key)?;
            Some(SessionItem {
                key: r.key,
                root_key: r.root_key,
                path: root.join(&r.rel),
                rel_path: r.rel,
                kind: r.kind,
                size: r.size,
                modified: r.modified.and_then(to_system_time),
                modified_secs: r.modified,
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

    let album_groups = library.album_groups().unwrap_or_default();
    let albums = library.albums().unwrap_or_default();
    let smart_albums = library.smart_albums().unwrap_or_default();
    let mut smart_album_memberships: HashMap<i64, HashSet<i64>> = HashMap::with_capacity(smart_albums.len());
    for sa in &smart_albums {
        smart_album_memberships.insert(sa.key, smart_album_matching_keys(library, sa.key));
    }
    let missing_count = missing_items.len();
    let (raw_jpg_paired_keys, raw_to_jpeg_companion) = compute_raw_jpg_pairs(&items);
    let copy_group_positions = compute_copy_rail_roles(library, &items);

    let (immich_connected, immich_all_count, immich_bin_count, immich_albums) = read_immich_snapshot(library);

    let album_memberships: HashMap<i64, HashSet<i64>> = library
        .all_album_memberships()
        .unwrap_or_default()
        .into_iter()
        .map(|(k, v)| (k, v.into_iter().collect()))
        .collect();
    let file_tags = library.all_file_tags().unwrap_or_default();
    let user_tags = library.all_user_tags().unwrap_or_default();
    let styles = library.edit_styles().unwrap_or_default();
    let style_entries: Vec<StyleEntry> = styles
        .iter()
        .map(|s| StyleEntry { id: s.id.clone(), name: s.name.clone(), kind: s.kind.clone() })
        .collect();

    let sidebar_data =
        build_sidebar_data(&db_roots, &items, &album_groups, &albums, &smart_albums, &user_tags, missing_count);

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

    LibrarySnapshot {
        roots,
        items,
        missing_items,
        album_memberships,
        smart_album_memberships,
        raw_jpg_paired_keys,
        raw_to_jpeg_companion,
        copy_group_positions,
        immich_connected,
        immich_all_count,
        immich_bin_count,
        immich_albums,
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

fn compute_copy_rail_roles(library: &Library, items: &[SessionItem]) -> HashMap<i64, CopyRailRole> {
    let mut out = HashMap::new();
    let copy_counts: HashMap<i64, i64> = library
        .read(|c| {
            let mut st = c.prepare_cached("SELECT file_key, COUNT(*) FROM virtual_copy GROUP BY file_key")?;
            let mut m = HashMap::new();
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                m.insert(r.get::<_, i64>(0)?, r.get::<_, i64>(1)?);
            }
            Ok(m)
        })
        .unwrap_or_default();
    for it in items {
        if copy_counts.get(&it.key).copied().unwrap_or(0) > 0 {
            out.insert(it.key, CopyRailRole::Leading);
        }
    }
    out
}

fn read_immich_snapshot(library: &Library) -> (bool, usize, usize, Vec<ImmichAlbumUi>) {
    let accounts = library.immich_accounts().unwrap_or_default();
    let Some(acct) = accounts.first() else {
        return (false, 0, 0, Vec::new());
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
    (true, all_count, bin_count, albums)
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
    fn insert(&mut self, segments: &[&str]) {
        if let Some((first, rest)) = segments.split_first() {
            let child = self.children.entry((*first).to_owned()).or_default();
            child.count += 1;
            child.insert(rest);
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

        let normalized = it.rel_path.replace('\\', "/");
        let parts: Vec<&str> = normalized.split('/').filter(|s| !s.is_empty()).collect();
        if parts.len() > 1 {
            root_trees.entry(it.root_key).or_default().insert(&parts[..parts.len() - 1]);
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
            RootEntry { key: r.key, name, path, count: root_counts.get(&r.key).copied().unwrap_or(0), folders }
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

/// One browser/viewer workspace tab inside a window pane.
#[derive(Clone, Debug)]
pub struct WorkspaceTab {
    pub id: u64,
    pub scope: SidebarScope,
    pub multi_scopes: Vec<SidebarScope>,
    pub filter: GridFilter,
    pub viewing: bool,
    pub split: bool,
    pub selected_key: Option<i64>,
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
        }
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

    pub fn title(&self, sidebar: &SidebarData, tr: &Tr) -> String {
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
            SidebarScope::ImmichAlbum(id) => id.clone(),
            SidebarScope::ImmichBin => "Immich Bin".to_owned(),
        }
    }

    pub fn header(&self, active: bool, sidebar: &SidebarData, tr: &Tr) -> TabHeader {
        TabHeader {
            id: self.id,
            title: self.title(sidebar, tr),
            kind: self.kind(),
            active,
            filtered: self.filter.has_active_filters(),
        }
    }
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

fn item_matches_scope(snap: &LibrarySnapshot, it: &SessionItem, scope: &SidebarScope) -> bool {
    match scope {
        SidebarScope::Bin => it.is_binned,
        SidebarScope::MissingFiles => false,
        SidebarScope::AllMedia => !it.is_binned,
        SidebarScope::Root(rk) => !it.is_binned && it.root_key == *rk,
        SidebarScope::Folder { root_key, rel_prefix } => {
            if it.is_binned || it.root_key != *root_key {
                false
            } else {
                let norm = it.rel_path.replace('\\', "/");
                let prefix = format!("{}/", rel_prefix.trim_end_matches('/'));
                norm == *rel_prefix || norm.starts_with(&prefix)
            }
        }
        SidebarScope::Album(ak) => {
            !it.is_binned && snap.album_memberships.get(ak).is_some_and(|s| s.contains(&it.key))
        }
        SidebarScope::SmartAlbum(sk) => {
            !it.is_binned && snap.smart_album_memberships.get(sk).is_some_and(|s| s.contains(&it.key))
        }
        SidebarScope::Camera(cam) => !it.is_binned && item_camera_label(it).as_deref() == Some(cam.as_str()),
        SidebarScope::UnknownCamera => !it.is_binned && item_camera_label(it).is_none(),
        SidebarScope::CameraCard(_) | SidebarScope::ImmichAll | SidebarScope::ImmichAlbum(_) => !it.is_binned,
        SidebarScope::ImmichBin => it.is_binned,
    }
}

/// Filters and sorts `snap.items` (and `snap.missing_items` when `MissingFiles` is selected)
/// for `primary_scope` unioned with any `multi_scopes`.
pub fn filter_and_sort_items_multi(
    snap: &LibrarySnapshot,
    primary_scope: &SidebarScope,
    multi_scopes: &[SidebarScope],
    filter: &GridFilter,
) -> (Vec<SessionItem>, SortOrder) {
    let q = filter.search.trim().to_ascii_lowercase();
    let scopes: Vec<&SidebarScope> = if multi_scopes.is_empty() {
        vec![primary_scope]
    } else {
        multi_scopes.iter().collect()
    };
    let include_missing = scopes.iter().any(|s| matches!(s, SidebarScope::MissingFiles));

    let source_iter = snap
        .items
        .iter()
        .filter(|it| scopes.iter().any(|s| item_matches_scope(snap, it, s)))
        .chain(if include_missing { snap.missing_items.iter() } else { [].iter() });

    let mut seen_keys = HashSet::new();
    let mut out: Vec<SessionItem> = source_iter
        .filter(|it| {
            if !seen_keys.insert(it.key) {
                return false;
            }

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
                let matched = snap.file_tags.get(&it.key).is_some_and(|item_tags| {
                    filter.tags.iter().all(|want| item_tags.iter().any(|t| t.eq_ignore_ascii_case(want)))
                });
                if !matched {
                    return false;
                }
            }

            if filter.edited_only && !it.has_edit {
                return false;
            }

            if !q.is_empty() {
                let name_match = it
                    .path
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().to_ascii_lowercase().contains(&q));
                let rel_match = it.rel_path.to_ascii_lowercase().contains(&q);
                if !name_match && !rel_match {
                    return false;
                }
            }

            true
        })
        .cloned()
        .collect();

    let order = match filter.sort {
        SortMode::DateOldest => SortOrder::OldestFirst,
        SortMode::DateNewest => {
            out.reverse();
            SortOrder::NewestFirst
        }
        SortMode::Filename => {
            out.sort_by(|a, b| {
                let na = a.path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
                let nb = b.path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
                na.cmp(&nb).then_with(|| a.key.cmp(&b.key))
            });
            SortOrder::OldestFirst
        }
        SortMode::Size => {
            out.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.key.cmp(&b.key)));
            SortOrder::OldestFirst
        }
        SortMode::Rating => {
            out.sort_by(|a, b| {
                b.rating
                    .unwrap_or(0)
                    .cmp(&a.rating.unwrap_or(0))
                    .then_with(|| {
                        b.modified_secs
                            .unwrap_or(f64::NEG_INFINITY)
                            .total_cmp(&a.modified_secs.unwrap_or(f64::NEG_INFINITY))
                    })
                    .then_with(|| a.key.cmp(&b.key))
            });
            SortOrder::OldestFirst
        }
    };

    (out, order)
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
            PasteToolGroup::ToneCurve => out.curves = src.curves.clone(),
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

/// Persists a star rating (`0` clears) to the library and optionally writes the
/// adjacent `.xmp` sidecar through [`WriteGate`] (CLAUDE.md invariant 3: never
/// embed ratings into originals).
pub fn rate_file_with_xmp(
    fs: &dyn SourceFs,
    gate: &WriteGate,
    library: &Library,
    media_path: &Path,
    file_key: i64,
    rating: u8,
    write_xmp: bool,
) -> Result<(), String> {
    let clamped = rating.min(5);
    if write_xmp {
        let sidecar = mirume_media::xmp::sidecar_path_for(media_path);
        let existing = match fs.open(&sidecar) {
            Ok(mut f) => {
                let mut buf = String::new();
                f.read_to_string(&mut buf).map_err(|e| format!("read {}: {e}", sidecar.display()))?;
                Some(buf)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(format!("open {}: {e}", sidecar.display())),
        };
        let xmp_rating = (clamped > 0).then_some(clamped as i8);
        if let Some(updated) = mirume_media::xmp::merge_rating(existing.as_deref(), xmp_rating, None)
            .map_err(|e| e.to_string())?
        {
            gate.write_xmp_sidecar(media_path, &sidecar, updated.as_bytes()).map_err(|e| e.to_string())?;
        }
    }
    library.set_rating(file_key, (clamped > 0).then_some(clamped)).map_err(|e| e.to_string())
}

/// One item queued inside an export job.
pub struct ExportItemSpec {
    pub source_path: PathBuf,
    pub kind: MediaKind,
    pub orientation: Option<u16>,
    pub recipe: EditRecipe,
    pub output_filename: String,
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
    gate.allow(&req.destination).map_err(|e| format!("destination error: {e}"))?;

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

        let outcome =
            export_tiled_image(&tiles, &spec.recipe, &dest_path, &ExportOptions { format: export_fmt }, &gate, gpu)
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
#[derive(Clone, Debug)]
pub enum PaneNode {
    Leaf {
        pane_id: u64,
        tabs: Vec<WorkspaceTab>,
        active_tab_id: u64,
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

    fn to_ui(&self, sidebar: &SidebarData, tr: &Tr) -> WorkspaceNodeUi {
        match self {
            Self::Leaf { pane_id, tabs, active_tab_id, linked_peer } => WorkspaceNodeUi::Leaf {
                pane_id: *pane_id,
                tabs: tabs
                    .iter()
                    .map(|t| WorkspaceLeafTab {
                        id: t.id,
                        title: t.title(sidebar, tr),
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
                first: Box::new(first.to_ui(sidebar, tr)),
                second: Box::new(second.to_ui(sidebar, tr)),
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
        match self {
            Self::Leaf { pane_id, .. } if *pane_id == target_pane_id => {
                let placeholder = Self::Leaf {
                    pane_id: 0,
                    tabs: Vec::new(),
                    active_tab_id: 0,
                    linked_peer: None,
                };
                let current = std::mem::replace(self, placeholder);
                *self = Self::Split {
                    split_id,
                    axis,
                    ratio: 0.5,
                    first: Box::new(current),
                    second: Box::new(new_leaf),
                };
                true
            }
            Self::Leaf { .. } => false,
            Self::Split { first, second, .. } => {
                first.split_leaf(target_pane_id, split_id, axis, new_leaf.clone())
                    || second.split_leaf(target_pane_id, split_id, axis, new_leaf)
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

/// Per-window recursive multi-pane workspace manager with 10-deep closed-tab stack
/// (`⇧⌘T`), Linked Grid↔Viewer (`⌥⌘L`), and Tear-Off Tab support.
#[derive(Clone, Debug)]
pub struct WorkspaceManager {
    pub root: PaneNode,
    pub focused_pane_id: u64,
    pub closed_tabs: Vec<WorkspaceTab>,
    next_pane_id: u64,
    next_split_id: u64,
    next_tab_id: u64,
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

    pub fn to_tree_ui(&self, sidebar: &SidebarData, tr: &Tr) -> WorkspaceTreeUi {
        WorkspaceTreeUi {
            root: self.root.to_ui(sidebar, tr),
            focused_pane_id: self.focused_pane_id,
            closed_tabs_count: self.closed_tabs.len(),
        }
    }

    pub fn tab_headers_for_focused_pane(&self, sidebar: &SidebarData, tr: &Tr) -> Vec<TabHeader> {
        let active_id = self.focused_pane_active_tab_id();
        self.focused_pane_tabs()
            .iter()
            .map(|t| t.header(t.id == active_id, sidebar, tr))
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

    pub fn new_tab(&mut self, scope: SidebarScope) -> u64 {
        let tid = self.next_tab_id;
        self.next_tab_id += 1;
        let pid = self.focused_pane_id;
        if let Some(PaneNode::Leaf { tabs, active_tab_id, .. }) = self.root.find_leaf_mut(pid) {
            tabs.push(WorkspaceTab::new(tid, scope));
            *active_tab_id = tid;
        }
        tid
    }

    pub fn duplicate_tab(&mut self, tab_id: u64) -> Option<u64> {
        let found = self.find_tab_cloned(tab_id)?;
        let tid = self.next_tab_id;
        self.next_tab_id += 1;
        let mut dup = found;
        dup.id = tid;
        let pid = self.focused_pane_id;
        if let Some(PaneNode::Leaf { tabs, active_tab_id, .. }) = self.root.find_leaf_mut(pid) {
            tabs.push(dup);
            *active_tab_id = tid;
            return Some(tid);
        }
        None
    }

    fn find_tab_cloned(&self, tab_id: u64) -> Option<WorkspaceTab> {
        fn walk(node: &PaneNode, tab_id: u64) -> Option<WorkspaceTab> {
            match node {
                PaneNode::Leaf { tabs, .. } => tabs.iter().find(|t| t.id == tab_id).cloned(),
                PaneNode::Split { first, second, .. } => walk(first, tab_id).or_else(|| walk(second, tab_id)),
            }
        }
        walk(&self.root, tab_id)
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

    pub fn close_other_tabs(&mut self, keep_id: u64) -> bool {
        let pid = self.focused_pane_id;
        let mut removed = Vec::new();
        if let Some(PaneNode::Leaf { tabs, active_tab_id, .. }) = self.root.find_leaf_mut(pid) {
            if tabs.len() <= 1 {
                return false;
            }
            let mut kept = Vec::new();
            for tab in std::mem::take(tabs) {
                if tab.id == keep_id {
                    kept.push(tab);
                } else {
                    removed.push(tab);
                }
            }
            if kept.is_empty()
                && let Some(first) = removed.pop()
            {
                kept.push(first);
            }
            *active_tab_id = kept[0].id;
            *tabs = kept;
        }
        for t in removed {
            self.push_closed_tab(t);
        }
        true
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

    /// Splits the focused pane along `axis` (`⌘\` Horizontal / `⇧⌘\` Vertical), spawning a
    /// sibling pane (linked to the focused pane when `link_to_focused` is true).
    pub fn split_focused_pane(
        &mut self,
        axis: WorkspaceSplitAxis,
        new_viewing: bool,
        link_to_focused: bool,
    ) -> u64 {
        let src = self.active_tab().clone();
        let src_pane_id = self.focused_pane_id;
        let new_pane_id = self.next_pane_id;
        self.next_pane_id += 1;
        let split_id = self.next_split_id;
        self.next_split_id += 1;
        let new_tab_id = self.next_tab_id;
        self.next_tab_id += 1;

        let mut new_tab = src;
        new_tab.id = new_tab_id;
        new_tab.viewing = new_viewing;
        new_tab.split = false;

        let linked_peer = link_to_focused.then_some(src_pane_id);
        let new_leaf = PaneNode::Leaf {
            pane_id: new_pane_id,
            tabs: vec![new_tab],
            active_tab_id: new_tab_id,
            linked_peer,
        };
        if self.root.split_leaf(src_pane_id, split_id, axis, new_leaf) {
            if link_to_focused
                && let Some(PaneNode::Leaf { linked_peer: src_link, .. }) = self.root.find_leaf_mut(src_pane_id)
            {
                *src_link = Some(new_pane_id);
            }
            self.focused_pane_id = new_pane_id;
        }
        new_pane_id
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
        if let Some(target) = self.root.focus_neighbor(self.focused_pane_id, dir) {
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
        let other = self.leaf_ids().into_iter().find(|&id| id != pane_id);
        let Some(peer_id) = other else {
            return false;
        };
        if let Some(PaneNode::Leaf { linked_peer, .. }) = self.root.find_leaf_mut(pane_id) {
            *linked_peer = Some(peer_id);
        }
        if let Some(PaneNode::Leaf { linked_peer, .. }) = self.root.find_leaf_mut(peer_id) {
            *linked_peer = Some(pane_id);
        }
        true
    }

    /// Propagates the active selection `file_key` from the focused pane to its linked peer (if any).
    pub fn sync_linked_selection(&mut self, file_key: Option<i64>) -> bool {
        let peer = match self.root.find_leaf(self.focused_pane_id) {
            Some(PaneNode::Leaf { linked_peer, .. }) => *linked_peer,
            _ => None,
        };
        let Some(peer_id) = peer else { return false };
        if let Some(PaneNode::Leaf { tabs, active_tab_id, .. }) = self.root.find_leaf_mut(peer_id)
            && let Some(tab) = tabs.iter_mut().find(|t| t.id == *active_tab_id)
        {
            tab.selected_key = file_key;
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
        match split {
            Some(axis) => {
                let new_pane_id = self.next_pane_id;
                self.next_pane_id += 1;
                let split_id = self.next_split_id;
                self.next_split_id += 1;
                let tid = tab.id;
                let leaf = PaneNode::Leaf {
                    pane_id: new_pane_id,
                    tabs: vec![tab],
                    active_tab_id: tid,
                    linked_peer: None,
                };
                self.root.split_leaf(target, split_id, axis, leaf);
                self.focused_pane_id = new_pane_id;
                true
            }
            None => {
                if let Some(PaneNode::Leaf { tabs, active_tab_id, .. }) = self.root.find_leaf_mut(target) {
                    let tid = tab.id;
                    tabs.push(tab);
                    *active_tab_id = tid;
                    self.focused_pane_id = target;
                    true
                } else {
                    false
                }
            }
        }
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
        let snap = LibrarySnapshot { items: vec![a, b, c], ..Default::default() };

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

        // Linked selection syncs to pane 2
        assert!(ws.sync_linked_selection(Some(42)));
        assert!(ws.focus_pane(p2));
        assert_eq!(ws.active_tab().selected_key, Some(42));

        // Toggle unlink (`⌥⌘L`)
        assert!(ws.toggle_link_pane(p2));
        assert!(!ws.sync_linked_selection(Some(99)));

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
            items: vec![raw, jpg, other],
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
}
