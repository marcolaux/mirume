use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use super::frame::WindowSnapshotExtra;
use super::types::*;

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
    pub confirm_trash: Option<ConfirmTrashState>,
    /// Selected `trash_history.id`s inside the visual OS Trash view (`SidebarScope::OsTrash`).
    pub trash_selected_ids: HashSet<i64>,
    /// Anchor `trash_history.id` for Shift-range selection in the visual OS Trash view.
    pub trash_last_clicked_id: Option<i64>,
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
            confirm_trash: None,
            trash_selected_ids: HashSet::new(),
            trash_last_clicked_id: None,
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
            || self.confirm_trash.is_some()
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
            || self.confirm_trash.is_some()
            || self.new_album_with_selection_open
            || self.update_ui.dialog_open
    }
}

