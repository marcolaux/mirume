use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;
use mirume_core::{CommandId, Scope, catalog};
use mirume_develop::EditRecipe;
use mirume_ui::chrome::{Action, ActivityEntryUi, CompareChoice, FocusDirection, InspectorFace, KeyboardFocusArea, MaskPreviewMode, OverlayTool, PasteEditsState, Settings, WorkspaceSplitAxis};
use mirume_ui::i18n::Language;
use winit::event_loop::ActiveEventLoop;
use winit::window::WindowId;

use crate::{App, BenchMode};
use crate::wave3_actions::cancel_token;
use crate::window::Win;
use crate::window::helpers::command_allowed_under_modal;
use crate::events::{ProgressState, UserEvent};
#[cfg(target_os = "macos")]
use crate::mac;
use crate::pct;
use crate::process_cpu_seconds;

impl App {
    pub(crate) fn language(&self) -> Language {
        self.settings.language.unwrap_or_else(Language::from_system)
    }


    pub(crate) fn progress_text(&self) -> Option<String> {
        if self.loading_initial_snapshot {
            return Some("Opening library…".to_owned());
        }
        if let Some(p) = self.progress.as_ref() {
            return match p {
                ProgressState::Scanning => Some(self.tr.t("status-scanning")),
                ProgressState::Thumbnails { done, total } => Some(self.tr.t_args(
                    "status-thumbnails",
                    &[("done", (*done).into()), ("total", (*total).into())],
                )),
            };
        }
        self.viewport_thumb_progress.map(|p| {
            self.tr.t_args(
                "status-thumbnails",
                &[("done", p.done.into()), ("total", p.total.into())],
            )
        })
    }


    pub(crate) fn begin_activity(&mut self, title: impl Into<String>, detail: impl Into<String>, cancellable: bool) -> (u64, Arc<AtomicBool>) {
        let id = self.next_activity_id;
        self.next_activity_id += 1;
        let token = cancel_token();
        self.activities.push(ActivityEntryUi {
            id,
            title: title.into(),
            detail: detail.into(),
            fraction: Some(0.0),
            cancellable,
            finished: false,
        });
        if self.activities.len() > 24 {
            let excess = self.activities.len() - 24;
            self.activities.drain(..excess);
        }
        if cancellable {
            self.activity_cancellers.insert(id, Arc::clone(&token));
        }
        self.mark_all_dirty();
        (id, token)
    }


    pub(crate) fn update_activity(
        &mut self,
        id: u64,
        title: Option<String>,
        detail: String,
        fraction: Option<f32>,
        finished: bool,
    ) {
        if let Some(entry) = self.activities.iter_mut().find(|e| e.id == id) {
            if let Some(t) = title {
                entry.title = t;
            }
            entry.detail = detail;
            entry.fraction = fraction;
            entry.finished = finished;
            if finished {
                entry.cancellable = false;
            }
        } else {
            self.activities.push(ActivityEntryUi {
                id,
                title: title.unwrap_or_else(|| "Task".to_owned()),
                detail,
                fraction,
                cancellable: !finished,
                finished,
            });
        }
        if finished {
            self.activity_cancellers.remove(&id);
        }
        self.mark_all_dirty();
    }


    pub(crate) fn dispatch(&mut self, event_loop: &ActiveEventLoop, window: Option<WindowId>, id: CommandId, args: Vec<String>) {
        let Some(spec) = self.registry.spec(id.0).copied() else { return };
        // Menu accelerators arrive without a window. When the Settings window is
        // key, text-editing commands belong to *its* focused field, and library
        // commands must not leak through to the window behind it.
        let settings_key = window.is_none() && self.settings_window.as_ref().is_some_and(|sw| sw.window.has_focus());
        if settings_key && !matches!(id, catalog::APP_QUIT | catalog::APP_SETTINGS | catalog::WINDOW_CLOSE | catalog::WINDOW_NEW)
        {
            self.dispatch_to_settings_window(id);
            return;
        }
        let target = window.or(self.focused).filter(|w| self.windows.contains_key(w));
        // While a sheet or confirmation is open only close/cancel, quit and
        // text editing make sense; everything else is ignored.
        if window.is_none()
            && target.and_then(|t| self.windows.get(&t)).is_some_and(|w| {
                w.ui.blocks_commands() && !command_allowed_under_modal(id, w.ctx.egui_wants_keyboard_input())
            })
        {
            return;
        }
        let edit_disabled = target
            .and_then(|t| self.windows.get(&t))
            .is_some_and(Win::is_edit_mode_disabled);
        if edit_disabled
            && matches!(
                id,
                catalog::VIEW_TOGGLE_EDIT
                    | catalog::TOOL_CROP
                    | catalog::TOOL_BRUSH
                    | catalog::TOOL_HEAL
                    | catalog::DEVELOP_AUTO_LIGHT
                    | catalog::DEVELOP_AUTO_WB
                    | catalog::DEVELOP_AUTO_STRAIGHTEN
                    | catalog::DEVELOP_RESET
                    | catalog::VIEW_BEFORE_TOGGLE
                    | catalog::VIEW_TOGGLE_COMPARE
            )
        {
            return;
        }
        if spec.scope == Scope::Session {
            self.session_command(target, id, args);
            return;
        }
        match id {
            catalog::APP_QUIT => {
                self.save_prefs_from_focused(true);
                self.flush_pending_xmp_edits();
                self.close_settings_window();
                for (_, mut win) in self.windows.drain() {
                    win.renderer.stop();
                }
                event_loop.exit();
            }
            catalog::APP_SETTINGS => {
                self.open_or_focus_settings_window(event_loop);
            }
            catalog::APP_CHECK_UPDATES => {
                if self.updater.check_for_updates(true)
                    && let Some(t) = target
                    && let Some(win) = self.windows.get_mut(&t)
                {
                    win.ui.update_ui.dialog_open = true;
                    win.dirty = true;
                }
            }
            catalog::WINDOW_NEW => self.open_window(event_loop),
            catalog::WINDOW_CLOSE => {
                if self.settings_window.as_ref().is_some_and(|sw| sw.window.has_focus()) {
                    self.close_settings_window();
                } else if let Some(t) = target {
                    self.close_window(event_loop, t);
                }
            }
            catalog::PROJECT_NEW => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::NewProject], Vec::new());
                }
            }
            catalog::PROJECT_OPEN => {
                if let Some(t) = target {
                    let p = args.first().map(PathBuf::from);
                    self.handle_actions(event_loop, t, vec![Action::OpenProject(p)], Vec::new());
                }
            }
            catalog::PROJECT_SAVE_AS => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::SaveProjectAs], Vec::new());
                }
            }
            catalog::LIBRARY_IMPORT_MEDIA => {
                if let Some(t) = target {
                    let src = args.first().map(PathBuf::from);
                    self.handle_actions(event_loop, t, vec![Action::OpenImportSheet(src)], Vec::new());
                }
            }
            catalog::LIBRARY_RELINK => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::OpenRelinkSheet], Vec::new());
                }
            }
            catalog::LIBRARY_DUPLICATES => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::OpenDuplicatesSheet], Vec::new());
                }
            }
            catalog::LIBRARY_IMPORT_CAPTURE_ONE => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::OpenCaptureOneSheet], Vec::new());
                }
            }
            catalog::EDIT_COPY_FILENAME => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::CopyFilenameToClipboard], Vec::new());
                }
            }
            catalog::EDIT_COPY_PATH => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::CopyPathToClipboard], Vec::new());
                }
            }
            catalog::TAB_CLOSE => {
                if let Some(t) = target {
                    let single_tab = self.windows.get(&t).is_some_and(|w| w.workspace.total_tab_count() <= 1);
                    if single_tab {
                        self.close_window(event_loop, t);
                    } else if let Some(active_id) = self.windows.get(&t).map(|w| w.tab().id) {
                        self.handle_actions(event_loop, t, vec![Action::CloseTab(active_id)], Vec::new());
                    }
                }
            }
            catalog::TAB_NEW => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::NewTab], Vec::new());
                }
            }
            catalog::TAB_NEXT => {
                if let Some(t) = target
                    && let Some(win) = self.windows.get_mut(&t)
                {
                    win.save_current_scroll_anchor();
                    if win.workspace.select_relative_tab(1) {
                        win.activate_current_tab(&self.snapshot, false);
                    }
                }
            }
            catalog::TAB_PREVIOUS => {
                if let Some(t) = target
                    && let Some(win) = self.windows.get_mut(&t)
                {
                    win.save_current_scroll_anchor();
                    if win.workspace.select_relative_tab(-1) {
                        win.activate_current_tab(&self.snapshot, false);
                    }
                }
            }
            catalog::TAB_REOPEN => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::ReopenClosedTab], Vec::new());
                }
            }
            catalog::TAB_SPLIT => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::ToggleSplit], Vec::new());
                }
            }
            catalog::PANE_SPLIT_RIGHT => {
                if let Some(t) = target {
                    self.handle_actions(
                        event_loop,
                        t,
                        vec![Action::SplitFocusedPane(WorkspaceSplitAxis::Horizontal)],
                        Vec::new(),
                    );
                }
            }
            catalog::PANE_SPLIT_DOWN => {
                if let Some(t) = target {
                    self.handle_actions(
                        event_loop,
                        t,
                        vec![Action::SplitFocusedPane(WorkspaceSplitAxis::Vertical)],
                        Vec::new(),
                    );
                }
            }
            catalog::PANE_FOCUS_LEFT => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::FocusPaneInDirection(FocusDirection::Left)], Vec::new());
                }
            }
            catalog::PANE_FOCUS_RIGHT => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::FocusPaneInDirection(FocusDirection::Right)], Vec::new());
                }
            }
            catalog::PANE_FOCUS_UP => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::FocusPaneInDirection(FocusDirection::Up)], Vec::new());
                }
            }
            catalog::PANE_FOCUS_DOWN => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::FocusPaneInDirection(FocusDirection::Down)], Vec::new());
                }
            }
            catalog::PANE_FOCUS_NEXT => {
                let snap_rev = self.library.revision();
                if let Some(t) = target
                    && let Some(win) = self.windows.get_mut(&t)
                {
                    win.focus_next_pane_preserving_state(&self.snapshot, snap_rev, false);
                }
            }
            catalog::PANE_FOCUS_PREV => {
                let snap_rev = self.library.revision();
                if let Some(t) = target
                    && let Some(win) = self.windows.get_mut(&t)
                {
                    win.focus_next_pane_preserving_state(&self.snapshot, snap_rev, true);
                }
            }
            catalog::VIEWER_LINK_TOGGLE => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::ToggleLinkPanes(0)], Vec::new());
                }
            }
            catalog::VIEW_TOGGLE_RAW_JPEG => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::ToggleRawJpegCompanion], Vec::new());
                }
            }
            catalog::DEVELOP_AUTO_LIGHT => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::AutoLight], Vec::new());
                }
            }
            catalog::DEVELOP_AUTO_WB => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::AutoWhiteBalance], Vec::new());
                }
            }
            catalog::DEVELOP_AUTO_STRAIGHTEN => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::AutoStraighten], Vec::new());
                }
            }
            catalog::DEVELOP_EXPORT_LUT => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::OpenExportLutSheet], Vec::new());
                }
            }
            catalog::DEVELOP_COPY => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::CopyEdits], Vec::new());
                }
            }
            catalog::DEVELOP_PASTE => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::PasteEditsAll], Vec::new());
                }
            }
            catalog::DEVELOP_SYNC_SELECTED => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::DevelopSyncToSelected], Vec::new());
                }
            }
            catalog::LIBRARY_CLEAR_CACHE => {
                if let Some(t) = target {
                    self.handle_actions(event_loop, t, vec![Action::ClearThumbnailCache], Vec::new());
                }
            }
            catalog::VIEW_TOGGLE_TEST_ANIMATION => {
                let s = Settings { animate: !self.settings.animate, ..self.settings };
                self.apply_settings(s);
            }
            catalog::EDIT_UNDO | catalog::EDIT_REDO => {
                let undo = id == catalog::EDIT_UNDO;
                let library = Arc::clone(&self.library);
                let Some(t) = target else { return };
                let text_focus = self.windows.get(&t).is_some_and(|w| w.ctx.egui_wants_keyboard_input());
                let handled = !text_focus
                    && (self
                        .windows
                        .get_mut(&t)
                        .is_some_and(|w| if undo { w.undo_edit(&library).is_some() } else { w.redo_edit(&library).is_some() })
                        || if undo { self.undo_triage() } else { self.redo_triage() });
                if !handled && let Some(win) = self.windows.get_mut(&t) {
                    let mods = if undo {
                        egui::Modifiers::COMMAND
                    } else {
                        egui::Modifiers::COMMAND | egui::Modifiers::SHIFT
                    };
                    win.injected.push(egui::Event::Key {
                        key: egui::Key::Z,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: mods,
                    });
                }
                self.mark_all_dirty();
            }
            _ => {
                let Some(win) = target.and_then(|t| self.windows.get_mut(&t)) else { return };
                win.dirty = true;
                let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
                match id {
                    catalog::APP_ABOUT => win.ui.about_open = true,
                    catalog::VIEW_SHORTCUTS => win.ui.shortcuts_open = !win.ui.shortcuts_open,
                    catalog::VIEW_ACTIVITY => win.ui.activity_sheet.open = !win.ui.activity_sheet.open,
                    catalog::WINDOW_FULL_SCREEN => {
                        let fs = win.window.fullscreen().is_some();
                        win.window.set_fullscreen((!fs).then_some(winit::window::Fullscreen::Borderless(None)));
                    }
                    catalog::VIEW_TOGGLE_SIDEBAR => win.ui.sidebar = !win.ui.sidebar,
                    catalog::VIEW_TOGGLE_INSPECTOR => win.ui.inspector = !win.ui.inspector,
                    catalog::VIEW_TOGGLE_EDIT => {
                        if matches!(win.ui.overlay_tool, OverlayTool::MaskBrush | OverlayTool::Heal | OverlayTool::Clone) {
                            win.ui.brush_erase = !win.ui.brush_erase;
                        } else if win.ui.inspector && win.ui.inspector_face == InspectorFace::Edit {
                            win.ui.inspector = false;
                        } else {
                            win.ui.inspector = true;
                            win.ui.inspector_face = InspectorFace::Edit;
                        }
                    }
                    catalog::VIEW_FOCUS_SEARCH => {
                        win.ui.search_focus_requested = true;
                    }
                    catalog::VIEW_ZOOM_TOGGLE => {
                        if let Some(rect) = win.viewer_rect_pts.or(win.content_rect_pts) {
                            let s = win.window.scale_factor() as f32;
                            let vp = [rect.width() * s, rect.height() * s];
                            let img = win.viewer_image_px();
                            let centre = [vp[0] * 0.5, vp[1] * 0.5];
                            if win.ui.extra.reduce_motion {
                                win.viewer.toggle_fit_or_actual(centre, vp, img);
                            } else {
                                win.viewer.animate_toggle_fit_or_actual(centre, vp, img, Instant::now());
                            }
                            win.dirty = true;
                        }
                    }
                    catalog::ITEM_NOTE_POPOVER => {
                        if win.selected.is_some() {
                            win.ui.note_popover_open = !win.ui.note_popover_open;
                        }
                    }
                    catalog::VIEW_TOGGLE_FOCUS => win.ui.focus_mode = !win.ui.focus_mode,
                    catalog::VIEW_TOGGLE_FILMSTRIP => win.ui.filmstrip_pinned = !win.ui.filmstrip_pinned,
                    catalog::VIEW_FOCUS_PEAKING => {
                        win.ui.diagnostics.focus_peaking = !win.ui.diagnostics.focus_peaking;
                    }
                    catalog::VIEW_CLIPPING_WARNING => {
                        win.ui.diagnostics.clipping_warnings = !win.ui.diagnostics.clipping_warnings;
                    }
                    catalog::VIEW_MASK_OVERLAY => {
                        win.ui.show_mask_overlay = !win.ui.show_mask_overlay;
                        if win.ui.show_mask_overlay && win.ui.mask_preview_mode == MaskPreviewMode::Off {
                            win.ui.mask_preview_mode = MaskPreviewMode::Red;
                        }
                    }
                    catalog::VIEW_BEFORE_TOGGLE => {
                        if win.is_viewing() || win.is_split() {
                            let next = if win.compare == CompareChoice::Before {
                                CompareChoice::Off
                            } else {
                                CompareChoice::Before
                            };
                            win.set_compare(next);
                        } else {
                            win.ui.diagnostics.grid_show_original = !win.ui.diagnostics.grid_show_original;
                        }
                    }
                    catalog::VIEW_SURROUND_CYCLE => {
                        let next = win.surround_bg.next();
                        win.set_surround_bg(next);
                    }
                    catalog::VIEW_TOGGLE_COMPARE => {
                        let next = match win.compare {
                            CompareChoice::Off => CompareChoice::SideBySide,
                            CompareChoice::SideBySide => CompareChoice::Split(0.5),
                            CompareChoice::Split(_) => CompareChoice::Before,
                            CompareChoice::Before => CompareChoice::Off,
                        };
                        win.set_compare(next);
                    }
                    catalog::TOOL_CROP => {
                        win.ui.overlay_tool = if win.ui.overlay_tool == OverlayTool::Crop {
                            OverlayTool::None
                        } else {
                            OverlayTool::Crop
                        };
                        win.active_brush_stroke_open = false;
                        win.viewer.set_crop_editing(
                            win.ui.overlay_tool == OverlayTool::Crop || win.ui.straighten_dragging,
                        );
                        win.dirty = true;
                    }
                    catalog::TOOL_BRUSH => {
                        win.ui.overlay_tool = if win.ui.overlay_tool == OverlayTool::MaskBrush {
                            OverlayTool::None
                        } else {
                            OverlayTool::MaskBrush
                        };
                        win.active_brush_stroke_open = false;
                        win.viewer.set_crop_editing(
                            win.ui.overlay_tool == OverlayTool::Crop || win.ui.straighten_dragging,
                        );
                        win.dirty = true;
                    }
                    catalog::TOOL_HEAL => {
                        win.ui.overlay_tool = if win.ui.overlay_tool == OverlayTool::Heal {
                            OverlayTool::None
                        } else {
                            OverlayTool::Heal
                        };
                        win.active_brush_stroke_open = false;
                        win.viewer.set_crop_editing(
                            win.ui.overlay_tool == OverlayTool::Crop || win.ui.straighten_dragging,
                        );
                        win.dirty = true;
                    }
                    catalog::TOOL_BRUSH_SIZE_DEC => {
                        win.ui.brush_radius_norm = (win.ui.brush_radius_norm * 0.8).clamp(0.002, 0.25);
                    }
                    catalog::TOOL_BRUSH_SIZE_INC => {
                        win.ui.brush_radius_norm = (win.ui.brush_radius_norm * 1.25).clamp(0.002, 0.25);
                    }
                    catalog::DEVELOP_EXPORT_SHEET => win.open_export_sheet(),
                    catalog::DEVELOP_PASTE_SELECTIVE => {
                        if let Some(copied) = &self.copied_recipe {
                            win.ui.paste_sheet = PasteEditsState::from_copied_recipe(copied);
                        }
                    }
                    catalog::VIEW_CYCLE_LOG => win.cycle_log_profile(),
                    catalog::VIDEO_TOGGLE_PLAY => {
                        let saver = self.battery_saver;
                        if let Some((_, player)) = &mut win.video_player {
                            player.toggle_play();
                            win.sync_frame_rate(saver);
                            win.renderer.request_frame();
                        }
                    }
                    catalog::VIDEO_SHUTTLE_REVERSE => {
                        let saver = self.battery_saver;
                        if let Some((_, player)) = &mut win.video_player {
                            player.shuttle_reverse();
                            win.ui.extra.video_shuttle_rate = player.shuttle_rate();
                            win.sync_frame_rate(saver);
                            win.renderer.request_frame();
                            win.dirty = true;
                        }
                    }
                    catalog::VIDEO_SHUTTLE_PAUSE => {
                        let saver = self.battery_saver;
                        if let Some((_, player)) = &mut win.video_player {
                            player.shuttle_pause();
                            win.ui.extra.video_shuttle_rate = player.shuttle_rate();
                            win.sync_frame_rate(saver);
                            win.renderer.request_frame();
                            win.dirty = true;
                        }
                    }
                    catalog::VIDEO_SHUTTLE_FORWARD => {
                        let saver = self.battery_saver;
                        if let Some((_, player)) = &mut win.video_player {
                            player.shuttle_forward();
                            win.ui.extra.video_shuttle_rate = player.shuttle_rate();
                            win.sync_frame_rate(saver);
                            win.renderer.request_frame();
                            win.dirty = true;
                        }
                    }
                    catalog::VIDEO_STEP_BACK => {
                        if let Some((_, player)) = &mut win.video_player {
                            player.step_frames(-1);
                            win.renderer.request_frame();
                        }
                    }
                    catalog::VIDEO_STEP_FORWARD => {
                        if let Some((_, player)) = &mut win.video_player {
                            player.step_frames(1);
                            win.renderer.request_frame();
                        }
                    }
                    catalog::EDIT_COPY => {
                        if win.ctx.egui_wants_keyboard_input() {
                            win.injected.push(egui::Event::Copy);
                        } else {
                            let paths: Vec<PathBuf> =
                                win.selected_items_cloned().into_iter().map(|it| it.path).collect();
                            if !paths.is_empty() {
                                #[cfg(target_os = "macos")]
                                mac::copy_media_files_to_pasteboard(&paths);
                                #[cfg(not(target_os = "macos"))]
                                win.ctx.copy_text(
                                    paths.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join("\n"),
                                );
                            }
                        }
                    }
                    catalog::EDIT_CUT => win.injected.push(egui::Event::Cut),
                    catalog::EDIT_PASTE => {
                        if let Some(text) = win.state.clipboard_text() {
                            win.injected.push(egui::Event::Paste(text));
                        }
                    }
                    catalog::EDIT_SELECT_ALL => {
                        if win.ctx.egui_wants_keyboard_input() {
                            win.injected.push(key(egui::Key::A, egui::Modifiers::COMMAND));
                        } else if !win.is_viewing() {
                            win.grid.select_all();
                            if win.selected.is_none() && !win.items.is_empty() {
                                win.selected = Some(0);
                            }
                            let cur_key = win.selected.and_then(|i| win.items.get(i)).map(|it| it.key);
                            let sel_keys = win.selected_file_keys();
                            win.tab_mut().selected_key = cur_key;
                            win.tab_mut().selected_keys = sel_keys.clone();
                            win.workspace.sync_linked_selection(cur_key, &sel_keys);
                            win.dirty = true;
                        }
                    }
                    _ => eprintln!("mirume: {id} has no handler yet"),
                }
            }
        }
    }


    pub(crate) fn session_command(&mut self, target: Option<WindowId>, id: CommandId, args: Vec<String>) {
        match id {
            catalog::LIBRARY_ADD_FOLDER if args.is_empty() => {
                let picked = rfd::FileDialog::new().set_title(self.tr.t("cmd-library-add-folder")).pick_folders();
                if let Some(folders) = picked {
                    let mut jobs: Vec<_> = folders
                        .into_iter()
                        .map(|f| (catalog::LIBRARY_ADD_FOLDER, vec![f.to_string_lossy().into_owned()]))
                        .collect();
                    jobs.push((catalog::LIBRARY_SCAN, vec![]));
                    self.spawn_session_job(jobs);
                }
            }
            catalog::LIBRARY_ADD_FOLDER => {
                self.spawn_session_job(vec![(id, args), (catalog::LIBRARY_SCAN, vec![])])
            }
            catalog::LIBRARY_SCAN => self.spawn_session_job(vec![(id, args)]),
            catalog::LIBRARY_REMOVE_FOLDER
            | catalog::LIBRARY_THUMBNAILS
            | catalog::TEAM_STATUS
            | catalog::TEAM_CREATE
            | catalog::TEAM_JOIN
            | catalog::TEAM_ADD_ROOT
            | catalog::TEAM_SYNC
            | catalog::TEAM_LEAVE => self.spawn_session_job(vec![(id, args)]),
            // Per-window navigation and triage commands work live even while a
            // background scan or thumbnail job holds the session mutex.
            catalog::ALBUM_CREATE if args.is_empty() => {
                if let Some(win) = target.and_then(|t| self.windows.get_mut(&t)) {
                    win.ui.sidebar = true;
                    win.ui.focus_mode = false;
                    win.ui.new_album_open = true;
                    win.dirty = true;
                }
            }
            catalog::SELECT_NEXT => {
                if let Some(win) = target.and_then(|t| self.windows.get_mut(&t)) {
                    win.step_selection(&self.snapshot, 1);
                }
            }
            catalog::SELECT_PREVIOUS => {
                if let Some(win) = target.and_then(|t| self.windows.get_mut(&t)) {
                    win.step_selection(&self.snapshot, -1);
                }
            }
            catalog::SELECT_FIRST => {
                if let Some(win) = target.and_then(|t| self.windows.get_mut(&t)) {
                    win.set_selected(&self.snapshot, (!win.items.is_empty()).then_some(0), true);
                }
            }
            catalog::SELECT_LAST => {
                if let Some(win) = target.and_then(|t| self.windows.get_mut(&t)) {
                    win.set_selected(&self.snapshot, win.items.len().checked_sub(1), true);
                }
            }
            catalog::SELECT_INDEX => {
                if let Some(i) = args.first().and_then(|s| s.parse::<usize>().ok())
                    && let Some(win) = target.and_then(|t| self.windows.get_mut(&t))
                {
                    win.set_selected(&self.snapshot, Some(i), true);
                }
            }
            catalog::VIEW_OPEN_SELECTED => {
                let lib = Arc::clone(&self.library);
                let ai_cache = Arc::clone(&self.ai_cache);
                if let Some(win) = target.and_then(|t| self.windows.get_mut(&t)) {
                    if win.selected.is_none() && !win.items.is_empty() {
                        win.set_selected(&self.snapshot, Some(0), true);
                    }
                    if win.selected.is_some() {
                        let next_view = !win.is_viewing();
                        if next_view {
                            win.sync_edit_for_selection(&lib, &self.snapshot, Some(&ai_cache));
                            win.queue_grid_to_viewer_transition(&self.snapshot);
                            win.tab_mut().viewing = true;
                            win.tab_mut().split = false;
                            win.ui.focus_area = KeyboardFocusArea::Viewer;
                        } else {
                            win.tab_mut().viewing = false;
                            win.ui.focus_mode = false;
                            win.ui.focus_area = KeyboardFocusArea::Grid;
                            win.queue_viewer_to_grid_transition(&self.snapshot);
                        }
                        win.viewer.set_current(win.selected);
                        win.sync_video_player();
                        win.dirty = true;
                    }
                }
            }
            catalog::ITEM_RATE => {
                if let Some(rating) = args.first().and_then(|s| s.parse::<u8>().ok()).filter(|&r| r <= 5)
                    && let Some(t) = target
                {
                    self.apply_rating_to_selected(t, rating);
                }
            }
            catalog::ITEM_REJECT => {
                if let Some(t) = target {
                    self.toggle_reject_selected(t);
                }
            }
            catalog::ITEM_LABEL => {
                if let Some(t) = target {
                    let lbl = args.first().map(String::as_str).filter(|s| !s.is_empty() && *s != "none");
                    self.set_label_selected(t, lbl);
                }
            }
            catalog::ITEM_BIN => {
                if let Some(t) = target {
                    self.toggle_bin_selected(t);
                }
            }
            catalog::COPY_CREATE => {
                if let Some(t) = target {
                    self.create_virtual_copy(t);
                }
            }
            catalog::DEVELOP_RESET => {
                let lib = Arc::clone(&self.library);
                if let Some(win) = target.and_then(|t| self.windows.get_mut(&t))
                    && !win.is_edit_mode_disabled()
                {
                    win.commit_recipe(&lib, EditRecipe::default());
                }
            }
            catalog::DEVELOP_UNDO => {
                let lib = Arc::clone(&self.library);
                if let Some(win) = target.and_then(|t| self.windows.get_mut(&t)) {
                    win.undo_edit(&lib);
                }
            }
            catalog::DEVELOP_REDO => {
                let lib = Arc::clone(&self.library);
                if let Some(win) = target.and_then(|t| self.windows.get_mut(&t)) {
                    win.redo_edit(&lib);
                }
            }
            catalog::ITEM_NOTE => {
                let text = args.join(" ");
                let note_target = target.and_then(|t| {
                    let w = self.windows.get(&t)?;
                    let item_key = w.selected.and_then(|i| w.items.get(i)).map(|it| it.key)?;
                    Some((item_key, w.active_copy_id.clone()))
                });
                if let Some((item_key, copy_override)) = note_target {
                    self.save_note_for_item(item_key, copy_override.as_deref(), &text);
                }
            }
            catalog::ITEM_TAG_ADD => {
                if let Some(t) = target
                    && let Some(tag) = args.first()
                {
                    self.set_tag_on_selected(t, tag, true);
                }
            }
            catalog::ITEM_TAG_REMOVE => {
                if let Some(t) = target
                    && let Some(tag) = args.first()
                {
                    self.set_tag_on_selected(t, tag, false);
                }
            }
            _ => {
                if self.busy.load(Ordering::Acquire) {
                    return;
                }
                let ran = match self.session.try_lock() {
                    Ok(mut s) => {
                        if let Err(e) = self.registry.run(&mut s, id.0, &args) {
                            eprintln!("mirume: {id}: {e}");
                        }
                        true
                    }
                    Err(_) => false,
                };
                if ran {
                    self.refresh_snapshot(None);
                }
            }
        }
    }


    /// Runs slow session commands (adding folders, scanning, thumbnailing) off
    /// the main thread, streaming progress and thumbnail refreshes live.
    pub(crate) fn spawn_session_job(&mut self, jobs: Vec<(CommandId, Vec<String>)>) {
        if self.busy.swap(true, Ordering::AcqRel) {
            self.queued.extend(jobs);
            return;
        }
        let _ = self.session_cancel.reset();
        let session_cancel = self.session_cancel.clone();
        let handles = self.session_handles.clone();
        let team_sync = Arc::clone(&self.team_sync);
        let (session, registry, busy, proxy) =
            (self.session.clone(), self.registry.clone(), self.busy.clone(), self.proxy.clone());
        let spawned = std::thread::Builder::new().name("mirume-session".into()).spawn(move || {
            let mut last_scan = None;
            for (id, args) in jobs {
                if session_cancel.is_cancelled() {
                    break;
                }
                if id == catalog::LIBRARY_THUMBNAILS {
                    let p = proxy.clone();
                    let res = handles.generate_thumbnails_with_progress(move |done, total| {
                        if total > 0 {
                            let _ = p.send_event(UserEvent::Progress(Some(ProgressState::Thumbnails { done, total })));
                        }
                        let _ = p.send_event(UserEvent::ThumbnailsUpdated);
                    });
                    if let Err(e) = res {
                        eprintln!("mirume: {id}: {e}");
                    }
                    let _ = proxy.send_event(UserEvent::ThumbnailsUpdated);
                } else if id == catalog::LIBRARY_SCAN {
                    let _ = proxy.send_event(UserEvent::Progress(Some(ProgressState::Scanning)));
                    match handles.scan_roots(None) {
                        Ok(stats) => {
                            last_scan = Some(stats.clone());
                            session.lock().unwrap_or_else(|e| e.into_inner()).record_scan_result(stats);
                        }
                        Err(e) => eprintln!("mirume: {id}: {e}"),
                    }
                } else if id == catalog::TEAM_SYNC {
                    let mut ts = team_sync.lock().unwrap_or_else(|e| e.into_inner());
                    let _ = ts.sync();
                } else if id == catalog::TEAM_CREATE {
                    if let [parent, name, author] = args.as_slice() {
                        let mut ts = team_sync.lock().unwrap_or_else(|e| e.into_inner());
                        if let Err(e) = ts.create_team(Path::new(parent), name, author) {
                            eprintln!("mirume: {id}: {e}");
                        }
                    }
                } else if id == catalog::TEAM_JOIN {
                    if let [folder, author] = args.as_slice() {
                        let mut ts = team_sync.lock().unwrap_or_else(|e| e.into_inner());
                        if let Err(e) = ts.join_team(Path::new(folder), author) {
                            eprintln!("mirume: {id}: {e}");
                        }
                    }
                } else if id == catalog::TEAM_ADD_ROOT {
                    if let [folder, name] = args.as_slice() {
                        let mut ts = team_sync.lock().unwrap_or_else(|e| e.into_inner());
                        if let Err(e) = ts.add_root(Path::new(folder), name) {
                            eprintln!("mirume: {id}: {e}");
                        }
                    }
                } else if id == catalog::TEAM_LEAVE {
                    let mut ts = team_sync.lock().unwrap_or_else(|e| e.into_inner());
                    if let Err(e) = ts.leave_team() {
                        eprintln!("mirume: {id}: {e}");
                    }
                } else {
                    let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
                    if let Err(e) = registry.run(&mut s, id.0, &args) {
                        eprintln!("mirume: {id}: {e}");
                    }
                }
            }
            let _ = proxy.send_event(UserEvent::Progress(None));
            busy.store(false, Ordering::Release);
            let _ = proxy.send_event(UserEvent::SessionChanged(last_scan));
        });
        if spawned.is_err() {
            self.busy.store(false, Ordering::Release);
        }
        self.mark_all_dirty();
    }


    pub(crate) fn tick_bench(&mut self, event_loop: &ActiveEventLoop) {
        let Some(bench) = self.bench.as_mut().filter(|b| !b.done) else { return };
        let Some(win) = self.order.first().and_then(|id| self.windows.get_mut(id)) else { return };
        let now = Instant::now();
        if !bench.recording && now >= bench.record_at {
            bench.recording = true;
            bench.cpu0 = process_cpu_seconds();
            bench.presents0 = win.renderer.presents();
            bench.chrome0 = win.chrome_ms.len();
            bench.wall0 = now;
            win.renderer.begin_recording();
        }
        if bench.recording && now >= bench.end_at {
            let wall = now.duration_since(bench.wall0).as_secs_f64();
            let cpu = process_cpu_seconds() - bench.cpu0;
            let presents = win.renderer.presents() - bench.presents0;
            let mut chrome: Vec<f32> = win.chrome_ms[bench.chrome0..].to_vec();
            let chrome_frames = chrome.len();
            let stats = win.renderer.stats();
            let mode = match bench.mode {
                BenchMode::Startup => "startup",
                BenchMode::Idle => "idle",
                BenchMode::Pacing => "pacing",
            };
            let (edr_now, edr_max) = {
                #[cfg(target_os = "macos")]
                {
                    mac::edr_headroom(&win.window).unwrap_or((0.0, 0.0))
                }
                #[cfg(not(target_os = "macos"))]
                {
                    (0.0, 0.0)
                }
            };
            println!(
                "RESULT {{\"bench\":\"{mode}\",\"seconds\":{wall:.3},\"presents\":{presents},\"present_fps\":{:.2},\"process_cpu_pct\":{:.3},\"chrome_frames\":{chrome_frames},\"chrome_fps\":{:.2},\"chrome_ms\":{{\"p50\":{:.3},\"p99\":{:.3}}},\"surface\":\"{}\",\"edr\":[{edr_now:.2},{edr_max:.2}],\"chrome_anim\":{},\"frames\":{}}}",
                presents as f64 / wall,
                100.0 * cpu / wall,
                chrome_frames as f64 / wall,
                pct(&mut chrome, 0.5),
                pct(&mut chrome, 0.99),
                win.surface_label,
                self.args.chrome_anim,
                stats.to_json()
            );
            bench.done = true;
            event_loop.exit();
        }
    }

}
