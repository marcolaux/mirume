//! Per-library snapshot, sidebar folder tree, workspace tabs, scope/filter/sort
//! pipeline, selective recipe paste, XMP rating helper, and gated tiled export.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use mirume_core::MediaKind;
use mirume_db::{AlbumRecord, EditStyleRecord, Library, Root};
use mirume_develop::{EditRecipe, ExportFormat, ExportOptions, TileImage, export_tiled_image};
use mirume_fsio::SourceFs;
use mirume_fsio::write::WriteGate;
use mirume_gpu::GpuContext;
use mirume_grid::SortOrder;
use mirume_media::{DecoderScratch, PreviewPurpose};
use mirume_session::{Item as SessionItem, ScanStats};
use mirume_ui::chrome::{
    AlbumEntry, CompareChoice, ExportFormatChoice, FolderNode, GridFilter, KindFilter, PasteEditsState,
    RatingFilter, RootEntry, SidebarData, SidebarScope, SortMode, StyleEntry, SurroundBg, TabHeader, TabKind,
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
    pub last_scan: Option<ScanStats>,
}

pub fn read_snapshot(library: &Library, last_scan: Option<ScanStats>) -> LibrarySnapshot {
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
    let style_entries: Vec<StyleEntry> = styles
        .iter()
        .map(|s| StyleEntry { id: s.id.clone(), name: s.name.clone(), kind: s.kind.clone() })
        .collect();

    let sidebar_data = build_sidebar_data(&db_roots, &items, &albums, &user_tags);

    LibrarySnapshot {
        roots,
        items,
        album_memberships,
        file_tags,
        styles,
        style_entries,
        sidebar_data,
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

/// Formats a normalized camera label combining EXIF make and model without duplicating the make prefix.
pub fn item_camera_label(item: &SessionItem) -> Option<String> {
    let make = item.camera_make.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let model = item.camera_model.as_deref().map(str::trim).filter(|s| !s.is_empty());
    match (make, model) {
        (Some(mk), Some(md)) => {
            if md.to_ascii_lowercase().starts_with(&mk.to_ascii_lowercase()) {
                Some(md.to_owned())
            } else {
                Some(format!("{mk} {md}"))
            }
        }
        (None, Some(md)) => Some(md.to_owned()),
        (Some(mk), None) => Some(mk.to_owned()),
        (None, None) => None,
    }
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
    albums: &[AlbumRecord],
    user_tags: &[(String, i64)],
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

    let album_entries = albums
        .iter()
        .map(|a| AlbumEntry { key: a.key, name: a.name.clone(), count: a.member_count.max(0) as usize })
        .collect();

    let mut cameras: Vec<(String, usize)> = camera_counts.into_iter().collect();
    cameras.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())));

    let tags = user_tags.iter().map(|(n, c)| (n.clone(), (*c).max(0) as usize)).collect();

    SidebarData { all_count, binned_count, roots, albums: album_entries, cameras, unknown_camera_count, tags }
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
        }
    }

    pub fn header(&self, active: bool, sidebar: &SidebarData, tr: &Tr) -> TabHeader {
        TabHeader { id: self.id, title: self.title(sidebar, tr), kind: self.kind(), active }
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
                SidebarScope::AllMedia => !it.is_binned,
                SidebarScope::Root(rk) => !it.is_binned && it.root_key == *rk,
                SidebarScope::Folder { root_key, rel_prefix } => {
                    if it.is_binned || it.root_key != *root_key {
                        false
                    } else {
                        let norm = it.rel_path.replace('\\', "/");
                        norm == *rel_prefix
                            || folder_prefix.as_deref().is_some_and(|p| norm.starts_with(p))
                    }
                }
                SidebarScope::Album(_) => !it.is_binned && album_set.is_some_and(|s| s.contains(&it.key)),
                SidebarScope::Camera(cam) => !it.is_binned && item_camera_label(it).as_deref() == Some(cam.as_str()),
                SidebarScope::UnknownCamera => !it.is_binned && item_camera_label(it).is_none(),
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

            if let Some(lbl) = &filter.label
                && it.label.as_deref() != Some(lbl.as_str())
            {
                return false;
            }

            if let Some(tag) = &filter.tag
                && !snap
                    .file_tags
                    .get(&it.key)
                    .is_some_and(|tags| tags.iter().any(|t| t.eq_ignore_ascii_case(tag)))
            {
                return false;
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
    }
}

pub fn to_viewer_bg(bg: SurroundBg) -> ViewerBackground {
    match bg {
        SurroundBg::Black => ViewerBackground::Black,
        SurroundBg::Dark => ViewerBackground::Dark,
        SurroundBg::MidGrey => ViewerBackground::MidGrey,
        SurroundBg::White => ViewerBackground::White,
    }
}

/// Persists a star rating (`0` clears) to the library AND writes the adjacent
/// `.xmp` sidecar through [`WriteGate`] (CLAUDE.md invariant 3: never embed
/// ratings into originals).
pub fn rate_file_with_xmp(
    fs: &dyn SourceFs,
    gate: &WriteGate,
    library: &Library,
    media_path: &Path,
    file_key: i64,
    rating: u8,
) -> Result<(), String> {
    let clamped = rating.min(5);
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
    library.set_rating(file_key, (clamped > 0).then_some(clamped)).map_err(|e| e.to_string())
}

/// Parameters for a background non-destructive tiled export job.
pub struct ExportRequest {
    pub protected_roots: Vec<PathBuf>,
    pub source_path: PathBuf,
    pub kind: MediaKind,
    pub orientation: Option<u16>,
    pub recipe: EditRecipe,
    pub format: ExportFormatChoice,
    pub quality: u8,
    pub destination: PathBuf,
    pub filename: String,
}

/// Runs a non-destructive tiled export strictly through a fresh [`WriteGate`]
/// protecting every library source root and allowing only `req.destination`.
pub fn run_export_job(
    fs: &dyn SourceFs,
    req: &ExportRequest,
    gpu: Option<&GpuContext>,
) -> Result<String, String> {
    let gate = WriteGate::new();
    for root in &req.protected_roots {
        let _ = gate.protect(root);
    }
    gate.allow(&req.destination).map_err(|e| format!("destination error: {e}"))?;

    let clean_name = Path::new(req.filename.trim())
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("export.{}", req.format.extension()));
    let mut dest_path = req.destination.join(&clean_name);
    if dest_path.extension().is_none() {
        dest_path.set_extension(req.format.extension());
    }

    let mut scratch = DecoderScratch::default();
    let (decoded, _) = scratch
        .load_preview(fs, &req.source_path, req.kind, PreviewPurpose::Viewer, u32::MAX, req.orientation)
        .map_err(|e| format!("decode failed: {e}"))?;
    let tiles = TileImage::from_rgba8_srgb(decoded.width, decoded.height, &decoded.rgba);

    let export_fmt = match req.format {
        ExportFormatChoice::Jpeg => ExportFormat::Jpeg { quality: req.quality },
        ExportFormatChoice::Png8 => ExportFormat::Png8,
        ExportFormatChoice::Png16 => ExportFormat::Png16,
        ExportFormatChoice::Tiff16 => ExportFormat::Tiff16,
    };
    let outcome = export_tiled_image(&tiles, &req.recipe, &dest_path, &ExportOptions { format: export_fmt }, &gate, gpu)
        .map_err(|e| e.to_string())?;

    Ok(format!(
        "Exported {} ({}x{}, {:.1} KB)",
        outcome.output_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        outcome.width,
        outcome.height,
        outcome.bytes_written as f64 / 1024.0
    ))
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
            camera_make: Some("Sony".into()),
            camera_model: Some("ILCE-7M4".into()),
            has_edit: false,
            has_note: false,
            is_binned,
            duration_seconds: None,
        }
    }

    #[test]
    fn sidebar_builds_nested_folder_tree_and_excludes_binned() {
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
        let sd = build_sidebar_data(&roots, &items, &[], &[("Hero".into(), 2)]);
        assert_eq!(sd.all_count, 3);
        assert_eq!(sd.binned_count, 1);
        assert_eq!(sd.roots.len(), 1);
        assert_eq!(sd.roots[0].count, 3);
        assert_eq!(sd.roots[0].folders.len(), 1);
        assert_eq!(sd.roots[0].folders[0].name, "2026");
        assert_eq!(sd.roots[0].folders[0].count, 3);
        assert_eq!(sd.roots[0].folders[0].children.len(), 2);
        assert_eq!(sd.roots[0].folders[0].children[0].rel_prefix, "2026/Day1");
        assert_eq!(sd.roots[0].folders[0].children[0].count, 2);
        assert_eq!(sd.cameras, vec![("Sony ILCE-7M4".into(), 3)]);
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
    fn filter_and_sort_respects_scope_and_rating() {
        let snap = LibrarySnapshot {
            items: vec![
                make_item(1, 1, "Day1/a.jpg", Some(2), false),
                make_item(2, 1, "Day1/b.jpg", Some(5), false),
                make_item(3, 1, "Day2/c.jpg", Some(5), true),
            ],
            ..Default::default()
        };
        let filter = GridFilter { rating: RatingFilter::AtLeast(4), sort: SortMode::Rating, ..Default::default() };
        let (items, _) = filter_and_sort_items(&snap, &SidebarScope::AllMedia, &filter);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].key, 2);

        let (binned, _) = filter_and_sort_items(&snap, &SidebarScope::Bin, &GridFilter::default());
        assert_eq!(binned.len(), 1);
        assert_eq!(binned[0].key, 3);
    }
}
