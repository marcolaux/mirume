use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
#[cfg(target_os = "macos")]
use mirume_core::catalog;
use mirume_core::{CommandId, MediaKind};
use mirume_develop::lut::LutResolver;
use mirume_develop::masks::encode_display_scalar;
use mirume_develop::portrait::PortraitSliders;
use mirume_gpu::liquid_glass::LiquidGlassConfig;
use mirume_gpu::{CHROME_FORMAT, FrameUpdate, PxRect, wgpu};
use mirume_grid::EDITED_THUMB_MAX_EDGE;
use mirume_media::DecoderScratch;
use mirume_session::Item as SessionItem;
use mirume_ui::chrome::{self, Action, ActiveMagnifierUi, CompareChoice, CopyEntry, InspectorFace, OverlayTool, PaneContentKind, PasteEditsState, SidebarScope, SnapshotEntry};
use mirume_viewer::{ViewerDiagnostics, ViewerItem};
use winit::window::WindowId;

use crate::{App, trace};
use crate::events::UserEvent;
use crate::layer::{ActiveMode, LayerFrameCommit, ModeTransition, PaneLayerViewport, TransitionCommit, TransitionDirection};
#[cfg(target_os = "macos")]
use crate::mac;
use crate::workers::{LiveThumbJob, SelectionProbeRequest};
use super::ChromeTarget;
#[cfg(target_os = "macos")]
use super::Win;
use crate::workspace::{compute_multi_exif_summary, compute_multi_tag_counts};
#[cfg(target_os = "macos")]
use super::helpers::command_allowed_under_modal;
use super::helpers::{
    MULTI_GAP_PTS, MULTI_MIN_CELL_PTS, MULTI_PAD_BOTTOM_PTS, MULTI_PAD_SIDE_PTS, MULTI_PAD_TOP_PTS,
    collect_grid_ui_snapshot, grid_tile_image_rect_px, magnifier_ui_to_request, rect_to_px,
    resolve_gpu_mask_overlay, union_px, viewport_px_rect,
};

impl App {
    /// Runs the chrome of one window and hands its frame to the render
    /// thread. Returns the update ticket and what the chrome asked for.
    pub(crate) fn render_chrome(&mut self, id: WindowId) -> Option<(u64, Vec<Action>, Vec<CommandId>)> {
        if self.any_window_in_os_trash()
            && !self.trashed_items.is_empty()
            && !self.trashed_thumbs_loaded
            && !self.trash_reconcile_in_flight.load(std::sync::atomic::Ordering::Acquire)
        {
            self.reconcile_trash_entries(true);
        }
        let gpu = self.gpu.clone()?;
        let progress_owned = self.progress_text();
        let roots = &self.snapshot.roots;
        let sidebar_data = &self.snapshot.sidebar_data;
        let styles = &self.snapshot.style_entries;
        let last_scan = self.snapshot.last_scan.as_ref();
        let cache_bytes = self.snapshot.cache_bytes;
        let team_status = &self.snapshot.team_status;
        let has_copied_recipe = self.copied_recipe.is_some();
        let library = Arc::clone(&self.library);
        let thumbs = Arc::clone(&self.thumbs);
        let read_foreign_xmp = self.settings.read_foreign_xmp;
        let proxy_clone = self.proxy.clone();
        let cur_snap_gen = self.applied_snapshot_gen;
        #[cfg(target_os = "macos")]
        let (reduce_transparency, reduce_motion) = (mac::reduce_transparency(), mac::reduce_motion());
        #[cfg(not(target_os = "macos"))]
        let (reduce_transparency, reduce_motion) = (false, false);

        let win = self.windows.get_mut(&id)?;
        let t0 = Instant::now();
        if std::env::var_os("MIRUME_DEBUG_REPAINT").is_some() {
            eprintln!(
                "chrome frame at {:.3} s (dirty {}, timed {:?})",
                self.started.elapsed().as_secs_f64(),
                win.dirty,
                win.next_repaint.map(|t| t.saturating_duration_since(t0))
            );
        }
        win.dirty = false;
        win.next_repaint = None;

        // 120 Hz eased grid scroll/zoom and viewer zoom/pan-inertia: advance to now until settled.
        {
            let now = Instant::now();
            let mut grid_moving = win.grid.tick(now);
            for sec in win.extra_grids.values_mut() {
                if sec.grid.tick(now) {
                    grid_moving = true;
                }
            }
            let mut viewer_moving = win.viewer.tick(now);
            for sec in win.extra_viewers.values_mut() {
                if sec.viewer.tick(now) {
                    viewer_moving = true;
                }
            }
            if grid_moving || viewer_moving {
                win.dirty = true;
            }
        }

        if !self.first_present {
            trace(self.started, "chrome start");
        }
        let mut raw = win.state.take_egui_input(&win.window);
        raw.events.append(&mut win.injected);
        #[cfg(target_os = "macos")]
        if win.ui.hovered_files > 0
            && let Some(pt) = win.update_drag_cursor_from_macos()
        {
            raw.events.push(egui::Event::PointerMoved(egui::Pos2::new(pt[0], pt[1])));
        }
        if std::mem::take(&mut win.release_pointer) {
            let pos = win.ctx.input(|i| i.pointer.latest_pos()).unwrap_or_default();
            raw.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            });
            raw.events.push(egui::Event::PointerGone);
        }

        let applies_log_correction = self.settings.applies_log_correction;
        let ai_cache = Arc::clone(&self.ai_cache);
        let lut_resolver = Arc::clone(&self.lut_resolver);

        win.sync_selection_meta(&library, &self.snapshot);
        win.sync_edit_for_selection(&library, &self.snapshot, Some(&ai_cache));

        // Update window title ("Mirume — <project or scope>") when project or scope changes.
        let context_title = self
            .project_name
            .clone()
            .unwrap_or_else(|| win.tab().title_with_snapshot(&self.snapshot, &self.tr));
        let desired_title = format!("Mirume — {context_title}");
        if desired_title != win.last_window_title {
            win.window.set_title(&desired_title);
            win.last_window_title = desired_title;
        }

        // Background foreign XMP detection (Lightroom crs:) & automatic video LOG detection
        // via coalescing 1-slot `SelectionProbeWorker` (no unbounded thread spawns).
        if let Some(item) = win.selected.and_then(|i| win.items.get(i)) {
            if win.foreign_xmp_checked_key != Some(item.key) {
                win.foreign_xmp_checked_key = Some(item.key);
                win.foreign_xmp = None;
                let need_log = item.kind == MediaKind::Video && applies_log_correction && win.log_profile.is_none();
                if read_foreign_xmp || need_log {
                    self.sel_probe_worker.submit(SelectionProbeRequest {
                        window: id,
                        item_key: item.key,
                        master_key: self.snapshot.master_file_key(item.key),
                        path: item.path.clone(),
                        read_foreign_xmp,
                        need_log,
                    });
                }
            }
        } else {
            win.foreign_xmp = None;
            win.foreign_xmp_checked_key = None;
        }

        let split_active = win.is_split() && !win.ui.focus_mode && !roots.is_empty();
        let viewing = win.is_viewing() && win.selected.is_some() && !split_active;
        let focused_is_viewing = win.is_viewing() && win.selected.is_some();
        if viewing || split_active || win.ui.force_viewer {
            win.ensure_viewer_items(&self.snapshot);
        }
        let grid_visible = !focused_is_viewing && !win.ui.force_viewer && !roots.is_empty() && !win.items.is_empty();

        // Enforce disabled Edit mode whenever ANY Viewer pane is in locked multi-image mode.
        let edit_disabled = win.is_edit_mode_disabled();
        win.ui.extra.edit_mode_disabled = edit_disabled;
        if edit_disabled {
            if win.ui.inspector_face == InspectorFace::Edit {
                win.ui.inspector_face = InspectorFace::Info;
            }
            if win.ui.overlay_tool != OverlayTool::None {
                win.ui.overlay_tool = OverlayTool::None;
                win.active_brush_stroke_open = false;
            }
            win.viewer.set_crop_editing(false);
            if win.compare != CompareChoice::Off {
                win.set_compare(CompareChoice::Off);
            }
        }

        // Keep frame-rate cap in sync with live video play/EOF transitions.
        if win.video_player.is_some() {
            win.sync_frame_rate(self.battery_saver);
        }

        // Pump real thumbnail textures lazily whenever ANY unlinked Viewer pane's filmstrip
        // OR the Navigator needs them.
        let edited_thumbs = win.layer.edited_thumbs();
        let any_unlinked_viewer = viewing || (split_active && win.workspace.has_any_unlinked_viewer());
        let need_filmstrip_thumbs =
            any_unlinked_viewer && !win.ui.focus_mode && (win.ui.filmstrip_pinned || win.ui.filmstrip_peeked);
        let need_navigator_thumb =
            !edit_disabled && win.ui.inspector && win.ui.inspector_face == InspectorFace::Edit && win.ui.navigator_open;
        if need_filmstrip_thumbs || need_navigator_thumb {
            let mut more = win.filmstrip_thumbs.pump(
                &win.ctx,
                &thumbs,
                Some(&edited_thumbs),
                &self.snapshot,
                &win.items,
                win.selected,
            );
            if need_filmstrip_thumbs && !more && split_active {
                let extra_viewer_lists: Vec<(Arc<[SessionItem]>, Option<usize>)> = win
                    .workspace
                    .leaf_ids()
                    .into_iter()
                    .filter(|&pid| {
                        pid != win.workspace.focused_pane_id
                            && win.workspace.linked_grid_for_viewer(pid).is_none()
                    })
                    .filter_map(|pid| {
                        let ev = win.extra_viewers.get(&pid)?;
                        let sel = ev.selected_key.and_then(|k| ev.items.iter().position(|it| it.key == k));
                        Some((Arc::clone(&ev.items), sel))
                    })
                    .collect();
                for (items, sel) in extra_viewer_lists {
                    if win.filmstrip_thumbs.pump(
                        &win.ctx,
                        &thumbs,
                        Some(&edited_thumbs),
                        &self.snapshot,
                        &items,
                        sel,
                    ) {
                        more = true;
                        break;
                    }
                }
            }
            if more {
                win.dirty = true;
            }
        }

        let uses_gpu_viewer = win.uses_gpu_viewer_for_selected();
        let want_hist_edit = win.ui.inspector && win.ui.inspector_face == InspectorFace::Edit && !edit_disabled;
        let thumb_rev = self.snapshot.thumb_sizes.len() as u64;
        if win.last_thumb_refresh_rev != thumb_rev {
            win.last_thumb_refresh_rev = thumb_rev;
            win.pending_grid_hist_sig = None;
        }

        // When no GPU Viewer owns the selected image (single-pane Grid, 2-Grid split,
        // Grid + unlinked Viewer, or focus-mode Grid), compute live CPU preview + Histogram
        // whenever the Edit Inspector is open and the signature is missing or stale.
        if !uses_gpu_viewer
            && want_hist_edit
            && let Some(edit) = &win.active_edit
        {
            let sig = (edit.item_key, edit.recipe.content_hash());
            let has_hist = win.layer.histogram_slot().latest().is_some();
            if (!has_hist || win.last_grid_hist_sig.as_ref() != Some(&sig))
                && win.pending_grid_hist_sig.as_ref() != Some(&sig)
            {
                let item_key = edit.item_key;
                let master_key = edit.file_key;
                let recipe = edit.recipe.clone();
                let recipe_hash = sig.1.clone();
                win.pending_grid_hist_sig = Some(sig);
                let is_raw = win
                    .selected
                    .and_then(|i| win.items.get(i))
                    .is_some_and(|it| it.kind == MediaKind::Raw);
                let as_shot_wb = win.layer.as_shot_wb_slot().get();
                let ext = (!win.external_masks.faces.is_empty()
                    || win.external_masks.subject.is_some()
                    || win.external_masks.people.is_some()
                    || !win.external_masks.selections.is_empty())
                .then(|| Arc::new(win.external_masks.clone()));
                let (source_path, source_size, source_modified) = self
                    .snapshot
                    .item_by_key(master_key)
                    .map(|it| (Some(it.path.clone()), it.size, it.modified_secs))
                    .unwrap_or((None, 0, None));
                self.latest_requested_edited_hash.insert(item_key, recipe_hash);
                self.live_thumb_worker.submit(LiveThumbJob {
                    item_key,
                    master_key,
                    source_path,
                    source_size,
                    source_modified,
                    recipe,
                    lut_resolver: Arc::clone(&lut_resolver),
                    external_masks: ext,
                    is_raw,
                    as_shot_wb,
                    compute_histogram: true,
                    persist_to_disk: false,
                });
            }
        }

        win.viewer
            .set_want_histogram(want_hist_edit && win.is_viewing() && win.selected.is_some());

        win.grid.set_group_by_day(win.tab().filter.sort.groups_by_day());
        let selected_item_key = win.selected.and_then(|i| win.items.get(i)).map(|it| it.key);
        if need_navigator_thumb
            && let Some(sk) = selected_item_key
            && !win.edited_preview_tex.as_ref().is_some_and(|(k, _, _)| *k == sk)
            && let Some(bytes) = edited_thumbs.get(sk)
            && let Ok(img) = DecoderScratch::new().decode_jpeg_bytes(&bytes, EDITED_THUMB_MAX_EDGE)
        {
            let color = egui::ColorImage::from_rgba_unmultiplied(
                [img.width as usize, img.height as usize],
                &img.rgba,
            );
            let handle = win.ctx.load_texture(
                format!("edited-preview-{sk}"),
                color,
                egui::TextureOptions::LINEAR,
            );
            win.edited_preview_tex = Some((sk, handle, [img.width, img.height]));
        }
        let focused_pid = win.workspace.focused_pane_id;
        let focused_multi_items = win.resolve_multi_viewer_items(&self.snapshot, focused_pid);
        let (selected_items, selected_count, selected_total_bytes) = if focused_multi_items.len() >= 2 {
            let bytes = focused_multi_items
                .iter()
                .fold(0u64, |acc, it| acc.saturating_add(it.size));
            (focused_multi_items.clone(), focused_multi_items.len(), bytes)
        } else {
            let (c, b) = win.selected_count_and_bytes();
            // Cap cloned items for per-frame UI summaries so `⌘A` on 100k+ items stays 120 Hz.
            (win.selected_items_cloned_capped(2_048), c, b)
        };

        let tab_headers: Vec<chrome::TabHeader> =
            win.workspace.tab_headers_for_focused_pane_with_snapshot(&self.snapshot, &self.tr);
        let workspace_tree = win.workspace.to_tree_ui_with_snapshot(&self.snapshot, &self.tr);
        let multi_scopes = win.tab().multi_scopes.clone();

        let latest_histogram = win.layer.histogram_slot().latest();
        win.last_histogram_ptr = latest_histogram.as_ref().map_or(0, |h| Arc::as_ptr(h) as usize);
        win.last_viewer_image_size = win.layer.active_viewer_image_size();
        let latest_pointer_sample = if uses_gpu_viewer {
            win.layer.pointer_sample_slot().latest()
        } else {
            None
        };
        win.ui.diagnostics.hovered_zone = latest_pointer_sample.map(|s| s.zone);
        let pointer_rgb_zone = latest_pointer_sample.map(|s| {
            let srgb = [
                encode_display_scalar(s.rgb_linear[0]).clamp(0.0, 1.0),
                encode_display_scalar(s.rgb_linear[1]).clamp(0.0, 1.0),
                encode_display_scalar(s.rgb_linear[2]).clamp(0.0, 1.0),
            ];
            (srgb, s.zone)
        });

        let history_entries: std::rc::Rc<Vec<String>> = match win.active_edit.as_ref() {
            Some(e) => {
                let rev = e.history.revision();
                match &win.history_labels_cache {
                    Some((r, labels)) if *r == rev => labels.clone(),
                    _ => {
                        let labels = std::rc::Rc::new(e.history.step_labels());
                        win.history_labels_cache = Some((rev, labels.clone()));
                        labels
                    }
                }
            }
            None => std::rc::Rc::new(Vec::new()),
        };
        let history_cursor = win.active_edit.as_ref().map_or(0, |e| e.history.cursor());

        let scale_f32 = (win.window.scale_factor() as f32).max(1.0);
        let viewer_img_px = win.viewer_image_px();
        let viewer_zoom_pct = win.viewer_zoom_pct();

        let grid_tile = win.grid.tile_target() as f32;
        let video_state = win.video_player.as_ref().map(|(_, p)| p.state());
        let video_playing = video_state.map(|s| s.playing);
        let video_time = video_state.map(|s| (s.position_secs, s.duration_secs));
        let video_shuttle_rate = win.video_player.as_ref().map_or(0.0, |(_, p)| p.shuttle_rate());
        let log_label = win.log_profile_label();
        let can_undo_edit = win.active_edit.as_ref().is_some_and(|e| e.history.can_undo()) || !self.triage_undo.is_empty();
        let can_redo_edit = win.active_edit.as_ref().is_some_and(|e| e.history.can_redo()) || !self.triage_redo.is_empty();
        let selected_has_edit = win.active_edit.as_ref().is_some_and(|e| !e.recipe.is_visually_neutral());

        let is_raw_selected = win
            .selected
            .and_then(|i| win.items.get(i))
            .is_some_and(|i| i.kind == MediaKind::Raw);
        // Whether the picture carries colour comes from its own data (the RAW's sensor
        // layout, a finished picture's pixels), which the viewer reports once it has
        // decoded it. Until then the camera's name is the only hint there is, and so it
        // is while a RAW is shown through its companion JPEG: that JPEG may be the
        // camera's black-and-white rendering of a colour RAW.
        let is_monochrome_sensor = win.selected.and_then(|i| win.items.get(i)).is_some_and(|item| {
            win.layer.monochrome_slot().for_item(item.key, item.kind).unwrap_or_else(|| {
                item.camera_model.as_deref().is_some_and(|m| m.to_ascii_lowercase().contains("monochrom"))
            })
        });
        let as_shot_wb = win.layer.as_shot_wb_slot().get();

        // Multi-select tag counts & cached multi-select EXIF range summary.
        let multi_tag_counts = if selected_items.len() >= 2 {
            compute_multi_tag_counts(&self.snapshot, &selected_items)
        } else {
            Vec::new()
        };
        let snap_rev = library.revision();
        let multi_exif_summary = if selected_items.len() >= 2 {
            let sel_keys: Vec<i64> = selected_items.iter().map(|it| it.key).collect();
            let hit = win
                .cached_multi_exif
                .as_ref()
                .filter(|(k, r, _)| *r == snap_rev && *k == sel_keys)
                .and_then(|(_, _, sum)| sum.clone());
            if let Some(cached) = hit {
                Some(cached)
            } else {
                let computed = compute_multi_exif_summary(&library, &self.snapshot, &selected_items);
                win.cached_multi_exif = Some((sel_keys, snap_rev, computed.clone()));
                computed
            }
        } else {
            win.cached_multi_exif = None;
            None
        };
        // If PasteEditsSheet was opened directly via UI state toggle, seed 28-tool mask from copied recipe.
        let paste_was_open = win.ui.paste_sheet.open;
        if win.ui.smart_album_sheet.open {
            let pred_json = serde_json::to_string(&win.ui.smart_album_sheet.predicate).unwrap_or_default();
            let sig = (pred_json.clone(), snap_rev);
            if win.smart_album_count_sig.as_ref() != Some(&sig) {
                win.smart_album_count_sig = Some(sig);
                let pred = win.ui.smart_album_sheet.predicate.clone();
                let lib_bg = Arc::clone(&library);
                let proxy_bg = proxy_clone.clone();
                let _ = std::thread::Builder::new().name("mirume-smart-count".into()).spawn(move || {
                    let count = lib_bg.smart_album_match_count(&pred).ok();
                    let _ = proxy_bg.send_event(UserEvent::SmartAlbumCountReady {
                        window: id,
                        predicate_json: pred_json,
                        db_revision: snap_rev,
                        count,
                    });
                });
            }
        } else {
            win.smart_album_count_sig = None;
        }

        let initial_desired = win.desired_mode(roots.is_empty());
        let initial_pane_rects = win.pane_rects_pts.clone();
        win.sync_split_panes(
            &self.snapshot,
            snap_rev,
            &library,
            &ai_cache,
            &lut_resolver,
            &edited_thumbs,
            f64::from(scale_f32),
            &initial_pane_rects,
            initial_desired,
            want_hist_edit,
        );

        // Populate Wave-3 `WindowSnapshotExtra` before running chrome::show.
        // Only clone large snapshot-wide maps (`raw_jpg_paired_keys`, `smart_album_counts`,
        // `offline_roots`, `immich_albums`) when `applied_snapshot_gen` actually advances.
        if win.last_synced_snapshot_gen != cur_snap_gen {
            win.last_synced_snapshot_gen = cur_snap_gen;
            win.ui.extra.raw_jpg_paired_keys = self.snapshot.raw_jpg_paired_keys.clone();
            win.ui.extra.smart_album_counts = self.snapshot.smart_album_counts.clone();
            win.ui.extra.offline_roots = self.snapshot.offline_roots.clone();
            win.ui.extra.immich_albums = self.snapshot.immich_albums.clone();
        }
        win.ui.activity_sheet.entries = self.activities.clone();
        win.ui.extra.workspace_tree = workspace_tree;
        win.ui.extra.multi_scopes = multi_scopes;
        win.ui.extra.camera_cards = self.camera_cards_ui.clone();
        win.ui.extra.immich_connected = self.snapshot.immich_connected;
        win.ui.extra.immich_all_count = self.snapshot.immich_all_count;
        win.ui.extra.immich_bin_count = self.snapshot.immich_bin_count;
        win.ui.extra.foreign_xmp = win.foreign_xmp.clone();
        win.ui.extra.team_claim = self.team_claim.clone();
        win.ui.extra.film_luts = self.film_luts_ui.clone();
        win.ui.extra.user_luts = self.user_luts_ui.clone();
        win.ui.extra.pinned_luts = self.prefs.pinned_luts.iter().cloned().collect();
        win.ui.extra.film_lut_notes = self.film_lut_notes.clone();
        win.ui.extra.reference_looks = self.reference_looks_ui.clone();
        win.ui.extra.active_look_reference_name = win.active_look_profile.as_ref().map(|(n, _)| n.clone());
        win.ui.extra.has_faces = win.has_faces;
        win.ui.extra.detected_face_count = win.detected_face_count;
        win.ui.extra.reduce_transparency = reduce_transparency;
        win.ui.extra.reduce_motion = reduce_motion;
        win.ui.extra.project_name = self.project_name.clone();
        win.ui.extra.project_path = self.project_path.clone();
        win.ui.extra.recent_projects = self.recent_projects.clone();
        win.ui.extra.showing_jpeg_companion = win.showing_jpeg_companion;
        win.ui.extra.video_shuttle_rate = video_shuttle_rate;
        win.ui.extra.can_put_back_trash = self.can_put_back_trash || !self.trashed_items.is_empty();
        win.ui.extra.trashed_items = self.trashed_items.clone();
        let showing_os_trash = win.tab().scope == SidebarScope::OsTrash
            || win.workspace.leaf_ids().into_iter().any(|pid| {
                win.workspace
                    .pane_active_tab(pid)
                    .is_some_and(|(t, _)| t.scope == SidebarScope::OsTrash)
            });
        if showing_os_trash {
            let live_ids: HashSet<i64> = self.trashed_items.iter().map(|it| it.id).collect();
            win.trashed_thumb_textures.retain(|id, _| live_ids.contains(id));
            for (&tid, (w, h, rgba)) in &self.trashed_thumbs_rgba {
                if live_ids.contains(&tid) && !win.trashed_thumb_textures.contains_key(&tid) {
                    let color = egui::ColorImage::from_rgba_unmultiplied([*w as usize, *h as usize], rgba);
                    let handle = win.ctx.load_texture(
                        format!("trash-thumb-{tid}"),
                        color,
                        egui::TextureOptions::LINEAR,
                    );
                    win.trashed_thumb_textures.insert(tid, (handle, [*w, *h]));
                }
            }
            win.ui.extra.trashed_thumbs = win
                .trashed_thumb_textures
                .iter()
                .map(|(&tid, (h, _))| (tid, h.id()))
                .collect();
            win.ui.extra.trashed_thumb_sizes = win
                .trashed_thumb_textures
                .iter()
                .map(|(&tid, (_, sz))| (tid, *sz))
                .collect();
            if win.tab().scope == SidebarScope::OsTrash {
                win.ui.inspector_face = InspectorFace::Info;
            }
        } else if !win.trashed_thumb_textures.is_empty() || !win.ui.extra.trashed_thumbs.is_empty() {
            win.trashed_thumb_textures.clear();
            win.ui.extra.trashed_thumbs.clear();
            win.ui.extra.trashed_thumb_sizes.clear();
        }
        win.ui.extra.scanning_roots = self.scanning_roots.clone();
        win.ui.extra.as_shot_wb = as_shot_wb;
        win.ui.extra.is_raw_selected = is_raw_selected;
        win.ui.extra.is_monochrome_sensor = is_monochrome_sensor;
        win.ui.extra.pointer_rgb_zone = pointer_rgb_zone;
        win.ui.extra.edited_preview_tex = win
            .edited_preview_tex
            .as_ref()
            .filter(|(k, _, _)| selected_item_key == Some(*k))
            .map(|(k, h, sz)| (*k, h.id(), *sz));
        win.ui.extra.multi_tag_counts = multi_tag_counts;
        win.ui.extra.multi_exif_summary = multi_exif_summary;
        win.ui.extra.team_shared_roots = self.team_shared_roots.clone();
        win.ui.extra.team_people = self.team_people.clone();
        win.ui.extra.team_reviews = self.team_reviews.clone();
        win.ui.extra.team_scope_claims = self.team_scope_claims.clone();
        win.ui.extra.edit_mode_disabled = edit_disabled;
        win.ui.extra.focused_multi_viewer_items = focused_multi_items.clone();
        win.look_previews.poll_ready(&win.ctx);
        win.look_previews.write_to_extra(&mut win.ui.extra);

        #[cfg(target_os = "macos")]
        let leading_inset = mac::leading_inset(&win.window).unwrap_or(12.0);
        #[cfg(not(target_os = "macos"))]
        let leading_inset = 12.0f32;
        let full_screen = win.window.fullscreen().is_some();

        let repass_template = egui::RawInput {
            viewport_id: raw.viewport_id,
            viewports: raw.viewports.clone(),
            safe_area_insets: raw.safe_area_insets,
            screen_rect: raw.screen_rect,
            max_texture_side: raw.max_texture_side,
            time: raw.time,
            predicted_dt: raw.predicted_dt,
            focused: raw.focused,
            system_theme: raw.system_theme,
            ..Default::default()
        };
        let mut pass_raw = Some(raw);
        let first = !self.first_present;

        let mut merged_textures_delta = egui::TexturesDelta::default();
        let mut saved_actions: Vec<Action> = Vec::new();
        let mut saved_keys: Vec<CommandId> = Vec::new();
        let mut saved_preview_demand = mirume_ui::state::LazyPreviewDemand::default();
        let mut final_shapes: Vec<egui::epaint::ClippedShape> = Vec::new();
        let mut final_ppp = scale_f32;
        let mut final_glass = Vec::new();
        let mut final_gpu_magnifier: Option<ActiveMagnifierUi> = None;
        let mut final_desired = initial_desired;
        let mut final_pane_vps: Vec<PaneLayerViewport> = Vec::new();
        let mut final_split_rects: Option<(PxRect, PxRect)> = None;
        let mut final_content = PxRect::default();
        let mut final_pane_grids: HashMap<u64, Arc<mirume_grid::View>> = HashMap::new();
        let mut final_pane_viewers: HashMap<u64, mirume_viewer::ViewerView> = HashMap::new();

        for pass in 0..2 {
            let grid_snap = collect_grid_ui_snapshot(
                &win.grid,
                &win.items,
                &self.snapshot,
                Some(&edited_thumbs),
                win.ui.diagnostics.grid_show_original,
                grid_visible,
            );
            win.ui.extra.day_spans = grid_snap.day_spans.clone();
            win.ui.extra.grid_scroll_pts = grid_snap.grid_scroll_pts;

            let cur_ppp = if pass == 0 { scale_f32 } else { final_ppp };
            let viewer_visible_rect = win
                .viewer_rect_pts
                .or(win.content_rect_pts)
                .map(|rect| {
                    win.viewer
                        .visible_normalized_rect([rect.width() * cur_ppp, rect.height() * cur_ppp], viewer_img_px)
                })
                .unwrap_or([0.0, 0.0, 1.0, 1.0]);
            let viewer_image_rect = win.viewer_rect_pts.or(win.content_rect_pts).and_then(|vp_r| {
                if vp_r.width() < 1.0 || vp_r.height() < 1.0 {
                    return None;
                }
                let [rx, ry, rw, rh] =
                    win.viewer.canvas_image_rect([vp_r.width() * cur_ppp, vp_r.height() * cur_ppp], viewer_img_px);
                Some(egui::Rect::from_min_size(
                    egui::Pos2::new(vp_r.min.x + rx / cur_ppp, vp_r.min.y + ry / cur_ppp),
                    egui::Vec2::new((rw / cur_ppp).max(1.0), (rh / cur_ppp).max(1.0)),
                ))
            });
            win.ui.extra.viewer_image_rect = viewer_image_rect;

            let selected_item = win.selected.and_then(|i| win.items.get(i));
            let selected_exif = win.selected_meta.as_ref().and_then(|m| m.exif.as_ref());
            let selected_note = win.selected_meta.as_ref().and_then(|m| m.note.as_deref());
            let selected_tags: &[String] = win.selected_meta.as_ref().map_or(&[], |m| &m.tags);
            let selected_snapshots: &[SnapshotEntry] = win.selected_meta.as_ref().map_or(&[], |m| &m.snapshot_entries);
            let selected_copies: &[CopyEntry] = win.selected_meta.as_ref().map_or(&[], |m| &m.copy_entries);
            let active_copy_id = win.active_copy_id.as_deref();
            let active_recipe = win.active_edit.as_ref().map(|e| &e.recipe);
            win.ui.extra.portrait_sliders = active_recipe
                .map(|r| PortraitSliders::read_from_recipe(r, win.ui.selected_face_idx.map(|i| i as i32)))
                .unwrap_or_default();

            let updater_state = self.updater.state();
            win.ui.update_ui = updater_state.to_ui_state(win.ui.update_ui.dialog_open);
            let active_tab = win.workspace.active_tab();
            let frame = chrome::Frame {
                tr: &self.tr,
                palette: &self.palette,
                roots,
                sidebar_data,
                scope: &active_tab.scope,
                filter: &active_tab.filter,
                tabs: &tab_headers,
                items: &win.items,
                total_items: win.items.len(),
                selected_index: win.selected,
                selected_count,
                selected_total_bytes,
                selected_items: &selected_items,
                selected_item,
                selected_exif,
                selected_note,
                selected_tags,
                selected_snapshots,
                selected_copies,
                active_copy_id,
                styles,
                has_copied_recipe,
                history_entries: &history_entries,
                history_cursor,
                viewing,
                split_active,
                last_scan,
                progress: progress_owned.as_deref(),
                grid_headers: &grid_snap.grid_headers,
                visible_tiles: &grid_snap.visible_tiles,
                day_bands: &grid_snap.day_bands,
                grid_visible_fraction: grid_snap.grid_visible_fraction,
                grid_tile,
                grid_scroll_fraction: grid_snap.grid_scroll_fraction,
                grid_date_range: grid_snap.grid_date_range,
                filmstrip_thumbs: &win.filmstrip_thumbs.ids,
                filmstrip_thumb_sizes: &win.filmstrip_thumbs.sizes,
                viewer_zoom_pct,
                viewer_visible_rect,
                compare: win.compare,
                surround_bg: win.surround_bg,
                histogram: latest_histogram.as_ref(),
                video_playing,
                video_time,
                video_muted: win.video_muted,
                video_volume: win.video_volume,
                log_label,
                recipe: active_recipe,
                can_undo_edit,
                can_redo_edit,
                full_screen,
                mac: cfg!(target_os = "macos"),
                leading_inset,
                surface: &win.surface_label,
                headroom: win.headroom,
                fps: win.fps,
                cache_bytes,
                team_status: Some(team_status),
                updates_available: updater_state.available,
                app_version: &updater_state.version_description,
                settings: self.settings,
            };

            let mut output = chrome::Output::default();
            let mut pass_keys = Vec::new();
            let ui_state = &mut win.ui;
            let raw_input = pass_raw.take().unwrap_or_else(|| repass_template.clone());
            let compare_active = win.compare != CompareChoice::Off;
            let mut full = win.ctx.run_ui(raw_input, |ui| {
                if pass == 0 {
                    pass_keys = mirume_ui::shortcuts::collect_with_context(
                        ui.ctx(),
                        cfg!(target_os = "macos"),
                        mirume_ui::shortcuts::ShortcutContext {
                            viewer: focused_is_viewing || ui_state.force_viewer,
                            is_video: video_playing.is_some(),
                            focus_mode: ui_state.focus_mode,
                            has_active_overlay: ui_state.overlay_tool != OverlayTool::None,
                            selected_has_edit,
                            modal_open: ui_state.has_open_modal(),
                            compare_active,
                            brush_tool_active: matches!(
                                ui_state.overlay_tool,
                                OverlayTool::MaskBrush | OverlayTool::Heal | OverlayTool::Clone
                            ),
                            has_active_layer: ui_state.active_layer_idx.is_some(),
                            edit_disabled,
                        },
                    );
                }
                output = chrome::show(ui, ui_state, frame);
            });

            merged_textures_delta.append(std::mem::take(&mut full.textures_delta));
            win.state.handle_platform_output(&win.window, full.platform_output);
            if let Some(vp) = full.viewport_output.get(&egui::ViewportId::ROOT) {
                if vp.repaint_delay.is_zero() {
                    win.dirty = true;
                } else if vp.repaint_delay < Duration::from_secs(3600) {
                    if std::env::var_os("MIRUME_DEBUG_REPAINT").is_some() {
                        eprintln!("egui asks for a repaint in {:?}", vp.repaint_delay);
                    }
                    win.next_repaint = Some(Instant::now() + vp.repaint_delay);
                }
            }

            if pass == 0 {
                saved_actions = std::mem::take(&mut output.actions);
                saved_keys = pass_keys;
                saved_preview_demand = std::mem::take(&mut output.preview_demand);
                if !paste_was_open
                    && win.ui.paste_sheet.open
                    && let Some(copied) = &self.copied_recipe
                {
                    win.ui.paste_sheet = PasteEditsState::from_copied_recipe(copied);
                }
                if let Some(origin) = win.ui.grid_marquee_origin {
                    if win.marquee_base_selection.as_ref().is_none_or(|(o, _, _)| *o != origin) {
                        win.marquee_base_selection = Some((origin, win.grid.scroll(), win.grid.selection().clone()));
                    }
                } else {
                    win.marquee_base_selection = None;
                }
                if std::env::var_os("MIRUME_DEBUG_REPAINT").is_some() {
                    let causes = win.ctx.repaint_causes();
                    if !causes.is_empty() {
                        let (t, dt, udt) = win.ctx.input(|i| (i.time, i.stable_dt, i.unstable_dt));
                        eprintln!("repaint t={t:.4} stable_dt={dt:.5} unstable_dt={udt:.5} causes: {causes:?}");
                    }
                }
                if first {
                    trace(self.started, "egui run");
                }
                #[cfg(target_os = "macos")]
                {
                    let target_alpha = if win.ui.focus_mode {
                        let near_controls = win
                            .ui
                            .viewer_last_pointer
                            .is_some_and(|p| p.x <= 112.0 && p.y <= 52.0);
                        let recent = win
                            .ui
                            .viewer_chrome_last_active
                            .is_some_and(|t| t.elapsed() < Duration::from_millis(2400));
                        if near_controls || recent { 1.0 } else { 0.0 }
                    } else {
                        1.0
                    };
                    if (target_alpha - win.last_traffic_lights_alpha).abs() > 0.02 {
                        mac::set_traffic_lights_alpha(&win.window, target_alpha);
                        win.last_traffic_lights_alpha = target_alpha;
                    }
                    if std::env::var_os("MIRUME_NO_VIBRANCY").is_none() {
                        let want_sb = !win.ui.focus_mode && win.ui.sidebar;
                        let sb_t = win
                            .ctx
                            .animate_bool_with_time(egui::Id::unique("sidebar-panel-slide"), want_sb, 0.20);
                        mac::sync_sidebar_vibrancy_frame(
                            &win.window,
                            self.settings.liquid_glass_transparency,
                            win.ui.sidebar_width * sb_t,
                        );
                    }
                }
            }

            let ppp = full.pixels_per_point;
            final_ppp = ppp;
            final_shapes = full.shapes;
            final_glass = std::mem::take(&mut output.glass_primitives);
            final_gpu_magnifier = output.gpu_magnifier.take();

            let grid_before = (win.grid.params(), win.grid.scroll());
            win.pane_rects_pts = output.panes.iter().map(|p| (p.pane_id, p.kind, p.rect)).collect();
            let pane_vps: Vec<PaneLayerViewport> = output
                .panes
                .iter()
                .map(|p| PaneLayerViewport {
                    pane_id: p.pane_id,
                    is_viewer: p.kind == PaneContentKind::Viewer,
                    rect: rect_to_px(p.rect, ppp),
                })
                .collect();
            win.content_rect_pts = output.content;
            let desired = win.desired_mode(roots.is_empty());

            win.grid.set_show_original(win.ui.diagnostics.grid_show_original);
            win.grid.set_paired_items_arc(Arc::clone(&self.snapshot.raw_jpg_paired_arc));
            win.grid.set_copy_rail_roles_arc(Arc::clone(&win.visible_rail_roles_grid));

            let split_rects_pts = match (output.content, output.split_secondary) {
                (Some(l), Some(r)) => Some((l, r)),
                _ if output.panes.len() >= 2 => {
                    let grid_r = output
                        .panes
                        .iter()
                        .find(|p| p.kind == PaneContentKind::Grid)
                        .map(|p| p.rect)
                        .unwrap_or(output.panes[0].rect);
                    let viewer_r = output
                        .panes
                        .iter()
                        .find(|p| p.kind == PaneContentKind::Viewer)
                        .map(|p| p.rect)
                        .unwrap_or(output.panes[1].rect);
                    Some((grid_r, viewer_r))
                }
                _ => None,
            };
            let mut split_rects_px = None;
            let content = if desired == ActiveMode::Split && output.panes.len() >= 2 {
                win.viewer_rect_pts = output
                    .panes
                    .iter()
                    .find(|p| p.focused && p.kind == PaneContentKind::Viewer)
                    .or_else(|| output.panes.iter().find(|p| p.kind == PaneContentKind::Viewer))
                    .map(|p| p.rect);
                if let Some(fg) = output
                    .panes
                    .iter()
                    .find(|p| p.focused && p.kind == PaneContentKind::Grid)
                {
                    win.last_grid_rect_pts = Some(fg.rect);
                    win.grid.set_viewport(fg.rect.width() as f64, fg.rect.height() as f64, f64::from(ppp));
                }
                if let Some((l, r)) = split_rects_pts {
                    split_rects_px = Some((rect_to_px(l, ppp), rect_to_px(r, ppp)));
                }
                let mut union_all = rect_to_px(output.panes[0].rect, ppp);
                for p in &output.panes[1..] {
                    union_all = union_px(union_all, rect_to_px(p.rect, ppp));
                }
                union_all
            } else if desired == ActiveMode::Split
                && let Some((left_r, right_r)) = split_rects_pts
            {
                win.viewer_rect_pts = Some(right_r);
                win.last_grid_rect_pts = Some(left_r);
                win.grid.set_viewport(left_r.width() as f64, left_r.height() as f64, f64::from(ppp));
                let left_px = rect_to_px(left_r, ppp);
                let right_px = rect_to_px(right_r, ppp);
                split_rects_px = Some((left_px, right_px));
                union_px(left_px, right_px)
            } else {
                win.viewer_rect_pts = output.content;
                if let Some(rect) = output.content {
                    if desired == ActiveMode::Grid {
                        win.last_grid_rect_pts = Some(rect);
                        win.grid.set_viewport(rect.width() as f64, rect.height() as f64, f64::from(ppp));
                    }
                    rect_to_px(rect, ppp)
                } else {
                    PxRect::default()
                }
            };

            let mut reveal_ran = false;
            if pass == 0
                && desired == ActiveMode::Grid
                && let Some(pt) = win.pending_transition.as_ref()
                && pt.direction == TransitionDirection::ViewerToGrid
            {
                win.grid.reveal(pt.item_index as u32);
                reveal_ran = true;
            }

            let exact_img_rect = win.viewer_rect_pts.or(win.content_rect_pts).and_then(|vp_r| {
                if vp_r.width() < 1.0 || vp_r.height() < 1.0 {
                    return None;
                }
                let [rx, ry, rw, rh] =
                    win.viewer.canvas_image_rect([vp_r.width() * ppp, vp_r.height() * ppp], viewer_img_px);
                Some(egui::Rect::from_min_size(
                    egui::Pos2::new(vp_r.min.x + rx / ppp, vp_r.min.y + ry / ppp),
                    egui::Vec2::new((rw / ppp).max(1.0), (rh / ppp).max(1.0)),
                ))
            });
            win.ui.extra.viewer_image_rect = exact_img_rect;

            let live_crop_editing = win.ui.overlay_tool == OverlayTool::Crop || win.ui.straighten_dragging;
            if win.viewer.crop_editing() != live_crop_editing {
                win.viewer.set_crop_editing(live_crop_editing);
                win.dirty = true;
            }
            win.viewer.set_diagnostics(ViewerDiagnostics {
                focus_peaking: win.ui.diagnostics.focus_peaking,
                focus_peaking_strength: win.ui.diagnostics.peaking_strength_f32(),
                clipping_warning: win.ui.diagnostics.clipping_warnings,
                active_zones_mask: win.ui.diagnostics.effective_zones_mask(),
                pixel_grid: true,
                loupe_enabled: win.ui.diagnostics.loupe_100,
                loupe_size_px: 220.0 * ppp,
            });
            let pointer_uv = win.ui.viewer_last_pointer.and_then(|pos| {
                let img_r = exact_img_rect?;
                if !img_r.contains(pos) || img_r.width() < 1.0 || img_r.height() < 1.0 {
                    return None;
                }
                Some([
                    ((pos.x - img_r.min.x) / img_r.width()).clamp(0.0, 1.0),
                    ((pos.y - img_r.min.y) / img_r.height()).clamp(0.0, 1.0),
                ])
            });
            win.viewer.set_active_layer_index(win.ui.active_layer_idx);
            let (overlay_layer, overlay_style, overlay_alpha) = resolve_gpu_mask_overlay(&win.ui);
            win.viewer.set_mask_overlay_layer(overlay_layer);
            win.viewer.set_mask_overlay_style(overlay_style, overlay_alpha);
            win.viewer.set_pointer_uv(pointer_uv);
            let (focused_multi_gpu, focused_multi_edited): (Vec<ViewerItem>, HashSet<i64>) =
                if focused_multi_items.len() >= 2 {
                    let mut v_items = Vec::with_capacity(focused_multi_items.len());
                    let mut edited = HashSet::new();
                    for it in &focused_multi_items {
                        let use_comp =
                            win.showing_jpeg_companion && self.snapshot.raw_to_jpeg_companion.contains_key(&it.key);
                        v_items.push(win.viewer_item_for_session(&self.snapshot, it, use_comp));
                        if it.has_edit {
                            edited.insert(it.key);
                        }
                    }
                    (v_items, edited)
                } else {
                    (Vec::new(), HashSet::new())
                };
            let focused_multi_scroll_px =
                win.ui.viewer_multi_scroll_pts.get(&focused_pid).copied().unwrap_or(0.0) * ppp;
            win.viewer.set_multi_items(Arc::new(focused_multi_gpu));
            win.viewer.set_multi_edited_ids(Arc::new(focused_multi_edited));
            win.viewer.set_multi_layout_px(
                MULTI_PAD_TOP_PTS * ppp,
                MULTI_PAD_BOTTOM_PTS * ppp,
                MULTI_PAD_SIDE_PTS * ppp,
                MULTI_GAP_PTS * ppp,
                MULTI_MIN_CELL_PTS * ppp,
            );
            win.viewer.set_multi_scroll_px(focused_multi_scroll_px);

            let pane_rects_now = win.pane_rects_pts.clone();
            let (pg, pv, sec_changed) = win.sync_split_panes(
                &self.snapshot,
                snap_rev,
                &library,
                &ai_cache,
                &lut_resolver,
                &edited_thumbs,
                f64::from(ppp),
                &pane_rects_now,
                desired,
                want_hist_edit,
            );

            final_desired = desired;
            final_pane_vps = pane_vps;
            final_split_rects = split_rects_px;
            final_content = content;
            final_pane_grids = pg;
            final_pane_viewers = pv;

            if pass == 0 {
                let need_repass =
                    (win.grid.params(), win.grid.scroll()) != grid_before || sec_changed || desired != initial_desired || reveal_ran;
                if !need_repass {
                    break;
                }
            } else {
                break;
            }
        }

        let staged_grid_view = win.grid.stage_view();
        let staged_viewer_view = win.viewer.stage_view();
        if final_desired == ActiveMode::Split && !final_pane_vps.is_empty() {
            let focused_pid = win.workspace.focused_pane_id;
            for pv in &final_pane_vps {
                if pv.pane_id == focused_pid {
                    if pv.is_viewer {
                        let v = staged_viewer_view
                            .as_deref()
                            .cloned()
                            .or_else(|| win.viewer.view_slot().latest().map(|v| (*v).clone()))
                            .unwrap_or_else(|| win.viewer.view());
                        final_pane_viewers.insert(focused_pid, v);
                    } else {
                        let v = staged_grid_view
                            .clone()
                            .or_else(|| win.grid.view_slot().latest())
                            .unwrap_or_else(|| Arc::new(win.grid.view()));
                        final_pane_grids.insert(focused_pid, v);
                    }
                }
            }
        }

        let transition_commit = match win.pending_transition.take() {
            Some(pt) if pt.direction == TransitionDirection::GridToViewer && final_desired == ActiveMode::Viewer => {
                let viewer_vp = win
                    .viewer_rect_pts
                    .or(win.content_rect_pts)
                    .map(|r| viewport_px_rect(r, final_ppp));
                if let (Some(from_rect_px), Some(grid_viewport_px), Some(viewer_viewport_px)) =
                    (pt.from_rect_px, pt.grid_viewport_px, viewer_vp)
                {
                    TransitionCommit::Start(ModeTransition {
                        direction: TransitionDirection::GridToViewer,
                        from_rect_px,
                        grid_viewport_px,
                        viewer_viewport_px,
                        item_id: pt.item_id,
                        duration_secs: 0.16,
                    })
                } else {
                    TransitionCommit::Keep
                }
            }
            Some(pt) if pt.direction == TransitionDirection::ViewerToGrid && final_desired == ActiveMode::Grid => {
                let grid_r_opt = win.last_grid_rect_pts.or(win.content_rect_pts);
                let from_rect_px = grid_r_opt.and_then(|r| {
                    grid_tile_image_rect_px(win, pt.item_index, &self.snapshot, Some(&edited_thumbs), r, final_ppp)
                });
                let grid_viewport_px = grid_r_opt.map(|r| viewport_px_rect(r, final_ppp));
                if let (Some(from_rect_px), Some(grid_viewport_px), Some(viewer_viewport_px)) =
                    (from_rect_px, grid_viewport_px, pt.viewer_viewport_px)
                {
                    TransitionCommit::Start(ModeTransition {
                        direction: TransitionDirection::ViewerToGrid,
                        from_rect_px,
                        grid_viewport_px,
                        viewer_viewport_px,
                        item_id: pt.item_id,
                        duration_secs: 0.16,
                    })
                } else {
                    TransitionCommit::Keep
                }
            }
            Some(_) => TransitionCommit::Cancel,
            None => TransitionCommit::Keep,
        };

        let magnifier_commit = Some(final_gpu_magnifier.map(|m| magnifier_ui_to_request(m, final_ppp)));
        let layer_commit = LayerFrameCommit {
            mode: final_desired,
            split_rects: final_split_rects,
            pane_viewports: final_pane_vps,
            pane_grid_views: final_pane_grids,
            pane_viewer_views: final_pane_viewers,
            transition: transition_commit,
            magnifier: magnifier_commit,
        };

        // Strictly lazy Develop preview reconciliation: drops all textures immediately when
        // `saved_preview_demand.is_empty()`, otherwise debounces 180 ms on recipe edits and
        // dispatches only visibly demanded B&W styles / B&W film stocks / visible LUTs.
        {
            let selected_photo = win
                .selected
                .and_then(|i| win.items.get(i))
                .filter(|it| it.kind != MediaKind::Video);
            let selected_master_key = selected_photo.map(|it| self.snapshot.master_file_key(it.key));
            let source_long_edge = selected_photo
                .and_then(|it| it.pixel_size)
                .map(|(w, h)| w.max(h))
                .filter(|&d| d > 0)
                .unwrap_or(2400);
            let base_recipe = win.active_edit.as_ref().map(|e| &e.recipe);
            let mut lut_names: HashMap<String, String> = HashMap::new();
            if !saved_preview_demand.visible_lut_ids.is_empty() {
                for l in self.film_luts_ui.iter().chain(self.user_luts_ui.iter()) {
                    lut_names.insert(l.id.clone(), l.name.clone());
                }
            }
            let resolver_dyn: Arc<dyn LutResolver> = Arc::clone(&self.lut_resolver) as Arc<dyn LutResolver>;
            let proxy = self.proxy.clone();
            if let Some(delay) = win.look_previews.reconcile(
                &win.ctx,
                &saved_preview_demand,
                selected_master_key,
                base_recipe,
                is_monochrome_sensor,
                as_shot_wb,
                source_long_edge,
                win.last_preview_dragging,
                &self.thumbs,
                &resolver_dyn,
                &lut_names,
                move || {
                    let _ = proxy.send_event(UserEvent::LookPreviewsReady);
                },
            ) {
                let soon = Instant::now() + delay;
                win.next_repaint = Some(win.next_repaint.map_or(soon, |prev| prev.min(soon)));
            }
        }

        // Render the chrome into its texture, at the window's current size.
        let size = win.window.inner_size();
        let (w, h) = (size.width.max(1), size.height.max(1));
        if win.chrome.as_ref().is_none_or(|c| c.size != (w, h)) {
            let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("chrome"),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: CHROME_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let view = Arc::new(texture.create_view(&wgpu::TextureViewDescriptor::default()));
            win.chrome = Some(ChromeTarget { _texture: texture, view, size: (w, h) });
        }
        let target = win.chrome.as_ref()?.view.clone();
        let jobs = win.ctx.tessellate(final_shapes, final_ppp);
        let screen = egui_wgpu::ScreenDescriptor { size_in_pixels: [w, h], pixels_per_point: final_ppp };
        for (tid, deltas) in &merged_textures_delta.set {
            for delta in deltas {
                win.egui.update_texture(&gpu.device, &gpu.queue, *tid, delta);
            }
        }
        let mut enc = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("chrome") });
        let mut buffers = win.egui.update_buffers(&gpu.device, &gpu.queue, &mut enc, &jobs, &screen);
        {
            let mut pass = enc
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("chrome"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &target,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                    })],
                    ..Default::default()
                })
                .forget_lifetime();
            win.egui.render(&mut pass, &jobs, &screen);
        }
        for tid in &merged_textures_delta.free {
            win.egui.free_texture(tid);
        }
        buffers.push(enc.finish());
        gpu.queue.submit(buffers);

        if !self.first_present {
            trace(self.started, "chrome rendered");
        }
        win.renderer.set_liquid_glass(
            LiquidGlassConfig {
                enabled: self.settings.liquid_glass_transparency,
                reduce_transparency: win.ui.extra.reduce_transparency,
                scale_factor: final_ppp,
            },
            final_glass,
        );
        let layer_handle_commit = win.layer.clone();
        let grid_slot = win.grid.view_slot();
        let viewer_slot = win.viewer.view_slot();
        let ticket = win.renderer.update_with_sync(
            FrameUpdate { size: Some((w, h)), chrome: Some(target), content: Some(final_content) },
            move || {
                if let Some(gv) = staged_grid_view {
                    grid_slot.publish(gv);
                }
                if let Some(vv) = staged_viewer_view {
                    viewer_slot.publish(vv);
                }
                layer_handle_commit.apply_commit(layer_commit);
            },
        );
        win.last_ticket = ticket;
        if win.ui.animate_overlay {
            win.dirty = true;
        } else if win.video_player.as_ref().is_some_and(|(_, p)| p.is_playing()) {
            let soon = Instant::now() + Duration::from_millis(100);
            win.next_repaint = Some(win.next_repaint.map_or(soon, |prev| prev.min(soon)));
        }
        win.chrome_ms.push(t0.elapsed().as_secs_f32() * 1000.0);
        if win.chrome_ms.len() > 100_000 {
            win.chrome_ms.drain(..50_000);
        }
        #[cfg(target_os = "macos")]
        if self.focused == Some(id) {
            self.sync_menu_state();
        }
        self.sync_viewport_thumbnails(false);
        Some((ticket, saved_actions, saved_keys))
    }


    #[cfg(target_os = "macos")]
    pub(crate) fn sync_menu_state(&self) {
        let Some(menu) = &self.menu else { return };
        let win = self.focused.and_then(|id| self.windows.get(&id));
        let text_focus = win.is_some_and(|w| w.ctx.egui_wants_keyboard_input());
        let has_selection = win.is_some_and(|w| !w.grid.selection().is_empty() || w.selected.is_some());
        let selected_item = win.and_then(|w| w.selected.and_then(|i| w.items.get(i)));
        let in_viewer = win.is_some_and(|w| w.is_viewing() || w.is_split());
        let is_video = selected_item.is_some_and(|it| it.kind == MediaKind::Video);
        let can_undo_edit = text_focus
            || win.is_some_and(|w| w.active_edit.as_ref().is_some_and(|e| e.history.can_undo()))
            || !self.triage_undo.is_empty();
        let can_redo_edit = text_focus
            || win.is_some_and(|w| w.active_edit.as_ref().is_some_and(|e| e.history.can_redo()))
            || !self.triage_redo.is_empty();
        let can_paste_develop = self.copied_recipe.is_some() && has_selection;
        let can_reopen_tab = win.is_some_and(|w| w.workspace.can_reopen_closed_tab());
        let selected_has_edit =
            win.is_some_and(|w| w.active_edit.as_ref().is_some_and(|e| !e.recipe.is_visually_neutral()));
        let edit_disabled = win.is_some_and(Win::is_edit_mode_disabled);
        menu.release_modal(win.is_some_and(|w| w.ui.blocks_commands()));

        menu.set_command_enabled(catalog::EDIT_UNDO, can_undo_edit);
        menu.set_command_enabled(catalog::EDIT_REDO, can_redo_edit);
        menu.set_command_enabled(catalog::DEVELOP_PASTE, can_paste_develop);
        menu.set_command_enabled(catalog::DEVELOP_PASTE_SELECTIVE, can_paste_develop);
        menu.set_command_enabled(catalog::VIEW_TOGGLE_EDIT, !edit_disabled);
        menu.set_command_enabled(catalog::VIEW_TOGGLE_COMPARE, !edit_disabled);
        menu.set_command_enabled(catalog::VIEW_BEFORE_TOGGLE, !edit_disabled);
        menu.set_command_enabled(catalog::VIEW_FOCUS_PEAKING, in_viewer && !edit_disabled);
        menu.set_command_enabled(catalog::VIEW_CLIPPING_WARNING, in_viewer && !edit_disabled);
        menu.set_command_enabled(catalog::VIEW_SURROUND_CYCLE, in_viewer);
        menu.set_command_enabled(catalog::VIEW_CYCLE_LOG, in_viewer && is_video);
        for cmd in [
            catalog::DEVELOP_AUTO_LIGHT,
            catalog::DEVELOP_AUTO_WB,
            catalog::DEVELOP_AUTO_STRAIGHTEN,
            catalog::DEVELOP_EXPORT_LUT,
        ] {
            menu.set_command_enabled(cmd, has_selection && !edit_disabled);
        }
        for cmd in [
            catalog::DEVELOP_COPY,
            catalog::DEVELOP_SYNC_SELECTED,
            catalog::DEVELOP_EXPORT_SHEET,
            catalog::ITEM_RATE,
            catalog::ITEM_LABEL,
            catalog::ITEM_REJECT,
            catalog::ITEM_BIN,
            catalog::COPY_CREATE,
            catalog::ITEM_NOTE_POPOVER,
            catalog::EDIT_COPY_FILENAME,
            catalog::EDIT_COPY_PATH,
        ] {
            menu.set_command_enabled(cmd, has_selection);
        }
        menu.set_command_enabled(catalog::APP_CHECK_UPDATES, self.updater.state().can_check);
        menu.set_command_enabled(catalog::DEVELOP_RESET, selected_has_edit && !edit_disabled);
        menu.set_command_enabled(catalog::TAB_REOPEN, can_reopen_tab);
        // A sheet or confirmation owns the window: grey out everything except
        // close/cancel, quit, settings and text editing. (Re-run on every
        // frame, so it also re-enables the items once the sheet closes.)
        let modal = win.is_some_and(|w| w.ui.blocks_commands());
        // Clipboard/select-all items stay enabled (re-enabling them when a sheet's
        // field gains focus would need extra state); dispatch drops them when no
        // text field has focus. Undo/Redo are recomputed above every frame.
        menu.block_for_modal(modal, |cmd| {
            command_allowed_under_modal(cmd, text_focus || !matches!(cmd, catalog::EDIT_UNDO | catalog::EDIT_REDO))
        });
    }


    pub(crate) fn submit_live_preview_for_window(&mut self, id: WindowId) {
        let Some(win) = self.windows.get_mut(&id) else { return };
        let Some(edit) = &win.active_edit else { return };
        let uses_gpu_viewer = win.uses_gpu_viewer_for_selected();
        let split_active = win.is_split() && !win.ui.focus_mode;
        let navigator_visible =
            win.ui.inspector && win.ui.inspector_face == InspectorFace::Edit && win.ui.navigator_open;
        let filmstrip_visible = win.ui.filmstrip_pinned || win.ui.filmstrip_peeked;
        let compute_histogram = !uses_gpu_viewer
            && win.ui.inspector
            && win.ui.inspector_face == InspectorFace::Edit
            && !win.is_edit_mode_disabled();
        let useful = !uses_gpu_viewer || split_active || navigator_visible || filmstrip_visible || compute_histogram;
        if !useful {
            return;
        }
        let is_raw = win
            .selected
            .and_then(|i| win.items.get(i))
            .is_some_and(|it| it.kind == MediaKind::Raw);
        let as_shot_wb = win.layer.as_shot_wb_slot().get();
        let ext = (!win.external_masks.faces.is_empty()
            || win.external_masks.subject.is_some()
            || win.external_masks.people.is_some()
            || !win.external_masks.selections.is_empty())
        .then(|| Arc::new(win.external_masks.clone()));
        let item_key = edit.item_key;
        let master_key = edit.file_key;
        let recipe = edit.recipe.clone();
        let recipe_hash = recipe.content_hash();
        if compute_histogram {
            win.pending_grid_hist_sig = Some((item_key, recipe_hash.clone()));
        }
        let (source_path, source_size, source_modified) = self
            .snapshot
            .item_by_key(master_key)
            .map(|it| (Some(it.path.clone()), it.size, it.modified_secs))
            .unwrap_or((None, 0, None));
        self.latest_requested_edited_hash.insert(item_key, recipe_hash);
        self.live_thumb_worker.submit(LiveThumbJob {
            item_key,
            master_key,
            source_path,
            source_size,
            source_modified,
            recipe,
            lut_resolver: Arc::clone(&self.lut_resolver),
            external_masks: ext,
            is_raw,
            as_shot_wb,
            compute_histogram,
            persist_to_disk: false,
        });
    }

}
