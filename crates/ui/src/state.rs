//! Shared UI state, view-model snapshots, and actions for the Swift-parity
//! macOS egui chrome (`sidebar`, `grid_ui`, `inspector`, `viewer_ui`, `chrome`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use mirume_core::{CommandId, FileMetadata};
use mirume_develop::{EditRecipe, Histogram};
use mirume_session::{Item as SessionItem, ScanStats};

use crate::i18n::{Language, Tr};
use crate::theme::Palette;

// ---- Sidebar scope & grid filtering ----------------------------------------------

/// Which library slice a tab is browsing (sidebar sets scope; header bar sets filter).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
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
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RatingFilter {
    #[default]
    Any,
    AtLeast(u8),
    Unrated,
    RejectedOnly,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum KindFilter {
    #[default]
    All,
    PhotosOnly,
    RawOnly,
    VideosOnly,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortMode {
    #[default]
    DateOldest,
    DateNewest,
    Filename,
    Rating,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InspectorFace {
    #[default]
    Info,
    Edit,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EditMode {
    #[default]
    Easy,
    Advanced,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EditTab {
    #[default]
    Adjust,
    Color,
    Detail,
    Effects,
    Monochrome,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CurveChannel {
    #[default]
    Rgb,
    Red,
    Green,
    Blue,
}

// ---- Viewer, Filmstrip, Tabs, Export, Settings -----------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FilmstripEdge {
    #[default]
    Left,
    Bottom,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum CompareChoice {
    #[default]
    Off,
    Before,
    Split(f32),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SurroundBg {
    Black,
    #[default]
    Dark,
    MidGrey,
    White,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsTab {
    #[default]
    General,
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
    pub curve_channel: CurveChannel,
    pub histogram_open: bool,
    pub navigator_open: bool,
    pub layers_open: bool,
    pub snapshots_open: bool,
    pub history_open: bool,
    pub active_layer_idx: Option<usize>,
    pub renaming_layer_idx: Option<usize>,
    pub layer_rename_draft: String,
    pub show_mask_overlay: bool,
    pub sidebar_search: String,
    pub expanded_folders: std::collections::HashSet<(i64, String)>,
    pub new_album_open: bool,
    pub new_album_name: String,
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
    pub team_name_draft: String,
    pub team_author_draft: String,
    pub shortcuts_open: bool,
    pub about_open: bool,
    pub export_sheet: ExportSheetState,
    pub paste_sheet: PasteEditsState,
    /// Whether the filmstrip is pinned open as docked furniture (false = edge-peek on hover).
    pub filmstrip_pinned: bool,
    pub filmstrip_edge: FilmstripEdge,
    pub filmstrip_left_width: f32,
    pub filmstrip_bottom_height: f32,
    /// Transient edge-peek hover state (not persisted).
    pub filmstrip_peeked: bool,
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
            curve_channel: CurveChannel::Rgb,
            histogram_open: true,
            navigator_open: true,
            layers_open: false,
            snapshots_open: false,
            history_open: false,
            active_layer_idx: None,
            renaming_layer_idx: None,
            layer_rename_draft: String::new(),
            show_mask_overlay: false,
            sidebar_search: String::new(),
            expanded_folders: std::collections::HashSet::new(),
            new_album_open: false,
            new_album_name: String::new(),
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
            team_name_draft: String::new(),
            team_author_draft: String::new(),
            shortcuts_open: false,
            about_open: false,
            export_sheet: ExportSheetState::default(),
            paste_sheet: PasteEditsState::default(),
            filmstrip_pinned: false,
            filmstrip_edge: FilmstripEdge::Left,
            filmstrip_left_width: 116.0,
            filmstrip_bottom_height: 92.0,
            filmstrip_peeked: false,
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
    Settings(Settings),
    // Sidebar & Filter
    SetScope(SidebarScope),
    OpenInNewTab(SidebarScope),
    OpenInSplit(SidebarScope),
    SetFilter(GridFilter),
    SearchChanged(String),
    CreateAlbum(String),
    NewAlbumWithSelected(String),
    RenameAlbum { key: i64, name: String },
    DeleteAlbum(i64),
    AddSelectedToAlbum(i64),
    RemoveSelectedFromAlbum(i64),
    // Grid interactions
    GridClick { pos: [f32; 2], shift: bool, toggle: bool, double: bool },
    GridSelectIndex(usize),
    GridDragStart { pos: [f32; 2] },
    GridContextReveal { pos: [f32; 2] },
    GridScroll { delta_y: f32, zoom: bool },
    GridScrollFraction(f32),
    GridTileSize(f32),
    GridNav { key: GridKey, shift: bool, toggle: bool },
    // Item triage & metadata
    SetRating(u8),
    RaiseRating,
    ToggleReject,
    SetColorLabel(Option<String>),
    ToggleBin,
    SaveNote(String),
    AddTag(String),
    RemoveTag(String),
    // Viewer & Filmstrip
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
    VideoTogglePlay,
    VideoSeek(f64),
    VideoStepSecs(f64),
    VideoToggleMute,
    VideoSetVolume(f32),
    CycleLogProfile,
    // Develop & History/Snapshots/Styles/Copies
    DevelopPreview { recipe: EditRecipe, wb_dragging: bool },
    DevelopCommit(EditRecipe),
    DevelopUndo,
    DevelopRedo,
    DevelopJumpHistory(usize),
    DevelopReset,
    DevelopSyncToSelected,
    CopyEdits,
    PasteEditsAll,
    PasteEditsSelective(PasteEditsState),
    CreateSnapshot(String),
    ApplySnapshot(String),
    DeleteSnapshot(String),
    SaveStyle(String),
    ApplyStyle(String),
    DeleteStyle(String),
    CreateVirtualCopy,
    SelectVirtualCopy(Option<String>),
    DeleteVirtualCopy(String),
    // Export Sheet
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
    // Tabs & Splits
    NewTab,
    DuplicateTab(u64),
    SelectTab(u64),
    CloseTab(u64),
    CloseOtherTabs(u64),
    ReopenClosedTab,
    ToggleSplit,
    // Settings / Cache / Team
    ClearThumbnailCache,
    TeamCreate { name: String, author: String },
    TeamJoin { author: String },
    TeamAddRoot,
    TeamSync,
    TeamLeave,
}

#[derive(Default)]
pub struct Output {
    /// Where the GPU content layer draws (grid, viewer, or test pattern), in points.
    pub content: Option<egui::Rect>,
    /// Optional secondary GPU rect when a split tab is active (grid left + viewer right).
    pub split_secondary: Option<egui::Rect>,
    pub actions: Vec<Action>,
}
