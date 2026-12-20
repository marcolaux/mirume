use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use mirume_core::FileMetadata;
use mirume_develop::portrait::PortraitSliders;
use mirume_develop::{BwFilmStock, EditRecipe, Histogram, MonochromeStyle, ToningPreset};
use mirume_gpu::liquid_glass::GlassPrimitive;
use mirume_session::{Item as SessionItem, ScanStats};
use serde::{Deserialize, Serialize};

use crate::i18n::Tr;
use crate::theme::Palette;

use super::actions::Action;
use super::types::*;

// ---- Sidebar & Grid read-only snapshots ------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderNode {
    pub root_key: i64,
    pub name: String,
    pub rel_prefix: String,
    pub count: usize,
    pub children: Vec<FolderNode>,
}

#[derive(Clone, Debug, Default)]
pub struct RootEntry {
    pub key: i64,
    pub name: String,
    pub path: PathBuf,
    pub count: usize,
    pub folders: Vec<FolderNode>,
    /// A partial root: it reads only the files added from its folder, not the
    /// whole folder (PLAN.md, "Adding single files in place").
    pub partial: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlbumEntry {
    pub key: i64,
    pub name: String,
    pub parent_key: Option<i64>,
    pub count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlbumGroupEntry {
    pub key: i64,
    pub name: String,
    pub parent_key: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmartAlbumEntry {
    pub key: i64,
    pub name: String,
    pub parent_key: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CameraCardUi {
    pub mount_path: PathBuf,
    pub name: String,
    pub media_count: usize,
    pub removable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImmichAlbumUi {
    pub id: String,
    pub name: String,
    pub count: usize,
    pub shared: bool,
    pub read_only_viewer: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForeignXmpBannerUi {
    pub item_key: i64,
    pub source_app: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamClaimBannerUi {
    pub scope_label: String,
    pub claimed_by: Option<String>,
    pub claimed_by_self: bool,
    pub active_peers: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilmLutUi {
    pub id: String,
    pub name: String,
    pub category: String,
    pub path: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReferenceLookUi {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FilmLutNotesUi {
    pub stock_summary: String,
    pub push_pull_ev: String,
    pub best_for: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MultiExifSummaryUi {
    pub focal_range: Option<String>,
    pub aperture_range: Option<String>,
    pub shutter_range: Option<String>,
    pub iso_range: Option<String>,
    pub cameras: Vec<String>,
    pub lenses: Vec<String>,
    pub date_range: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamSharedRootUi {
    pub id: String,
    pub label: String,
    pub local_path: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamPersonUi {
    pub author: String,
    pub active_scope: Option<String>,
    pub online: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamReviewUi {
    pub scope_key: String,
    pub scope_label: String,
    pub claimed_by: String,
    pub claimed_by_self: bool,
}

/// Connected Virtual Copy rail role in the Grid (`Solo`, `Leading`, `Middle`, `Trailing`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CopyRailRole {
    #[default]
    Solo,
    Leading,
    Middle,
    Trailing,
}

/// Per-pane snapshot so multi-pane Split View renders each unfocused pane's own
/// header, filter, visible tiles, day headers, and viewer HUD rather than
/// mirroring the focused pane's chrome.
#[derive(Clone, Debug, Default)]
pub struct PaneSnapshotUi {
    pub pane_id: u64,
    pub scope: SidebarScope,
    pub filter: GridFilter,
    pub items: Arc<[SessionItem]>,
    pub total_items: usize,
    pub selected_index: Option<usize>,
    pub selected_count: usize,
    /// Full set of selected indices in this pane (preserved across unfocused splits).
    pub selected_indices: Vec<usize>,
    /// Selected items displayed when this pane is a locked/linked multi-image full view.
    pub multi_viewer_items: Vec<SessionItem>,
    pub grid_headers: Vec<GridHeader>,
    pub visible_tiles: Vec<VisibleTile>,
    pub day_bands: Vec<DayBand>,
    pub grid_tile: f32,
    pub grid_scroll_fraction: f32,
    pub grid_visible_fraction: f32,
    pub grid_date_range: Option<(i32, i32)>,
    pub day_spans: Vec<(i32, f32, f32)>,
    pub viewer_zoom_pct: Option<u32>,
    pub compare: CompareChoice,
    pub log_label: Option<String>,
    pub video_playing: Option<bool>,
    pub video_time: Option<(f64, f64)>,
    pub showing_jpeg_companion: bool,
}

/// Active cross-window tab or asset drag hovering over this window.
#[derive(Clone, Debug, PartialEq)]
pub enum ExternalWorkspaceDragKind {
    Tab { title: String },
    Asset { keys: Vec<i64>, label: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExternalWorkspaceDragUi {
    pub kind: ExternalWorkspaceDragKind,
    /// Cursor position in this window's local logical points (top-left origin).
    pub pointer_pos: egui::Pos2,
}

/// Live GPU-sampled circular pixel magnifier for Keystone corners and WB/Color Eyedropper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MagnifierKind {
    KeystoneCorner,
    Eyedropper,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActiveMagnifierUi {
    pub kind: MagnifierKind,
    /// Sample center in normalized image coordinates (`0..=1`).
    pub norm_pos: [f32; 2],
    /// Center of the rendered circular magnifier in window-local logical points.
    pub center_pts: [f32; 2],
    /// Radius of the circular magnifier in logical points.
    pub radius_pts: f32,
    /// Magnification factor (`4.0` for Keystone, `6.0` for Eyedropper).
    pub zoom: f32,
}

/// Wave-3 extended snapshot populated onto [`WindowUi::extra`] each frame so all
/// panels, dialogs, and overlays receive full typed view-model data without
/// breaking any existing [`Frame`] unit-test struct literals.
#[derive(Clone, Debug, Default)]
pub struct WindowSnapshotExtra {
    pub workspace_tree: WorkspaceTreeUi,
    /// Independent snapshots for unfocused split panes keyed by `pane_id`.
    pub pane_snapshots: HashMap<u64, PaneSnapshotUi>,
    /// Active drag originating from another Mirume window currently hovering over this window.
    pub external_workspace_drag: Option<ExternalWorkspaceDragUi>,
    /// True when the latest scroll event came from a precise trackpad/Magic Mouse rather than discrete mouse wheel detents.
    pub scroll_event_is_precise: bool,
    /// Last grid scroll offset in logical points (used to keep rubber-band marquee visuals aligned during autoscroll).
    pub grid_scroll_pts: f32,
    pub multi_scopes: Vec<SidebarScope>,
    pub camera_cards: Vec<CameraCardUi>,
    pub immich_connected: bool,
    pub immich_all_count: usize,
    pub immich_bin_count: usize,
    pub immich_albums: Vec<ImmichAlbumUi>,
    pub foreign_xmp: Option<ForeignXmpBannerUi>,
    pub team_claim: Option<TeamClaimBannerUi>,
    pub film_luts: Vec<FilmLutUi>,
    pub user_luts: Vec<FilmLutUi>,
    pub pinned_luts: HashSet<String>,
    pub film_lut_notes: HashMap<String, FilmLutNotesUi>,
    pub reference_looks: Vec<ReferenceLookUi>,
    pub active_look_reference_name: Option<String>,
    pub portrait_sliders: PortraitSliders,
    pub has_faces: bool,
    pub detected_face_count: usize,
    pub ai_busy_label: Option<String>,
    pub reduce_transparency: bool,
    pub reduce_motion: bool,
    pub project_name: Option<String>,
    pub project_path: Option<PathBuf>,
    pub recent_projects: Vec<PathBuf>,
    pub raw_jpg_paired_keys: HashSet<i64>,
    pub showing_jpeg_companion: bool,
    pub copy_group_positions: HashMap<i64, CopyRailRole>,
    pub video_shuttle_rate: f32,
    pub can_put_back_trash: bool,
    /// Laid-out `(day, start_frac, end_frac)` spans from `GridModel::day_spans()`.
    pub day_spans: Vec<(i32, f32, f32)>,
    /// Top inset (pts) of header/sub-bars above the scrollable grid tiles.
    pub grid_top_inset: f32,
    pub smart_album_counts: HashMap<i64, usize>,
    pub offline_roots: HashSet<i64>,
    pub scanning_roots: HashSet<i64>,
    /// Camera As-Shot `(kelvin, tint)` for the active RAW item.
    pub as_shot_wb: Option<(f64, f64)>,
    pub is_raw_selected: bool,
    pub is_monochrome_sensor: bool,
    /// Exact fitted/zoomed photo canvas rect in logical points inside `viewer_area`.
    pub viewer_image_rect: Option<egui::Rect>,
    /// Live sRGB `[r, g, b]` (`0..=1`) + Ansel Adams zone (`0..=10`) under viewer cursor.
    pub pointer_rgb_zone: Option<([f32; 3], u8)>,
    /// Live edited thumbnail `(file_key, tex_id, [w, h])` for Navigator & Filmstrip.
    pub edited_preview_tex: Option<(i64, egui::TextureId, [u32; 2])>,
    /// Tag counts computed strictly over `selected_items` (never leaking global tags).
    pub multi_tag_counts: Vec<(String, usize)>,
    /// Aggregated EXIF ranges over `selected_items`.
    pub multi_exif_summary: Option<MultiExifSummaryUi>,
    pub team_shared_roots: Vec<TeamSharedRootUi>,
    pub team_people: Vec<TeamPersonUi>,
    pub team_reviews: Vec<TeamReviewUi>,
    /// Active Team review claims keyed by scope string (e.g. `root:1`, `folder:1:Day1`, `album:3`).
    pub team_scope_claims: HashMap<String, String>,
    /// True when a locked/linked full-view pane is displaying multiple selected images
    /// (Edit mode is disabled; only the Info sidebar remains available).
    pub edit_mode_disabled: bool,
    /// Multi-selected items displayed in the focused viewer pane when locked to a grid multi-selection.
    pub focused_multi_viewer_items: Vec<SessionItem>,
    /// Lazily rendered live preview textures for Monochrome Styles (empty whenever module is closed).
    pub bw_style_previews: HashMap<MonochromeStyle, egui::TextureId>,
    /// Lazily rendered live preview textures for B&W Film Stocks (empty whenever Looks B&W is closed).
    pub bw_film_previews: HashMap<BwFilmStock, egui::TextureId>,
    /// Lazily rendered live preview textures for visible 3D LUTs keyed by `lut.id` (empty when closed).
    pub lut_previews: HashMap<String, egui::TextureId>,
    /// Lazily rendered kernel-exact Darkroom Toning ramp swatches (empty when module is closed).
    pub toning_swatch_textures: HashMap<ToningPreset, egui::TextureId>,
    /// Aspect ratio (`width / height`) of the active photo for lazy preview thumbnail cards (`0.0` → default `1.5`).
    pub lazy_preview_aspect: f32,
    /// Persisted OS Trash entries rendered in the visual Trash view (`SidebarScope::OsTrash`).
    pub trashed_items: Vec<TrashedItemUi>,
    /// Lazily decoded thumbnails for visible OS Trash cards (dropped whenever leaving `OsTrash`).
    pub trashed_thumbs: HashMap<i64, egui::TextureId>,
    /// Pixel dimensions `[w, h]` for each decoded entry in `trashed_thumbs`.
    pub trashed_thumb_sizes: HashMap<i64, [u32; 2]>,
}

#[derive(Clone, Debug, Default)]
pub struct SidebarData {
    pub all_count: usize,
    pub binned_count: usize,
    pub binned_bytes: u64,
    pub os_trash_count: usize,
    pub os_trash_bytes: u64,
    pub missing_count: usize,
    pub roots: Vec<RootEntry>,
    pub album_groups: Vec<AlbumGroupEntry>,
    pub albums: Vec<AlbumEntry>,
    pub smart_albums: Vec<SmartAlbumEntry>,
    pub cameras: Vec<(String, usize)>,
    pub unknown_camera_count: usize,
    pub tags: Vec<(String, usize)>,
}

/// One visible day header rectangle from `GridModel`, in content-relative points.
#[derive(Clone, Copy, Debug)]
pub struct GridHeader {
    pub day: i32,
    pub count: usize,
    pub rect: [f32; 4],
}

/// One day section count for the left-edge Date Timeline Scrubber.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DayBand {
    pub day: i32,
    pub count: usize,
}

/// One visible tile rectangle from `GridModel::visible_tiles`, in content-relative points.
#[derive(Clone, Copy, Debug)]
pub struct VisibleTile {
    pub index: usize,
    pub rect: [f32; 4],
    pub selected: bool,
    /// Actual oriented thumbnail aspect (`width / height`) when a thumbnail exists,
    /// matching `crates/grid/src/render.rs` pixel-for-pixel so hover highlights and
    /// corner badges always hug portrait and landscape photos accurately.
    pub aspect: Option<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SnapshotEntry {
    pub id: String,
    pub name: String,
    pub created_at: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StyleEntry {
    pub id: String,
    pub name: String,
    pub kind: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopyEntry {
    pub id: String,
    pub number: i64,
    pub has_edit: bool,
}

/// Non-blocking snapshot passed into `chrome::show` every chrome frame.
#[derive(Clone, Copy)]
pub struct Frame<'a> {
    pub tr: &'a Tr,
    pub palette: &'a Palette,
    pub roots: &'a [PathBuf],
    pub sidebar_data: &'a SidebarData,
    pub scope: &'a SidebarScope,
    pub filter: &'a GridFilter,
    pub tabs: &'a [TabHeader],
    pub items: &'a [SessionItem],
    pub total_items: usize,
    pub selected_index: Option<usize>,
    pub selected_count: usize,
    pub selected_total_bytes: u64,
    pub selected_items: &'a [SessionItem],
    pub selected_item: Option<&'a SessionItem>,
    pub selected_exif: Option<&'a FileMetadata>,
    pub selected_note: Option<&'a str>,
    pub selected_tags: &'a [String],
    pub selected_snapshots: &'a [SnapshotEntry],
    pub selected_copies: &'a [CopyEntry],
    pub active_copy_id: Option<&'a str>,
    pub styles: &'a [StyleEntry],
    pub has_copied_recipe: bool,
    pub history_entries: &'a [String],
    pub history_cursor: usize,
    pub viewing: bool,
    pub split_active: bool,
    pub last_scan: Option<&'a ScanStats>,
    pub progress: Option<&'a str>,
    pub grid_headers: &'a [GridHeader],
    pub visible_tiles: &'a [VisibleTile],
    pub day_bands: &'a [DayBand],
    pub grid_visible_fraction: f32,
    pub grid_tile: f32,
    pub grid_scroll_fraction: f32,
    pub grid_date_range: Option<(i32, i32)>,
    pub filmstrip_thumbs: &'a HashMap<i64, egui::TextureId>,
    /// Actual decoded `[width, height]` of each thumbnail in `filmstrip_thumbs`
    /// so the Navigator fits the exact thumbnail aspect without distortion.
    pub filmstrip_thumb_sizes: &'a HashMap<i64, [u32; 2]>,
    pub viewer_zoom_pct: Option<u32>,
    /// Visible normalized image rect `[x, y, w, h]` (`0..=1`) for the Navigator overlay.
    pub viewer_visible_rect: [f32; 4],
    pub compare: CompareChoice,
    pub surround_bg: SurroundBg,
    pub histogram: Option<&'a Arc<Histogram>>,
    pub video_playing: Option<bool>,
    pub video_time: Option<(f64, f64)>,
    pub video_muted: bool,
    pub video_volume: f32,
    pub log_label: Option<&'a str>,
    pub recipe: Option<&'a EditRecipe>,
    pub can_undo_edit: bool,
    pub can_redo_edit: bool,
    pub full_screen: bool,
    pub mac: bool,
    pub leading_inset: f32,
    pub surface: &'a str,
    pub headroom: Option<f32>,
    pub fps: Option<f32>,
    pub cache_bytes: u64,
    pub team_status: Option<&'a TeamStatusUi>,
    pub updates_available: bool,
    pub app_version: &'a str,
    pub settings: Settings,
}

/// Strictly lazy preview demand emitted by Develop modules ONLY while expanded
/// and visible on screen. When empty, `mirume-app` drops all preview textures
/// immediately and performs zero decode/render work.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LazyPreviewDemand {
    pub bw_styles: bool,
    pub bw_film_stocks: bool,
    pub toning_swatches: bool,
    /// LUT catalog IDs currently visible inside the Looks LUT browser viewport.
    pub visible_lut_ids: Vec<String>,
    /// Target LUT slot index for live LUT preview compositing.
    pub target_lut_slot: usize,
}

impl LazyPreviewDemand {
    pub fn is_empty(&self) -> bool {
        !self.bw_styles
            && !self.bw_film_stocks
            && !self.toning_swatches
            && self.visible_lut_ids.is_empty()
    }
}

#[derive(Default)]
pub struct Output {
    /// Primary GPU content rect (backwards-compatible single-pane rect in points).
    pub content: Option<egui::Rect>,
    /// Optional secondary GPU rect when a 2-pane split is active.
    pub split_secondary: Option<egui::Rect>,
    /// Arbitrary N-pane recursive workspace GPU viewports in logical points.
    pub panes: Vec<PaneGpuViewport>,
    /// Floating Liquid Glass capsules & squircle cards to render via `LiquidGlassPass`
    /// over the offscreen scene buffer right before `Compose::draw`.
    pub glass_primitives: Vec<GlassPrimitive>,
    /// Optional live GPU-sampled circular pixel magnifier requested by Keystone or Eyedropper overlays.
    pub gpu_magnifier: Option<ActiveMagnifierUi>,
    /// Strictly lazy preview demand for B&W styles, B&W film stocks, toning swatches, and visible LUTs.
    pub preview_demand: LazyPreviewDemand,
    pub actions: Vec<Action>,
}
