use std::collections::HashSet;
use std::path::PathBuf;

use mirume_core::smart_album::SmartAlbumPredicate;
use mirume_develop::export_plan::ExportPresetLibrary;
use mirume_develop::EditRecipe;
use serde::{Deserialize, Serialize};

use crate::i18n::Language;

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
    /// Stage 1: Non-destructive catalog staging ("Culled" / "Aussortiert"). Files stay on disk.
    Bin,
    /// Stage 2: Visual mirror of files Mirume moved to the system Trash ("Trash" / "Papierkorb").
    OsTrash,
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

/// Which items a pending OS Trash confirmation sheet will move/remove.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfirmTrashTarget {
    /// Currently selected Grid/Culled items (including any collapsed RAW+JPEG companions).
    Selected,
    /// Every item currently in Culled (`SidebarScope::Bin`).
    AllCulled,
    /// Explicit master/copy item keys (e.g., drag-and-drop onto the Trash sidebar item).
    ExplicitKeys(Vec<i64>),
}

/// Pending HIG confirmation sheet before escalating items to the system OS Trash
/// (and/or removing virtual copies from the library).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfirmTrashState {
    pub target: ConfirmTrashTarget,
    /// Total real files on disk that will be moved to macOS Trash (RAW+JPEG pairs count as 2 files).
    pub file_count: usize,
    /// Virtual copies that will be permanently removed from the catalog (masters stay untouched).
    pub virtual_copy_count: usize,
    /// Combined byte size of real files moving to OS Trash.
    pub total_bytes: u64,
    /// Single filename when confirming a single file or virtual copy.
    pub single_name: Option<String>,
}

/// Read-only view-model for one item in the visual OS Trash view (`SidebarScope::OsTrash`).
#[derive(Clone, Debug, PartialEq)]
pub struct TrashedItemUi {
    pub id: i64,
    pub original_path: PathBuf,
    pub trashed_path: PathBuf,
    pub filename: String,
    pub parent_folder: String,
    pub kind_badge: String,
    pub size_bytes: u64,
    /// Oriented aspect ratio (`width / height`), defaults to `1.5` when unknown.
    pub aspect: f32,
    pub trashed_at: f64,
    pub has_jpeg_companion: bool,
    pub has_xmp_sidecar: bool,
    /// True when the item's external volume is currently unmounted.
    pub is_offline: bool,
    pub volume_label: String,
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

/// UI-facing snapshot of the platform updater, synced from `mirume-app`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UpdateUiState {
    pub channel: UpdateChannelUi,
    pub phase: UpdatePhaseUi,
    pub preflight_warning: Option<String>,
    pub dialog_open: bool,
}

