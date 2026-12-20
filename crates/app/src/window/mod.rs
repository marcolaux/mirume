pub(crate) mod chrome_renderer;
pub(crate) mod edit_session;
pub(crate) mod helpers;
pub(crate) mod lifecycle;
pub(crate) mod settings_win;
pub(crate) mod split_panes;

pub(crate) use edit_session::ActiveEdit;
pub(crate) use settings_win::SettingsWin;

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;
use mirume_core::{FileMetadata, MediaKind};
use mirume_db::{EditSnapshotRecord, Library, VirtualCopyRecord};
use mirume_develop::look_match::LookMatchReferenceProfile;
use mirume_develop::masks::ExternalMaskProvider;
use mirume_develop::EditRecipe;
use mirume_fsio::SourceFs;
use mirume_gpu::{WindowRenderer, wgpu};
use mirume_grid::{CopyGroupRole, GridModel, Item as GridItem, PlaceAnchor, Selection as GridSelection};
use mirume_media::log_color::LogProfile;
use mirume_session::Item as SessionItem;
use mirume_ui::chrome::{CompareChoice, CopyEntry, CopyRailRole, ForeignXmpBannerUi, GridFilter, KeyboardFocusArea, MultiExifSummaryUi, OverlayTool, PaneContentKind, SidebarScope, SnapshotEntry, SurroundBg, WindowUi};
use mirume_video::VideoPlayer;
use mirume_viewer::{ViewerItem, ViewerModel, ZoomMode};
use winit::window::Window;

use crate::{look_previews, power};
use crate::layer::{ActiveMode, LayerHandle, TransitionDirection};
#[cfg(target_os = "macos")]
use crate::mac;
use crate::workers::{DbWriter, FilmstripThumbCache, VideoOpenRequest, VideoOpenWorker};
use crate::workspace::{
    ItemPredicate, LibrarySnapshot, TriagePatch, WorkspaceManager, WorkspaceTab, compute_visible_copy_rail_roles,
    filter_and_sort_items_multi, to_viewer_bg, to_viewer_compare,
};
use helpers::{PendingModeTransition, apply_grid_selection, grid_tile_image_rect_px, to_grid_item, to_viewer_item, viewport_px_rect};

// ---- Secondary multi-pane Grid/Viewer models & Triage undo stack ----------------

pub(crate) struct SecondaryGridPane {
    pub(crate) scope: SidebarScope,
    pub(crate) multi_scopes: Vec<SidebarScope>,
    pub(crate) filter: GridFilter,
    pub(crate) selected_key: Option<i64>,
    pub(crate) selected_keys: Vec<i64>,
    pub(crate) snapshot_rev: u64,
    pub(crate) items: Arc<[SessionItem]>,
    pub(crate) grid: GridModel,
    pub(crate) rail_roles_grid: Arc<HashMap<i64, CopyGroupRole>>,
    pub(crate) last_thumb_scroll: f64,
    pub(crate) thumb_scroll_dir: f64,
    pub(crate) anchor_restored: bool,
    pub(crate) cached_view: Option<Arc<mirume_grid::View>>,
}

pub(crate) struct SecondaryViewerPane {
    pub(crate) scope: SidebarScope,
    pub(crate) multi_scopes: Vec<SidebarScope>,
    pub(crate) filter: GridFilter,
    pub(crate) selected_key: Option<i64>,
    pub(crate) snapshot_rev: u64,
    pub(crate) recipe_hash: String,
    pub(crate) wb_dragging: bool,
    pub(crate) showing_jpeg_companion: bool,
    pub(crate) items: Arc<[SessionItem]>,
    pub(crate) viewer: ViewerModel,
    pub(crate) cached_view: Option<mirume_viewer::ViewerView>,
}

#[derive(Clone, Debug)]
pub(crate) struct TriageItemState {
    pub(crate) item_key: i64,
    pub(crate) rating: Option<u8>,
    pub(crate) is_rejected: bool,
    pub(crate) label: Option<String>,
    pub(crate) is_binned: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct TriageBatchOp {
    pub(crate) before: Vec<TriageItemState>,
    pub(crate) after: Vec<TriageItemState>,
}

pub(crate) const MAX_TRIAGE_UNDO: usize = 64;

// ---- per-window state ------------------------------------------------------------

pub(crate) struct ChromeTarget {
    pub(crate) _texture: wgpu::Texture,
    pub(crate) view: Arc<wgpu::TextureView>,
    pub(crate) size: (u32, u32),
}

pub(crate) struct SelectedMeta {
    pub(crate) item_key: i64,
    pub(crate) db_revision: u64,
    pub(crate) exif: Option<FileMetadata>,
    pub(crate) note: Option<String>,
    pub(crate) tags: Vec<String>,
    pub(crate) snapshots: Vec<EditSnapshotRecord>,
    pub(crate) snapshot_entries: Vec<SnapshotEntry>,
    pub(crate) copies: Vec<VirtualCopyRecord>,
    pub(crate) copy_entries: Vec<CopyEntry>,
}


pub(crate) struct Win {
    pub(crate) window: Arc<Window>,
    pub(crate) renderer: WindowRenderer,
    pub(crate) layer: LayerHandle,
    pub(crate) grid: GridModel,
    pub(crate) last_thumb_scroll: f64,
    pub(crate) thumb_scroll_dir: f64,
    pub(crate) viewer: ViewerModel,
    pub(crate) viewer_pointer_down: bool,
    pub(crate) viewer_pan_dragging: bool,
    pub(crate) extra_grids: HashMap<u64, SecondaryGridPane>,
    pub(crate) extra_viewers: HashMap<u64, SecondaryViewerPane>,
    pub(crate) marquee_base_selection: Option<(egui::Pos2, f64, GridSelection)>,
    pub(crate) edited_preview_tex: Option<(i64, egui::TextureHandle, [u32; 2])>,
    pub(crate) trashed_thumb_textures: HashMap<i64, (egui::TextureHandle, [u32; 2])>,
    pub(crate) workspace: WorkspaceManager,
    /// Filtered & sorted view of `App::snapshot.items` shown in the active tab.
    pub(crate) items: Vec<SessionItem>,
    /// Cached copy-rail roles for `self.items`, recomputed only when `self.items` changes.
    pub(crate) visible_rail_roles: HashMap<i64, CopyRailRole>,
    pub(crate) visible_rail_roles_grid: Arc<HashMap<i64, CopyGroupRole>>,
    /// Last `App::snapshot_gen` synced into `self.ui.extra` (avoids cloning 100k-key sets per frame).
    pub(crate) last_synced_snapshot_gen: u64,
    /// When a debounced search refilter is due (see `SEARCH_DEBOUNCE`).
    pub(crate) filter_sync_due: Option<Instant>,
    /// Last `(predicate_json, db_revision)` requested for Smart Album live match count.
    pub(crate) smart_album_count_sig: Option<(String, u64)>,
    /// Avoids spawning redundant background face-detection jobs for the same item.
    pub(crate) portrait_probe_key: Option<i64>,
    pub(crate) selected: Option<usize>,
    /// True when `self.items` changed while the window was in Grid mode, deferring the
    /// O(N) `ViewerItem` `PathBuf` rebuild until Viewer or Split mode is entered.
    pub(crate) viewer_items_dirty: bool,
    pub(crate) video_player: Option<(i64, VideoPlayer)>,
    pub(crate) video_open_gen: u64,
    pub(crate) video_pending_key: Option<i64>,
    pub(crate) video_open_worker: VideoOpenWorker,
    pub(crate) db_writer: DbWriter,
    pub(crate) battery_saver: bool,
    pub(crate) last_max_fps: Option<Option<f32>>,
    pub(crate) video_muted: bool,
    pub(crate) video_volume: f32,
    pub(crate) log_profile: Option<LogProfile>,
    pub(crate) last_log_profile: Option<LogProfile>,
    pub(crate) compare: CompareChoice,
    pub(crate) surround_bg: SurroundBg,
    pub(crate) showing_jpeg_companion: bool,
    pub(crate) has_faces: bool,
    pub(crate) detected_face_count: usize,
    pub(crate) foreign_xmp: Option<ForeignXmpBannerUi>,
    pub(crate) foreign_xmp_checked_key: Option<i64>,
    pub(crate) active_brush_stroke_open: bool,
    pub(crate) active_look_profile: Option<(String, LookMatchReferenceProfile)>,
    pub(crate) external_masks: ExternalMaskProvider,
    pub(crate) edited_thumb_dirty: bool,
    pub(crate) last_grid_hist_sig: Option<(i64, String)>,
    pub(crate) pending_grid_hist_sig: Option<(i64, String)>,
    pub(crate) last_thumb_refresh_rev: u64,
    pub(crate) last_preview_dragging: bool,
    pub(crate) last_traffic_lights_alpha: f32,
    pub(crate) last_window_title: String,
    pub(crate) last_cursor_x_frac: f32,
    pub(crate) last_drag_cursor_pts: Option<[f32; 2]>,
    /// Latched left/right drop zone for a multi-file `WindowEvent::DroppedFile` batch
    /// so every file in one Finder drop obeys the zone highlighted at release.
    pub(crate) drop_batch_copy_and_import: Option<bool>,
    pub(crate) pane_rects_pts: Vec<(u64, PaneContentKind, egui::Rect)>,
    /// Last committed master/copy recipe awaiting the opt-in develop `.xmp` sidecar write.
    pub(crate) pending_xmp_edit: Option<(i64, Option<String>, EditRecipe)>,
    pub(crate) cached_multi_exif: Option<(Vec<i64>, u64, Option<MultiExifSummaryUi>)>,
    /// `EditHistory::step_labels()` cached per `EditHistory::revision()` (rebuilt only when a step is pushed).
    pub(crate) history_labels_cache: Option<(u64, std::rc::Rc<Vec<String>>)>,
    /// Cached metadata/notes/tags/snapshots/copies for the currently selected item.
    pub(crate) selected_meta: Option<SelectedMeta>,
    /// Active virtual copy ID for the selected item (`None` = Master).
    pub(crate) active_copy_id: Option<String>,
    /// Loaded edit state for `(item_key, file_key, active_copy_id)`.
    pub(crate) active_edit: Option<ActiveEdit>,
    /// Bounded egui texture cache for real thumbnails in the viewer filmstrip.
    pub(crate) filmstrip_thumbs: FilmstripThumbCache,
    /// Strictly lazy Develop preview manager (B&W styles, B&W film stocks, toning swatches, visible LUTs).
    pub(crate) look_previews: look_previews::LazyLookPreviewManager,
    /// Owned egui texture handle for the embedded Mirume app icon (About & Update dialogs).
    pub(crate) _app_icon_tex: Option<egui::TextureHandle>,
    /// True while the live viewer canvas is showing a non-destructive hover preview over a style/LUT card.
    pub(crate) hover_preview_active: bool,
    /// Content hash of the currently displayed hover preview (prevents redundant viewer set_recipe calls).
    pub(crate) last_hover_preview_hash: Option<String>,
    /// Pointer of the last rendered GPU histogram `Arc` (detects render-thread updates).
    pub(crate) last_histogram_ptr: usize,
    /// Last GPU-rendered oriented viewer image size (detects preview -> full RAW upgrades).
    pub(crate) last_viewer_image_size: Option<(u32, u32)>,
    pub(crate) content_rect_pts: Option<egui::Rect>,
    pub(crate) viewer_rect_pts: Option<egui::Rect>,
    pub(crate) last_grid_rect_pts: Option<egui::Rect>,
    pub(crate) pending_transition: Option<PendingModeTransition>,
    pub(crate) last_scope_anchor: SidebarScope,
    pub(crate) fs: Arc<dyn SourceFs>,
    pub(crate) companion_orientations: HashMap<PathBuf, u16>,
    pub(crate) ctx: egui::Context,
    pub(crate) state: egui_winit::State,
    pub(crate) egui: egui_wgpu::Renderer,
    pub(crate) chrome: Option<ChromeTarget>,
    pub(crate) ui: WindowUi,
    /// The chrome needs a new frame.
    pub(crate) dirty: bool,
    pub(crate) next_repaint: Option<Instant>,
    pub(crate) injected: Vec<egui::Event>,
    pub(crate) release_pointer: bool,
    pub(crate) surface_label: String,
    pub(crate) headroom: Option<f32>,
    pub(crate) fps: Option<f32>,
    pub(crate) fps_window: (Instant, u64),
    /// Main-thread milliseconds per chrome frame (for the benchmarks).
    pub(crate) chrome_ms: Vec<f32>,
    /// The last chrome update handed to the render thread.
    pub(crate) last_ticket: u64,
    /// Set while the main thread waits for `last_ticket` to be presented;
    /// the render thread then wakes the event loop.
    pub(crate) want_present: Arc<AtomicBool>,
}



impl Win {
    pub(crate) fn tab(&self) -> &WorkspaceTab {
        self.workspace.active_tab()
    }


    pub(crate) fn tab_mut(&mut self) -> &mut WorkspaceTab {
        self.workspace.active_tab_mut()
    }


    pub(crate) fn is_viewing(&self) -> bool {
        self.tab().viewing
    }


    pub(crate) fn is_split(&self) -> bool {
        self.tab().split || self.workspace.has_split()
    }


    pub(crate) fn sync_frame_rate(&mut self, battery_saver: bool) {
        self.battery_saver = battery_saver;
        let playing_video_fps = self.video_player.as_ref().and_then(|(_, vp)| {
            if !vp.is_playing() {
                return None;
            }
            vp.nominal_fps().map(|fps| fps * vp.shuttle_rate().abs().max(1.0))
        });
        let target = power::effective_max_fps(battery_saver, playing_video_fps);
        if self.last_max_fps != Some(target) {
            self.renderer.set_max_fps(target);
            self.last_max_fps = Some(target);
        }
    }


    /// Resolves the ordered list of multi-selected items for a locked/linked Viewer pane
    /// (`len() >= 2`), or returns an empty `Vec` when single-image mode applies.
    pub(crate) fn resolve_multi_viewer_items(&self, snap: &LibrarySnapshot, viewer_pid: u64) -> Vec<SessionItem> {
        let Some(grid_pid) = self.workspace.linked_grid_for_viewer(viewer_pid) else {
            return Vec::new();
        };
        let keys: Vec<i64> = if grid_pid == self.workspace.focused_pane_id {
            self.selected_file_keys()
        } else if let Some((grid_tab, _)) = self.workspace.pane_active_tab(grid_pid) {
            if !grid_tab.selected_keys.is_empty() {
                grid_tab.selected_keys.clone()
            } else {
                grid_tab.selected_key.into_iter().collect()
            }
        } else {
            Vec::new()
        };
        if keys.len() < 2 {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(keys.len());
        let mut seen = HashSet::with_capacity(keys.len());
        for k in keys {
            if seen.insert(k)
                && let Some(it) = snap.items.iter().find(|it| it.key == k)
            {
                out.push(it.clone());
            }
        }
        if out.len() >= 2 { out } else { Vec::new() }
    }


    /// Returns `true` whenever Edit mode must be disabled (locked multi-image viewer
    /// OR browsing the system OS Trash view).
    pub(crate) fn is_edit_mode_disabled(&self) -> bool {
        if self.tab().scope == SidebarScope::OsTrash {
            return true;
        }
        self.workspace.leaf_ids().into_iter().any(|pid| {
            let Some(grid_pid) = self.workspace.linked_grid_for_viewer(pid) else {
                return false;
            };
            if grid_pid == self.workspace.focused_pane_id {
                self.selected_file_keys().len() >= 2
            } else {
                self.workspace
                    .pane_active_tab(grid_pid)
                    .is_some_and(|(t, _)| t.selected_keys.len() >= 2)
            }
        })
    }


    /// Returns the number of multi-selected keys driving the focused Viewer pane (or `0`
    /// when the focused pane is not a linked Viewer).
    pub(crate) fn resolve_focused_multi_keys_len(&self) -> usize {
        let Some(grid_pid) = self.workspace.linked_grid_for_viewer(self.workspace.focused_pane_id) else {
            return 0;
        };
        if grid_pid == self.workspace.focused_pane_id {
            self.selected_file_keys().len()
        } else if let Some((grid_tab, _)) = self.workspace.pane_active_tab(grid_pid) {
            if !grid_tab.selected_keys.is_empty() {
                grid_tab.selected_keys.len()
            } else {
                usize::from(grid_tab.selected_key.is_some())
            }
        } else {
            0
        }
    }


    /// Returns `true` iff a live GPU Viewer (either the focused single-image Viewer or a
    /// linked secondary Viewer in split mode) is rendering the single selected image and
    /// therefore owns the shared histogram, pointer sample, and as-shot WB slots.
    pub(crate) fn uses_gpu_viewer_for_selected(&self) -> bool {
        if self.is_viewing() && self.selected.is_some() && self.resolve_focused_multi_keys_len() < 2 {
            return true;
        }
        if self.is_split()
            && !self.ui.focus_mode
            && !self.is_viewing()
            && self.selected.is_some()
            && self.workspace.pane_has_linked_viewer(self.workspace.focused_pane_id)
            && !self.is_edit_mode_disabled()
        {
            return true;
        }
        false
    }


    /// Canonical reset of all per-image transient state whenever the active selection key changes.
    pub(crate) fn on_selection_key_changed(&mut self, prev_key: Option<i64>, next_key: Option<i64>) {
        if prev_key == next_key {
            return;
        }
        self.active_copy_id = None;
        self.foreign_xmp = None;
        self.foreign_xmp_checked_key = None;
        self.portrait_probe_key = None;
        self.has_faces = false;
        self.detected_face_count = 0;
        self.active_brush_stroke_open = false;
        self.last_preview_dragging = false;
        self.ui.active_layer_idx = None;
        self.ui.active_component_idx = 0;
        self.ui.layer_component_selected = false;
        self.ui.selected_face_idx = None;
        self.ui.renaming_layer_idx = None;
        self.ui.show_mask_overlay = false;
        self.ui.color_range_preview = false;
        self.ui.overlay_tool = OverlayTool::None;
        self.viewer.set_crop_editing(false);
        if let Some((tex_key, _, _)) = &self.edited_preview_tex
            && Some(*tex_key) != next_key
        {
            self.edited_preview_tex = None;
        }
        self.layer.histogram_slot().set(None);
        self.layer.as_shot_wb_slot().set(None);
        self.layer.pointer_sample_slot().set(None);
        self.last_grid_hist_sig = None;
        self.pending_grid_hist_sig = None;
    }


    pub(crate) fn sync_items(&mut self, snap: &LibrarySnapshot) {
        self.filter_sync_due = None;
        self.sync_items_inner(snap, false);
    }


    /// Applies triage `patches` (already written into `snap`) to this window's items in place,
    /// without refiltering, when they cannot change which items the grid shows or their order.
    /// Returns `false` when a full [`Self::sync_items`] is needed instead.
    pub(crate) fn try_patch_triage_in_place(&mut self, snap: &LibrarySnapshot, patches: &[TriagePatch]) -> bool {
        // A big batch (e.g. rate everything) costs no more as a full pass.
        if patches.len() > 2048 {
            return false;
        }
        let tab = self.tab();
        let pred = ItemPredicate::new(&tab.scope, &tab.multi_scopes, &tab.filter);
        let index: Option<HashMap<i64, usize>> =
            (patches.len() > 8).then(|| self.items.iter().enumerate().map(|(i, it)| (it.key, i)).collect());
        let position = |key: i64| match &index {
            Some(map) => map.get(&key).copied(),
            None => self.items.iter().position(|it| it.key == key),
        };
        let mut updates: Vec<(usize, &SessionItem)> = Vec::with_capacity(patches.len());
        for p in patches {
            let Some(it) = snap.item_by_key(p.item_key) else {
                if snap.collapsed_jpeg_by_key(p.item_key).is_some() {
                    continue;
                }
                return false;
            };
            let idx = position(p.item_key);
            if pred.passes(snap, it) != idx.is_some() {
                return false;
            }
            if let Some(i) = idx {
                if pred.sort_depends_on_rating() && self.items[i].rating != it.rating {
                    return false;
                }
                updates.push((i, it));
            }
        }
        for (i, it) in updates {
            let dst = &mut self.items[i];
            dst.rating = it.rating;
            dst.is_rejected = it.is_rejected;
            dst.label.clone_from(&it.label);
            dst.is_binned = it.is_binned;
        }
        self.dirty = true;
        true
    }


    pub(crate) fn sync_items_for_tab_switch(&mut self, snap: &LibrarySnapshot) {
        self.filter_sync_due = None;
        self.sync_items_inner(snap, true);
    }


    pub(crate) fn sync_items_inner(&mut self, snap: &LibrarySnapshot, use_tab_selection: bool) {
        let old_key = self.selected.and_then(|i| self.items.get(i)).map(|i| i.key);
        let target_key = if use_tab_selection {
            self.tab().selected_key
        } else {
            old_key.or_else(|| self.tab().selected_key)
        };
        let target_keys = self.tab().selected_keys.clone();

        let scope = self.tab().scope.clone();
        let multi_scopes = self.tab().multi_scopes.clone();
        let filter = self.tab().filter.clone();
        self.ui.search = filter.search.clone();

        let (filtered, grid_order) = filter_and_sort_items_multi(snap, &scope, &multi_scopes, &filter);
        self.items = filtered;
        self.visible_rail_roles = compute_visible_copy_rail_roles(snap, &self.items);
        self.visible_rail_roles_grid = Arc::new(
            self.visible_rail_roles
                .iter()
                .map(|(&k, role)| {
                    let r = match role {
                        CopyRailRole::Solo => CopyGroupRole::Solo,
                        CopyRailRole::Leading => CopyGroupRole::Leading,
                        CopyRailRole::Middle => CopyGroupRole::Middle,
                        CopyRailRole::Trailing => CopyGroupRole::Trailing,
                    };
                    (k, r)
                })
                .collect(),
        );
        self.ui.extra.copy_group_positions = self.visible_rail_roles.clone();

        let grid_items: Vec<GridItem> = self.items.iter().map(to_grid_item).collect();
        self.grid.set_group_by_day(filter.sort.groups_by_day());
        if self.grid.scroll() <= 0.5 && self.grid.place_anchor().is_none() {
            // Streaming scan batches keep a browser that sits at the top at the top.
            self.grid.set_place_anchor(Some(PlaceAnchor::Top));
        }
        self.grid.set_items(grid_items, grid_order);

        let key_set_opt: Option<HashSet<i64>> = (target_keys.len() > 2)
            .then(|| self.items.iter().map(|it| it.key).collect());
        let has_key = |k: i64| -> bool {
            match &key_set_opt {
                Some(set) => set.contains(&k),
                None => self.items.iter().any(|it| it.key == k),
            }
        };

        if use_tab_selection {
            let valid_target_key = target_key.filter(|&k| has_key(k));
            let valid_target_keys: Vec<i64> = target_keys
                .into_iter()
                .filter(|&k| has_key(k))
                .collect();
            if valid_target_key.is_some() || !valid_target_keys.is_empty() {
                apply_grid_selection(&mut self.grid, &self.items, valid_target_key, &valid_target_keys);
            } else {
                self.grid.clear_selection();
            }
            self.selected = valid_target_key
                .and_then(|k| self.items.iter().position(|it| it.key == k))
                .or_else(|| self.grid.focus().map(|i| i as usize).filter(|&i| i < self.items.len()));
        } else {
            self.selected = target_key.and_then(|k| self.items.iter().position(|it| it.key == k));
            if target_keys.len() >= 2 && self.grid.selection().count() <= 1 {
                let valid_saved: Vec<i64> = target_keys
                    .into_iter()
                    .filter(|&k| has_key(k))
                    .collect();
                if valid_saved.len() >= 2 {
                    apply_grid_selection(&mut self.grid, &self.items, target_key, &valid_saved);
                    if self.selected.is_none() {
                        self.selected = self.grid.focus().map(|i| i as usize);
                    }
                }
            }
        }
        if self.selected.is_none() && self.is_split() && !self.items.is_empty() {
            self.selected = Some(0);
            self.grid.select_single(Some(0));
        }
        if self.selected.is_none() {
            self.tab_mut().viewing = false;
        }
        let next_key = self.selected.and_then(|i| self.items.get(i)).map(|it| it.key);
        self.on_selection_key_changed(old_key, next_key);
        let sel_keys = self.selected_file_keys();
        self.tab_mut().selected_key = next_key;
        self.tab_mut().selected_keys = sel_keys.clone();
        self.workspace.sync_linked_selection(next_key, &sel_keys);
        if self.is_viewing() || self.is_split() || self.ui.force_viewer {
            self.rebuild_viewer_items(snap);
            self.viewer.set_current(self.selected);
        } else {
            self.viewer_items_dirty = true;
        }
        self.sync_video_player();
        self.dirty = true;
    }


    pub(crate) fn companion_jpeg_orientation(&mut self, snap: &LibrarySnapshot, jpg_path: &Path) -> Option<u16> {
        if let Some(orient) = snap.items.iter().find(|it| it.path == jpg_path).and_then(|it| it.orientation) {
            return Some(orient);
        }
        if let Some(&cached) = self.companion_orientations.get(jpg_path) {
            return Some(cached);
        }
        let orient = self
            .fs
            .open(jpg_path)
            .ok()
            .and_then(|mut f| {
                let mut buf = vec![0u8; 256 * 1024];
                let mut total = 0usize;
                while total < buf.len() {
                    match f.read(&mut buf[total..]) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => total += n,
                    }
                }
                buf.truncate(total);
                mirume_media::preview::jpeg_orientation(&buf)
            })
            .unwrap_or(1);
        self.companion_orientations.insert(jpg_path.to_path_buf(), orient);
        Some(orient)
    }


    pub(crate) fn viewer_item_for_session(
        &mut self,
        snap: &LibrarySnapshot,
        item: &SessionItem,
        use_companion: bool,
    ) -> ViewerItem {
        if use_companion && let Some(jpg) = snap.raw_to_jpeg_companion.get(&item.key) {
            let jpg_path = jpg.clone();
            let orientation = self.companion_jpeg_orientation(snap, &jpg_path);
            ViewerItem {
                id: item.key,
                path: jpg_path,
                kind: MediaKind::Image,
                orientation,
            }
        } else {
            to_viewer_item(item)
        }
    }


    pub(crate) fn rebuild_viewer_items(&mut self, snap: &LibrarySnapshot) {
        let active_key = self.selected.and_then(|i| self.items.get(i)).map(|it| it.key);
        let items_snapshot = std::mem::take(&mut self.items);
        let showing_companion = self.showing_jpeg_companion;
        let viewer_items: Arc<Vec<ViewerItem>> = Arc::new(
            items_snapshot
                .iter()
                .map(|it| {
                    let use_companion = showing_companion && Some(it.key) == active_key;
                    self.viewer_item_for_session(snap, it, use_companion)
                })
                .collect(),
        );
        self.items = items_snapshot;
        self.viewer.set_items(viewer_items);
        self.viewer_items_dirty = false;
    }


    pub(crate) fn ensure_viewer_items(&mut self, snap: &LibrarySnapshot) {
        if self.viewer_items_dirty {
            self.rebuild_viewer_items(snap);
            self.viewer.set_current(self.selected);
        }
    }


    pub(crate) fn set_selected(&mut self, snap: &LibrarySnapshot, index: Option<usize>, reveal_grid: bool) {
        let next = index.filter(|&i| i < self.items.len());
        let prev_key = self.selected.and_then(|i| self.items.get(i)).map(|it| it.key);
        let next_key = next.and_then(|i| self.items.get(i)).map(|it| it.key);
        self.on_selection_key_changed(prev_key, next_key);
        self.selected = next;
        if reveal_grid {
            self.grid.select_single(next.map(|i| i as u32));
        }
        let sel_keys = self.selected_file_keys();
        self.tab_mut().selected_key = next_key;
        self.tab_mut().selected_keys = sel_keys.clone();
        self.workspace.sync_linked_selection(next_key, &sel_keys);
        if prev_key != next_key && self.showing_jpeg_companion {
            if self.is_viewing() || self.is_split() || self.ui.force_viewer {
                self.rebuild_viewer_items(snap);
            } else {
                self.viewer_items_dirty = true;
            }
        }
        if self.selected.is_none() {
            self.tab_mut().viewing = false;
        }
        if !self.viewer_items_dirty {
            self.viewer.set_current(next);
        }
        self.sync_video_player();
        self.dirty = true;
    }


    pub(crate) fn selected_file_keys(&self) -> Vec<i64> {
        if self.is_viewing()
            && let Some(grid_pid) = self.workspace.linked_grid_for_viewer(self.workspace.focused_pane_id)
            && let Some((grid_tab, _)) = self.workspace.pane_active_tab(grid_pid)
            && grid_tab.selected_keys.len() >= 2
        {
            return grid_tab.selected_keys.clone();
        }
        let mut keys: Vec<i64> = self
            .grid
            .selection()
            .iter()
            .filter_map(|i| self.items.get(i as usize).map(|it| it.key))
            .collect();
        if keys.is_empty()
            && let Some(it) = self.selected.and_then(|i| self.items.get(i))
        {
            keys.push(it.key);
        }
        keys
    }


    pub(crate) fn selected_items_cloned(&self) -> Vec<SessionItem> {
        self.selected_items_cloned_capped(usize::MAX)
    }


    /// Like [`Self::selected_items_cloned`], capping the cloned items to `limit` for per-frame
    /// UI summaries so `⌘A` on 100k+ items never clones the whole library on every repaint.
    pub(crate) fn selected_items_cloned_capped(&self, limit: usize) -> Vec<SessionItem> {
        if self.is_viewing()
            && let Some(grid_pid) = self.workspace.linked_grid_for_viewer(self.workspace.focused_pane_id)
            && let Some((grid_tab, _)) = self.workspace.pane_active_tab(grid_pid)
            && grid_tab.selected_keys.len() >= 2
        {
            let grid_items = self.extra_grids.get(&grid_pid).map(|g| &*g.items);
            let want = grid_tab.selected_keys.len().min(limit);
            let mut out = Vec::with_capacity(want);
            if want <= 4 {
                for &k in grid_tab.selected_keys.iter().take(want) {
                    if let Some(it) = self
                        .items
                        .iter()
                        .find(|it| it.key == k)
                        .or_else(|| grid_items.and_then(|gi| gi.iter().find(|it| it.key == k)))
                    {
                        out.push(it.clone());
                    }
                }
            } else {
                let mut by_key: HashMap<i64, &SessionItem> = HashMap::with_capacity(self.items.len());
                if let Some(gi) = grid_items {
                    for it in gi {
                        by_key.entry(it.key).or_insert(it);
                    }
                }
                for it in &self.items {
                    by_key.insert(it.key, it);
                }
                for &k in grid_tab.selected_keys.iter().take(want) {
                    if let Some(it) = by_key.get(&k) {
                        out.push((*it).clone());
                    }
                }
            }
            if !out.is_empty() {
                return out;
            }
        }
        let mut items: Vec<SessionItem> = self
            .grid
            .selection()
            .iter()
            .take(limit)
            .filter_map(|i| self.items.get(i as usize).cloned())
            .collect();
        if items.is_empty()
            && let Some(it) = self.selected.and_then(|i| self.items.get(i))
        {
            items.push(it.clone());
        }
        items
    }


    pub(crate) fn selected_count_and_bytes(&self) -> (usize, u64) {
        if self.is_viewing()
            && let Some(grid_pid) = self.workspace.linked_grid_for_viewer(self.workspace.focused_pane_id)
            && let Some((grid_tab, _)) = self.workspace.pane_active_tab(grid_pid)
            && grid_tab.selected_keys.len() >= 2
        {
            let items = self.selected_items_cloned();
            let bytes = items.iter().fold(0u64, |acc, it| acc.saturating_add(it.size));
            return (items.len(), bytes);
        }
        let mut count = 0usize;
        let mut bytes = 0u64;
        for idx in self.grid.selection().iter() {
            if let Some(it) = self.items.get(idx as usize) {
                count += 1;
                bytes = bytes.saturating_add(it.size);
            }
        }
        if count == 0
            && let Some(it) = self.selected.and_then(|i| self.items.get(i))
        {
            return (1, it.size);
        }
        (count, bytes)
    }


    pub(crate) fn sync_video_player(&mut self) {
        let viewer_active = self.is_viewing() || self.is_split();
        let target = viewer_active
            .then(|| self.selected.and_then(|i| self.items.get(i)))
            .flatten()
            .filter(|it| it.kind == MediaKind::Video);
        match target {
            Some(item) => {
                if self.video_player.as_ref().is_some_and(|(k, _)| *k == item.key)
                    || self.video_pending_key == Some(item.key)
                {
                    self.sync_frame_rate(self.battery_saver);
                    return;
                }
                // Reset clip-scoped LOG profile when switching clips so a previous clip's
                // LOG setting never leaks onto a Rec.709 or differently encoded clip.
                self.log_profile = None;
                self.viewer.set_log_profile(None);
                self.video_player = None;
                self.video_open_gen = self.video_open_gen.wrapping_add(1);
                let generation = self.video_open_gen;
                self.video_pending_key = Some(item.key);
                self.video_open_worker.submit(VideoOpenRequest {
                    window: self.window.id(),
                    generation,
                    item_key: item.key,
                    path: item.path.clone(),
                });
            }
            None => {
                self.video_open_gen = self.video_open_gen.wrapping_add(1);
                self.video_open_worker.cancel_window(self.window.id(), self.video_open_gen);
                self.video_pending_key = None;
                if self.video_player.take().is_some() {
                    self.viewer.set_video_source(None);
                }
            }
        }
        self.sync_frame_rate(self.battery_saver);
    }


    pub(crate) fn finish_video_open(&mut self, generation: u64, item_key: i64, path: &Path, reachable: bool) {
        if self.video_open_gen != generation || self.video_pending_key != Some(item_key) {
            return;
        }
        self.video_pending_key = None;
        let still_selected = (self.is_viewing() || self.is_split())
            && self
                .selected
                .and_then(|i| self.items.get(i))
                .is_some_and(|it| it.key == item_key && it.kind == MediaKind::Video);
        if !still_selected || !reachable {
            self.video_player = None;
            self.viewer.set_video_source(None);
            self.sync_frame_rate(self.battery_saver);
            return;
        }
        match VideoPlayer::open(path) {
            Ok(mut player) => {
                player.set_log_profile(self.log_profile);
                player.set_volume(self.video_volume);
                player.set_muted(self.video_muted);
                self.viewer.set_video_source(Some(player.frame_source()));
                self.video_player = Some((item_key, player));
            }
            Err(e) => {
                eprintln!("mirume: video open {}: {e}", path.display());
                self.video_player = None;
                self.viewer.set_video_source(None);
            }
        }
        self.sync_frame_rate(self.battery_saver);
        self.renderer.request_frame();
        self.dirty = true;
    }


    pub(crate) fn cycle_log_profile(&mut self) {
        const ORDER: &[Option<LogProfile>] = &[
            None,
            Some(LogProfile::AppleLog),
            Some(LogProfile::SonySLog3),
            Some(LogProfile::SonySLog3Cine),
            Some(LogProfile::PanasonicVLog),
            Some(LogProfile::CanonCLog3),
            Some(LogProfile::NikonNLog),
            Some(LogProfile::FujiFLog2),
            Some(LogProfile::DjiDLog),
        ];
        let pos = ORDER.iter().position(|p| *p == self.log_profile).unwrap_or(0);
        self.log_profile = ORDER[(pos + 1) % ORDER.len()];
        if let Some(p) = self.log_profile {
            self.last_log_profile = Some(p);
        }
        if let Some((_, p)) = &mut self.video_player {
            p.set_log_profile(self.log_profile);
        }
        self.viewer.set_log_profile(self.log_profile);
        self.dirty = true;
    }


    pub(crate) fn set_log_correction(&mut self, enabled: bool) {
        if enabled {
            let next = self.log_profile.or(self.last_log_profile).unwrap_or(LogProfile::AppleLog);
            self.log_profile = Some(next);
            self.last_log_profile = Some(next);
        } else {
            if let Some(prev) = self.log_profile {
                self.last_log_profile = Some(prev);
            }
            self.log_profile = None;
        }
        if let Some((_, p)) = &mut self.video_player {
            p.set_log_profile(self.log_profile);
        }
        self.viewer.set_log_profile(self.log_profile);
        self.dirty = true;
    }


    pub(crate) fn log_profile_label(&self) -> Option<&'static str> {
        Some(match self.log_profile? {
            LogProfile::AppleLog => "Apple Log",
            LogProfile::AppleLog2 => "Apple Log 2",
            LogProfile::SonySLog3 => "S-Log3",
            LogProfile::SonySLog3Cine => "S-Log3.Cine",
            LogProfile::SonySLog2 => "S-Log2",
            LogProfile::PanasonicVLog => "V-Log",
            LogProfile::CanonCLog3 => "C-Log3",
            LogProfile::DjiDLog => "D-Log",
            LogProfile::DjiDLogM => "D-Log M",
            LogProfile::NikonNLog => "N-Log",
            LogProfile::FujiFLog2 => "F-Log2",
            LogProfile::UserLut => "Custom LUT",
        })
    }


    pub(crate) fn step_selection(&mut self, snap: &LibrarySnapshot, delta: isize) {
        if self.items.is_empty() {
            return;
        }
        let last = self.items.len() as isize - 1;
        let next = match self.selected {
            None if delta >= 0 => 0,
            None => last,
            Some(i) => (i as isize + delta).clamp(0, last),
        };
        self.set_selected(snap, Some(next as usize), true);
    }


    pub(crate) fn desired_mode(&self, roots_empty: bool) -> ActiveMode {
        if self.ui.force_viewer {
            ActiveMode::TestPattern
        } else if roots_empty || self.items.is_empty() {
            ActiveMode::Empty
        } else if self.is_split() && !self.ui.focus_mode {
            ActiveMode::Split
        } else if self.is_viewing() && self.selected.is_some() {
            ActiveMode::Viewer
        } else {
            ActiveMode::Grid
        }
    }


    pub(crate) fn sync_selection_meta(&mut self, library: &Library, snap: &LibrarySnapshot) {
        let cur_key = self.selected.and_then(|i| self.items.get(i)).map(|it| it.key);
        let rev = library.revision();
        if let Some(ik) = cur_key
            && let (_, Some(vc_cid), _) = snap.resolve_item_target(ik)
        {
            self.active_copy_id = Some(vc_cid.to_owned());
        }
        let up_to_date = match (&self.selected_meta, cur_key) {
            (None, None) => true,
            (Some(m), Some(k)) => m.item_key == k && m.db_revision == rev,
            _ => false,
        };
        if up_to_date {
            return;
        }
        self.selected_meta = cur_key.map(|item_key| {
            let (file_key, item_vc_cid, _) = snap.resolve_item_target(item_key);
            let exif = library.metadata(file_key).ok().flatten();
            let tags = library.user_tags(file_key).unwrap_or_default();
            let snapshots = library.edit_snapshots(file_key).unwrap_or_default();
            let snapshot_entries = snapshots
                .iter()
                .map(|s| SnapshotEntry { id: s.id.clone(), name: s.name.clone(), created_at: s.created_at })
                .collect();
            let copies = library.virtual_copies(file_key).unwrap_or_default();
            let copy_entries = copies
                .iter()
                .map(|c| CopyEntry { id: c.id.clone(), number: c.number, has_edit: c.edit_recipe.is_some() })
                .collect();
            let eff_cid = item_vc_cid.or(self.active_copy_id.as_deref());
            let note = if let Some(cid) = eff_cid {
                copies
                    .iter()
                    .find(|c| c.id == cid)
                    .and_then(|c| c.note.clone())
            } else {
                library.note(file_key).ok().flatten()
            };
            SelectedMeta {
                item_key,
                db_revision: rev,
                exif,
                note,
                tags,
                snapshots,
                snapshot_entries,
                copies,
                copy_entries,
            }
        });
        if let Some(copy_id) = &self.active_copy_id {
            let still_exists = self
                .selected_meta
                .as_ref()
                .is_some_and(|m| m.copies.iter().any(|c| c.id == *copy_id));
            if !still_exists {
                self.active_copy_id = None;
            }
        }
    }


    pub(crate) fn set_compare(&mut self, choice: CompareChoice) {
        let clamped = match choice {
            CompareChoice::Split(p) => CompareChoice::Split(p.clamp(0.05, 0.95)),
            other => other,
        };
        self.compare = clamped;
        self.viewer.set_compare(to_viewer_compare(clamped));
        self.dirty = true;
    }


    pub(crate) fn set_surround_bg(&mut self, bg: SurroundBg) {
        self.surround_bg = bg;
        self.viewer.set_background(to_viewer_bg(bg));
        self.dirty = true;
    }


    pub(crate) fn open_export_sheet(&mut self) {
        let count = self.selected_file_keys().len().max(1);
        self.ui.multi_export_sheet.open = true;
        self.ui.multi_export_sheet.batch_count = count;
        self.ui.multi_export_sheet.status = None;
        if let Some(item) = self.selected.and_then(|i| self.items.get(i))
            && let Some(name) = item.path.file_name().map(|s| s.to_string_lossy().into_owned()).filter(|s| !s.is_empty())
        {
            self.ui.multi_export_sheet.sample_filename = name;
        }
        self.dirty = true;
    }


    /// Viewer viewport and image size in physical pixels, and the window scale.
    pub(crate) fn viewer_zoom_geometry(&self) -> Option<([f32; 2], [f32; 2], f32)> {
        let rect = self.viewer_rect_pts.or(self.content_rect_pts)?;
        let s = self.window.scale_factor() as f32;
        Some(([rect.width() * s, rect.height() * s], self.viewer_image_px(), s))
    }


    /// Two-finger double-tap (macOS smart zoom): toggles fit / 100 % at the
    /// pointer, eased, like Preview.
    pub(crate) fn smart_zoom_at_pointer(&mut self) {
        if !self.is_viewing() || self.ui.has_open_modal() || self.ui.blocks_commands() {
            return;
        }
        let (Some(rect), Some((vp, img, s))) = (self.viewer_rect_pts.or(self.content_rect_pts), self.viewer_zoom_geometry())
        else {
            return;
        };
        let pos = self.ctx.input(|i| i.pointer.latest_pos()).filter(|p| rect.contains(*p));
        let anchor = pos.map_or([vp[0] * 0.5, vp[1] * 0.5], |p| [(p.x - rect.min.x) * s, (p.y - rect.min.y) * s]);
        if self.ui.extra.reduce_motion {
            self.viewer.toggle_fit_or_actual(anchor, vp, img);
        } else {
            self.viewer.animate_toggle_fit_or_actual(anchor, vp, img, Instant::now());
        }
        self.dirty = true;
    }


    pub(crate) fn viewer_image_px(&self) -> [f32; 2] {
        // Prefer the exact GPU-rendered oriented texture dimensions from ViewerRenderer
        // so zoom, pan, and the Navigator viewport rect match on-screen pixels 1:1.
        if let Some((w, h)) = self.layer.active_viewer_image_size() {
            return [w as f32, h as f32];
        }
        if let Some(it) = self.selected.and_then(|i| self.items.get(i)) {
            if let Some((w, h)) = it.pixel_size
                && w > 0
                && h > 0
            {
                let rotated = matches!(it.orientation, Some(5..=8));
                return if rotated { [h as f32, w as f32] } else { [w as f32, h as f32] };
            }
            if let Some(&[tw, th]) = self.filmstrip_thumbs.sizes.get(&it.key)
                && tw > 0
                && th > 0
            {
                return [tw as f32, th as f32];
            }
        }
        [1616.0, 1080.0]
    }


    pub(crate) fn viewer_zoom_pct(&self) -> Option<u32> {
        match self.viewer.zoom() {
            ZoomMode::Fit => None,
            ZoomMode::Custom { scale, .. } => Some((scale * 100.0).round().max(1.0) as u32),
        }
    }


    #[cfg(target_os = "macos")]
    pub(crate) fn update_drag_cursor_from_macos(&mut self) -> Option<[f32; 2]> {
        let pt = mac::window_mouse_position_pts(&self.window)?;
        let scale = (self.window.scale_factor() as f32).max(1.0);
        let win_w_pts = (self.window.inner_size().width as f32 / scale).max(1.0);
        self.last_cursor_x_frac = (pt[0] / win_w_pts).clamp(0.0, 1.0);
        self.last_drag_cursor_pts = Some(pt);
        Some(pt)
    }


    pub(crate) fn pane_at_pointer(&self, want_kind: Option<PaneContentKind>) -> Option<u64> {
        if !self.workspace.has_split() || self.pane_rects_pts.len() < 2 {
            return None;
        }
        if let Some(ptr) = self.ctx.input(|i| i.pointer.interact_pos().or_else(|| i.pointer.latest_pos()))
            && let Some(&(pid, kind, _)) = self.pane_rects_pts.iter().find(|(_, _, r)| r.contains(ptr))
            && want_kind.is_none_or(|wk| wk == kind)
        {
            return Some(pid);
        }
        if let Some(wk) = want_kind {
            let matching: Vec<u64> = self
                .pane_rects_pts
                .iter()
                .filter(|(_, k, _)| *k == wk)
                .map(|(pid, _, _)| *pid)
                .collect();
            if matching.len() == 1 {
                return Some(matching[0]);
            }
        }
        None
    }


    pub(crate) fn save_current_scroll_anchor(&mut self) {
        if let Some(anchor) = self.grid.place_anchor().or_else(|| self.grid.capture_anchor()) {
            self.tab_mut().save_scroll_anchor(anchor);
        }
    }


    pub(crate) fn restore_tab_scroll_anchor(&mut self, from_scope_switch: bool) {
        self.grid.clear_sticky();
        let anchor = if from_scope_switch {
            self.tab_mut().restore_scope_anchor()
        } else {
            self.tab()
                .scroll_anchor
                .map(Into::into)
                .or_else(|| self.tab_mut().restore_scope_anchor())
        };
        if let Some(a) = anchor {
            self.grid.set_place_anchor(Some(a));
        } else {
            self.grid.set_place_anchor(Some(PlaceAnchor::Top));
        }
    }


    pub(crate) fn queue_grid_to_viewer_transition(&mut self, snap: &LibrarySnapshot) {
        let Some(idx) = self.selected else { return };
        let Some(item_id) = self.items.get(idx).map(|it| it.key) else { return };
        let ppp = (self.window.scale_factor() as f32).max(1.0);
        let grid_rect = self.last_grid_rect_pts.or(self.content_rect_pts);
        let edited = self.layer.edited_thumbs();
        let from_rect_px = grid_rect.and_then(|r| {
            grid_tile_image_rect_px(self, idx, snap, Some(&edited), r, ppp)
        });
        let grid_viewport_px = grid_rect.map(|r| viewport_px_rect(r, ppp));
        self.pending_transition = Some(PendingModeTransition {
            direction: TransitionDirection::GridToViewer,
            item_id,
            item_index: idx,
            from_rect_px,
            grid_viewport_px,
            viewer_viewport_px: None,
        });
    }


    pub(crate) fn queue_viewer_to_grid_transition(&mut self, _snap: &LibrarySnapshot) {
        let Some(idx) = self.selected else { return };
        let Some(item_id) = self.items.get(idx).map(|it| it.key) else { return };
        let ppp = (self.window.scale_factor() as f32).max(1.0);
        let viewer_viewport_px = self.viewer_rect_pts.or(self.content_rect_pts).map(|r| viewport_px_rect(r, ppp));
        self.grid.reveal(idx as u32);
        self.pending_transition = Some(PendingModeTransition {
            direction: TransitionDirection::ViewerToGrid,
            item_id,
            item_index: idx,
            from_rect_px: None,
            grid_viewport_px: None,
            viewer_viewport_px,
        });
    }


    /// Centralized tab activation: cancels transitions, clears transient viewer/focus state,
    /// hydrates items & selection strictly from the active tab, and restores its scroll anchor.
    pub(crate) fn activate_current_tab(&mut self, snap: &LibrarySnapshot, from_scope_switch: bool) {
        self.pending_transition = None;
        self.layer.cancel_transition();
        self.ui.focus_mode = false;
        self.ui.overlay_tool = OverlayTool::None;
        self.active_brush_stroke_open = false;
        self.viewer.set_crop_editing(false);
        self.set_compare(CompareChoice::Off);
        self.viewer.set_fit();
        self.active_copy_id = None;
        self.sync_items_for_tab_switch(snap);
        self.ui.focus_area = if self.is_viewing() {
            KeyboardFocusArea::Viewer
        } else {
            KeyboardFocusArea::Grid
        };
        self.restore_tab_scroll_anchor(from_scope_switch);
    }

}
