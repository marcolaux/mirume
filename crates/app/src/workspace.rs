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
use mirume_session::{Item as SessionItem, ScanStats};
use mirume_ui::chrome::{
    AlbumEntry, AlbumGroupEntry, CompareChoice, ExportFormatChoice, ExportResizeChoice, FolderNode, GridFilter,
    KindFilter, PasteEditsState, RatingFilter, RootEntry, SidebarData, SidebarScope, SmartAlbumEntry, SortMode,
    StyleEntry, SurroundBg, TabHeader, TabKind, TeamStatusUi,
};
use mirume_ui::i18n::Tr;
use mirume_viewer::{CompareMode, ViewerBackground};

/// Read-only snapshot of the library pulled off WAL readers for non-blocking UI frames.
#[derive(Default)]
pub struct LibrarySnapshot {
    pub roots: Vec<PathBuf>,
    pub items: Vec<SessionItem>,
    pub album_memberships: HashMap<i64, HashSet<i64>>,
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

    let album_groups = library.album_groups().unwrap_or_default();
    let albums = library.albums().unwrap_or_default();
    let smart_albums = library.smart_albums().unwrap_or_default();
    let missing_count = library.counts().map_or(0, |c| c.missing.max(0) as usize);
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
        album_memberships,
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

/// One browser/viewer workspace tab inside a window.
#[derive(Clone, Debug)]
pub struct WorkspaceTab {
    pub id: u64,
    pub scope: SidebarScope,
    pub filter: GridFilter,
    pub viewing: bool,
    pub split: bool,
    pub selected_key: Option<i64>,
}

impl WorkspaceTab {
    pub fn new(id: u64, scope: SidebarScope) -> Self {
        Self { id, scope, filter: GridFilter::default(), viewing: false, split: false, selected_key: None }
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
pub fn filter_and_sort_items(
    snap: &LibrarySnapshot,
    scope: &SidebarScope,
    filter: &GridFilter,
) -> (Vec<SessionItem>, SortOrder) {
    let q = filter.search.trim().to_ascii_lowercase();
    let folder_prefix = match scope {
        SidebarScope::Folder { rel_prefix, .. } => Some(format!("{}/", rel_prefix.trim_end_matches('/'))),
        _ => None,
    };
    let album_set = match scope {
        SidebarScope::Album(ak) => snap.album_memberships.get(ak),
        _ => None,
    };

    let mut out: Vec<SessionItem> = snap
        .items
        .iter()
        .filter(|it| {
            let in_scope = match scope {
                SidebarScope::Bin => it.is_binned,
                SidebarScope::MissingFiles => false,
                SidebarScope::AllMedia | SidebarScope::SmartAlbum(_) => !it.is_binned,
                SidebarScope::Root(rk) => !it.is_binned && it.root_key == *rk,
                SidebarScope::Folder { root_key, rel_prefix } => {
                    if it.is_binned || it.root_key != *root_key {
                        false
                    } else {
                        let norm = it.rel_path.replace('\\', "/");
                        norm == *rel_prefix || folder_prefix.as_deref().is_some_and(|p| norm.starts_with(p))
                    }
                }
                SidebarScope::Album(_) => !it.is_binned && album_set.is_some_and(|s| s.contains(&it.key)),
                SidebarScope::Camera(cam) => !it.is_binned && item_camera_label(it).as_deref() == Some(cam.as_str()),
                SidebarScope::UnknownCamera => !it.is_binned && item_camera_label(it).is_none(),
                SidebarScope::CameraCard(_) | SidebarScope::ImmichAll | SidebarScope::ImmichAlbum(_) => !it.is_binned,
                SidebarScope::ImmichBin => it.is_binned,
            };
            if !in_scope {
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

/// Applies selected tool groups from `src` onto `dst`, returning the normalized merged recipe.
pub fn apply_selective_paste(dst: &EditRecipe, src: &EditRecipe, opts: &PasteEditsState) -> EditRecipe {
    let mut out = dst.clone();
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
}
