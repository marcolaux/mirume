use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use mirume_db::Library;
use mirume_develop::lut::LutResolver;
use mirume_develop::EditRecipe;
use mirume_grid::{CopyGroupRole, EditedThumbStore, GridModel, Params, PlaceAnchor};
use mirume_ml::AiMaskCache;
use mirume_session::Item as SessionItem;
use mirume_ui::chrome::{CompareChoice, CopyRailRole, FocusDirection, KeyboardFocusArea, OverlayTool, PaneContentKind, PaneSnapshotUi};
use mirume_viewer::{CompareMode, ViewerDiagnostics, ViewerItem, ViewerModel, ZoomMode};

use crate::layer::ActiveMode;
use crate::wave3_actions::{CombinedLutResolver, recipe_needs_external_masks, rehydrate_cached_masks_for_recipe};
use crate::workspace::{
    LibrarySnapshot, compute_visible_copy_rail_roles, filter_and_sort_items_multi, to_viewer_bg, to_viewer_compare,
};
use super::helpers::{MULTI_GAP_PTS, MULTI_MIN_CELL_PTS, MULTI_PAD_BOTTOM_PTS, MULTI_PAD_SIDE_PTS, MULTI_PAD_TOP_PTS, apply_grid_selection, collect_grid_ui_snapshot, resolve_gpu_mask_overlay, to_grid_item};
use super::{SecondaryGridPane, SecondaryViewerPane, Win};

impl Win {
    /// Snapshots the currently focused Grid pane's live `GridModel` (selection, scroll, viewport)
    /// into `extra_grids` before switching focus to another pane.
    pub(crate) fn snapshot_focused_grid_to_extra(&mut self, snap: &LibrarySnapshot, snap_rev: u64) {
        if self.is_viewing() {
            return;
        }
        let old_pid = self.workspace.focused_pane_id;
        let cur_sel_keys = self.selected_file_keys();
        self.tab_mut().selected_keys = cur_sel_keys;
        let old_tab = self.tab().clone();
        let old_params = self.grid.params();
        let old_scroll = self.grid.scroll();
        let old_anchor = self.grid.place_anchor();
        let scale = self.window.scale_factor();
        let p_items = self.items.clone();
        let p_order = self.grid.order();
        let mut gm = GridModel::new(p_items.iter().map(to_grid_item).collect(), p_order, old_params, scale);
        gm.set_group_by_day(old_tab.filter.sort.groups_by_day());
        apply_grid_selection(&mut gm, &p_items, old_tab.selected_key, &old_tab.selected_keys);
        gm.set_scroll(old_scroll);
        gm.set_place_anchor(old_anchor);
        let rail_roles_grid = Arc::clone(&self.visible_rail_roles_grid);
        let _ = snap;
        self.extra_grids.insert(
            old_pid,
            SecondaryGridPane {
                scope: old_tab.scope,
                multi_scopes: old_tab.multi_scopes,
                filter: old_tab.filter,
                selected_key: old_tab.selected_key,
                selected_keys: old_tab.selected_keys,
                snapshot_rev: snap_rev,
                items: Arc::from(p_items),
                grid: gm,
                rail_roles_grid,
                last_thumb_scroll: old_scroll,
                thumb_scroll_dir: 1.0,
                anchor_restored: true,
                cached_view: None,
            },
        );
    }


    pub(crate) fn focus_pane_preserving_state(&mut self, snap: &LibrarySnapshot, snap_rev: u64, target_pane_id: u64) -> bool {
        if self.workspace.focused_pane_id == target_pane_id {
            return false;
        }
        self.save_current_scroll_anchor();
        let saved_sec_grid = self
            .extra_grids
            .remove(&target_pane_id)
            .map(|sec| (sec.grid.params(), sec.grid.scroll(), sec.grid.place_anchor()));
        self.snapshot_focused_grid_to_extra(snap, snap_rev);
        if !self.workspace.focus_pane(target_pane_id) {
            return false;
        }
        self.pending_transition = None;
        self.layer.cancel_transition();
        self.grid.clear_sticky();
        self.sync_items_for_tab_switch(snap);
        self.ui.focus_area = if self.is_viewing() {
            KeyboardFocusArea::Viewer
        } else {
            KeyboardFocusArea::Grid
        };
        if let Some((params, scroll, place_anchor)) = saved_sec_grid {
            let scale = self.window.scale_factor();
            self.grid.set_viewport(params.viewport_w, params.viewport_h, scale);
            self.grid.set_tile(params.tile);
            if let Some(a) = place_anchor {
                self.grid.set_place_anchor(Some(a));
            }
            self.grid.set_scroll(scroll);
        } else {
            self.restore_tab_scroll_anchor(false);
        }
        self.dirty = true;
        true
    }


    pub(crate) fn focus_pane_in_direction_preserving_state(
        &mut self,
        snap: &LibrarySnapshot,
        snap_rev: u64,
        dir: FocusDirection,
    ) -> bool {
        let old_pid = self.workspace.focused_pane_id;
        if !self.workspace.focus_pane_in_direction(dir) {
            return false;
        }
        let target_pid = self.workspace.focused_pane_id;
        self.workspace.focus_pane(old_pid);
        self.focus_pane_preserving_state(snap, snap_rev, target_pid)
    }


    pub(crate) fn focus_next_pane_preserving_state(&mut self, snap: &LibrarySnapshot, snap_rev: u64, backwards: bool) -> bool {
        let old_pid = self.workspace.focused_pane_id;
        if !self.workspace.focus_next_pane(backwards) {
            return false;
        }
        let target_pid = self.workspace.focused_pane_id;
        self.workspace.focus_pane(old_pid);
        self.focus_pane_preserving_state(snap, snap_rev, target_pid)
    }


    #[allow(clippy::too_many_arguments)]
    pub(crate) fn sync_split_panes(
        &mut self,
        snap: &LibrarySnapshot,
        snap_rev: u64,
        library: &Library,
        ai_cache: &AiMaskCache,
        lut_resolver: &Arc<CombinedLutResolver>,
        edited_thumbs: &EditedThumbStore,
        ppp: f64,
        pane_rects: &[(u64, PaneContentKind, egui::Rect)],
        desired: ActiveMode,
        want_hist: bool,
    ) -> (HashMap<u64, Arc<mirume_grid::View>>, HashMap<u64, mirume_viewer::ViewerView>, bool) {
        let leaf_ids = self.workspace.leaf_ids();
        let focused_pid = self.workspace.focused_pane_id;
        if desired != ActiveMode::Split || leaf_ids.len() < 2 {
            self.extra_grids.clear();
            self.extra_viewers.clear();
            self.ui.extra.pane_snapshots.clear();
            return (HashMap::new(), HashMap::new(), false);
        }

        let active_pane_ids: HashSet<u64> = leaf_ids.iter().copied().collect();
        self.extra_grids
            .retain(|pid, _| active_pane_ids.contains(pid) && *pid != focused_pid);
        self.extra_viewers
            .retain(|pid, _| active_pane_ids.contains(pid) && *pid != focused_pid);
        self.ui
            .extra
            .pane_snapshots
            .retain(|pid, _| active_pane_ids.contains(pid) && *pid != focused_pid);

        let tile_sz = self.grid.params().tile;
        let show_orig = self.ui.diagnostics.grid_show_original;
        let paired_arc = Arc::clone(&snap.raw_jpg_paired_arc);
        let focused_item_key = self.selected.and_then(|i| self.items.get(i)).map(|it| it.key);
        let focused_live_recipe = self.active_edit.as_ref().map(|e| (e.item_key, e.recipe.clone()));
        let focused_live_masks = self.active_edit.as_ref().map(|e| (e.item_key, self.external_masks.clone()));
        let showing_companion = self.showing_jpeg_companion;
        let surround_bg = self.surround_bg;
        let fallback_rect = self
            .content_rect_pts
            .unwrap_or_else(|| egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 480.0)));

        let mut pane_grids: HashMap<u64, Arc<mirume_grid::View>> = HashMap::new();
        let mut pane_viewers: HashMap<u64, mirume_viewer::ViewerView> = HashMap::new();
        let mut any_changed = false;

        for pid in leaf_ids {
            if pid == focused_pid {
                continue;
            }
            let Some((pane_tab_ref, linked_peer)) = self.workspace.pane_active_tab(pid) else {
                continue;
            };
            let is_linked = linked_peer.is_some();
            let pane_tab = pane_tab_ref.clone();
            let pane_kind = pane_tab.pane_kind();
            let pane_rect = pane_rects
                .iter()
                .find(|(id, _, _)| *id == pid)
                .map(|(_, _, r)| *r)
                .unwrap_or(fallback_rect);

            match pane_kind {
                PaneContentKind::Grid => {
                    self.extra_viewers.remove(&pid);
                    let mut entry_newly_created = false;
                    let entry = self.extra_grids.entry(pid).or_insert_with(|| {
                        entry_newly_created = true;
                        let (p_items, p_order) = filter_and_sort_items_multi(
                            snap,
                            &pane_tab.scope,
                            &pane_tab.multi_scopes,
                            &pane_tab.filter,
                        );
                        let mut gm = GridModel::new(
                            p_items.iter().map(to_grid_item).collect(),
                            p_order,
                            Params {
                                viewport_w: pane_rect.width() as f64,
                                viewport_h: pane_rect.height() as f64,
                                tile: tile_sz,
                                ..Params::default()
                            },
                            ppp,
                        );
                        gm.set_group_by_day(pane_tab.filter.sort.groups_by_day());
                        apply_grid_selection(&mut gm, &p_items, pane_tab.selected_key, &pane_tab.selected_keys);
                        if let Some(anchor) = pane_tab.scroll_anchor {
                            gm.set_place_anchor(Some(anchor.into()));
                        } else {
                            gm.set_place_anchor(Some(PlaceAnchor::Top));
                        }
                        let rail_roles_grid = Arc::new(
                            compute_visible_copy_rail_roles(snap, &p_items)
                                .into_iter()
                                .map(|(k, role)| {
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
                        SecondaryGridPane {
                            scope: pane_tab.scope.clone(),
                            multi_scopes: pane_tab.multi_scopes.clone(),
                            filter: pane_tab.filter.clone(),
                            selected_key: pane_tab.selected_key,
                            selected_keys: pane_tab.selected_keys.clone(),
                            snapshot_rev: snap_rev,
                            items: Arc::from(p_items),
                            grid: gm,
                            rail_roles_grid,
                            last_thumb_scroll: 0.0,
                            thumb_scroll_dir: 1.0,
                            anchor_restored: true,
                            cached_view: None,
                        }
                    });
                    if entry_newly_created {
                        any_changed = true;
                    }
                    let before = (entry.grid.params(), entry.grid.scroll());
                    if entry.scope != pane_tab.scope
                        || entry.multi_scopes != pane_tab.multi_scopes
                        || entry.filter != pane_tab.filter
                        || entry.snapshot_rev != snap_rev
                    {
                        let (p_items, p_order) = filter_and_sort_items_multi(
                            snap,
                            &pane_tab.scope,
                            &pane_tab.multi_scopes,
                            &pane_tab.filter,
                        );
                        entry.grid.set_group_by_day(pane_tab.filter.sort.groups_by_day());
                        entry.grid.set_items(p_items.iter().map(to_grid_item).collect(), p_order);
                        entry.rail_roles_grid = Arc::new(
                            compute_visible_copy_rail_roles(snap, &p_items)
                                .into_iter()
                                .map(|(k, role)| {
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
                        entry.items = Arc::from(p_items);
                        entry.scope = pane_tab.scope.clone();
                        entry.multi_scopes = pane_tab.multi_scopes.clone();
                        entry.filter = pane_tab.filter.clone();
                        entry.snapshot_rev = snap_rev;
                        entry.selected_key = None;
                        entry.selected_keys.clear();
                        if !entry.anchor_restored
                            && let Some(anchor) = pane_tab.scroll_anchor
                        {
                            entry.grid.set_place_anchor(Some(anchor.into()));
                            entry.anchor_restored = true;
                        }
                        any_changed = true;
                    }
                    if entry.selected_key != pane_tab.selected_key || entry.selected_keys != pane_tab.selected_keys {
                        entry.selected_key = pane_tab.selected_key;
                        entry.selected_keys = pane_tab.selected_keys.clone();
                        apply_grid_selection(&mut entry.grid, &entry.items, pane_tab.selected_key, &pane_tab.selected_keys);
                        any_changed = true;
                    }
                    entry.grid.set_tile(tile_sz);
                    entry.grid.set_viewport(pane_rect.width() as f64, pane_rect.height() as f64, ppp);
                    entry.grid.set_show_original(show_orig);
                    entry.grid.set_paired_items_arc(Arc::clone(&paired_arc));
                    entry.grid.set_copy_rail_roles_arc(Arc::clone(&entry.rail_roles_grid));
                    if (entry.grid.params(), entry.grid.scroll()) != before {
                        any_changed = true;
                    }
                    if let Some(staged) = entry.grid.stage_view() {
                        entry.cached_view = Some(staged);
                    }
                    let view = entry
                        .cached_view
                        .clone()
                        .unwrap_or_else(|| Arc::new(entry.grid.view()));
                    pane_grids.insert(pid, view);

                    let gs = collect_grid_ui_snapshot(
                        &entry.grid,
                        &entry.items,
                        snap,
                        Some(edited_thumbs),
                        show_orig,
                        !entry.items.is_empty(),
                    );
                    let selected_index = entry
                        .selected_key
                        .and_then(|sk| entry.items.iter().position(|it| it.key == sk));
                    let mut selected_indices: Vec<usize> =
                        entry.grid.selection().iter().map(|i| i as usize).collect();
                    if selected_indices.is_empty()
                        && let Some(idx) = selected_index
                    {
                        selected_indices.push(idx);
                    }
                    let selected_count = selected_indices.len();
                    self.ui.extra.pane_snapshots.insert(
                        pid,
                        PaneSnapshotUi {
                            pane_id: pid,
                            scope: pane_tab.scope.clone(),
                            filter: pane_tab.filter.clone(),
                            items: Arc::clone(&entry.items),
                            total_items: entry.items.len(),
                            selected_index,
                            selected_count,
                            selected_indices,
                            multi_viewer_items: Vec::new(),
                            grid_headers: gs.grid_headers,
                            visible_tiles: gs.visible_tiles,
                            day_bands: gs.day_bands,
                            grid_tile: entry.grid.params().tile as f32,
                            grid_scroll_fraction: gs.grid_scroll_fraction,
                            grid_visible_fraction: gs.grid_visible_fraction,
                            grid_date_range: gs.grid_date_range,
                            day_spans: gs.day_spans,
                            viewer_zoom_pct: None,
                            compare: CompareChoice::Off,
                            log_label: None,
                            video_playing: None,
                            video_time: None,
                            showing_jpeg_companion: false,
                        },
                    );
                }
                PaneContentKind::Viewer => {
                    self.extra_grids.remove(&pid);
                    let target_key = if is_linked {
                        pane_tab.selected_key.or(focused_item_key)
                    } else {
                        pane_tab.selected_key
                    };
                    let multi_items = self.resolve_multi_viewer_items(snap, pid);
                    let (multi_gpu, multi_edited): (Vec<ViewerItem>, HashSet<i64>) = if multi_items.len() >= 2 {
                        let mut v_items = Vec::with_capacity(multi_items.len());
                        let mut edited = HashSet::new();
                        for it in &multi_items {
                            let use_comp = showing_companion && snap.raw_to_jpeg_companion.contains_key(&it.key);
                            v_items.push(self.viewer_item_for_session(snap, it, use_comp));
                            if it.has_edit {
                                edited.insert(it.key);
                            }
                        }
                        (v_items, edited)
                    } else {
                        (Vec::new(), HashSet::new())
                    };
                    let needs_init = !self.extra_viewers.contains_key(&pid);
                    if needs_init {
                        let mut vm = ViewerModel::new();
                        vm.set_lut_resolver(Some(Arc::clone(lut_resolver) as Arc<dyn LutResolver>));
                        vm.set_background(to_viewer_bg(surround_bg));
                        self.extra_viewers.insert(
                            pid,
                            SecondaryViewerPane {
                                scope: pane_tab.scope.clone(),
                                multi_scopes: pane_tab.multi_scopes.clone(),
                                filter: pane_tab.filter.clone(),
                                selected_key: None,
                                snapshot_rev: 0,
                                recipe_hash: String::new(),
                                wb_dragging: false,
                                showing_jpeg_companion: showing_companion,
                                items: Arc::from([]),
                                viewer: vm,
                                cached_view: None,
                            },
                        );
                        any_changed = true;
                    }

                    let need_items_refresh = {
                        let entry = &self.extra_viewers[&pid];
                        entry.scope != pane_tab.scope
                            || entry.multi_scopes != pane_tab.multi_scopes
                            || entry.filter != pane_tab.filter
                            || entry.snapshot_rev != snap_rev
                    };
                    if need_items_refresh {
                        let (p_items, _) = filter_and_sort_items_multi(
                            snap,
                            &pane_tab.scope,
                            &pane_tab.multi_scopes,
                            &pane_tab.filter,
                        );
                        if let Some(entry) = self.extra_viewers.get_mut(&pid) {
                            entry.scope = pane_tab.scope.clone();
                            entry.multi_scopes = pane_tab.multi_scopes.clone();
                            entry.filter = pane_tab.filter.clone();
                            entry.items = Arc::from(p_items);
                        }
                    }

                    let live_match = target_key
                        .and_then(|tk| focused_live_recipe.as_ref().filter(|(fk, _)| *fk == tk))
                        .map(|(_, r)| r.clone());
                    let desired_hash = live_match
                        .as_ref()
                        .map(EditRecipe::content_hash)
                        .unwrap_or_default();
                    let linked_to_focused_single = is_linked
                        && target_key.is_some()
                        && target_key == focused_item_key
                        && multi_items.len() < 2
                        && self.workspace.linked_grid_for_viewer(pid) == Some(focused_pid);
                    let desired_dragging = linked_to_focused_single && self.last_preview_dragging;

                    let need_viewer_update = {
                        let entry = &self.extra_viewers[&pid];
                        entry.selected_key != target_key
                            || entry.snapshot_rev != snap_rev
                            || entry.showing_jpeg_companion != showing_companion
                            || (live_match.is_some()
                                && (entry.recipe_hash != desired_hash || entry.wb_dragging != desired_dragging))
                    };

                    let mut v_item_override: Option<ViewerItem> = None;
                    let mut target_item_opt: Option<SessionItem> = None;
                    let mut active_companion = false;
                    if need_viewer_update
                        && let Some(tk) = target_key
                        && let Some(item) = snap.item_by_key(tk).cloned()
                    {
                        let use_comp = showing_companion && snap.raw_to_jpeg_companion.contains_key(&item.key);
                        active_companion = use_comp;
                        v_item_override = Some(self.viewer_item_for_session(snap, &item, use_comp));
                        target_item_opt = Some(item);
                    }

                    let ppp_f32 = ppp as f32;
                    let scroll_px = self.ui.viewer_multi_scroll_pts.get(&pid).copied().unwrap_or(0.0) * ppp_f32;
                    let live_diagnostics = ViewerDiagnostics {
                        focus_peaking: self.ui.diagnostics.focus_peaking,
                        focus_peaking_strength: self.ui.diagnostics.peaking_strength_f32(),
                        clipping_warning: self.ui.diagnostics.clipping_warnings,
                        active_zones_mask: self.ui.diagnostics.effective_zones_mask(),
                        pixel_grid: true,
                        loupe_enabled: self.ui.diagnostics.loupe_100,
                        loupe_size_px: 220.0 * ppp_f32,
                    };
                    let live_compare = to_viewer_compare(self.compare);
                    let live_active_layer = self.ui.active_layer_idx;
                    let (live_overlay_layer, live_overlay_style, live_overlay_alpha) =
                        resolve_gpu_mask_overlay(&self.ui);
                    let live_crop_editing = self.ui.overlay_tool == OverlayTool::Crop || self.ui.straighten_dragging;
                    let entry = self.extra_viewers.get_mut(&pid).expect("inserted above");
                    entry.viewer.set_background(to_viewer_bg(surround_bg));
                    entry.viewer.set_want_histogram(want_hist && linked_to_focused_single);
                    if linked_to_focused_single {
                        entry.viewer.set_diagnostics(live_diagnostics);
                        entry.viewer.set_compare(live_compare);
                        entry.viewer.set_active_layer_index(live_active_layer);
                        entry.viewer.set_mask_overlay_layer(live_overlay_layer);
                        entry.viewer.set_mask_overlay_style(live_overlay_style, live_overlay_alpha);
                        entry.viewer.set_crop_editing(live_crop_editing);
                    } else {
                        entry.viewer.set_diagnostics(ViewerDiagnostics::default());
                        entry.viewer.set_compare(CompareMode::Off);
                        entry.viewer.set_active_layer_index(None);
                        entry.viewer.set_mask_overlay_layer(None);
                        entry.viewer.set_crop_editing(false);
                    }
                    entry.viewer.set_multi_items(Arc::new(multi_gpu));
                    entry.viewer.set_multi_edited_ids(Arc::new(multi_edited));
                    entry.viewer.set_multi_layout_px(
                        MULTI_PAD_TOP_PTS * ppp_f32,
                        MULTI_PAD_BOTTOM_PTS * ppp_f32,
                        MULTI_PAD_SIDE_PTS * ppp_f32,
                        MULTI_GAP_PTS * ppp_f32,
                        MULTI_MIN_CELL_PTS * ppp_f32,
                    );
                    entry.viewer.set_multi_scroll_px(scroll_px);
                    if need_viewer_update {
                        entry.selected_key = target_key;
                        entry.snapshot_rev = snap_rev;
                        entry.showing_jpeg_companion = showing_companion;
                        entry.wb_dragging = desired_dragging;
                        if let (Some(tk), Some(item), Some(v_item)) =
                            (target_key, target_item_opt.as_ref(), v_item_override)
                        {
                            entry.viewer.set_items(Arc::new(vec![v_item]));
                            entry.viewer.set_current(Some(0));
                            let recipe = if let Some(r) = live_match {
                                r
                            } else {
                                let (mk, vc_cid, _) = snap.resolve_item_target(tk);
                                if let Some(cid) = vc_cid {
                                    library
                                        .virtual_copies(mk)
                                        .ok()
                                        .and_then(|vcs| vcs.into_iter().find(|c| c.id == cid))
                                        .and_then(|c| c.edit_recipe)
                                        .and_then(|b| EditRecipe::from_json_bytes(&b).ok())
                                        .unwrap_or_default()
                                } else {
                                    library
                                        .file_edit(mk)
                                        .ok()
                                        .flatten()
                                        .and_then(|rec| EditRecipe::from_json_bytes(&rec.recipe).ok())
                                        .unwrap_or_default()
                                }
                            };
                            entry.recipe_hash = recipe.content_hash();
                            if let Some((_, masks)) = focused_live_masks.as_ref().filter(|(fk, _)| *fk == tk) {
                                entry.viewer.set_external_masks(Some(Arc::new(masks.clone())));
                            } else if recipe_needs_external_masks(&recipe) {
                                let mk = snap.master_file_key(tk);
                                let (prov, _) = rehydrate_cached_masks_for_recipe(
                                    ai_cache,
                                    mk,
                                    item.size,
                                    item.orientation,
                                    item.pixel_size,
                                    &recipe,
                                );
                                entry.viewer.set_external_masks(Some(Arc::new(prov)));
                            } else {
                                entry.viewer.set_external_masks(None);
                            }
                            entry.viewer.set_recipe(recipe, desired_dragging);
                        } else {
                            entry.viewer.set_items(Arc::new(Vec::new()));
                            entry.viewer.set_current(None);
                        }
                    } else if let Some(tk) = target_key {
                        active_companion = showing_companion && snap.raw_to_jpeg_companion.contains_key(&tk);
                    }
                    if let Some(staged) = entry.viewer.stage_view() {
                        entry.cached_view = Some((*staged).clone());
                    }
                    let view = entry
                        .cached_view
                        .clone()
                        .unwrap_or_else(|| entry.viewer.view());
                    pane_viewers.insert(pid, view);

                    let selected_index = target_key.and_then(|tk| entry.items.iter().position(|it| it.key == tk));
                    let selected_indices: Vec<usize> = if multi_items.len() >= 2 {
                        multi_items
                            .iter()
                            .filter_map(|mi| entry.items.iter().position(|it| it.key == mi.key))
                            .collect()
                    } else {
                        selected_index.into_iter().collect()
                    };
                    let selected_count = if multi_items.len() >= 2 {
                        multi_items.len()
                    } else {
                        usize::from(selected_index.is_some())
                    };
                    let viewer_zoom_pct = match entry.viewer.zoom() {
                        ZoomMode::Fit => None,
                        ZoomMode::Custom { scale, .. } => Some((scale * 100.0).round().max(1.0) as u32),
                    };
                    self.ui.extra.pane_snapshots.insert(
                        pid,
                        PaneSnapshotUi {
                            pane_id: pid,
                            scope: pane_tab.scope.clone(),
                            filter: pane_tab.filter.clone(),
                            items: Arc::clone(&entry.items),
                            total_items: entry.items.len(),
                            selected_index,
                            selected_count,
                            selected_indices,
                            multi_viewer_items: multi_items,
                            grid_headers: Vec::new(),
                            visible_tiles: Vec::new(),
                            day_bands: Vec::new(),
                            grid_tile: tile_sz as f32,
                            grid_scroll_fraction: 0.0,
                            grid_visible_fraction: 1.0,
                            grid_date_range: None,
                            day_spans: Vec::new(),
                            viewer_zoom_pct,
                            compare: if linked_to_focused_single { self.compare } else { CompareChoice::Off },
                            log_label: None,
                            video_playing: None,
                            video_time: None,
                            showing_jpeg_companion: active_companion,
                        },
                    );
                }
            }
        }

        (pane_grids, pane_viewers, any_changed)
    }

}
