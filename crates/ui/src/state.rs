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
use mirume_develop::{BwFilmStock, EditRecipe, FacePart, Histogram, MonochromeStyle, NormalizedPoint, ToningPreset};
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
    Size,
    Rating,
}

impl SortMode {
    pub const fn groups_by_day(self) -> bool {
        matches!(self, Self::DateOldest | Self::DateNewest)
    }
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ColorBalanceTab {
    Master,
    #[default]
    ThreeWay,
    Shadows,
    Midtones,
    Highlights,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ColorEditorTab {
    #[default]
    Basic,
    Advanced,
    SkinTone,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum BurnEdgesTab {
    #[default]
    All,
    PerEdge,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MaskPreviewMode {
    #[default]
    Off,
    Red,
    Green,
    BlackAndWhite,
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
    EyedropperLuminanceRange,
    EyedropperSkinTone,
}

/// Live viewer & grid visual diagnostic overlays (`P`, `W`, `11-Zone`, `\`, `100% Loupe`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DiagnosticsState {
    pub focus_peaking: bool,
    /// Focus peaking threshold/strength percentage (`5..=100`, default `50`).
    pub focus_peaking_strength_pct: u8,
    pub clipping_warnings: bool,
    /// Primary clicked Ansel Adams zone (`0..=10`) hatched on the viewer canvas.
    pub active_zone: Option<u8>,
    /// Multi-zone bitmask (`bit z` for zone `0..=10`, supports multi-toggle & Shift-range).
    pub active_zones_mask: u16,
    /// Hovered viewer luminance zone (`0..=10`) highlighted in the Inspector strip.
    pub hovered_zone: Option<u8>,
    /// `\` original thumbnail preview toggle in Grid.
    pub grid_show_original: bool,
    /// `100%` floating inspection loupe over the viewer.
    pub loupe_100: bool,
}

impl Default for DiagnosticsState {
    fn default() -> Self {
        Self {
            focus_peaking: false,
            focus_peaking_strength_pct: 50,
            clipping_warnings: false,
            active_zone: None,
            active_zones_mask: 0,
            hovered_zone: None,
            grid_show_original: false,
            loupe_100: false,
        }
    }
}

impl DiagnosticsState {
    pub fn peaking_strength_f32(&self) -> f32 {
        f32::from(self.focus_peaking_strength_pct.clamp(5, 100)) / 100.0
    }

    pub fn effective_zones_mask(&self) -> u16 {
        let single = self.active_zone.map_or(0, |z| 1u16 << z.min(10));
        (self.active_zones_mask | single) & 0x07FF
    }

    pub fn is_zone_active(&self, z: u8) -> bool {
        z <= 10 && (self.effective_zones_mask() & (1u16 << z)) != 0
    }

    pub fn toggle_zone(&mut self, z: u8, shift_extend: bool) {
        let z = z.min(10);
        let mut mask = self.effective_zones_mask();
        if shift_extend && let Some(anchor) = self.active_zone {
            let lo = anchor.min(z);
            let hi = anchor.max(z);
            for k in lo..=hi {
                mask |= 1u16 << k;
            }
            self.active_zone = Some(z);
        } else {
            let bit = 1u16 << z;
            if (mask & bit) != 0 {
                mask &= !bit;
                if self.active_zone == Some(z) {
                    self.active_zone = (0..=10u8).find(|&k| (mask & (1u16 << k)) != 0);
                }
            } else {
                mask |= bit;
                self.active_zone = Some(z);
            }
        }
        self.active_zones_mask = mask & 0x07FF;
        if self.active_zones_mask == 0 {
            self.active_zone = None;
        }
    }

    pub fn clear_zones(&mut self) {
        self.active_zone = None;
        self.active_zones_mask = 0;
    }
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

/// App appearance preference (`System` follows macOS / Windows / Linux OS theme).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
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

impl WorkspaceTreeUi {
    /// Returns the active tab's content kind (`Grid` or `Viewer`) for the currently focused pane.
    pub fn focused_pane_kind(&self) -> Option<PaneContentKind> {
        fn find(node: &WorkspaceNodeUi, target: u64) -> Option<PaneContentKind> {
            match node {
                WorkspaceNodeUi::Leaf { pane_id, tabs, active_tab_id, .. } => {
                    if *pane_id == target {
                        tabs.iter()
                            .find(|t| t.id == *active_tab_id)
                            .or_else(|| tabs.first())
                            .map(|t| t.kind)
                    } else {
                        None
                    }
                }
                WorkspaceNodeUi::Split { first, second, .. } => {
                    find(first, target).or_else(|| find(second, target))
                }
            }
        }
        find(&self.root, self.focused_pane_id)
    }
}

/// Major UI region inside a window that currently owns keyboard focus.
///
/// Used so Grid-only shortcuts (such as removing/binning images) never fire
/// while focus is in the Sidebar, Inspector, or Viewer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum KeyboardFocusArea {
    #[default]
    Grid,
    Viewer,
    Sidebar,
    Inspector,
}

/// Pending confirmation prompt before moving selected Grid item(s) to the Bin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfirmBinState {
    pub count: usize,
    pub single_name: Option<String>,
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
    pub live_match_count: Option<usize>,
}

impl Default for SmartAlbumEditorState {
    fn default() -> Self {
        Self {
            open: false,
            editing_key: None,
            name: String::new(),
            predicate: SmartAlbumPredicate::all(std::iter::empty()),
            live_match_count: None,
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
    pub date_prefix_names: bool,
    pub skip_duplicates: bool,
    pub eject_after: bool,
    /// Total files discovered in the source (or to import).
    pub discovered_count: usize,
    pub discovered_groups: usize,
    pub already_imported_count: usize,
    pub running: bool,
    pub activity_id: Option<u64>,
    pub completed: usize,
    pub total_files: usize,
    pub status: Option<String>,
    pub status_is_error: bool,
}

impl Default for ImportSheetState {
    fn default() -> Self {
        Self {
            open: false,
            source: None,
            destination: None,
            subfolder_template: "{YYYY}/{YYYY}-{MM}-{DD}".to_owned(),
            copy_companions: true,
            date_prefix_names: false,
            skip_duplicates: true,
            eject_after: false,
            discovered_count: 0,
            discovered_groups: 0,
            already_imported_count: 0,
            running: false,
            activity_id: None,
            completed: 0,
            total_files: 0,
            status: None,
            status_is_error: false,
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptureOneImportState {
    pub open: bool,
    pub catalog_path: Option<PathBuf>,
    pub import_ratings: bool,
    pub import_labels: bool,
    pub import_albums: bool,
    pub import_keywords: bool,
    pub folder_mappings: Vec<(String, Option<PathBuf>)>,
    pub imported_items: usize,
    pub imported_recipes: usize,
    pub status: Option<String>,
}

impl Default for CaptureOneImportState {
    fn default() -> Self {
        Self {
            open: false,
            catalog_path: None,
            import_ratings: true,
            import_labels: true,
            import_albums: true,
            import_keywords: true,
            folder_mappings: Vec::new(),
            imported_items: 0,
            imported_recipes: 0,
            status: None,
        }
    }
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
    pub log_domain: mirume_develop::LutDomain,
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
            log_domain: mirume_develop::LutDomain::DisplaySrgb,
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

/// All 28 individual tool groups selectable in Swift's `SelectivePasteSheet` (`⌥⌘V`).
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PasteToolGroup {
    BaseCharacteristics = 0,
    Crop = 1,
    RotationFlip = 2,
    Keystone = 3,
    LensCorrection = 4,
    WhiteBalance = 5,
    Exposure = 6,
    Hdr = 7,
    AdaptiveTone = 8,
    Levels = 9,
    ToneCurve = 10,
    Clarity = 11,
    Dehaze = 12,
    ColorBalance = 13,
    ColorEditor = 14,
    BlackAndWhite = 15,
    Monochrome = 16,
    FilmLuts = 17,
    Vignette = 18,
    BurnEdges = 19,
    FilmGrain = 20,
    Sharpening = 21,
    NoiseReduction = 22,
    Smoothing = 23,
    Defringe = 24,
    Moire = 25,
    HighlightProtection = 26,
    MaskLayers = 27,
}

impl PasteToolGroup {
    pub const ALL_MASK: u32 = (1u32 << 28) - 1;

    pub const ALL: [Self; 28] = [
        Self::BaseCharacteristics,
        Self::Crop,
        Self::RotationFlip,
        Self::Keystone,
        Self::LensCorrection,
        Self::WhiteBalance,
        Self::Exposure,
        Self::Hdr,
        Self::AdaptiveTone,
        Self::Levels,
        Self::ToneCurve,
        Self::Clarity,
        Self::Dehaze,
        Self::ColorBalance,
        Self::ColorEditor,
        Self::BlackAndWhite,
        Self::Monochrome,
        Self::FilmLuts,
        Self::Vignette,
        Self::BurnEdges,
        Self::FilmGrain,
        Self::Sharpening,
        Self::NoiseReduction,
        Self::Smoothing,
        Self::Defringe,
        Self::Moire,
        Self::HighlightProtection,
        Self::MaskLayers,
    ];

    pub const fn bit(self) -> u32 {
        1u32 << (self as u8)
    }

    pub const fn category(self) -> &'static str {
        match self {
            Self::BaseCharacteristics => "Base",
            Self::Crop | Self::RotationFlip | Self::Keystone | Self::LensCorrection => "Geometry & Optics",
            Self::WhiteBalance
            | Self::Exposure
            | Self::Hdr
            | Self::AdaptiveTone
            | Self::Levels
            | Self::ToneCurve
            | Self::Clarity
            | Self::Dehaze
            | Self::HighlightProtection => "Tone & Presence",
            Self::ColorBalance | Self::ColorEditor | Self::BlackAndWhite | Self::Monochrome | Self::FilmLuts => {
                "Color & Looks"
            }
            Self::Vignette | Self::BurnEdges | Self::FilmGrain => "Effects",
            Self::Sharpening | Self::NoiseReduction | Self::Smoothing | Self::Defringe | Self::Moire => "Detail",
            Self::MaskLayers => "Local Adjustments",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::BaseCharacteristics => "Base Characteristics",
            Self::Crop => "Crop",
            Self::RotationFlip => "Rotation & Flip",
            Self::Keystone => "Keystone",
            Self::LensCorrection => "Lens Correction",
            Self::WhiteBalance => "White Balance",
            Self::Exposure => "Exposure & Basic Tone",
            Self::Hdr => "High Dynamic Range",
            Self::AdaptiveTone => "Smart Tone & Lighting",
            Self::Levels => "Levels",
            Self::ToneCurve => "Tone Curve",
            Self::Clarity => "Clarity & Structure",
            Self::Dehaze => "Dehaze",
            Self::ColorBalance => "3-Way Color Balance",
            Self::ColorEditor => "Color Editor & Skin Tone",
            Self::BlackAndWhite => "Black & White",
            Self::Monochrome => "Monochrome & Split Tone",
            Self::FilmLuts => "Film Simulations & 3D LUTs",
            Self::Vignette => "Vignette",
            Self::BurnEdges => "Burn Edges",
            Self::FilmGrain => "Film Grain",
            Self::Sharpening => "Sharpening",
            Self::NoiseReduction => "Noise Reduction",
            Self::Smoothing => "Skin & Surface Smoothing",
            Self::Defringe => "Purple Defringe",
            Self::Moire => "Moiré Reduction",
            Self::HighlightProtection => "Highlight & Shadow Protection",
            Self::MaskLayers => "Local Layers & Retouch",
        }
    }

    pub fn is_modified_in(self, r: &EditRecipe) -> bool {
        let n = r.normalized();
        match self {
            Self::BaseCharacteristics => n.base.is_some(),
            Self::Crop => n.geometry.as_ref().is_some_and(|g| g.crop.is_some()),
            Self::RotationFlip => n.geometry.as_ref().is_some_and(|g| {
                g.angle.abs() > 1e-6 || g.quarter_turns != 0 || g.flip_horizontal || g.flip_vertical
            }),
            Self::Keystone => n.keystone.is_some(),
            Self::LensCorrection => n.lens.is_some(),
            Self::WhiteBalance => n.white_balance.is_some(),
            Self::Exposure => n.exposure.is_some(),
            Self::Hdr => n.high_dynamic_range.is_some(),
            Self::AdaptiveTone => n.adaptive_tone.is_some(),
            Self::Levels => n.levels.is_some(),
            Self::ToneCurve => n.curves.is_some(),
            Self::Clarity => n.clarity.is_some(),
            Self::Dehaze => n.dehaze.is_some(),
            Self::ColorBalance => n.color_balance.is_some(),
            Self::ColorEditor => n.color_editor.is_some(),
            Self::BlackAndWhite => n.black_and_white.is_some(),
            Self::Monochrome => n.monochrome.is_some(),
            Self::FilmLuts => n.luts.as_ref().is_some_and(|v| !v.is_empty()),
            Self::Vignette => n.vignette.is_some() || n.vignette_geometry.is_some(),
            Self::BurnEdges => n.burn_edges.is_some(),
            Self::FilmGrain => n.grain.is_some() || n.grain_style.is_some(),
            Self::Sharpening => n.sharpening.is_some(),
            Self::NoiseReduction => n.noise_reduction.is_some(),
            Self::Smoothing => n.smoothing.is_some(),
            Self::Defringe => n.purple_fringe.is_some(),
            Self::Moire => n.moire.is_some(),
            Self::HighlightProtection => n.protection.is_some(),
            Self::MaskLayers => {
                n.mask_layers.as_ref().is_some_and(|v| !v.is_empty())
                    || n.layers.as_ref().is_some_and(|v| !v.is_empty())
            }
        }
    }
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
    /// When `true`, `apply_selective_paste` uses `tool_mask` (28-tool granularity).
    pub use_tool_mask: bool,
    pub tool_mask: u32,
    pub modified_mask: u32,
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
            use_tool_mask: false,
            tool_mask: PasteToolGroup::ALL_MASK,
            modified_mask: PasteToolGroup::ALL_MASK,
        }
    }
}

impl PasteEditsState {
    pub fn from_copied_recipe(recipe: &EditRecipe) -> Self {
        let mut modified = 0u32;
        for g in PasteToolGroup::ALL {
            if g.is_modified_in(recipe) {
                modified |= g.bit();
            }
        }
        Self {
            open: true,
            use_tool_mask: true,
            tool_mask: modified,
            modified_mask: modified,
            ..Self::default()
        }
    }

    pub fn is_checked(&self, group: PasteToolGroup) -> bool {
        if self.use_tool_mask {
            (self.tool_mask & group.bit()) != 0
        } else {
            match group {
                PasteToolGroup::WhiteBalance => self.include_wb,
                PasteToolGroup::Exposure | PasteToolGroup::AdaptiveTone | PasteToolGroup::HighlightProtection => {
                    self.include_tone
                }
                PasteToolGroup::Hdr => self.include_hdr,
                PasteToolGroup::Clarity => self.include_clarity,
                PasteToolGroup::Levels
                | PasteToolGroup::ToneCurve
                | PasteToolGroup::ColorBalance
                | PasteToolGroup::ColorEditor
                | PasteToolGroup::BlackAndWhite
                | PasteToolGroup::Monochrome
                | PasteToolGroup::FilmLuts => self.include_color_bw,
                PasteToolGroup::Dehaze
                | PasteToolGroup::Vignette
                | PasteToolGroup::BurnEdges
                | PasteToolGroup::FilmGrain => self.include_effects,
                PasteToolGroup::MaskLayers => self.include_masks,
                _ => false,
            }
        }
    }

    pub fn set_checked(&mut self, group: PasteToolGroup, on: bool) {
        if !self.use_tool_mask {
            let mut m = 0u32;
            for g in PasteToolGroup::ALL {
                if self.is_checked(g) {
                    m |= g.bit();
                }
            }
            self.tool_mask = m;
            self.use_tool_mask = true;
        }
        if on {
            self.tool_mask |= group.bit();
        } else {
            self.tool_mask &= !group.bit();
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
    pub appearance: Appearance,
    pub animate: bool,
    pub auto_check_updates: bool,
    /// Opt-in sidecar rating/label write (`false` by default — CLAUDE.md Invariant 3).
    pub write_xmp_ratings: bool,
    /// Opt-in sidecar `dc:subject` tag write (`false` by default).
    pub write_xmp_tags: bool,
    pub write_xmp_edits: bool,
    pub read_foreign_xmp: bool,
    /// Display-only automatic LOG LUT correction on detected LOG videos (`true` by default).
    pub applies_log_correction: bool,
    pub liquid_glass_transparency: bool,
    pub rating_chime: bool,
    pub default_surround_bg: SurroundBg,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: None,
            appearance: Appearance::System,
            animate: false,
            auto_check_updates: false,
            write_xmp_ratings: false,
            write_xmp_tags: false,
            write_xmp_edits: false,
            read_foreign_xmp: true,
            applies_log_correction: true,
            liquid_glass_transparency: true,
            rating_chime: true,
            default_surround_bg: SurroundBg::Dark,
        }
    }
}

/// Which platform update mechanism owns this running build.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UpdateChannelUi {
    #[default]
    Disabled,
    Sparkle,
    WindowsInstaller,
    WindowsPortable,
    LinuxAppImage,
    LinuxFlatpak,
    LinuxManual,
}

/// Live progress phase for in-app updates (Windows installer, Linux AppImage, manual check).
#[derive(Clone, Debug, Default, PartialEq)]
pub enum UpdatePhaseUi {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available {
        version: String,
        release_notes_url: Option<String>,
        can_self_install: bool,
    },
    Downloading {
        version: String,
        progress: f32,
    },
    ReadyToInstall {
        version: String,
    },
    Error(String),
}

/// Default display duration for a non-blocking `ToastHud` notification (~2.2 s).
pub const TOAST_DEFAULT_DURATION: std::time::Duration = std::time::Duration::from_millis(2200);
/// Slightly longer display duration for error toasts (~3.4 s).
pub const TOAST_ERROR_DURATION: std::time::Duration = std::time::Duration::from_millis(3400);
/// Maximum number of concurrent non-blocking toasts retained on [`WindowUi`].
pub const TOAST_MAX_QUEUE: usize = 3;

/// One transient, non-blocking HUD notification displayed at bottom-center (`ToastHud`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToastMessage {
    pub text: String,
    pub is_error: bool,
    pub created_at: std::time::Instant,
    pub duration: std::time::Duration,
}

impl ToastMessage {
    pub fn new(text: impl Into<String>, is_error: bool) -> Self {
        Self {
            text: text.into(),
            is_error,
            created_at: std::time::Instant::now(),
            duration: if is_error { TOAST_ERROR_DURATION } else { TOAST_DEFAULT_DURATION },
        }
    }

    pub fn is_expired_at(&self, now: std::time::Instant) -> bool {
        now.saturating_duration_since(self.created_at) >= self.duration
    }
}

/// UI-facing snapshot of the platform updater, synced from `mirume-app`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UpdateUiState {
    pub channel: UpdateChannelUi,
    pub phase: UpdatePhaseUi,
    pub preflight_warning: Option<String>,
    pub dialog_open: bool,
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
    pub color_balance_tab: ColorBalanceTab,
    pub color_editor_tab: ColorEditorTab,
    pub burn_edges_tab: BurnEdgesTab,
    pub mask_preview_mode: MaskPreviewMode,
    pub active_color_band_idx: usize,
    pub crop_aspect_locked: bool,
    pub crop_aspect_preset: Option<(u32, u32)>,
    /// True while the user is actively dragging a Straighten / Angle slider in the
    /// Inspector (unveils the full rotated photograph + out-of-crop silhouette & grid).
    pub straighten_dragging: bool,
    pub film_lut_search: String,
    pub film_lut_category: String,
    pub selected_face_idx: Option<usize>,
    pub overlay_tool: OverlayTool,
    pub brush_radius_norm: f32,
    pub brush_hardness: f32,
    pub brush_flow: f32,
    pub brush_erase: bool,
    pub brush_pressure_sizes: bool,
    pub brush_pressure_flows: bool,
    /// True while actively dragging a linear/radial mask handle or painting a brush stroke
    /// (auto-shows GPU mask at 30% alpha and temporarily hides floating `LayerSliderStack`).
    pub is_mask_dragging: bool,
    /// True while actively dragging any slider in the floating on-canvas `LayerSliderStack`
    /// (Bare-Photo Judge Rule: hides canvas handles and GPU mask overlay).
    pub bare_photo_judging: bool,
    /// User-pinned extra slider keys for the on-canvas `LayerSliderStack` ("Keep on the Picture").
    pub layer_slider_pins_added: Vec<String>,
    /// User-unpinned default slider keys for the on-canvas `LayerSliderStack`.
    pub layer_slider_pins_removed: Vec<String>,
    /// Layer ID for which `layer_slider_sticky_keys` applies (cleared on layer switch).
    pub layer_slider_sticky_layer_id: Option<String>,
    /// Extra non-zero slider keys kept visible on `LayerSliderStack` until switching layers.
    pub layer_slider_sticky_keys: Vec<String>,
    pub diagnostics: DiagnosticsState,
    pub focus_peaking_popover_open: bool,
    pub histogram_open: bool,
    pub navigator_open: bool,
    pub layers_open: bool,
    pub snapshots_open: bool,
    pub history_open: bool,
    pub active_layer_idx: Option<usize>,
    pub active_component_idx: usize,
    /// True when the user specifically selected a mask component row under a layer
    /// (so Backspace/Delete removes that mask component when the layer has multiple components).
    pub layer_component_selected: bool,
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
    pub renaming_album_group: Option<(i64, String)>,
    pub confirm_delete_album: Option<(i64, String)>,
    pub confirm_delete_smart_album: Option<(i64, String)>,
    pub confirm_delete_album_group: Option<(i64, String)>,
    pub confirm_leave_team: bool,
    pub confirm_remove_root: Option<(i64, String)>,
    pub confirm_clear_cache: bool,
    pub confirm_empty_bin: bool,
    pub confirm_bin_selected: Option<ConfirmBinState>,
    pub renaming_snapshot: Option<(String, String)>,
    pub new_snapshot_name: String,
    pub new_style_name: String,
    pub new_tag_text: String,
    pub notes_draft: String,
    pub notes_item_key: Option<i64>,
    pub notes_expanded: bool,
    pub notes_preview_markdown: bool,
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
    /// Pane ID that owns the active rubber-band marquee (prevents 2-Grid split crosstalk).
    pub grid_marquee_pane_id: Option<u64>,
    /// Grid scroll offset (points) captured when the rubber-band marquee started.
    pub grid_marquee_origin_scroll: f32,
    /// True when the Grid "New Album with Selection" modal dialog is open.
    pub new_album_with_selection_open: bool,
    /// Per-pane vertical scroll offset (logical pts) when a locked full view displays many selected images.
    pub viewer_multi_scroll_pts: HashMap<u64, f32>,
    /// Active internal Grid drag payload (for dropping onto Sidebar Albums, Workspace split/tab zones, or Finder).
    pub grid_drag_paths: Vec<PathBuf>,
    pub grid_drag_keys: Vec<i64>,
    /// Active Filmstrip asset drag payload (for dropping onto Workspace split/tab zones or tearing off).
    pub filmstrip_drag_keys: Vec<i64>,
    /// True when Color Editor Advanced "View Selected Color Range" preview is active.
    pub color_range_preview: bool,
    /// True while AI Select overlay tool is in `- Exclude` pin placement mode.
    pub ai_select_exclude: bool,
    /// Major UI region that currently owns keyboard focus (`Grid`, `Viewer`, `Sidebar`, or `Inspector`).
    pub focus_area: KeyboardFocusArea,
    /// Set by `chrome.rs` while rendering each workspace leaf pane so `grid_ui` and `viewer_ui`
    /// only consume keyboard shortcuts when the pane is focused.
    pub rendering_pane_focused: bool,
    /// Pane ID currently being rendered by `chrome.rs` (`None` outside multi-pane loop).
    pub rendering_pane_id: Option<u64>,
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
    /// Embedded Mirume app icon texture for the About dialog (registered by `mirume-app`).
    pub app_icon: Option<egui::TextureId>,
    /// Live cross-platform updater UI snapshot synced by `mirume-app`.
    pub update_ui: UpdateUiState,
    /// Non-blocking bottom-center `ToastHud` message queue (auto-expiring).
    pub toasts: Vec<ToastMessage>,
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
            color_balance_tab: ColorBalanceTab::ThreeWay,
            color_editor_tab: ColorEditorTab::Basic,
            burn_edges_tab: BurnEdgesTab::All,
            mask_preview_mode: MaskPreviewMode::Off,
            active_color_band_idx: 0,
            crop_aspect_locked: false,
            crop_aspect_preset: None,
            straighten_dragging: false,
            film_lut_search: String::new(),
            film_lut_category: "All".to_owned(),
            selected_face_idx: None,
            overlay_tool: OverlayTool::None,
            brush_radius_norm: 0.04,
            brush_hardness: 0.50,
            brush_flow: 1.0,
            brush_erase: false,
            brush_pressure_sizes: true,
            brush_pressure_flows: true,
            is_mask_dragging: false,
            bare_photo_judging: false,
            layer_slider_pins_added: Vec::new(),
            layer_slider_pins_removed: Vec::new(),
            layer_slider_sticky_layer_id: None,
            layer_slider_sticky_keys: Vec::new(),
            diagnostics: DiagnosticsState::default(),
            focus_peaking_popover_open: false,
            histogram_open: true,
            navigator_open: true,
            layers_open: false,
            snapshots_open: false,
            history_open: false,
            active_layer_idx: None,
            active_component_idx: 0,
            layer_component_selected: false,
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
            renaming_album_group: None,
            confirm_delete_album: None,
            confirm_delete_smart_album: None,
            confirm_delete_album_group: None,
            confirm_leave_team: false,
            confirm_remove_root: None,
            confirm_clear_cache: false,
            confirm_empty_bin: false,
            confirm_bin_selected: None,
            renaming_snapshot: None,
            new_snapshot_name: String::new(),
            new_style_name: String::new(),
            new_tag_text: String::new(),
            notes_draft: String::new(),
            notes_item_key: None,
            notes_expanded: false,
            notes_preview_markdown: false,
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
            grid_marquee_pane_id: None,
            grid_marquee_origin_scroll: 0.0,
            new_album_with_selection_open: false,
            viewer_multi_scroll_pts: HashMap::new(),
            grid_drag_paths: Vec::new(),
            grid_drag_keys: Vec::new(),
            filmstrip_drag_keys: Vec::new(),
            color_range_preview: false,
            ai_select_exclude: false,
            focus_area: KeyboardFocusArea::Grid,
            rendering_pane_focused: true,
            rendering_pane_id: None,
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
            force_viewer: bool::default(),
            animate_overlay: false,
            search: String::new(),
            notes: String::new(),
            epoch: None,
            app_icon: None,
            update_ui: UpdateUiState::default(),
            toasts: Vec::new(),
            extra: WindowSnapshotExtra::default(),
        }
    }
}

impl WindowUi {
    /// Enqueues a subtle non-blocking informational toast (`~2.2 s`).
    pub fn push_toast(&mut self, text: impl Into<String>) {
        self.push_toast_with_duration(text, false, TOAST_DEFAULT_DURATION);
    }

    /// Enqueues a subtle non-blocking error toast (`~3.4 s`).
    pub fn push_error_toast(&mut self, text: impl Into<String>) {
        self.push_toast_with_duration(text, true, TOAST_ERROR_DURATION);
    }

    /// Enqueues a toast with an explicit duration, deduplicating identical consecutive
    /// messages (refreshing their timer) and capping the queue at [`TOAST_MAX_QUEUE`].
    pub fn push_toast_with_duration(
        &mut self,
        text: impl Into<String>,
        is_error: bool,
        duration: std::time::Duration,
    ) {
        let text = text.into();
        if text.trim().is_empty() {
            return;
        }
        let now = std::time::Instant::now();
        self.prune_expired_toasts(now);
        if let Some(last) = self.toasts.last_mut()
            && last.text == text
            && last.is_error == is_error
        {
            last.created_at = now;
            last.duration = duration;
            return;
        }
        self.toasts.push(ToastMessage { text, is_error, created_at: now, duration });
        while self.toasts.len() > TOAST_MAX_QUEUE {
            self.toasts.remove(0);
        }
    }

    /// Drops all toasts whose display duration has elapsed by `now`.
    pub fn prune_expired_toasts(&mut self, now: std::time::Instant) {
        self.toasts.retain(|t| !t.is_expired_at(now));
    }

    /// Returns true when any modal sheet, dialog, confirmation prompt, or floating
    /// popover is open and should own `Escape` ahead of global shortcuts.
    pub fn has_open_modal(&self) -> bool {
        self.settings_open
            || self.shortcuts_open
            || self.about_open
            || self.export_sheet.open
            || self.multi_export_sheet.open
            || self.smart_album_sheet.open
            || self.import_sheet.open
            || self.duplicates_sheet.open
            || self.capture_one_sheet.open
            || self.relink_sheet.open
            || self.export_lut_sheet.open
            || self.activity_sheet.open
            || self.paste_sheet.open
            || self.note_popover_open
            || self.confirm_delete_album.is_some()
            || self.confirm_delete_smart_album.is_some()
            || self.confirm_delete_album_group.is_some()
            || self.confirm_leave_team
            || self.confirm_remove_root.is_some()
            || self.confirm_clear_cache
            || self.confirm_empty_bin
            || self.confirm_bin_selected.is_some()
            || self.easy_customize_open
            || self.focus_peaking_popover_open
            || self.new_album_with_selection_open
            || self.update_ui.dialog_open
    }
}

impl WindowUi {
    /// True while a modal sheet or confirmation owns the window: menu commands
    /// and shortcuts other than close/cancel, quit and text editing must be
    /// ignored (and their menu items disabled). Popovers and the non-modal
    /// Activity panel do not block.
    pub fn blocks_commands(&self) -> bool {
        self.has_open_sheet_other_than_activity()
    }

    fn has_open_sheet_other_than_activity(&self) -> bool {
        self.settings_open
            || self.shortcuts_open
            || self.about_open
            || self.export_sheet.open
            || self.multi_export_sheet.open
            || self.smart_album_sheet.open
            || self.import_sheet.open
            || self.duplicates_sheet.open
            || self.capture_one_sheet.open
            || self.relink_sheet.open
            || self.export_lut_sheet.open
            || self.paste_sheet.open
            || self.confirm_delete_album.is_some()
            || self.confirm_delete_smart_album.is_some()
            || self.confirm_delete_album_group.is_some()
            || self.confirm_leave_team
            || self.confirm_remove_root.is_some()
            || self.confirm_clear_cache
            || self.confirm_empty_bin
            || self.confirm_bin_selected.is_some()
            || self.new_album_with_selection_open
            || self.update_ui.dialog_open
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
        date_prefix_names: bool,
        skip_duplicates: bool,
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
    /// Direct 1:1 scroll to document fraction (`0.0..=1.0`) while dragging scrollbar or date scrubber.
    GridScrollFraction(f32),
    /// Smoothly eased (~140 ms) scroll jump to document fraction (`0.0..=1.0`) on initial press-to-jump.
    GridScrollFractionEased(f32),
    GridTileSize(f32),
    /// Multiplies the grid tile size (pinch, ⌘-scroll, ⌘+/⌘−), eased. `pos` is the
    /// pane-local pointer the zoom keeps still, if any.
    GridZoom { factor: f32, pos: Option<[f32; 2]> },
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
    /// A discrete zoom step (⌘+/⌘−): eased, unlike pinch and wheel `ViewerZoom`.
    ViewerZoomStep { factor: f32, pos: [f32; 2] },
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
    SetLogCorrection(bool),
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
    SampleLuminanceRangeAt { layer_idx: usize, component_idx: usize, point: NormalizedPoint },
    RequestAiMask {
        layer_idx: usize,
        component_idx: usize,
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
    /// Non-destructive hover preview on the live canvas (`None` reverts to the committed recipe).
    HoverPreviewRecipe(Option<EditRecipe>),
    /// Non-destructive hover preview for a catalog LUT on `slot_idx` (`None` reverts).
    HoverPreviewBundledLut { slot_idx: usize, lut_id: Option<String> },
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
    RevealDebugLog,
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
    // ---- Extended Swift-Parity Actions (Wave B/C) ----
    AddFolderToImport(Option<PathBuf>),
    AddSingleFilesInPlace(Vec<PathBuf>),
    RescanRoot(i64),
    /// Makes a partial root read its whole folder, then rescans it.
    IncludeWholeFolder(i64),
    RelinkRoot(i64),
    RemoveRoot(i64),
    CancelScan,
    RenameAlbumGroup { key: i64, name: String },
    CloseProject,
    EmptyBin,
    AddItemsToAlbum { album_key: i64, item_keys: Vec<i64> },
    OpenItemInNewTab(i64),
    OpenItemInSplit(i64),
    OpenItemInNewWindow(i64),
    MoveTabToPaneAt {
        tab_id: u64,
        target_pane_id: u64,
        /// `(axis, insert_first)` when splitting `target_pane_id` (`Left`/`Top` => `insert_first = true`).
        split: Option<(WorkspaceSplitAxis, bool)>,
        /// Target insertion index inside `target_pane_id`'s tab bar when reordering/moving without splitting.
        index: Option<usize>,
    },
    GridTopInset(f32),
    SetCropEditing(bool),
    PickSkinToneAt(NormalizedPoint),
    DetectFacesNow,
    TogglePinLut(String),
    PickExportLutDestination,
    RunExportLutWithDomain {
        cube_size: u32,
        lumix_photo_style: bool,
        log_domain: mirume_develop::LutDomain,
        title: String,
        destination: PathBuf,
    },
    DropLookMatchReferenceImage(PathBuf),
    PasteLookMatchReferenceImage,
    UseSelectedAsLookMatchReference,
    ReorderMaskLayer { from: usize, to: usize },
    UpdateSnapshot(String),
    RenameSnapshot { id: String, name: String },
    CreateSnapshotFromHistory { index: usize, name: String },
    SaveNoteForItem { item_key: i64, text: String },
    PickImmichEditsRoot,
    PickCaptureOneFolderMapping { index: usize },
    RunCaptureOneImportWithOptions {
        catalog_path: PathBuf,
        import_ratings: bool,
        import_labels: bool,
        import_albums: bool,
        import_keywords: bool,
        folder_mappings: Vec<(String, PathBuf)>,
    },
    SetDuplicateKeeper { group_idx: usize, key: i64 },
    RemoveDuplicatesFromLibrary(Vec<i64>),
    TeamLocateSharedRoot(String),
    TeamSetAuthor(String),
    TeamStartReview(String),
    TeamEndReview(String),
    // ---- Extended Multi-Pane, Cross-Window DnD, Shortcuts & Retouch Parity ----
    NewTabInPane(u64),
    DuplicateTabInPane { pane_id: u64, tab_id: u64 },
    SplitPane { pane_id: u64, axis: WorkspaceSplitAxis },
    CloseOtherTabsInPane { pane_id: u64, keep_tab_id: u64 },
    /// Select tab by 0-based index (`⌘1`–`⌘8`), or `usize::MAX` for last tab (`⌘9`).
    SelectTabByIndex(usize),
    /// Tear off a tab into a new window at window-local drop point (or drop into another Mirume window).
    TearOffTabAt { tab_id: u64, local_pos: [f32; 2] },
    /// Drop dragged Grid or Filmstrip asset(s) onto a pane's split zone, center, or tab bar.
    DropAssetsOnPaneAt {
        item_keys: Vec<i64>,
        target_pane_id: u64,
        split: Option<(WorkspaceSplitAxis, bool)>,
        index: Option<usize>,
    },
    /// Dragged Grid or Filmstrip asset(s) released outside the source window -> transfer to hovered window or open new window at drop point.
    TearOffAssetsAt { item_keys: Vec<i64>, local_pos: [f32; 2] },
    /// Live pointer update while dragging a tab (allows cross-window hover highlight).
    CrossWindowTabDragUpdate { tab_id: u64, title: String, local_pos: [f32; 2] },
    /// Live pointer update while dragging Grid/Filmstrip assets (allows cross-window hover highlight).
    CrossWindowAssetDragUpdate { item_keys: Vec<i64>, label: String, local_pos: [f32; 2] },
    /// Clears any active cross-window drag hover state.
    CrossWindowDragEnd,
    /// Step backward (`-1`, `⌥↑`) or forward (`+1`, `⌥↓`) by capture day.
    NavigateDay(i32),
    /// Portrait sliders scoped to `face_idx` (`None` = All Faces, `Some(i)` = Face `i`).
    SetPortraitSlidersForFace { sliders: PortraitSliders, face_idx: Option<usize>, commit: bool },
    /// Request AI face-part mask scoped to a specific detected face (`None` = all faces).
    RequestAiFaceMaskForFace { layer_idx: usize, part: FacePart, face_idx: Option<usize> },
    /// Ensure an active retouch layer exists when painting/clicking with `Heal`/`Clone` (`H`).
    EnsureRetouchLayer { is_clone: bool },
    /// Toggle Color Editor Advanced "View Selected Color Range" preview.
    SetColorRangePreview(bool),
    /// Request opening the sidebar's inline New Album input (`⇧⌘N` or menu).
    OpenNewAlbumPrompt,
    /// Clicked a tile inside a locked multi-image full-view pane.
    ViewerMultiClick { pane_id: u64, file_key: i64, double: bool, toggle: bool },
    /// Begin downloading an available update (Windows installer / Linux AppImage).
    DownloadUpdate,
    /// Apply a verified downloaded update and restart the application.
    InstallUpdate,
    /// Open an external HTTPS URL in the system browser (e.g. homepage / release notes).
    OpenUrl(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum AiMaskRequestKind {
    Subject,
    People,
    Select { positive: Vec<NormalizedPoint>, negative: Vec<NormalizedPoint> },
    Face(FacePart),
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
