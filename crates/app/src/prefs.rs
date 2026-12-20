//! Persistent UI state (`ui_state.json` next to `library.sqlite`) saved
//! atomically through [`WriteGate::replace_own`].
//!
//! Remembers sidebar open/width, inspector open/width/face/mode/tab and
//! collapsible overview/layers/snapshots/history states, filmstrip pin/edge/
//! per-edge size, grid tile size & sort & scope, window size, and user settings
//! across launches (skipped cleanly in `--memory` mode).

use std::path::{Path, PathBuf};

use mirume_develop::export_plan::ExportPresetLibrary;
use mirume_fsio::write::WriteGate;
use mirume_ui::chrome::{
    AdvancedEditTab, Appearance, ColorBalanceTab, ColorEditorTab, EditMode, EditTab, FilmstripEdge, InspectorFace,
    Settings, SidebarScope, SortMode, SurroundBg, WindowUi, WorkspaceTreeUi,
};
use mirume_ui::i18n::Language;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiPrefs {
    pub sidebar_open: bool,
    pub sidebar_width: f32,
    pub inspector_open: bool,
    pub inspector_width: f32,
    pub inspector_face: String,
    pub edit_mode: String,
    pub edit_tab: String,
    pub histogram_open: bool,
    pub navigator_open: bool,
    pub layers_open: bool,
    pub snapshots_open: bool,
    pub history_open: bool,
    pub filmstrip_pinned: bool,
    pub filmstrip_edge: String,
    pub filmstrip_left_width: f32,
    pub filmstrip_bottom_height: f32,
    pub grid_tile: f32,
    pub grid_sort: String,
    pub grid_scope_kind: String,
    pub grid_scope_value: String,
    pub window_width: f64,
    pub window_height: f64,
    pub language: Option<String>,
    #[serde(default)]
    pub appearance: Appearance,
    pub write_xmp_ratings: bool,
    pub write_xmp_tags: bool,
    pub write_xmp_edits: bool,
    pub read_foreign_xmp: bool,
    pub applies_log_correction: bool,
    pub liquid_glass_transparency: bool,
    pub rating_chime: bool,
    pub default_surround_bg: String,
    pub advanced_tab: String,
    pub color_balance_tab: String,
    pub color_editor_tab: String,
    pub workspace_tree: Option<WorkspaceTreeUi>,
    #[serde(default)]
    pub persisted_workspace: Option<crate::workspace::PersistedWorkspace>,
    pub export_presets: Option<ExportPresetLibrary>,
    pub recent_projects: Vec<PathBuf>,
    pub pinned_luts: Vec<String>,
    #[serde(default)]
    pub preferred_jpeg_companion: bool,
    #[serde(default)]
    pub last_scroll_anchor: Option<crate::workspace::SerializedPlaceAnchor>,
    #[serde(default)]
    pub layer_slider_pins_added: Vec<String>,
    #[serde(default)]
    pub layer_slider_pins_removed: Vec<String>,
    #[serde(default = "default_auto_check_updates")]
    pub auto_check_updates: bool,
}

fn default_auto_check_updates() -> bool {
    true
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            sidebar_open: true,
            sidebar_width: 220.0,
            inspector_open: false,
            inspector_width: 292.0,
            inspector_face: "info".into(),
            edit_mode: "easy".into(),
            edit_tab: "adjust".into(),
            histogram_open: true,
            navigator_open: true,
            layers_open: false,
            snapshots_open: false,
            history_open: false,
            filmstrip_pinned: false,
            filmstrip_edge: "left".into(),
            filmstrip_left_width: 116.0,
            filmstrip_bottom_height: 92.0,
            grid_tile: 168.0,
            grid_sort: "date_oldest".into(),
            grid_scope_kind: "all".into(),
            grid_scope_value: String::new(),
            window_width: 1340.0,
            window_height: 860.0,
            language: None,
            appearance: Appearance::System,
            write_xmp_ratings: false,
            write_xmp_tags: false,
            write_xmp_edits: false,
            read_foreign_xmp: true,
            applies_log_correction: true,
            liquid_glass_transparency: true,
            rating_chime: true,
            default_surround_bg: "dark".into(),
            advanced_tab: "tone".into(),
            color_balance_tab: "three_way".into(),
            color_editor_tab: "basic".into(),
            workspace_tree: None,
            persisted_workspace: None,
            export_presets: None,
            recent_projects: Vec::new(),
            pinned_luts: Vec::new(),
            preferred_jpeg_companion: false,
            last_scroll_anchor: None,
            layer_slider_pins_added: Vec::new(),
            layer_slider_pins_removed: Vec::new(),
            auto_check_updates: true,
        }
    }
}

impl UiPrefs {
    pub fn path_for_library(library_path: Option<&Path>) -> Option<PathBuf> {
        let dir = library_path?.parent()?;
        Some(dir.join("ui_state.json"))
    }

    pub fn load(path: Option<&Path>) -> Self {
        let Some(p) = path else { return Self::default() };
        std::fs::read(p)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Self>(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: Option<&Path>, gate: &WriteGate) {
        let Some(p) = path else { return };
        if let Ok(bytes) = serde_json::to_vec_pretty(self) {
            let _ = gate.replace_own(p, &bytes);
        }
    }

    pub fn apply_to_ui(&self, ui: &mut WindowUi) {
        ui.sidebar = self.sidebar_open;
        ui.sidebar_width = self.sidebar_width.clamp(180.0, 340.0);
        ui.inspector = self.inspector_open;
        ui.inspector_width = self.inspector_width.clamp(260.0, 420.0);
        ui.inspector_face = match self.inspector_face.as_str() {
            "edit" => InspectorFace::Edit,
            _ => InspectorFace::Info,
        };
        ui.edit_mode = match self.edit_mode.as_str() {
            "advanced" => EditMode::Advanced,
            _ => EditMode::Easy,
        };
        ui.edit_tab = match self.edit_tab.as_str() {
            "color" => EditTab::Color,
            "detail" => EditTab::Detail,
            "effects" => EditTab::Effects,
            "monochrome" => EditTab::Monochrome,
            _ => EditTab::Adjust,
        };
        ui.advanced_tab = match self.advanced_tab.as_str() {
            "base" => AdvancedEditTab::Base,
            "crop_optics" => AdvancedEditTab::CropOptics,
            "color" => AdvancedEditTab::Color,
            "looks" => AdvancedEditTab::Looks,
            "portrait" => AdvancedEditTab::Portrait,
            "detail" => AdvancedEditTab::Detail,
            _ => AdvancedEditTab::Tone,
        };
        ui.color_balance_tab = match self.color_balance_tab.as_str() {
            "master" => ColorBalanceTab::Master,
            "shadows" => ColorBalanceTab::Shadows,
            "midtones" => ColorBalanceTab::Midtones,
            "highlights" => ColorBalanceTab::Highlights,
            _ => ColorBalanceTab::ThreeWay,
        };
        ui.color_editor_tab = match self.color_editor_tab.as_str() {
            "advanced" => ColorEditorTab::Advanced,
            "skin_tone" => ColorEditorTab::SkinTone,
            _ => ColorEditorTab::Basic,
        };
        if let Some(lib) = &self.export_presets {
            ui.multi_export_sheet.library = lib.clone();
        }
        if let Some(tree) = &self.workspace_tree {
            ui.extra.workspace_tree = tree.clone();
        }
        ui.extra.recent_projects = self.recent_projects.clone();
        ui.extra.pinned_luts = self.pinned_luts.iter().cloned().collect();
        ui.extra.showing_jpeg_companion = self.preferred_jpeg_companion;
        ui.histogram_open = self.histogram_open;
        ui.navigator_open = self.navigator_open;
        ui.layers_open = self.layers_open;
        ui.snapshots_open = self.snapshots_open;
        ui.history_open = self.history_open;
        ui.filmstrip_pinned = self.filmstrip_pinned;
        ui.filmstrip_edge = match self.filmstrip_edge.as_str() {
            "bottom" => FilmstripEdge::Bottom,
            _ => FilmstripEdge::Left,
        };
        ui.filmstrip_left_width = self.filmstrip_left_width.clamp(70.0, 336.0);
        ui.filmstrip_bottom_height = self.filmstrip_bottom_height.clamp(64.0, 260.0);
        ui.layer_slider_pins_added = self.layer_slider_pins_added.clone();
        ui.layer_slider_pins_removed = self.layer_slider_pins_removed.clone();
    }

    pub fn capture_from(
        ui: &WindowUi,
        grid_tile: f32,
        sort: SortMode,
        scope: &SidebarScope,
        window_size: (f64, f64),
        settings: Settings,
    ) -> Self {
        let (scope_kind, scope_val) = match scope {
            SidebarScope::AllMedia => ("all", String::new()),
            SidebarScope::Bin => ("bin", String::new()),
            SidebarScope::OsTrash => ("os_trash", String::new()),
            SidebarScope::MissingFiles => ("missing", String::new()),
            SidebarScope::UnknownCamera => ("unknown_camera", String::new()),
            SidebarScope::Camera(c) => ("camera", c.clone()),
            SidebarScope::Root(k) => ("root", k.to_string()),
            SidebarScope::Album(k) => ("album", k.to_string()),
            SidebarScope::SmartAlbum(k) => ("smart_album", k.to_string()),
            SidebarScope::Folder { root_key, rel_prefix } => ("folder", format!("{root_key}:{rel_prefix}")),
            SidebarScope::CameraCard(p) => ("camera_card", p.to_string_lossy().into_owned()),
            SidebarScope::ImmichAll => ("immich_all", String::new()),
            SidebarScope::ImmichAlbum(id) => ("immich_album", id.clone()),
            SidebarScope::ImmichBin => ("immich_bin", String::new()),
        };
        Self {
            sidebar_open: ui.sidebar,
            sidebar_width: ui.sidebar_width.clamp(180.0, 340.0),
            inspector_open: ui.inspector,
            inspector_width: ui.inspector_width.clamp(260.0, 420.0),
            inspector_face: match ui.inspector_face {
                InspectorFace::Info => "info",
                InspectorFace::Edit => "edit",
            }
            .into(),
            edit_mode: match ui.edit_mode {
                EditMode::Easy => "easy",
                EditMode::Advanced => "advanced",
            }
            .into(),
            edit_tab: match ui.edit_tab {
                EditTab::Adjust => "adjust",
                EditTab::Color => "color",
                EditTab::Detail => "detail",
                EditTab::Effects => "effects",
                EditTab::Monochrome => "monochrome",
            }
            .into(),
            histogram_open: ui.histogram_open,
            navigator_open: ui.navigator_open,
            layers_open: ui.layers_open,
            snapshots_open: ui.snapshots_open,
            history_open: ui.history_open,
            filmstrip_pinned: ui.filmstrip_pinned,
            filmstrip_edge: match ui.filmstrip_edge {
                FilmstripEdge::Left => "left",
                FilmstripEdge::Bottom => "bottom",
            }
            .into(),
            filmstrip_left_width: ui.filmstrip_left_width.clamp(70.0, 336.0),
            filmstrip_bottom_height: ui.filmstrip_bottom_height.clamp(64.0, 260.0),
            grid_tile: grid_tile.clamp(64.0, 320.0),
            grid_sort: match sort {
                SortMode::DateOldest => "date_oldest",
                SortMode::DateNewest => "date_newest",
                SortMode::Filename => "filename",
                SortMode::Size => "size",
                SortMode::Rating => "rating",
            }
            .into(),
            grid_scope_kind: scope_kind.into(),
            grid_scope_value: scope_val,
            window_width: window_size.0.clamp(780.0, 4096.0),
            window_height: window_size.1.clamp(500.0, 2560.0),
            language: settings.language.map(|l| match l {
                Language::English => "en".into(),
                Language::German => "de".into(),
            }),
            appearance: settings.appearance,
            write_xmp_ratings: settings.write_xmp_ratings,
            write_xmp_tags: settings.write_xmp_tags,
            write_xmp_edits: settings.write_xmp_edits,
            read_foreign_xmp: settings.read_foreign_xmp,
            applies_log_correction: settings.applies_log_correction,
            liquid_glass_transparency: settings.liquid_glass_transparency,
            rating_chime: settings.rating_chime,
            default_surround_bg: match settings.default_surround_bg {
                SurroundBg::Black => "black",
                SurroundBg::Dark => "dark",
                SurroundBg::MidGrey => "mid_grey",
                SurroundBg::LightGrey => "light_grey",
                SurroundBg::White => "white",
            }
            .into(),
            advanced_tab: match ui.advanced_tab {
                AdvancedEditTab::Base => "base",
                AdvancedEditTab::CropOptics => "crop_optics",
                AdvancedEditTab::Tone => "tone",
                AdvancedEditTab::Color => "color",
                AdvancedEditTab::Looks => "looks",
                AdvancedEditTab::Portrait => "portrait",
                AdvancedEditTab::Detail => "detail",
            }
            .into(),
            color_balance_tab: match ui.color_balance_tab {
                ColorBalanceTab::Master => "master",
                ColorBalanceTab::ThreeWay => "three_way",
                ColorBalanceTab::Shadows => "shadows",
                ColorBalanceTab::Midtones => "midtones",
                ColorBalanceTab::Highlights => "highlights",
            }
            .into(),
            color_editor_tab: match ui.color_editor_tab {
                ColorEditorTab::Basic => "basic",
                ColorEditorTab::Advanced => "advanced",
                ColorEditorTab::SkinTone => "skin_tone",
            }
            .into(),
            workspace_tree: Some(ui.extra.workspace_tree.clone()),
            persisted_workspace: None,
            export_presets: Some(ui.multi_export_sheet.library.clone()),
            recent_projects: ui.extra.recent_projects.clone(),
            pinned_luts: {
                let mut v: Vec<String> = ui.extra.pinned_luts.iter().cloned().collect();
                v.sort();
                v
            },
            preferred_jpeg_companion: ui.extra.showing_jpeg_companion,
            last_scroll_anchor: None,
            layer_slider_pins_added: ui.layer_slider_pins_added.clone(),
            layer_slider_pins_removed: ui.layer_slider_pins_removed.clone(),
            auto_check_updates: settings.auto_check_updates,
        }
    }

    pub fn with_workspace(mut self, workspace: &crate::workspace::WorkspaceManager) -> Self {
        self.persisted_workspace = Some(workspace.to_persisted());
        self.last_scroll_anchor = workspace.active_tab().scroll_anchor;
        self
    }

    pub fn sort_mode(&self) -> SortMode {
        match self.grid_sort.as_str() {
            "date_newest" => SortMode::DateNewest,
            "filename" => SortMode::Filename,
            "size" => SortMode::Size,
            "rating" => SortMode::Rating,
            _ => SortMode::DateOldest,
        }
    }

    pub fn sidebar_scope(&self) -> SidebarScope {
        match self.grid_scope_kind.as_str() {
            "bin" => SidebarScope::Bin,
            "os_trash" => SidebarScope::OsTrash,
            "missing" => SidebarScope::MissingFiles,
            "unknown_camera" => SidebarScope::UnknownCamera,
            "camera" if !self.grid_scope_value.is_empty() => SidebarScope::Camera(self.grid_scope_value.clone()),
            "root" => self.grid_scope_value.parse::<i64>().map_or(SidebarScope::AllMedia, SidebarScope::Root),
            "album" => self.grid_scope_value.parse::<i64>().map_or(SidebarScope::AllMedia, SidebarScope::Album),
            "smart_album" => {
                self.grid_scope_value.parse::<i64>().map_or(SidebarScope::AllMedia, SidebarScope::SmartAlbum)
            }
            "folder" => self
                .grid_scope_value
                .split_once(':')
                .and_then(|(rk, p)| Some(SidebarScope::Folder { root_key: rk.parse().ok()?, rel_prefix: p.to_owned() }))
                .unwrap_or(SidebarScope::AllMedia),
            "camera_card" if !self.grid_scope_value.is_empty() => {
                SidebarScope::CameraCard(PathBuf::from(&self.grid_scope_value))
            }
            "immich_all" => SidebarScope::ImmichAll,
            "immich_album" if !self.grid_scope_value.is_empty() => {
                SidebarScope::ImmichAlbum(self.grid_scope_value.clone())
            }
            "immich_bin" => SidebarScope::ImmichBin,
            _ => SidebarScope::AllMedia,
        }
    }

    pub fn to_settings(&self, auto_check_updates: bool) -> Settings {
        Settings {
            language: match self.language.as_deref() {
                Some("en") => Some(Language::English),
                Some("de") => Some(Language::German),
                _ => None,
            },
            appearance: self.appearance,
            animate: false,
            auto_check_updates,
            write_xmp_ratings: self.write_xmp_ratings,
            write_xmp_tags: self.write_xmp_tags,
            write_xmp_edits: self.write_xmp_edits,
            read_foreign_xmp: self.read_foreign_xmp,
            applies_log_correction: self.applies_log_correction,
            liquid_glass_transparency: self.liquid_glass_transparency,
            rating_chime: self.rating_chime,
            default_surround_bg: match self.default_surround_bg.as_str() {
                "black" => SurroundBg::Black,
                "mid_grey" => SurroundBg::MidGrey,
                "light_grey" => SurroundBg::LightGrey,
                "white" => SurroundBg::White,
                _ => SurroundBg::Dark,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_prefs_round_trip_through_write_gate() {
        let dir = tempfile::tempdir().unwrap();
        let gate = WriteGate::new();
        gate.allow(dir.path()).unwrap();
        let path = dir.path().join("ui_state.json");

        let ui = WindowUi {
            sidebar: false,
            sidebar_width: 248.0,
            inspector: true,
            inspector_face: InspectorFace::Edit,
            edit_mode: EditMode::Advanced,
            filmstrip_pinned: true,
            filmstrip_edge: FilmstripEdge::Bottom,
            filmstrip_bottom_height: 110.0,
            navigator_open: false,
            ..WindowUi::default()
        };

        let prefs = UiPrefs::capture_from(
            &ui,
            210.0,
            SortMode::DateNewest,
            &SidebarScope::Camera("ILCE-7M4".into()),
            (1440.0, 900.0),
            Settings {
                appearance: Appearance::Light,
                write_xmp_ratings: false,
                default_surround_bg: SurroundBg::MidGrey,
                ..Settings::default()
            },
        );
        prefs.save(Some(&path), &gate);

        let loaded = UiPrefs::load(Some(&path));
        assert_eq!(loaded, prefs);
        assert_eq!(loaded.appearance, Appearance::Light);
        assert_eq!(loaded.to_settings(false).appearance, Appearance::Light);
        assert_eq!(loaded.sort_mode(), SortMode::DateNewest);
        assert_eq!(loaded.sidebar_scope(), SidebarScope::Camera("ILCE-7M4".into()));

        let mut restored = WindowUi::default();
        loaded.apply_to_ui(&mut restored);
        assert!(!restored.sidebar);
        assert_eq!(restored.sidebar_width, 248.0);
        assert!(restored.inspector);
        assert_eq!(restored.inspector_face, InspectorFace::Edit);
        assert_eq!(restored.edit_mode, EditMode::Advanced);
        assert!(restored.filmstrip_pinned);
        assert_eq!(restored.filmstrip_edge, FilmstripEdge::Bottom);
        assert_eq!(restored.filmstrip_bottom_height, 110.0);
        assert!(!restored.navigator_open);
    }

    #[test]
    fn ui_prefs_persists_jpeg_companion_scroll_anchor_and_full_workspace_and_loads_legacy_json() {
        use crate::workspace::{SerializedPlaceAnchor, WorkspaceManager, WorkspaceTab};
        use mirume_grid::PlaceAnchor;
        use mirume_ui::chrome::GridFilter;

        let dir = tempfile::tempdir().unwrap();
        let gate = WriteGate::new();
        gate.allow(dir.path()).unwrap();
        let path = dir.path().join("ui_state.json");

        // 1. Legacy JSON missing all new fields (and carrying removed `"cap_60": true`)
        // deserializes cleanly with defaults.
        std::fs::write(&path, br#"{"sidebar_open":false,"grid_tile":196.0,"cap_60":true}"#).unwrap();
        let legacy = UiPrefs::load(Some(&path));
        assert!(!legacy.sidebar_open);
        assert_eq!(legacy.grid_tile, 196.0);
        assert_eq!(legacy.appearance, Appearance::System);
        assert_eq!(legacy.to_settings(false).appearance, Appearance::System);
        assert!(!legacy.preferred_jpeg_companion);
        assert_eq!(legacy.last_scroll_anchor, None);
        assert_eq!(legacy.persisted_workspace, None);

        // Verify all Appearance variants round-trip cleanly.
        for appearance in [Appearance::System, Appearance::Light, Appearance::Dark] {
            let p = UiPrefs::capture_from(
                &WindowUi::default(),
                180.0,
                SortMode::DateOldest,
                &SidebarScope::AllMedia,
                (1280.0, 800.0),
                Settings { appearance, ..Settings::default() },
            );
            p.save(Some(&path), &gate);
            let round = UiPrefs::load(Some(&path));
            assert_eq!(round.appearance, appearance);
            assert_eq!(round.to_settings(true).appearance, appearance);
        }

        // 2. Full round-trip including `preferred_jpeg_companion`, `last_scroll_anchor`, and `persisted_workspace`.
        let mut ws = WorkspaceManager::new(WorkspaceTab::new(1, SidebarScope::AllMedia));
        ws.active_tab_mut().selected_key = Some(77);
        ws.active_tab_mut().viewing = true;
        ws.active_tab_mut().filter = GridFilter {
            search: "sunset".into(),
            ..Default::default()
        };
        ws.active_tab_mut().save_scroll_anchor(PlaceAnchor::Item { id: 77, fraction: 0.25 });

        let mut ui = WindowUi::default();
        ui.extra.showing_jpeg_companion = true;

        let prefs = UiPrefs::capture_from(
            &ui,
            180.0,
            SortMode::DateOldest,
            &SidebarScope::AllMedia,
            (1280.0, 800.0),
            Settings::default(),
        )
        .with_workspace(&ws);
        prefs.save(Some(&path), &gate);

        let loaded = UiPrefs::load(Some(&path));
        assert_eq!(loaded, prefs);
        assert!(loaded.preferred_jpeg_companion);
        assert_eq!(
            loaded.last_scroll_anchor,
            Some(SerializedPlaceAnchor::Item { id: 77, fraction: 0.25 })
        );
        let restored_ws = WorkspaceManager::from_persisted(loaded.persisted_workspace.as_ref().unwrap());
        assert_eq!(restored_ws.active_tab().selected_key, Some(77));
        assert!(restored_ws.active_tab().viewing);
        assert_eq!(restored_ws.active_tab().filter.search, "sunset");

        let mut restored_ui = WindowUi::default();
        loaded.apply_to_ui(&mut restored_ui);
        assert!(restored_ui.extra.showing_jpeg_companion);
    }
}
