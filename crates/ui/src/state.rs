//! Shared UI state, view-model snapshots, and actions for the Swift-parity
//! macOS egui chrome (`sidebar`, `grid_ui`, `inspector`, `inspector_tabs`,
//! `overlays`, `viewer_ui`, `workspace_ui`, `dialogs`, `chrome`).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use mirume_core::smart_album::SmartAlbumPredicate;
use mirume_core::{CommandId, FileMetadata};
use mirume_develop::export_plan::ExportPresetLibrary;
use mirume_develop::look_match::LookMatchTake;
use mirume_develop::portrait::PortraitSliders;
use mirume_develop::{EditRecipe, FacePart, Histogram, NormalizedPoint};
use mirume_gpu::liquid_glass::GlassPrimitive;
use mirume_session::{Item as SessionItem, ScanStats};
use serde::{Deserialize, Serialize};

use crate::i18n::{Language, Tr};
use crate::theme::Palette;

// ---- Sidebar scope & grid filtering ----------------------------------------------

/// Which library slice a pane/tab is browsing (sidebar sets scope; header bar sets filter).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SidebarScope {
    #[default]
    AllMedia,
    Root(i64),
    Folder { root_key: i64, rel_prefix: String },
    Album(i64),
    SmartAlbum(i64),
    Camera(String),
    UnknownCamera,
    MissingFiles,
    Bin,
    CameraCard(PathBuf),
    ImmichAll,
    ImmichAlbum(String),
    ImmichBin,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RatingFilter {
    #[default]
    Any,
    AtLeast(u8),
    Unrated,
    RejectedOnly,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum KindFilter {
    #[default]
    All,
    PhotosOnly,
    RawOnly,
    VideosOnly,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortMode {
    #[default]
    DateOldest,
    DateNewest,
    Filename,
    Rating,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GridFilter {
    pub rating: RatingFilter,
    pub kind: KindFilter,
    /// Multi-selectable color label filter keys (empty = any).
    pub labels: Vec<String>,
    /// Multi-selectable user tag filter names (empty = any).
    pub tags: Vec<String>,
    pub edited_only: bool,
    pub hide_rejected: bool,
    pub sort: SortMode,
    pub search: String,
}

impl GridFilter {
    pub fn has_active_filters(&self) -> bool {
        self.rating != RatingFilter::Any
            || self.kind != KindFilter::All
            || !self.labels.is_empty()
            || !self.tags.is_empty()
            || self.edited_only
            || self.hide_rejected
            || !self.search.trim().is_empty()
    }

    pub fn clear_filters(&mut self) {
        self.rating = RatingFilter::Any;
        self.kind = KindFilter::All;
        self.labels.clear();
        self.tags.clear();
        self.edited_only = false;
        self.hide_rejected = false;
        self.search.clear();
    }

    pub fn toggle_label(&mut self, key: &str) {
        if let Some(pos) = self.labels.iter().position(|l| l.eq_ignore_ascii_case(key)) {
            self.labels.remove(pos);
        } else {
            self.labels.push(key.to_owned());
        }
    }

    pub fn toggle_tag(&mut self, tag: &str) {
        if let Some(pos) = self.tags.iter().position(|t| t.eq_ignore_ascii_case(tag)) {
            self.tags.remove(pos);
        } else {
            self.tags.push(tag.to_owned());
        }
    }
}

// ---- Inspector & Develop modes ---------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum InspectorFace {
    #[default]
    Info,
    Edit,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum EditMode {
    #[default]
    Easy,
    Advanced,
}

/// Legacy M4 5-tab enum retained for compatibility with persisted preferences;
/// Wave 3 uses [`AdvancedEditTab`] (7 tabs) for the full Swift Advanced Inspector.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum EditTab {
    #[default]
    Adjust,
    Color,
    Detail,
    Effects,
    Monochrome,
}

/// Full 7-Tab Advanced Inspector matching Swift `EditTab`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AdvancedEditTab {
    Base,
    CropOptics,
    #[default]
    Tone,
    Color,
    Looks,
    Portrait,
    Detail,
}

impl AdvancedEditTab {
    pub const ALL: [Self; 7] = [
        Self::Base,
        Self::CropOptics,
        Self::Tone,
        Self::Color,
        Self::Looks,
        Self::Portrait,
        Self::Detail,
    ];
}

/// 6-Section Easy Mode matching Swift `EasyModeInspector` (*Customize Controls*).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EasySection {
    Light,
    Color,
    Portrait,
    Effects,
    Crop,
    Presets,
}

impl EasySection {
    pub const ALL: [Self; 6] = [
        Self::Light,
        Self::Color,
        Self::Portrait,
        Self::Effects,
        Self::Crop,
        Self::Presets,
    ];
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CurveChannel {
    #[default]
    Rgb,
    Luma,
    Red,
    Green,
    Blue,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LevelsChannelChoice {
    #[default]
    Rgb,
    Red,
    Green,
    Blue,
}

/// Active interactive on-canvas tool over the Viewer (`overlays.rs`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum OverlayTool {
    #[default]
    None,
    Crop,
    Keystone,
    MaskLinear,
    MaskRadial,
    MaskControlPoint,
    MaskBrush,
    MaskAiSelect,
    Heal,
    Clone,
    EyedropperWb,
    EyedropperColorRange,
}

/// Live viewer & grid visual diagnostic overlays (`P`, `W`, `11-Zone`, `\`, `100% Loupe`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticsState {
    pub focus_peaking: bool,
    pub clipping_warnings: bool,
    /// Clicked Ansel Adams zone (`0..=10`) hatched on the viewer canvas.
    pub active_zone: Option<u8>,
    /// Hovered viewer luminance zone (`0..=10`) highlighted in the Inspector strip.
    pub hovered_zone: Option<u8>,
    /// `\` original thumbnail preview toggle in Grid.
    pub grid_show_original: bool,
    /// `100%` floating inspection loupe over the viewer.
    pub loupe_100: bool,
}

// ---- Viewer, Filmstrip, Workspace Tree, Export, Settings -------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FilmstripEdge {
    #[default]
    Left,
    Bottom,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum CompareChoice {
    #[default]
    Off,
    Before,
    Split(f32),
    SideBySide,
}

/// 5-step neutral viewer surround matching Swift `ViewerBackground` (`0, 51, 128, 204, 255`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SurroundBg {
    Black,
    #[default]
    Dark,
    MidGrey,
    LightGrey,
    White,
}

impl SurroundBg {
    pub const ALL: [Self; 5] = [Self::Black, Self::Dark, Self::MidGrey, Self::LightGrey, Self::White];

    /// Exact sRGB byte value (`0, 51, 128, 204, 255`).
    pub const fn srgb_u8(self) -> u8 {
        match self {
            Self::Black => 0,
            Self::Dark => 51,
            Self::MidGrey => 128,
            Self::LightGrey => 204,
            Self::White => 255,
        }
    }

    /// True on mid/light/white surrounds so floating Liquid Glass switches to light frost + dark ink.
    pub const fn is_light(self) -> bool {
        matches!(self, Self::MidGrey | Self::LightGrey | Self::White)
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Black => Self::Dark,
            Self::Dark => Self::MidGrey,
            Self::MidGrey => Self::LightGrey,
            Self::LightGrey => Self::White,
            Self::White => Self::Black,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TabKind {
    #[default]
    Grid,
    Viewer,
    Split,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabHeader {
    pub id: u64,
    pub title: String,
    pub kind: TabKind,
    pub active: bool,
    pub filtered: bool,
}

/// Recursive Multi-Pane Workspace Tree types (`workspace_ui.rs`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkspaceSplitAxis {
    /// Left | Right (`⌘\`).
    #[default]
    Horizontal,
    /// Top / Bottom (`⇧⌘\`).
    Vertical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FocusDirection {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PaneContentKind {
    #[default]
    Grid,
    Viewer,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceLeafTab {
    pub id: u64,
    pub title: String,
    pub kind: PaneContentKind,
    pub scope: SidebarScope,
    pub filtered: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum WorkspaceNodeUi {
    Leaf {
        pane_id: u64,
        tabs: Vec<WorkspaceLeafTab>,
        active_tab_id: u64,
        linked_peer: Option<u64>,
    },
    Split {
        split_id: u64,
        axis: WorkspaceSplitAxis,
        ratio: f32,
        first: Box<WorkspaceNodeUi>,
        second: Box<WorkspaceNodeUi>,
    },
}

impl Default for WorkspaceNodeUi {
    fn default() -> Self {
        Self::Leaf {
            pane_id: 1,
            tabs: vec![WorkspaceLeafTab {
                id: 1,
                title: "All Media".to_owned(),
                kind: PaneContentKind::Grid,
                scope: SidebarScope::AllMedia,
                filtered: false,
            }],
            active_tab_id: 1,
            linked_peer: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceTreeUi {
    pub root: WorkspaceNodeUi,
    pub focused_pane_id: u64,
    pub closed_tabs_count: usize,
}

impl Default for WorkspaceTreeUi {
    fn default() -> Self {
        Self {
            root: WorkspaceNodeUi::default(),
            focused_pane_id: 1,
            closed_tabs_count: 0,
        }
    }
}

/// GPU content viewport emitted per leaf pane by `workspace_ui` / `chrome`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaneGpuViewport {
    pub pane_id: u64,
    pub tab_id: u64,
    pub kind: PaneContentKind,
    pub rect: egui::Rect,
    pub focused: bool,
    pub linked: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SettingsTab {
    #[default]
    General,
    Immich,
    Team,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExportFormatChoice {
    #[default]
    Jpeg,
    Png8,
    Png16,
    Tiff16,
}

impl ExportFormatChoice {
    pub fn label(self) -> &'static str {
        match self {
            Self::Jpeg => "JPEG (8-bit)",
            Self::Png8 => "PNG (8-bit)",
            Self::Png16 => "PNG (16-bit)",
            Self::Tiff16 => "TIFF (16-bit)",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Jpeg => "jpg",
            Self::Png8 | Self::Png16 => "png",
            Self::Tiff16 => "tiff",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExportResizeChoice {
    #[default]
    Original,
    LongEdge,
    ShortEdge,
    Percent,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExportSheetState {
    pub open: bool,
    pub format: ExportFormatChoice,
    pub quality: u8,
    pub resize: ExportResizeChoice,
    pub resize_px: u32,
    pub resize_percent: u8,
    pub destination: Option<PathBuf>,
    pub filename: String,
    pub batch_count: usize,
    pub status: Option<String>,
}

impl Default for ExportSheetState {
    fn default() -> Self {
        Self {
            open: false,
            format: ExportFormatChoice::Jpeg,
            quality: 92,
            resize: ExportResizeChoice::Original,
            resize_px: 2048,
            resize_percent: 50,
            destination: None,
            filename: String::new(),
            batch_count: 1,
            status: None,
        }
    }
}

/// Capture One–style Multi-Recipe Export Sheet state (`dialogs.rs`).
#[derive(Clone, Debug, PartialEq)]
pub struct MultiRecipeExportState {
    pub open: bool,
    pub library: ExportPresetLibrary,
    pub selected_preset_idx: usize,
    pub new_group_name: String,
    pub sample_filename: String,
    pub batch_count: usize,
    pub running: bool,
    pub completed_files: usize,
    pub total_files: usize,
    pub status: Option<String>,
}

impl Default for MultiRecipeExportState {
    fn default() -> Self {
        Self {
            open: false,
            library: ExportPresetLibrary::seeded(),
            selected_preset_idx: 0,
            new_group_name: String::new(),
            sample_filename: "DSC00042.ARW".to_owned(),
            batch_count: 1,
            running: false,
            completed_files: 0,
            total_files: 0,
            status: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SmartAlbumEditorState {
    pub open: bool,
    pub editing_key: Option<i64>,
    pub name: String,
    pub predicate: SmartAlbumPredicate,
}

impl Default for SmartAlbumEditorState {
    fn default() -> Self {
        Self {
            open: false,
            editing_key: None,
            name: String::new(),
            predicate: SmartAlbumPredicate::all(std::iter::empty()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportSheetState {
    pub open: bool,
    pub source: Option<PathBuf>,
    pub destination: Option<PathBuf>,
    pub subfolder_template: String,
    pub copy_companions: bool,
    pub eject_after: bool,
    pub discovered_count: usize,
    pub running: bool,
    pub completed: usize,
    pub status: Option<String>,
}

impl Default for ImportSheetState {
    fn default() -> Self {
        Self {
            open: false,
            source: None,
            destination: None,
            subfolder_template: "{YYYY}/{YYYY}-{MM}-{DD}".to_owned(),
            copy_companions: true,
            eject_after: false,
            discovered_count: 0,
            running: false,
            completed: 0,
            status: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DuplicateMemberUi {
    pub key: i64,
    pub filename: String,
    pub path: PathBuf,
    pub bytes: u64,
    pub keeper: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DuplicateGroupUi {
    pub hash_hex: String,
    pub members: Vec<DuplicateMemberUi>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DuplicatesSheetState {
    pub open: bool,
    pub scanning: bool,
    pub groups: Vec<DuplicateGroupUi>,
    pub selected_trash_keys: HashSet<i64>,
    pub status: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CaptureOneImportState {
    pub open: bool,
    pub catalog_path: Option<PathBuf>,
    pub imported_items: usize,
    pub imported_recipes: usize,
    pub status: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RelinkSheetState {
    pub open: bool,
    pub missing_count: usize,
    pub search_folder: Option<PathBuf>,
    pub matched_count: usize,
    pub ambiguous_count: usize,
    pub status: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportLutSheetState {
    pub open: bool,
    pub cube_size: u32,
    pub lumix_photo_style: bool,
    pub title: String,
    pub destination: Option<PathBuf>,
    pub status: Option<String>,
}

impl Default for ExportLutSheetState {
    fn default() -> Self {
        Self {
            open: false,
            cube_size: 33,
            lumix_photo_style: false,
            title: "Mirume Look".to_owned(),
            destination: None,
            status: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ActivityEntryUi {
    pub id: u64,
    pub title: String,
    pub detail: String,
    /// `None` = indeterminate spinner; `Some(0.0..=1.0)` = progress bar.
    pub fraction: Option<f32>,
    pub cancellable: bool,
    pub finished: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ActivitySheetState {
    pub open: bool,
    pub entries: Vec<ActivityEntryUi>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImmichSettingsUi {
    pub server_url: String,
    pub api_key_draft: String,
    pub has_saved_key: bool,
    pub connected: bool,
    pub syncing: bool,
    pub asset_count: usize,
    pub publish_edits: bool,
    pub edits_root: Option<PathBuf>,
    pub path_mappings: Vec<(String, PathBuf)>,
    pub new_remote_prefix: String,
    pub status: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PasteEditsState {
    pub open: bool,
    pub include_wb: bool,
    pub include_tone: bool,
    pub include_hdr: bool,
    pub include_clarity: bool,
    pub include_color_bw: bool,
    pub include_effects: bool,
    pub include_masks: bool,
}

impl Default for PasteEditsState {
    fn default() -> Self {
        Self {
            open: false,
            include_wb: true,
            include_tone: true,
            include_hdr: true,
            include_clarity: true,
            include_color_bw: true,
            include_effects: true,
            include_masks: true,
        }
    }
}

/// Snapshot of `.mirume-team` membership shown in Settings -> Team.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TeamStatusUi {
    pub connected: bool,
    pub team_name: String,
    pub author: String,
    pub folder: Option<PathBuf>,
    pub pending_ops: usize,
    pub synced_roots: usize,
    pub last_message: Option<String>,
}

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

/// Connected Virtual Copy rail role in the Grid (`Solo`, `Leading`, `Middle`, `Trailing`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CopyRailRole {
    #[default]
    Solo,
    Leading,
    Middle,
    Trailing,
}

/// Wave-3 extended snapshot populated onto [`WindowUi::extra`] each frame so all
/// panels, dialogs, and overlays receive full typed view-model data without
/// breaking any existing [`Frame`] unit-test struct literals.
#[derive(Clone, Debug, Default)]
pub struct WindowSnapshotExtra {
    pub workspace_tree: WorkspaceTreeUi,
    pub multi_scopes: Vec<SidebarScope>,
    pub camera_cards: Vec<CameraCardUi>,
    pub immich_connected: bool,
    pub immich_all_count: usize,
    pub immich_bin_count: usize,
    pub immich_albums: Vec<ImmichAlbumUi>,
    pub foreign_xmp: Option<ForeignXmpBannerUi>,
    pub team_claim: Option<TeamClaimBannerUi>,
    pub film_luts: Vec<FilmLutUi>,
    pub reference_looks: Vec<ReferenceLookUi>,
    pub portrait_sliders: PortraitSliders,
    pub has_faces: bool,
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
}

#[derive(Clone, Debug, Default)]
pub struct SidebarData {
    pub all_count: usize,
    pub binned_count: usize,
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

/// 2D grid navigation key pressed while browsing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridKey {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
}

/// Per-window settings edited in Settings modal.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    pub language: Option<Language>,
    pub cap_60: bool,
    pub animate: bool,
    pub auto_check_updates: bool,
    pub write_xmp_ratings: bool,
    pub write_xmp_edits: bool,
    pub read_foreign_xmp: bool,
    pub liquid_glass_transparency: bool,
    pub rating_chime: bool,
    pub default_surround_bg: SurroundBg,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: None,
            cap_60: false,
            animate: false,
            auto_check_updates: false,
            write_xmp_ratings: true,
            write_xmp_edits: false,
            read_foreign_xmp: true,
            liquid_glass_transparency: true,
            rating_chime: true,
            default_surround_bg: SurroundBg::Dark,
        }
    }
}

/// Per-window persistent chrome state (non-blocking UI state).
pub struct WindowUi {
    pub sidebar: bool,
    pub sidebar_width: f32,
    pub inspector: bool,
    pub inspector_width: f32,
    pub inspector_face: InspectorFace,
    pub edit_mode: EditMode,
    pub edit_tab: EditTab,
    pub advanced_tab: AdvancedEditTab,
    pub hidden_easy_sections: HashSet<EasySection>,
    pub easy_customize_open: bool,
    pub curve_channel: CurveChannel,
    pub levels_channel: LevelsChannelChoice,
    pub active_color_band_idx: usize,
    pub overlay_tool: OverlayTool,
    pub brush_radius_norm: f32,
    pub brush_hardness: f32,
    pub brush_flow: f32,
    pub brush_erase: bool,
    pub diagnostics: DiagnosticsState,
    pub histogram_open: bool,
    pub navigator_open: bool,
    pub layers_open: bool,
    pub snapshots_open: bool,
    pub history_open: bool,
    pub active_layer_idx: Option<usize>,
    pub active_component_idx: usize,
    pub renaming_layer_idx: Option<usize>,
    pub layer_rename_draft: String,
    pub show_mask_overlay: bool,
    pub sidebar_search: String,
    pub expanded_folders: HashSet<(i64, String)>,
    pub expanded_album_groups: HashSet<i64>,
    pub new_album_open: bool,
    pub new_album_name: String,
    pub new_album_group_open: bool,
    pub new_album_group_name: String,
    pub renaming_album: Option<(i64, String)>,
    pub confirm_delete_album: Option<(i64, String)>,
    pub new_snapshot_name: String,
    pub new_style_name: String,
    pub new_tag_text: String,
    pub notes_draft: String,
    pub notes_item_key: Option<i64>,
    pub notes_expanded: bool,
    pub note_popover_open: bool,
    pub search_focus_requested: bool,
    pub settings_open: bool,
    pub settings_tab: SettingsTab,
    pub immich_settings: ImmichSettingsUi,
    pub team_name_draft: String,
    pub team_author_draft: String,
    pub shortcuts_open: bool,
    pub about_open: bool,
    pub export_sheet: ExportSheetState,
    pub multi_export_sheet: MultiRecipeExportState,
    pub smart_album_sheet: SmartAlbumEditorState,
    pub import_sheet: ImportSheetState,
    pub duplicates_sheet: DuplicatesSheetState,
    pub capture_one_sheet: CaptureOneImportState,
    pub relink_sheet: RelinkSheetState,
    pub export_lut_sheet: ExportLutSheetState,
    pub activity_sheet: ActivitySheetState,
    pub paste_sheet: PasteEditsState,
    /// Active rubber-band marquee start point in Grid content space.
    pub grid_marquee_origin: Option<egui::Pos2>,
    /// Whether the filmstrip is pinned open as docked furniture (false = edge-peek on hover).
    pub filmstrip_pinned: bool,
    pub filmstrip_edge: FilmstripEdge,
    pub filmstrip_left_width: f32,
    pub filmstrip_bottom_height: f32,
    /// Transient edge-peek hover state (not persisted).
    pub filmstrip_peeked: bool,
    pub inspector_peeked: bool,
    /// True while dragging the filmstrip resize grip (keeps edge-peek open).
    pub filmstrip_resizing: bool,
    pub last_filmstrip_selected: Option<usize>,
    /// Last pointer/keyboard activity in viewer (drives smooth HUD auto-hide).
    pub viewer_chrome_last_active: Option<std::time::Instant>,
    pub viewer_last_pointer: Option<egui::Pos2>,
    pub focus_mode: bool,
    pub hovered_files: usize,
    pub force_viewer: bool,
    pub animate_overlay: bool,
    pub search: String,
    pub notes: String,
    pub epoch: Option<std::time::Instant>,
    /// Wave-3 extended read/write snapshot state.
    pub extra: WindowSnapshotExtra,
}

impl Default for WindowUi {
    fn default() -> Self {
        Self {
            sidebar: true,
            sidebar_width: 220.0,
            inspector: false,
            inspector_width: 292.0,
            inspector_face: InspectorFace::Info,
            edit_mode: EditMode::Easy,
            edit_tab: EditTab::Adjust,
            advanced_tab: AdvancedEditTab::Tone,
            hidden_easy_sections: HashSet::new(),
            easy_customize_open: false,
            curve_channel: CurveChannel::Rgb,
            levels_channel: LevelsChannelChoice::Rgb,
            active_color_band_idx: 0,
            overlay_tool: OverlayTool::None,
            brush_radius_norm: 0.04,
            brush_hardness: 0.55,
            brush_flow: 0.80,
            brush_erase: false,
            diagnostics: DiagnosticsState::default(),
            histogram_open: true,
            navigator_open: true,
            layers_open: false,
            snapshots_open: false,
            history_open: false,
            active_layer_idx: None,
            active_component_idx: 0,
            renaming_layer_idx: None,
            layer_rename_draft: String::new(),
            show_mask_overlay: false,
            sidebar_search: String::new(),
            expanded_folders: HashSet::new(),
            expanded_album_groups: HashSet::new(),
            new_album_open: false,
            new_album_name: String::new(),
            new_album_group_open: false,
            new_album_group_name: String::new(),
            renaming_album: None,
            confirm_delete_album: None,
            new_snapshot_name: String::new(),
            new_style_name: String::new(),
            new_tag_text: String::new(),
            notes_draft: String::new(),
            notes_item_key: None,
            notes_expanded: false,
            note_popover_open: false,
            search_focus_requested: false,
            settings_open: false,
            settings_tab: SettingsTab::General,
            immich_settings: ImmichSettingsUi::default(),
            team_name_draft: String::new(),
            team_author_draft: String::new(),
            shortcuts_open: false,
            about_open: false,
            export_sheet: ExportSheetState::default(),
            multi_export_sheet: MultiRecipeExportState::default(),
            smart_album_sheet: SmartAlbumEditorState::default(),
            import_sheet: ImportSheetState::default(),
            duplicates_sheet: DuplicatesSheetState::default(),
            capture_one_sheet: CaptureOneImportState::default(),
            relink_sheet: RelinkSheetState::default(),
            export_lut_sheet: ExportLutSheetState::default(),
            activity_sheet: ActivitySheetState::default(),
            paste_sheet: PasteEditsState::default(),
            grid_marquee_origin: None,
            filmstrip_pinned: false,
            filmstrip_edge: FilmstripEdge::Left,
            filmstrip_left_width: 116.0,
            filmstrip_bottom_height: 92.0,
            filmstrip_peeked: false,
            inspector_peeked: false,
            filmstrip_resizing: false,
            last_filmstrip_selected: None,
            viewer_chrome_last_active: None,
            viewer_last_pointer: None,
            focus_mode: false,
            hovered_files: 0,
            force_viewer: false,
            animate_overlay: false,
            search: String::new(),
            notes: String::new(),
            epoch: None,
            extra: WindowSnapshotExtra::default(),
        }
    }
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

/// Every user interaction returned by the UI (handled cleanly by `App`).
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Command(CommandId, Vec<String>),
    DragOut(Vec<PathBuf>),
    StartWindowDrag,
    ZoomWindow,
    Reveal(PathBuf),
    CopyText(String),
    CopyMediaToClipboard,
    CopyFilenameToClipboard,
    CopyPathToClipboard,
    Settings(Settings),
    // Projects (.mirume)
    NewProject,
    OpenProject(Option<PathBuf>),
    SaveProjectAs,
    // Sidebar, Multi-Scope, Albums, Album Groups & Smart Albums
    SetScope(SidebarScope),
    ToggleMultiScope { scope: SidebarScope, range: bool },
    OpenInNewTab(SidebarScope),
    OpenInSplit(SidebarScope),
    SetFilter(GridFilter),
    SearchChanged(String),
    CreateAlbum(String),
    CreateAlbumGroup { name: String, parent_key: Option<i64> },
    MoveAlbumToGroup { album_key: i64, group_key: Option<i64> },
    NewAlbumWithSelected(String),
    RenameAlbum { key: i64, name: String },
    DeleteAlbum(i64),
    DeleteAlbumGroup(i64),
    AddSelectedToAlbum(i64),
    RemoveSelectedFromAlbum(i64),
    OpenSmartAlbumEditor(Option<i64>),
    SaveSmartAlbum { key: Option<i64>, name: String, predicate: SmartAlbumPredicate },
    DeleteSmartAlbum(i64),
    // Camera Cards & Import / Relink / Duplicates / Capture One / Trash
    OpenImportSheet(Option<PathBuf>),
    PickImportSource,
    PickImportDestination,
    RunImport {
        source: PathBuf,
        destination: PathBuf,
        subfolder_template: String,
        copy_companions: bool,
        eject_after: bool,
    },
    EjectVolume(PathBuf),
    OpenRelinkSheet,
    PickRelinkFolder,
    RunRelink(PathBuf),
    OpenDuplicatesSheet,
    ScanDuplicates,
    TrashDuplicates(Vec<i64>),
    OpenCaptureOneSheet,
    PickCaptureOneCatalog,
    RunCaptureOneImport(PathBuf),
    PutBackFromTrash,
    // Foreign XMP (Lightroom crs:)
    ResolveForeignXmp { item_key: i64, import_theirs: bool },
    // Grid interactions
    GridClick { pos: [f32; 2], shift: bool, toggle: bool, double: bool },
    GridMarqueeSelect { min: [f32; 2], max: [f32; 2], additive: bool },
    GridSelectIndex(usize),
    GridDragStart { pos: [f32; 2] },
    GridContextReveal { pos: [f32; 2] },
    GridScroll { delta_y: f32, zoom: bool },
    GridScrollFraction(f32),
    GridTileSize(f32),
    GridNav { key: GridKey, shift: bool, toggle: bool },
    ToggleGridShowOriginal,
    ToggleRawJpegCompanion,
    // Item triage & metadata
    SetRating(u8),
    RaiseRating,
    ToggleReject,
    SetColorLabel(Option<String>),
    ToggleBin,
    MoveSelectedToOsTrash,
    SaveNote(String),
    AddTag(String),
    RemoveTag(String),
    // Viewer, Diagnostics & Video
    SelectFilmstripIndex(usize),
    ViewerClose,
    ViewerToggleZoom { pos: [f32; 2] },
    ViewerSetFit,
    ViewerSetActual,
    ViewerZoom { factor: f32, pos: [f32; 2] },
    ViewerPan { delta: [f32; 2] },
    ViewerPanToNormalized([f32; 2]),
    SetCompare(CompareChoice),
    SetSurroundBg(SurroundBg),
    ToggleFocusMode,
    SetDiagnostics(DiagnosticsState),
    SetOverlayTool(OverlayTool),
    VideoTogglePlay,
    VideoSeek(f64),
    VideoStepSecs(f64),
    VideoStepFrames(i32),
    VideoShuttle(f32),
    VideoToggleMute,
    VideoSetVolume(f32),
    CycleLogProfile,
    // Develop, Solvers, AI Masks, LookMatch, LUTs & Styles
    DevelopPreview { recipe: EditRecipe, wb_dragging: bool },
    DevelopCommit(EditRecipe),
    DevelopUndo,
    DevelopRedo,
    DevelopJumpHistory(usize),
    DevelopReset,
    DevelopSyncToSelected,
    AutoLight,
    AutoWhiteBalance,
    AutoStraighten,
    PickWhiteBalanceAt(NormalizedPoint),
    SampleColorRangeAt { layer_idx: usize, component_idx: usize, point: NormalizedPoint },
    RequestAiMask {
        layer_idx: usize,
        kind: AiMaskRequestKind,
    },
    SetPortraitSliders { sliders: PortraitSliders, commit: bool },
    BrushDab {
        layer_idx: usize,
        component_idx: usize,
        point: NormalizedPoint,
        radius: f32,
        hardness: f32,
        flow: f32,
        pressure: f32,
        erase: bool,
        finished: bool,
    },
    PickLutFile { slot_idx: usize },
    ApplyBundledFilmLut { slot_idx: usize, lut_id: String },
    OpenExportLutSheet,
    RunExportLut {
        cube_size: u32,
        lumix_photo_style: bool,
        title: String,
        destination: PathBuf,
    },
    PickLookMatchReferenceImage,
    ApplyLookMatchTake(LookMatchTake),
    SaveReferenceLook(String),
    ApplySavedReferenceLook { id: String, take: LookMatchTake },
    DeleteSavedReferenceLook(String),
    CopyEdits,
    PasteEditsAll,
    PasteEditsSelective(PasteEditsState),
    CreateSnapshot(String),
    ApplySnapshot(String),
    DeleteSnapshot(String),
    SaveStyle(String),
    ApplyStyle(String),
    DeleteStyle(String),
    ImportStyleFile,
    ExportStyleFile(String),
    CreateVirtualCopy,
    SelectVirtualCopy(Option<String>),
    DeleteVirtualCopy(String),
    // Single & Multi-Recipe Export Sheet
    OpenExportSheet,
    PickExportDestination,
    RunExport {
        format: ExportFormatChoice,
        quality: u8,
        resize: ExportResizeChoice,
        resize_px: u32,
        resize_percent: u8,
        destination: PathBuf,
        filename: String,
    },
    SaveExportPresetLibrary(ExportPresetLibrary),
    RunMultiRecipeExport(ExportPresetLibrary),
    CancelActivity(u64),
    // Recursive Workspace Tree, Tabs, Splits & Tear-Off Windows
    NewTab,
    DuplicateTab(u64),
    SelectTab(u64),
    CloseTab(u64),
    CloseOtherTabs(u64),
    ReopenClosedTab,
    ToggleSplit,
    SplitFocusedPane(WorkspaceSplitAxis),
    SetSplitRatio { split_id: u64, ratio: f32 },
    FocusPane(u64),
    FocusPaneInDirection(FocusDirection),
    ToggleLinkPanes(u64),
    MoveTabToPane { tab_id: u64, target_pane_id: u64, split: Option<WorkspaceSplitAxis> },
    TearOffTabToNewWindow(u64),
    // Settings / Cache / Immich / Team
    ClearThumbnailCache,
    ImmichSaveConfig {
        server_url: String,
        api_key: Option<String>,
        publish_edits: bool,
        edits_root: Option<PathBuf>,
        path_mappings: Vec<(String, PathBuf)>,
    },
    ImmichTestConnection,
    ImmichSyncNow,
    ImmichFindMyMappings,
    ImmichPublishSelectedEdits,
    TeamCreate { name: String, author: String },
    TeamJoin { author: String },
    TeamAddRoot,
    TeamSync,
    TeamToggleClaim,
    TeamForceReadAgain,
    TeamLeave,
}

#[derive(Clone, Debug, PartialEq)]
pub enum AiMaskRequestKind {
    Subject,
    People,
    Select { positive: Vec<NormalizedPoint>, negative: Vec<NormalizedPoint> },
    Face(FacePart),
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
    pub actions: Vec<Action>,
}
