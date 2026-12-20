use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use mirume_grid::{Hit, Modifiers as GridModifiers, Nav, day_number};
use mirume_session::Item as SessionItem;
use mirume_ui::chrome::{Action, CompareChoice, ExternalWorkspaceDragKind, GridFilter, GridKey, KeyboardFocusArea, OverlayTool, PaneContentKind, SidebarScope, WorkspaceSplitAxis};
use winit::event_loop::ActiveEventLoop;
use winit::window::WindowId;

use crate::{App, reveal_path};
use crate::window::helpers::{apply_grid_selection, flatten_visible_sidebar_scopes};
use crate::workers::SEARCH_DEBOUNCE;
use crate::workspace::WorkspaceTab;

impl App {
    pub(crate) fn handle_workspace_nav_action(&mut self, event_loop: &ActiveEventLoop, id: WindowId, action: Action) {
        match action {
            // ---- Sidebar, Multi-Scope, Albums, Album Groups & Smart Albums ----
            Action::SetScope(scope) => {
                let needs_remote = matches!(
                    scope,
                    SidebarScope::ImmichAll | SidebarScope::ImmichAlbum(_) | SidebarScope::ImmichBin
                ) && self.snapshot.immich_connected
                    && !self.snapshot.immich_remote_loaded;
                if let Some(win) = self.windows.get_mut(&id) {
                    win.save_current_scroll_anchor();
                    win.last_scope_anchor = scope.clone();
                    let tab = win.tab_mut();
                    tab.scope = scope;
                    tab.multi_scopes.clear();
                    tab.viewing = false;
                    if !needs_remote {
                        win.sync_items(&self.snapshot);
                        win.restore_tab_scroll_anchor(true);
                    }
                    win.dirty = true;
                }
                if needs_remote {
                    self.refresh_snapshot(None);
                }
                if self.any_window_in_os_trash() {
                    self.reconcile_trash_entries(true);
                }
                self.sync_viewport_thumbnails(false);
            }

            Action::ToggleMultiScope { scope, range } => {
                if scope == SidebarScope::OsTrash {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.save_current_scroll_anchor();
                        win.last_scope_anchor = SidebarScope::OsTrash;
                        let tab = win.tab_mut();
                        tab.scope = SidebarScope::OsTrash;
                        tab.multi_scopes.clear();
                        tab.viewing = false;
                        win.sync_items(&self.snapshot);
                        win.dirty = true;
                    }
                    self.reconcile_trash_entries(true);
                    return;
                }
                if let Some(win) = self.windows.get_mut(&id) {
                    win.save_current_scroll_anchor();
                    if range {
                        let ordered = flatten_visible_sidebar_scopes(&win.ui, &self.snapshot, &self.camera_cards_ui);
                        let anchor = if ordered.contains(&win.last_scope_anchor) {
                            win.last_scope_anchor.clone()
                        } else {
                            win.tab().scope.clone()
                        };
                        if let (Some(a), Some(b)) = (
                            ordered.iter().position(|s| *s == anchor),
                            ordered.iter().position(|s| *s == scope),
                        ) {
                            let (lo, hi) = (a.min(b), a.max(b));
                            let tab = win.tab_mut();
                            tab.multi_scopes = ordered[lo..=hi].to_vec();
                            tab.scope = scope;
                        } else {
                            let tab = win.tab_mut();
                            if tab.multi_scopes.is_empty() && tab.scope != scope {
                                tab.multi_scopes.push(tab.scope.clone());
                            }
                            if !tab.multi_scopes.contains(&scope) {
                                tab.multi_scopes.push(scope.clone());
                            }
                            tab.scope = scope;
                        }
                    } else {
                        let tab = win.tab_mut();
                        if tab.multi_scopes.is_empty() && tab.scope != scope {
                            tab.multi_scopes.push(tab.scope.clone());
                        }
                        if let Some(pos) = tab.multi_scopes.iter().position(|s| *s == scope) {
                            tab.multi_scopes.remove(pos);
                            if tab.multi_scopes.len() == 1 {
                                tab.scope = tab.multi_scopes.remove(0);
                            }
                        } else {
                            tab.multi_scopes.push(scope.clone());
                            tab.scope = scope.clone();
                            win.last_scope_anchor = scope;
                        }
                    }
                    win.tab_mut().viewing = false;
                    win.sync_items(&self.snapshot);
                    win.restore_tab_scroll_anchor(true);
                    win.dirty = true;
                }
                if self.snapshot.immich_connected
                    && !self.snapshot.immich_remote_loaded
                    && self.any_window_uses_immich_scope()
                {
                    self.refresh_snapshot(None);
                }
                self.sync_viewport_thumbnails(false);
            }

            Action::OpenInNewTab(scope) => {
                if let Some(win) = self.windows.get_mut(&id) {
                    win.save_current_scroll_anchor();
                    win.workspace.new_tab(scope.clone());
                    win.last_scope_anchor = scope;
                    win.activate_current_tab(&self.snapshot, false);
                    win.dirty = true;
                }
                if self.snapshot.immich_connected
                    && !self.snapshot.immich_remote_loaded
                    && self.any_window_uses_immich_scope()
                {
                    self.refresh_snapshot(None);
                }
                if self.any_window_in_os_trash() {
                    self.reconcile_trash_entries(true);
                }
                self.sync_viewport_thumbnails(false);
            }

            Action::OpenInSplit(scope) => {
                let snap_rev = self.library.revision();
                if let Some(win) = self.windows.get_mut(&id) {
                    win.save_current_scroll_anchor();
                    win.snapshot_focused_grid_to_extra(&self.snapshot, snap_rev);
                    let new_tab = WorkspaceTab::new(0, scope);
                    win.workspace.split_focused_pane_with_tab(WorkspaceSplitAxis::Horizontal, new_tab, false);
                    win.activate_current_tab(&self.snapshot, false);
                }
                if self.any_window_in_os_trash() {
                    self.reconcile_trash_entries(true);
                }
            }

            Action::SetFilter(filter) => {
                if let Some(win) = self.windows.get_mut(&id) {
                    // Typing in search refilters once the keystrokes pause, not per key
                    // (a 300k-item refilter per keystroke stutters the field).
                    let search_only = {
                        let cur = &win.tab().filter;
                        cur.search != filter.search
                            && GridFilter { search: cur.search.clone(), ..filter.clone() } == *cur
                    };
                    let debounce = search_only && !filter.search.trim().is_empty();
                    win.tab_mut().filter = filter;
                    if debounce {
                        win.filter_sync_due = Some(Instant::now() + SEARCH_DEBOUNCE);
                        win.dirty = true;
                    } else {
                        win.filter_sync_due = None;
                        win.sync_items(&self.snapshot);
                    }
                }
            }

            Action::SearchChanged(q) => {
                if let Some(win) = self.windows.get_mut(&id) {
                    let debounce = !q.trim().is_empty();
                    win.tab_mut().filter.search = q;
                    if debounce {
                        win.filter_sync_due = Some(Instant::now() + SEARCH_DEBOUNCE);
                        win.dirty = true;
                    } else {
                        win.filter_sync_due = None;
                        win.sync_items(&self.snapshot);
                    }
                }
            }

            // ---- Grid interactions ----
            Action::GridClick { pos, shift, toggle, double } => {
                let snap_rev = self.library.revision();
                let lib = Arc::clone(&self.library);
                let ai_cache = Arc::clone(&self.ai_cache);
                if let Some(win) = self.windows.get_mut(&id) {
                    if let Some(pid) = win.pane_at_pointer(Some(PaneContentKind::Grid)) {
                        win.focus_pane_preserving_state(&self.snapshot, snap_rev, pid);
                    }
                    let hit = win.grid.click(pos[0] as f64, pos[1] as f64, GridModifiers { extend: shift, toggle });
                    let focus = win.grid.focus().map(|i| i as usize);
                    win.set_selected(&self.snapshot, focus, false);
                    if double && matches!(hit, Some(Hit::Tile(_))) && win.selected.is_some() {
                        let focused_pid = win.workspace.focused_pane_id;
                        if !win.workspace.pane_has_linked_viewer(focused_pid) {
                            win.sync_edit_for_selection(&lib, &self.snapshot, Some(&ai_cache));
                            if !win.is_split() {
                                win.queue_grid_to_viewer_transition(&self.snapshot);
                            }
                            win.tab_mut().viewing = true;
                        }
                        win.sync_video_player();
                        win.dirty = true;
                    }
                    win.ui.focus_area = if win.is_viewing() {
                        KeyboardFocusArea::Viewer
                    } else {
                        KeyboardFocusArea::Grid
                    };
                }
            }

            Action::GridMarqueeSelect { min, max, additive } => {
                let snap_rev = self.library.revision();
                if let Some(win) = self.windows.get_mut(&id) {
                    if let Some(pid) = win.pane_at_pointer(Some(PaneContentKind::Grid)) {
                        win.focus_pane_preserving_state(&self.snapshot, snap_rev, pid);
                    }
                    let local_x0 = f64::from(min[0].min(max[0]));
                    let local_y0 = f64::from(min[1].min(max[1]));
                    let local_x1 = f64::from(min[0].max(max[0]));
                    let local_y1 = f64::from(min[1].max(max[1]));
                    let (mut x0, mut y0) = win.grid.to_document(local_x0, local_y0);
                    let (mut x1, mut y1) = win.grid.to_document(local_x1, local_y1);
                    if let Some((origin, origin_scroll, _)) = &win.marquee_base_selection
                        && let Some(grid_rect) = win.last_grid_rect_pts.or(win.content_rect_pts)
                        && let Some(cur_pos) =
                            win.ctx.input(|i| i.pointer.latest_pos().or_else(|| i.pointer.interact_pos()))
                    {
                        let origin_x = f64::from(origin.x - grid_rect.min.x);
                        let cur_x = f64::from(cur_pos.x - grid_rect.min.x);
                        x0 = origin_x.min(cur_x);
                        x1 = origin_x.max(cur_x);
                        let origin_doc_y = f64::from(origin.y - grid_rect.min.y) + *origin_scroll;
                        let cur_doc_y = f64::from(cur_pos.y - grid_rect.min.y) + win.grid.scroll();
                        y0 = origin_doc_y.min(cur_doc_y);
                        y1 = origin_doc_y.max(cur_doc_y);
                    }
                    let base = if additive {
                        win.marquee_base_selection.as_ref().map(|(_, _, s)| s)
                    } else {
                        None
                    };
                    let cmd_toggle = additive && win.ctx.input(|i| i.modifiers.command && !i.modifiers.shift);
                    win.grid.select_marquee_doc_rect(x0, y0, x1, y1, base, cmd_toggle);
                    let focus = win.grid.focus().map(|i| i as usize);
                    win.set_selected(&self.snapshot, focus, false);
                    win.dirty = true;
                }
            }

            Action::GridSelectIndex(idx) => {
                let snap_rev = self.library.revision();
                if let Some(win) = self.windows.get_mut(&id) {
                    if let Some(pid) = win.pane_at_pointer(Some(PaneContentKind::Grid)) {
                        win.focus_pane_preserving_state(&self.snapshot, snap_rev, pid);
                    }
                    win.set_selected(&self.snapshot, Some(idx), true);
                }
            }

            Action::GridDragStart { pos } => {
                let snap_rev = self.library.revision();
                let paths = self.windows.get_mut(&id).and_then(|win| {
                    if let Some(pid) = win.pane_at_pointer(Some(PaneContentKind::Grid)) {
                        win.focus_pane_preserving_state(&self.snapshot, snap_rev, pid);
                    }
                    let Hit::Tile(idx) = win.grid.hit(pos[0] as f64, pos[1] as f64)? else { return None };
                    if !win.grid.selection().contains(idx) {
                        win.grid.click(pos[0] as f64, pos[1] as f64, GridModifiers::NONE);
                        win.set_selected(&self.snapshot, Some(idx as usize), false);
                    }
                    let selected: Vec<PathBuf> = win
                        .grid
                        .selection()
                        .iter()
                        .filter_map(|i| win.items.get(i as usize).map(|it| it.path.clone()))
                        .collect();
                    (!selected.is_empty()).then_some(selected)
                });
                if let Some(paths) = paths {
                    self.begin_drag_out(id, &paths);
                }
            }

            Action::GridContextReveal { pos } => {
                let path = self.windows.get(&id).and_then(|win| {
                    if let Some(pid) = win.pane_at_pointer(Some(PaneContentKind::Grid))
                        && pid != win.workspace.focused_pane_id
                        && let Some(sec) = win.extra_grids.get(&pid)
                    {
                        let Hit::Tile(idx) = sec.grid.hit(pos[0] as f64, pos[1] as f64)? else { return None };
                        return sec.items.get(idx as usize).map(|it| it.path.clone());
                    }
                    let Hit::Tile(idx) = win.grid.hit(pos[0] as f64, pos[1] as f64)? else { return None };
                    win.items.get(idx as usize).map(|it| it.path.clone())
                });
                if let Some(p) = path {
                    reveal_path(&p);
                }
            }

            Action::GridScroll { delta_y, zoom } => {
                if let Some(win) = self.windows.get_mut(&id) {
                    let unfocused_grid_pid = win
                        .pane_at_pointer(Some(PaneContentKind::Grid))
                        .filter(|&pid| pid != win.workspace.focused_pane_id);
                    if let Some(pid) = unfocused_grid_pid
                        && let Some(sec) = win.extra_grids.get_mut(&pid)
                    {
                        if zoom {
                            let cur = sec.grid.params().tile;
                            let next = (cur * (1.0 + delta_y as f64 * 0.005)).clamp(64.0, 320.0);
                            win.grid.set_tile(next);
                            sec.grid.set_tile(next);
                        } else {
                            sec.grid.scroll_by(-delta_y as f64);
                        }
                    } else if zoom {
                        let cur = win.grid.params().tile;
                        let next = (cur * (1.0 + delta_y as f64 * 0.005)).clamp(64.0, 320.0);
                        win.grid.set_tile(next);
                    } else {
                        win.grid.scroll_by(-delta_y as f64);
                    }
                    win.dirty = true;
                }
                self.sync_viewport_thumbnails(false);
            }

            Action::GridScrollFraction(frac) => {
                if let Some(win) = self.windows.get_mut(&id) {
                    let unfocused_grid_pid = win
                        .pane_at_pointer(Some(PaneContentKind::Grid))
                        .filter(|&pid| pid != win.workspace.focused_pane_id);
                    if let Some(pid) = unfocused_grid_pid
                        && let Some(sec) = win.extra_grids.get_mut(&pid)
                    {
                        sec.grid.set_scroll_fraction(f64::from(frac));
                    } else {
                        win.grid.set_scroll_fraction(f64::from(frac));
                    }
                    win.dirty = true;
                }
                self.sync_viewport_thumbnails(false);
            }

            Action::GridScrollFractionEased(frac) => {
                if let Some(win) = self.windows.get_mut(&id) {
                    let rm = win.ui.extra.reduce_motion;
                    let now = Instant::now();
                    let unfocused_grid_pid = win
                        .pane_at_pointer(Some(PaneContentKind::Grid))
                        .filter(|&pid| pid != win.workspace.focused_pane_id);
                    if let Some(pid) = unfocused_grid_pid
                        && let Some(sec) = win.extra_grids.get_mut(&pid)
                    {
                        sec.grid.set_scroll_fraction_eased(f64::from(frac), rm, now);
                    } else {
                        win.grid.set_scroll_fraction_eased(f64::from(frac), rm, now);
                    }
                    win.dirty = true;
                }
                self.sync_viewport_thumbnails(false);
            }

            Action::GridTileSize(tile) => {
                if let Some(win) = self.windows.get_mut(&id) {
                    let animate = !win.ui.extra.reduce_motion;
                    win.grid.zoom_to(f64::from(tile).clamp(64.0, 320.0), None, animate, Instant::now());
                    win.dirty = true;
                }
                self.sync_viewport_thumbnails(false);
            }

            Action::GridZoom { factor, pos } => {
                if let Some(win) = self.windows.get_mut(&id) {
                    let animate = !win.ui.extra.reduce_motion;
                    let target = (win.grid.tile_target() * f64::from(factor)).clamp(64.0, 320.0);
                    // `pos` is local to the hovered pane: only anchor on it when that pane is
                    // the primary grid. Over a secondary split pane the shared tile size still
                    // changes (secondaries follow it every frame) without a foreign anchor.
                    let over_secondary = win
                        .pane_at_pointer(Some(PaneContentKind::Grid))
                        .is_some_and(|pid| pid != win.workspace.focused_pane_id && win.extra_grids.contains_key(&pid));
                    let anchor = pos.filter(|_| !over_secondary).map(|p| (f64::from(p[0]), f64::from(p[1])));
                    win.grid.zoom_to(target, anchor, animate, Instant::now());
                    win.dirty = true;
                }
                self.sync_viewport_thumbnails(false);
            }

            Action::GridNav { key, shift, toggle } => {
                if let Some(win) = self.windows.get_mut(&id) {
                    let nav = match key {
                        GridKey::Left => Nav::Left,
                        GridKey::Right => Nav::Right,
                        GridKey::Up => Nav::Up,
                        GridKey::Down => Nav::Down,
                        GridKey::Home => Nav::Home,
                        GridKey::End => Nav::End,
                        GridKey::PageUp => Nav::PageUp,
                        GridKey::PageDown => Nav::PageDown,
                    };
                    let rm = win.ui.extra.reduce_motion;
                    if let Some(target) =
                        win.grid.navigate_eased(nav, GridModifiers { extend: shift, toggle }, rm, Instant::now())
                    {
                        win.set_selected(&self.snapshot, Some(target as usize), false);
                    }
                    win.ui.focus_area = KeyboardFocusArea::Grid;
                    win.dirty = true;
                }
                self.sync_viewport_thumbnails(false);
            }

            Action::ToggleGridShowOriginal => {
                if let Some(win) = self.windows.get_mut(&id) {
                    win.ui.diagnostics.grid_show_original = !win.ui.diagnostics.grid_show_original;
                    win.dirty = true;
                }
            }

            Action::ToggleRawJpegCompanion => {
                let mut toggled_companion = None;
                if let Some(win) = self.windows.get_mut(&id)
                    && let Some(item) = win.selected.and_then(|i| win.items.get(i))
                    && self.snapshot.raw_to_jpeg_companion.contains_key(&item.key)
                {
                    win.showing_jpeg_companion = !win.showing_jpeg_companion;
                    win.ui.extra.showing_jpeg_companion = win.showing_jpeg_companion;
                    toggled_companion = Some(win.showing_jpeg_companion);
                    win.rebuild_viewer_items(&self.snapshot);
                    win.dirty = true;
                }
                if let Some(preferred) = toggled_companion {
                    self.prefs.preferred_jpeg_companion = preferred;
                    self.save_prefs_from_focused(true);
                }
            }

            // ---- Viewer, Diagnostics, Overlays & Video ----
            Action::SelectFilmstripIndex(idx) => {
                if let Some(win) = self.windows.get_mut(&id) {
                    win.set_selected(&self.snapshot, Some(idx), true);
                }
            }

            Action::ViewerClose => {
                if let Some(win) = self.windows.get_mut(&id) {
                    win.viewer_pan_dragging = false;
                    win.viewer.stop_pan_inertia();
                    win.tab_mut().viewing = false;
                    win.ui.focus_mode = false;
                    win.ui.focus_area = KeyboardFocusArea::Grid;
                    win.queue_viewer_to_grid_transition(&self.snapshot);
                    win.sync_video_player();
                    win.dirty = true;
                }
            }

            Action::ViewerToggleZoom { pos } => {
                let snap_rev = self.library.revision();
                if let Some(win) = self.windows.get_mut(&id) {
                    win.viewer_pan_dragging = false;
                    if let Some(pid) = win.pane_at_pointer(Some(PaneContentKind::Viewer)) {
                        win.focus_pane_preserving_state(&self.snapshot, snap_rev, pid);
                    }
                    if let Some(rect) = win.viewer_rect_pts.or(win.content_rect_pts) {
                        let s = win.window.scale_factor() as f32;
                        let vp = [rect.width() * s, rect.height() * s];
                        let img = win.viewer_image_px();
                        let anchor = [pos[0] * s, pos[1] * s];
                        if win.ui.extra.reduce_motion {
                            win.viewer.toggle_fit_or_actual(anchor, vp, img);
                        } else {
                            win.viewer.animate_toggle_fit_or_actual(anchor, vp, img, Instant::now());
                        }
                        win.dirty = true;
                    }
                }
            }

            Action::ViewerSetFit => {
                if let Some(win) = self.windows.get_mut(&id) {
                    win.viewer_pan_dragging = false;
                    match win.viewer_zoom_geometry() {
                        Some((vp, img, _)) if !win.ui.extra.reduce_motion => {
                            win.viewer.animate_fit(vp, img, Instant::now());
                        }
                        _ => win.viewer.set_fit(),
                    }
                    win.dirty = true;
                }
            }

            Action::ViewerSetActual => {
                if let Some(win) = self.windows.get_mut(&id) {
                    win.viewer_pan_dragging = false;
                    match win.viewer_zoom_geometry() {
                        Some((vp, img, _)) if !win.ui.extra.reduce_motion => {
                            win.viewer.animate_actual_size(vp, img, Instant::now());
                        }
                        _ => win.viewer.set_actual(1.0),
                    }
                    win.dirty = true;
                }
            }

            Action::ViewerPanToNormalized(center) => {
                if let Some(win) = self.windows.get_mut(&id)
                    && let Some(rect) = win.viewer_rect_pts.or(win.content_rect_pts)
                {
                    win.viewer_pan_dragging = false;
                    win.viewer.stop_pan_inertia();
                    let s = win.window.scale_factor() as f32;
                    let vp = [rect.width() * s, rect.height() * s];
                    let img = win.viewer_image_px();
                    win.viewer.pan_to_normalized(center, vp, img);
                    win.dirty = true;
                }
            }

            Action::ViewerZoom { factor, pos } => {
                let snap_rev = self.library.revision();
                if let Some(win) = self.windows.get_mut(&id) {
                    win.viewer_pan_dragging = false;
                    if let Some(pid) = win.pane_at_pointer(Some(PaneContentKind::Viewer)) {
                        win.focus_pane_preserving_state(&self.snapshot, snap_rev, pid);
                    }
                    if let Some(rect) = win.viewer_rect_pts.or(win.content_rect_pts) {
                        let s = win.window.scale_factor() as f32;
                        let vp = [rect.width() * s, rect.height() * s];
                        let img = win.viewer_image_px();
                        win.viewer.zoom_by(factor, [pos[0] * s, pos[1] * s], vp, img);
                        win.dirty = true;
                    }
                }
            }

            Action::ViewerZoomStep { factor, pos } => {
                let snap_rev = self.library.revision();
                if let Some(win) = self.windows.get_mut(&id) {
                    win.viewer_pan_dragging = false;
                    if let Some(pid) = win.pane_at_pointer(Some(PaneContentKind::Viewer)) {
                        win.focus_pane_preserving_state(&self.snapshot, snap_rev, pid);
                    }
                    if let Some((vp, img, s)) = win.viewer_zoom_geometry() {
                        let anchor = [pos[0] * s, pos[1] * s];
                        if win.ui.extra.reduce_motion {
                            win.viewer.zoom_by(factor, anchor, vp, img);
                        } else {
                            win.viewer.animate_zoom_by(factor, anchor, vp, img, Instant::now());
                        }
                        win.dirty = true;
                    }
                }
            }

            Action::ViewerPan { delta } => {
                let snap_rev = self.library.revision();
                if let Some(win) = self.windows.get_mut(&id) {
                    if let Some(pid) = win.pane_at_pointer(Some(PaneContentKind::Viewer)) {
                        win.focus_pane_preserving_state(&self.snapshot, snap_rev, pid);
                    }
                    if let Some(rect) = win.viewer_rect_pts.or(win.content_rect_pts) {
                        let s = win.window.scale_factor() as f32;
                        let vp = [rect.width() * s, rect.height() * s];
                        let img = win.viewer_image_px();
                        let delta_px = [delta[0] * s, delta[1] * s];
                        let pointer_drag = win.viewer_pointer_down
                            || win.ctx.input(|i| {
                                i.pointer.button_down(egui::PointerButton::Primary)
                                    || i.pointer.button_down(egui::PointerButton::Middle)
                            });
                        if pointer_drag {
                            let now = Instant::now();
                            if !win.viewer_pan_dragging {
                                win.viewer.begin_pan_drag(now);
                                win.viewer_pan_dragging = true;
                            }
                            win.viewer.pan_drag_by(delta_px, vp, img, now);
                        } else {
                            win.viewer_pan_dragging = false;
                            win.viewer.stop_pan_inertia();
                            win.viewer.pan_by(delta_px, vp, img);
                        }
                        win.dirty = true;
                    }
                }
            }

            Action::SetCompare(choice) => {
                if let Some(win) = self.windows.get_mut(&id) {
                    if win.is_edit_mode_disabled() && choice != CompareChoice::Off {
                        win.set_compare(CompareChoice::Off);
                    } else {
                        win.set_compare(choice);
                    }
                }
            }

            Action::SetSurroundBg(bg) => {
                if let Some(win) = self.windows.get_mut(&id) {
                    win.set_surround_bg(bg);
                }
            }

            Action::ToggleFocusMode => {
                if let Some(win) = self.windows.get_mut(&id) {
                    win.ui.focus_mode = !win.ui.focus_mode;
                    win.dirty = true;
                }
            }

            Action::SetDiagnostics(diag) => {
                if let Some(win) = self.windows.get_mut(&id) {
                    win.ui.diagnostics = diag;
                    win.dirty = true;
                }
            }

            Action::SetOverlayTool(tool) => {
                if let Some(win) = self.windows.get_mut(&id) {
                    if win.is_edit_mode_disabled() && tool != OverlayTool::None {
                        win.ui.overlay_tool = OverlayTool::None;
                        win.viewer.set_crop_editing(false);
                    } else {
                        win.ui.overlay_tool = tool;
                        win.active_brush_stroke_open = false;
                        win.viewer.set_crop_editing(
                            win.ui.overlay_tool == OverlayTool::Crop || win.ui.straighten_dragging,
                        );
                    }
                    win.dirty = true;
                }
            }

            Action::VideoTogglePlay => {
                let saver = self.battery_saver;
                if let Some(win) = self.windows.get_mut(&id)
                    && let Some((_, player)) = &mut win.video_player
                {
                    player.toggle_play();
                    win.sync_frame_rate(saver);
                    win.renderer.request_frame();
                    win.dirty = true;
                }
            }

            Action::VideoSeek(secs) => {
                if let Some(win) = self.windows.get_mut(&id)
                    && let Some((_, player)) = &mut win.video_player
                {
                    player.seek_secs(secs);
                    win.renderer.request_frame();
                    win.dirty = true;
                }
            }

            Action::VideoStepSecs(delta) => {
                if let Some(win) = self.windows.get_mut(&id)
                    && let Some((_, player)) = &mut win.video_player
                {
                    let st = player.state();
                    let next = (st.position_secs + delta).clamp(0.0, st.duration_secs.max(0.0));
                    player.seek_secs(next);
                    win.renderer.request_frame();
                    win.dirty = true;
                }
            }

            Action::VideoStepFrames(count) => {
                if let Some(win) = self.windows.get_mut(&id)
                    && let Some((_, player)) = &mut win.video_player
                {
                    player.step_frames(count);
                    win.renderer.request_frame();
                    win.dirty = true;
                }
            }

            Action::VideoShuttle(rate) => {
                let saver = self.battery_saver;
                if let Some(win) = self.windows.get_mut(&id)
                    && let Some((_, player)) = &mut win.video_player
                {
                    if rate.abs() < 0.01 {
                        player.shuttle_pause();
                    } else if rate > 0.0 {
                        player.shuttle_forward();
                    } else {
                        player.shuttle_reverse();
                    }
                    win.ui.extra.video_shuttle_rate = player.shuttle_rate();
                    win.sync_frame_rate(saver);
                    win.renderer.request_frame();
                    win.dirty = true;
                }
            }

            Action::VideoToggleMute => {
                if let Some(win) = self.windows.get_mut(&id) {
                    win.video_muted = !win.video_muted;
                    if let Some((_, player)) = &mut win.video_player {
                        player.set_muted(win.video_muted);
                    }
                    win.dirty = true;
                }
            }

            Action::VideoSetVolume(vol) => {
                if let Some(win) = self.windows.get_mut(&id) {
                    win.video_volume = vol.clamp(0.0, 1.0);
                    win.video_muted = win.video_volume <= 0.001;
                    if let Some((_, player)) = &mut win.video_player {
                        player.set_volume(win.video_volume);
                        player.set_muted(win.video_muted);
                    }
                    win.dirty = true;
                }
            }

            Action::CycleLogProfile => {
                if let Some(win) = self.windows.get_mut(&id) {
                    win.cycle_log_profile();
                }
            }

            Action::SetLogCorrection(enabled) => {
                if let Some(win) = self.windows.get_mut(&id) {
                    win.set_log_correction(enabled);
                }
            }

            // ---- Recursive Workspace Tree, Tabs, Splits, Linked Panes & Tear-Off Windows ----
            Action::NewTab => {
                if let Some(win) = self.windows.get_mut(&id) {
                    win.save_current_scroll_anchor();
                    let scope = win.tab().scope.clone();
                    win.workspace.new_tab(scope);
                    win.activate_current_tab(&self.snapshot, false);
                }
            }

            Action::DuplicateTab(tab_id) => {
                let snap_rev = self.library.revision();
                if let Some(win) = self.windows.get_mut(&id) {
                    let old_pid = win.workspace.focused_pane_id;
                    let target_pid = win.workspace.pane_id_of_tab(tab_id);
                    win.save_current_scroll_anchor();
                    if target_pid.is_some_and(|pid| pid != old_pid) {
                        win.snapshot_focused_grid_to_extra(&self.snapshot, snap_rev);
                    }
                    if win.workspace.duplicate_tab(tab_id).is_some() {
                        win.activate_current_tab(&self.snapshot, false);
                    }
                }
            }

            Action::SelectTab(tab_id) => {
                let snap_rev = self.library.revision();
                if let Some(win) = self.windows.get_mut(&id) {
                    let old_pid = win.workspace.focused_pane_id;
                    let target_pid = win.workspace.pane_id_of_tab(tab_id);
                    win.save_current_scroll_anchor();
                    if target_pid.is_some_and(|pid| pid != old_pid) {
                        win.snapshot_focused_grid_to_extra(&self.snapshot, snap_rev);
                    }
                    if win.workspace.select_tab(tab_id) {
                        win.activate_current_tab(&self.snapshot, false);
                    }
                }
                if self.any_window_in_os_trash() && self.trashed_thumbs_rgba.is_empty() {
                    self.reconcile_trash_entries(true);
                }
            }

            Action::CloseTab(tab_id) => {
                if let Some(win) = self.windows.get_mut(&id) {
                    let prev_pid = win.workspace.focused_pane_id;
                    let prev_tab = win.tab().id;
                    win.save_current_scroll_anchor();
                    if win.workspace.close_tab(tab_id) {
                        if win.workspace.focused_pane_id != prev_pid || win.tab().id != prev_tab {
                            win.activate_current_tab(&self.snapshot, false);
                        } else {
                            win.dirty = true;
                        }
                    }
                }
            }

            Action::CloseOtherTabs(keep_id) => {
                if let Some(win) = self.windows.get_mut(&id) {
                    let is_focused = win.workspace.pane_id_of_tab(keep_id) == Some(win.workspace.focused_pane_id);
                    if is_focused {
                        win.save_current_scroll_anchor();
                    }
                    if win.workspace.close_other_tabs(keep_id) {
                        if is_focused {
                            win.activate_current_tab(&self.snapshot, false);
                        } else {
                            win.dirty = true;
                        }
                    }
                }
            }

            Action::ReopenClosedTab => {
                if let Some(win) = self.windows.get_mut(&id) {
                    win.save_current_scroll_anchor();
                    if win.workspace.reopen_closed_tab().is_some() {
                        win.activate_current_tab(&self.snapshot, false);
                    }
                }
            }

            Action::ToggleSplit => {
                let snap_rev = self.library.revision();
                if let Some(win) = self.windows.get_mut(&id) {
                    win.save_current_scroll_anchor();
                    // `⌘D`: one unified recursive workspace tree (Grid | linked Viewer).
                    win.tab_mut().split = false;
                    if win.workspace.has_split() {
                        win.workspace.collapse_to_focused_pane();
                    } else {
                        win.ui.focus_mode = false;
                        if win.selected.is_none() && !win.items.is_empty() {
                            win.set_selected(&self.snapshot, Some(0), true);
                        }
                        let cur_viewing = win.is_viewing();
                        win.snapshot_focused_grid_to_extra(&self.snapshot, snap_rev);
                        win.workspace.split_focused_pane(WorkspaceSplitAxis::Horizontal, !cur_viewing, true);
                    }
                    win.activate_current_tab(&self.snapshot, false);
                }
            }

            Action::SplitFocusedPane(axis) => {
                let snap_rev = self.library.revision();
                if let Some(win) = self.windows.get_mut(&id) {
                    win.save_current_scroll_anchor();
                    let cur_viewing = win.is_viewing();
                    win.snapshot_focused_grid_to_extra(&self.snapshot, snap_rev);
                    win.workspace.split_focused_pane(axis, !cur_viewing, true);
                    win.activate_current_tab(&self.snapshot, false);
                }
            }

            Action::SetSplitRatio { split_id, ratio } => {
                if let Some(win) = self.windows.get_mut(&id)
                    && win.workspace.set_split_ratio(split_id, ratio)
                {
                    win.dirty = true;
                }
            }

            Action::FocusPane(pane_id) => {
                let snap_rev = self.library.revision();
                if let Some(win) = self.windows.get_mut(&id) {
                    win.focus_pane_preserving_state(&self.snapshot, snap_rev, pane_id);
                }
            }

            Action::FocusPaneInDirection(dir) => {
                let snap_rev = self.library.revision();
                if let Some(win) = self.windows.get_mut(&id) {
                    win.focus_pane_in_direction_preserving_state(&self.snapshot, snap_rev, dir);
                }
            }

            Action::ToggleLinkPanes(pane_id) => {
                if let Some(win) = self.windows.get_mut(&id) {
                    let target_pane = if pane_id == 0 { win.workspace.focused_pane_id } else { pane_id };
                    let prev_peer = win.workspace.pane_active_tab(target_pane).and_then(|(_, lp)| lp);
                    let cur_focused_key = win.selected.and_then(|i| win.items.get(i)).map(|it| it.key);
                    let cur_focused_keys = win.selected_file_keys();
                    if win.workspace.toggle_link_pane(target_pane) {
                        if let Some(old_peer) = prev_peer {
                            // Unlinked: keep each Viewer tab on its displayed single item and clear multi-selection.
                            for pid in [target_pane, old_peer] {
                                let fallback_key = if pid == win.workspace.focused_pane_id {
                                    cur_focused_key
                                } else {
                                    win.extra_viewers
                                        .get(&pid)
                                        .and_then(|ev| ev.selected_key)
                                        .or(cur_focused_key)
                                };
                                if let Some(tab) = win.workspace.pane_active_tab_mut(pid)
                                    && tab.pane_kind() == PaneContentKind::Viewer
                                {
                                    let kept = tab.selected_key.or(fallback_key);
                                    tab.selected_key = kept;
                                    tab.selected_keys = kept.into_iter().collect();
                                    win.ui.viewer_multi_scroll_pts.remove(&pid);
                                }
                            }
                        } else if let Some(new_peer) =
                            win.workspace.pane_active_tab(target_pane).and_then(|(_, lp)| lp)
                        {
                            // Newly linked: when linking Viewer <-> Grid, always sync Grid -> Viewer
                            // so we never overwrite Grid's selection with the Viewer's.
                            let target_kind =
                                win.workspace.pane_active_tab(target_pane).map(|(t, _)| t.pane_kind());
                            let peer_kind = win.workspace.pane_active_tab(new_peer).map(|(t, _)| t.pane_kind());
                            let (src_pid, dst_pid) = match (target_kind, peer_kind) {
                                (Some(PaneContentKind::Viewer), Some(PaneContentKind::Grid)) => {
                                    (new_peer, target_pane)
                                }
                                (Some(PaneContentKind::Grid), Some(PaneContentKind::Viewer)) => {
                                    (target_pane, new_peer)
                                }
                                _ => {
                                    let fp = win.workspace.focused_pane_id;
                                    if fp == target_pane {
                                        (target_pane, new_peer)
                                    } else {
                                        (new_peer, target_pane)
                                    }
                                }
                            };
                            let (src_key, src_keys) = if src_pid == win.workspace.focused_pane_id {
                                (cur_focused_key, cur_focused_keys)
                            } else if let Some((st, _)) = win.workspace.pane_active_tab(src_pid) {
                                let sks = if !st.selected_keys.is_empty() {
                                    st.selected_keys.clone()
                                } else {
                                    st.selected_key.into_iter().collect()
                                };
                                (st.selected_key, sks)
                            } else {
                                (None, Vec::new())
                            };
                            if let Some(dst_tab) = win.workspace.pane_active_tab_mut(dst_pid) {
                                dst_tab.selected_key = src_key;
                                dst_tab.selected_keys = src_keys;
                            }
                            if dst_pid == win.workspace.focused_pane_id
                                && let Some(sk) = src_key
                                && let Some(idx) = win.items.iter().position(|it| it.key == sk)
                            {
                                let prev_key = win.selected.and_then(|i| win.items.get(i)).map(|it| it.key);
                                win.on_selection_key_changed(prev_key, Some(sk));
                                win.selected = Some(idx);
                                win.viewer.set_current(Some(idx));
                                win.sync_video_player();
                            }
                        }
                        win.dirty = true;
                    }
                }
            }

            Action::MoveTabToPane { tab_id, target_pane_id, split } => {
                let snap_rev = self.library.revision();
                if let Some(win) = self.windows.get_mut(&id) {
                    let old_pid = win.workspace.focused_pane_id;
                    win.save_current_scroll_anchor();
                    if target_pane_id != old_pid || split.is_some() {
                        win.snapshot_focused_grid_to_extra(&self.snapshot, snap_rev);
                    }
                    if win.workspace.move_tab_to_pane(tab_id, target_pane_id, split) {
                        win.activate_current_tab(&self.snapshot, false);
                    }
                }
            }

            Action::TearOffTabToNewWindow(tab_id) => {
                let torn = self.windows.get_mut(&id).and_then(|win| {
                    win.save_current_scroll_anchor();
                    let tab = win.workspace.tear_off_tab(tab_id)?;
                    win.activate_current_tab(&self.snapshot, false);
                    Some(tab)
                });
                if let Some(tab) = torn {
                    self.open_window_with_tab(event_loop, Some(tab));
                }
            }

            Action::OpenItemInNewTab(item_key) => {
                if let Some(win) = self.windows.get_mut(&id) {
                    win.save_current_scroll_anchor();
                    let scope = win.tab().scope.clone();
                    let multi_scopes = win.tab().multi_scopes.clone();
                    win.workspace.new_tab(scope);
                    let tab = win.tab_mut();
                    tab.multi_scopes = multi_scopes;
                    tab.selected_key = Some(item_key);
                    tab.selected_keys = vec![item_key];
                    tab.viewing = true;
                    win.activate_current_tab(&self.snapshot, false);
                }
            }

            Action::OpenItemInSplit(item_key) => {
                let snap_rev = self.library.revision();
                if let Some(win) = self.windows.get_mut(&id) {
                    win.save_current_scroll_anchor();
                    win.snapshot_focused_grid_to_extra(&self.snapshot, snap_rev);
                    let mut tab = win.tab().clone();
                    tab.selected_key = Some(item_key);
                    tab.selected_keys = vec![item_key];
                    tab.viewing = true;
                    win.workspace.split_focused_pane_with_tab(WorkspaceSplitAxis::Horizontal, tab, false);
                    win.activate_current_tab(&self.snapshot, false);
                }
            }

            Action::OpenItemInNewWindow(item_key) => {
                if let Some(mut tab) = self.windows.get(&id).map(|w| w.tab().clone()) {
                    tab.selected_key = Some(item_key);
                    tab.selected_keys = vec![item_key];
                    tab.viewing = true;
                    tab.split = false;
                    self.open_window_with_tab(event_loop, Some(tab));
                }
            }

            Action::MoveTabToPaneAt { tab_id, target_pane_id, split, index } => {
                let snap_rev = self.library.revision();
                if let Some(win) = self.windows.get_mut(&id) {
                    let old_pid = win.workspace.focused_pane_id;
                    win.save_current_scroll_anchor();
                    if target_pane_id != old_pid || split.is_some() {
                        win.snapshot_focused_grid_to_extra(&self.snapshot, snap_rev);
                    }
                    if win.workspace.move_tab_to_pane_at(tab_id, target_pane_id, split, index) {
                        win.activate_current_tab(&self.snapshot, false);
                    }
                }
            }

            Action::GridTopInset(inset) => {
                if let Some(win) = self.windows.get_mut(&id) {
                    win.grid.set_top_inset(f64::from(inset.max(0.0)));
                    win.dirty = true;
                }
            }

            Action::NewTabInPane(pane_id) => {
                let snap_rev = self.library.revision();
                if let Some(win) = self.windows.get_mut(&id) {
                    let old_pid = win.workspace.focused_pane_id;
                    win.save_current_scroll_anchor();
                    if pane_id != old_pid {
                        win.snapshot_focused_grid_to_extra(&self.snapshot, snap_rev);
                    }
                    let scope = win
                        .workspace
                        .pane_active_tab(pane_id)
                        .map(|(t, _)| t.scope.clone())
                        .unwrap_or(SidebarScope::AllMedia);
                    let title = WorkspaceTab::new(0, scope.clone()).title_with_snapshot(&self.snapshot, &self.tr);
                    if win.workspace.new_tab_in_pane(pane_id, scope, title).is_some() {
                        if win.workspace.focused_pane_id != old_pid || win.workspace.focused_pane_id == pane_id {
                            win.activate_current_tab(&self.snapshot, false);
                        } else {
                            win.dirty = true;
                        }
                    }
                }
            }

            Action::DuplicateTabInPane { pane_id, tab_id } => {
                let snap_rev = self.library.revision();
                if let Some(win) = self.windows.get_mut(&id) {
                    let old_pid = win.workspace.focused_pane_id;
                    win.save_current_scroll_anchor();
                    if pane_id != old_pid {
                        win.snapshot_focused_grid_to_extra(&self.snapshot, snap_rev);
                    }
                    if win.workspace.duplicate_tab_in_pane(pane_id, tab_id).is_some() {
                        if win.workspace.focused_pane_id != old_pid || win.workspace.focused_pane_id == pane_id {
                            win.activate_current_tab(&self.snapshot, false);
                        } else {
                            win.dirty = true;
                        }
                    }
                }
            }

            Action::SplitPane { pane_id, axis } => {
                let snap_rev = self.library.revision();
                if let Some(win) = self.windows.get_mut(&id) {
                    win.save_current_scroll_anchor();
                    win.snapshot_focused_grid_to_extra(&self.snapshot, snap_rev);
                    if win.workspace.split_pane(pane_id, axis).is_some() {
                        win.activate_current_tab(&self.snapshot, false);
                    }
                }
            }

            Action::CloseOtherTabsInPane { pane_id, keep_tab_id } => {
                if let Some(win) = self.windows.get_mut(&id) {
                    let is_focused = pane_id == win.workspace.focused_pane_id;
                    if is_focused {
                        win.save_current_scroll_anchor();
                    }
                    if win.workspace.close_other_tabs_in_pane(pane_id, keep_tab_id) > 0 {
                        if is_focused {
                            win.activate_current_tab(&self.snapshot, false);
                        } else {
                            win.dirty = true;
                        }
                    }
                }
            }

            Action::SelectTabByIndex(idx) => {
                if let Some(win) = self.windows.get_mut(&id) {
                    win.save_current_scroll_anchor();
                    if win.workspace.select_tab_by_index(idx).is_some() {
                        win.activate_current_tab(&self.snapshot, false);
                    }
                }
            }

            Action::CrossWindowTabDragUpdate { tab_id: _, title, local_pos: _ } => {
                self.update_cross_window_drag_hover(id, ExternalWorkspaceDragKind::Tab { title });
            }

            Action::CrossWindowAssetDragUpdate { item_keys, label, local_pos: _ } => {
                self.update_cross_window_drag_hover(
                    id,
                    ExternalWorkspaceDragKind::Asset { keys: item_keys, label },
                );
            }

            Action::CrossWindowDragEnd => {
                self.clear_cross_window_drag();
            }

            Action::TearOffTabAt { tab_id, local_pos } => {
                self.clear_cross_window_drag();
                let snap_rev = self.library.revision();
                let hovered = self.find_hovered_other_window(id);
                if let Some((dest_id, dest_pos)) = hovered {
                    let title = self
                        .windows
                        .get(&id)
                        .and_then(|w| w.workspace.pane_id_of_tab(tab_id).and_then(|pid| w.workspace.pane_active_tab(pid)))
                        .map(|(t, _)| t.title_with_snapshot(&self.snapshot, &self.tr))
                        .unwrap_or_default();
                    let torn = self.windows.get_mut(&id).and_then(|src| {
                        src.save_current_scroll_anchor();
                        let tab = src.workspace.take_tab_for_transfer(tab_id)?;
                        src.activate_current_tab(&self.snapshot, false);
                        Some(tab)
                    });
                    if let Some(tab) = torn
                        && let Some(dest) = self.windows.get_mut(&dest_id)
                    {
                        let ext_kind = ExternalWorkspaceDragKind::Tab { title };
                        let drop_target = mirume_ui::workspace_ui::resolve_external_drop_target(
                            &dest.ctx,
                            &dest.ui.extra.workspace_tree,
                            dest_pos,
                            &ext_kind,
                        );
                        let target_pane_id = drop_target
                            .map(|t| t.target_pane_id())
                            .unwrap_or(dest.workspace.focused_pane_id);
                        let split = drop_target.and_then(|t| t.split());
                        let index = drop_target.and_then(|t| t.tab_index());
                        let old_dest_pid = dest.workspace.focused_pane_id;
                        dest.save_current_scroll_anchor();
                        if target_pane_id != old_dest_pid || split.is_some() {
                            dest.snapshot_focused_grid_to_extra(&self.snapshot, snap_rev);
                        }
                        dest.workspace.insert_external_tab_at(tab, target_pane_id, split, index);
                        dest.activate_current_tab(&self.snapshot, false);
                        dest.window.focus_window();
                        self.focused = Some(dest_id);
                    }
                } else {
                    let screen_pos = self.screen_drop_position(id, local_pos);
                    let torn = self.windows.get_mut(&id).and_then(|src| {
                        src.save_current_scroll_anchor();
                        let tab = src.workspace.take_tab_for_transfer(tab_id)?;
                        src.activate_current_tab(&self.snapshot, false);
                        Some(tab)
                    });
                    if let Some(tab) = torn {
                        self.open_window_with_tab_at(event_loop, Some(tab), screen_pos);
                    }
                }
            }

            Action::DropAssetsOnPaneAt { item_keys, target_pane_id, split, index } => {
                let snap_rev = self.library.revision();
                if let Some(win) = self.windows.get_mut(&id) {
                    let old_pid = win.workspace.focused_pane_id;
                    win.save_current_scroll_anchor();
                    if target_pane_id != old_pid || split.is_some() {
                        win.snapshot_focused_grid_to_extra(&self.snapshot, snap_rev);
                    }
                    let scope = win.tab().scope.clone();
                    let title = item_keys
                        .first()
                        .and_then(|&k| {
                            self.snapshot
                                .items
                                .iter()
                                .find(|it| it.key == k)
                                .and_then(|it| it.path.file_name())
                                .map(|n| n.to_string_lossy().into_owned())
                        })
                        .unwrap_or_else(|| "Viewer".to_owned());
                    if win
                        .workspace
                        .open_assets_in_pane_at(&item_keys, scope, title, target_pane_id, split, index)
                        .is_some()
                    {
                        win.activate_current_tab(&self.snapshot, false);
                    }
                }
            }

            Action::TearOffAssetsAt { item_keys, local_pos } => {
                self.clear_cross_window_drag();
                if item_keys.is_empty() {
                    return;
                }
                let snap_rev = self.library.revision();
                let src_scope = self
                    .windows
                    .get(&id)
                    .map(|w| w.tab().scope.clone())
                    .unwrap_or(SidebarScope::AllMedia);
                let title = item_keys
                    .first()
                    .and_then(|&k| {
                        self.snapshot
                            .items
                            .iter()
                            .find(|it| it.key == k)
                            .and_then(|it| it.path.file_name())
                            .map(|n| n.to_string_lossy().into_owned())
                    })
                    .unwrap_or_else(|| "Viewer".to_owned());
                if let Some((dest_id, dest_pos)) = self.find_hovered_other_window(id) {
                    if let Some(dest) = self.windows.get_mut(&dest_id) {
                        let ext_kind = ExternalWorkspaceDragKind::Asset {
                            keys: item_keys.clone(),
                            label: title.clone(),
                        };
                        let drop_target = mirume_ui::workspace_ui::resolve_external_drop_target(
                            &dest.ctx,
                            &dest.ui.extra.workspace_tree,
                            dest_pos,
                            &ext_kind,
                        );
                        let target_pane_id = drop_target
                            .map(|t| t.target_pane_id())
                            .unwrap_or(dest.workspace.focused_pane_id);
                        let split = drop_target.and_then(|t| t.split());
                        let index = drop_target.and_then(|t| t.tab_index());
                        let old_dest_pid = dest.workspace.focused_pane_id;
                        dest.save_current_scroll_anchor();
                        if target_pane_id != old_dest_pid || split.is_some() {
                            dest.snapshot_focused_grid_to_extra(&self.snapshot, snap_rev);
                        }
                        dest.workspace.open_assets_in_pane_at(
                            &item_keys,
                            src_scope,
                            title,
                            target_pane_id,
                            split,
                            index,
                        );
                        dest.activate_current_tab(&self.snapshot, false);
                        dest.window.focus_window();
                        self.focused = Some(dest_id);
                    }
                } else {
                    let screen_pos = self.screen_drop_position(id, local_pos);
                    let mut tab = WorkspaceTab::new(0, src_scope);
                    tab.selected_key = item_keys.first().copied();
                    tab.selected_keys = item_keys;
                    tab.viewing = true;
                    tab.split = false;
                    self.open_window_with_tab_at(event_loop, Some(tab), screen_pos);
                }
            }

            Action::NavigateDay(dir) => {
                if let Some(win) = self.windows.get_mut(&id)
                    && !win.items.is_empty()
                {
                    let item_day = |it: &SessionItem| day_number(it.modified_secs.map(|s| s.floor() as i64).unwrap_or(0), 0);
                    let cur_idx = win.selected.unwrap_or(0).min(win.items.len() - 1);
                    let cur_day = item_day(&win.items[cur_idx]);
                    let target_idx = if dir > 0 {
                        (cur_idx + 1..win.items.len()).find(|&i| item_day(&win.items[i]) != cur_day)
                    } else if dir < 0 {
                        (0..cur_idx)
                            .rev()
                            .find(|&i| item_day(&win.items[i]) != cur_day)
                            .map(|end_of_prev_day| {
                                let target_day = item_day(&win.items[end_of_prev_day]);
                                (0..=end_of_prev_day)
                                    .rev()
                                    .take_while(|&j| item_day(&win.items[j]) == target_day)
                                    .last()
                                    .unwrap_or(end_of_prev_day)
                            })
                    } else {
                        None
                    };
                    if let Some(target) = target_idx {
                        let rm = win.ui.extra.reduce_motion;
                        win.set_selected(&self.snapshot, Some(target), true);
                        win.grid.reveal_eased(target as u32, rm, Instant::now());
                    }
                }
            }

            Action::ViewerMultiClick { pane_id, file_key, double, toggle } => {
                if let Some(win) = self.windows.get_mut(&id) {
                    let viewer_pid = if pane_id == 0 { win.workspace.focused_pane_id } else { pane_id };
                    if let Some(grid_pid) = win.workspace.linked_grid_for_viewer(viewer_pid) {
                        let (cur_primary, cur_keys) = if grid_pid == win.workspace.focused_pane_id {
                            (
                                win.selected.and_then(|i| win.items.get(i)).map(|it| it.key),
                                win.selected_file_keys(),
                            )
                        } else if let Some((gt, _)) = win.workspace.pane_active_tab(grid_pid) {
                            let ks = if !gt.selected_keys.is_empty() {
                                gt.selected_keys.clone()
                            } else {
                                gt.selected_key.into_iter().collect()
                            };
                            (gt.selected_key, ks)
                        } else {
                            (None, Vec::new())
                        };
                        let (new_primary, new_keys) = if double {
                            (Some(file_key), vec![file_key])
                        } else if toggle {
                            if cur_keys.len() > 1 && cur_keys.contains(&file_key) {
                                let next: Vec<i64> =
                                    cur_keys.into_iter().filter(|&k| k != file_key).collect();
                                let next_primary = if cur_primary == Some(file_key) {
                                    next.first().copied()
                                } else {
                                    cur_primary.or_else(|| next.first().copied())
                                };
                                (next_primary, next)
                            } else {
                                (cur_primary.or(Some(file_key)), cur_keys)
                            }
                        } else {
                            (Some(file_key), cur_keys)
                        };

                        // Update linked Grid pane.
                        let rm = win.ui.extra.reduce_motion;
                        let now = Instant::now();
                        if grid_pid == win.workspace.focused_pane_id {
                            apply_grid_selection(&mut win.grid, &win.items, new_primary, &new_keys);
                            win.selected =
                                new_primary.and_then(|pk| win.items.iter().position(|it| it.key == pk));
                            if double && let Some(idx) = win.selected {
                                win.grid.reveal_eased(idx as u32, rm, now);
                            }
                            win.tab_mut().selected_key = new_primary;
                            win.tab_mut().selected_keys = new_keys.clone();
                            win.viewer.set_current(win.selected);
                            win.sync_video_player();
                        } else {
                            if let Some(gt) = win.workspace.pane_active_tab_mut(grid_pid) {
                                gt.selected_key = new_primary;
                                gt.selected_keys = new_keys.clone();
                            }
                            if let Some(sec) = win.extra_grids.get_mut(&grid_pid) {
                                sec.selected_key = new_primary;
                                sec.selected_keys = new_keys.clone();
                                apply_grid_selection(&mut sec.grid, &sec.items, new_primary, &new_keys);
                                if double
                                    && let Some(pk) = new_primary
                                    && let Some(idx) = sec.items.iter().position(|it| it.key == pk)
                                {
                                    sec.grid.reveal_eased(idx as u32, rm, now);
                                }
                            }
                        }

                        // Update linked Viewer pane.
                        if let Some(vt) = win.workspace.pane_active_tab_mut(viewer_pid) {
                            vt.selected_key = new_primary;
                            vt.selected_keys = new_keys.clone();
                        }
                        if viewer_pid == win.workspace.focused_pane_id {
                            win.selected =
                                new_primary.and_then(|pk| win.items.iter().position(|it| it.key == pk));
                            win.active_copy_id = None;
                            win.viewer.set_current(win.selected);
                            win.sync_video_player();
                        }
                        if new_keys.len() < 2 {
                            win.ui.viewer_multi_scroll_pts.remove(&viewer_pid);
                        }
                        win.dirty = true;
                    }
                }
            }
            _ => unreachable!("non-workspace_nav action routed to handle_workspace_nav_action"),
        }
    }
}
