use std::path::PathBuf;

use mirume_core::smart_album::SmartAlbumPredicate;
use mirume_core::CommandId;
use mirume_develop::export_plan::ExportPresetLibrary;
use mirume_develop::look_match::LookMatchTake;
use mirume_develop::portrait::PortraitSliders;
use mirume_develop::{EditRecipe, FacePart, NormalizedPoint};

use super::types::*;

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
    /// Restores entries from OS Trash back to their original paths (`empty` = all online entries).
    PutBackFromTrash(Vec<i64>),
    /// Opens the macOS system Trash folder in Finder so the user can permanently empty it.
    OpenOsTrashInFinder,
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
    /// Restores every item currently in Culled (`SidebarScope::Bin`) back to the library.
    RestoreAllCulled,
    /// Moves explicit item keys into Culled (`SidebarScope::Bin`) — e.g. drag-and-drop onto Culled.
    CullKeys(Vec<i64>),
    /// Asks the app to compute exact file/VC/byte counts and open the OS Trash confirmation sheet
    /// for the current selection.
    RequestConfirmTrashSelected,
    /// Asks the app to compute exact file/VC/byte counts and open the OS Trash confirmation sheet
    /// for all culled items.
    RequestConfirmTrashAllCulled,
    /// Asks the app to compute exact file/VC/byte counts and open the OS Trash confirmation sheet
    /// for explicit item keys (e.g. drag-and-drop onto Trash in sidebar).
    RequestConfirmTrashKeys(Vec<i64>),
    MoveSelectedToOsTrash,
    MoveKeysToOsTrash(Vec<i64>),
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

