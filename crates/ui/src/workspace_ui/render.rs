use std::collections::{HashMap, HashSet};

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    Align, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Layout, Order, Pos2, Rect, Sense, Stroke,
    StrokeKind, Ui, UiBuilder, Vec2,
};

use crate::ctx_menu;
use crate::icons::{self, Icon};
use crate::lucide::Lucide;
use crate::state::{
    Action, ExternalWorkspaceDragKind, Frame, Output, PaneContentKind, PaneGpuViewport, SidebarScope, WindowUi,
    WorkspaceLeafTab, WorkspaceNodeUi, WorkspaceSplitAxis, WorkspaceTreeUi,
};
use crate::theme::{self, Palette, SurroundScheme, semibold};

use super::tree::*;
use super::*;

/// Renders the active `st.extra.workspace_tree` inside `bounds`, emitting
/// `PaneGpuViewport` entries into `out.panes` (plus `out.content` and
/// `out.split_secondary` for 1–2 pane compatibility), `GlassPill` link toggles,
/// draggable split dividers, per-leaf `LeafTabBar` strips, and drag-to-split
/// preview overlays.
pub fn show_workspace_tree(ui: &mut Ui, bounds: Rect, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let tree = st.extra.workspace_tree.clone();
    show_workspace_tree_with(ui, bounds, &tree, st, f, out);
}

/// Renders an explicit [`WorkspaceTreeUi`] inside `bounds` in a single pass
/// (including split dividers, drag overlays, and floating Viewer pane controls).
pub fn show_workspace_tree_with(
    ui: &mut Ui,
    bounds: Rect,
    tree: &WorkspaceTreeUi,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) {
    show_workspace_tree_pass(ui, bounds, tree, st, f, out, false);
}

/// Pass 1 of the two-pass workspace renderer used by `chrome.rs`: lays out leaf
/// rectangles, renders per-leaf `LeafTabBar` strips, and populates `out.panes`,
/// deferring split dividers, focus indicators, drag overlays, and floating Viewer
/// pane controls until [`show_workspace_post_leaf_overlays`] runs after leaf panes.
pub fn show_workspace_tree_base(
    ui: &mut Ui,
    bounds: Rect,
    tree: &WorkspaceTreeUi,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) {
    show_workspace_tree_pass(ui, bounds, tree, st, f, out, true);
}

fn show_workspace_tree_pass(
    ui: &mut Ui,
    bounds: Rect,
    tree: &WorkspaceTreeUi,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
    defer_overlays: bool,
) {
    if !bounds.is_positive() {
        return;
    }

    let glass_active = f.settings.liquid_glass_transparency && !st.extra.reduce_transparency;
    theme::set_liquid_glass_active(ui.ctx(), glass_active);

    let leaves = collect_leaves(&tree.root);
    let total_leaves = leaves.len();
    let shown_strips = leaves_showing_tab_strip(&tree.root, bounds);

    let all_tabs: Vec<&WorkspaceLeafTab> = leaves.iter().flat_map(|l| l.tabs.iter()).collect();
    let active_tab_id = leaves
        .iter()
        .find(|l| l.pane_id == tree.focused_pane_id)
        .map(|l| l.active_tab_id);
    let titles = TabTitleFormatter::format_tabs(&all_tabs, f.sidebar_data, Some(f.filter.rating), active_tab_id);

    let drag_state_id = active_tab_drag_id();
    let mut active_drag: Option<ActiveTabDrag> = ui.ctx().data(|d| d.get_temp(drag_state_id));

    let mut render_ctx = RenderCtx {
        tree,
        total_leaves,
        shown_strips: &shown_strips,
        titles: &titles,
        st,
        f,
        out,
        active_drag: &mut active_drag,
        defer_overlays,
        content_rects: HashMap::new(),
        tab_bar_rects: HashMap::new(),
        tab_pill_rects: HashMap::new(),
    };

    render_node(ui, &tree.root, bounds, &mut render_ctx);
    let content_rects = render_ctx.content_rects;
    let tab_pill_rects = render_ctx.tab_pill_rects;

    if let Some(drag) = active_drag {
        ui.ctx().data_mut(|d| d.insert_temp(drag_state_id, drag));
    }

    ui.ctx().data_mut(|d| {
        d.insert_temp(
            last_layout_id(),
            CachedWorkspaceLayout {
                bounds,
                tab_pill_rects,
                content_rects,
            },
        );
    });

    // Populate backwards-compatible `content` & `split_secondary` from `out.panes`.
    if let Some(first_pane) = out.panes.first() {
        out.content = Some(first_pane.rect);
    }
    if let Some(second_pane) = out.panes.get(1) {
        out.split_secondary = Some(second_pane.rect);
    }

    if !defer_overlays {
        show_workspace_post_leaf_overlays(ui, bounds, tree, st, f, out);
    }
}

/// Pass 2 of the two-pass workspace renderer called by `chrome.rs` AFTER all leaf
/// panes have rendered so leaf widgets never shadow split dividers, drag overlays,
/// active-pane focus bars, or floating Viewer pane controls.
pub fn show_workspace_post_leaf_overlays(
    ui: &mut Ui,
    bounds: Rect,
    tree: &WorkspaceTreeUi,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) {
    if !bounds.is_positive() {
        return;
    }

    let glass_active = f.settings.liquid_glass_transparency && !st.extra.reduce_transparency;
    theme::set_liquid_glass_active(ui.ctx(), glass_active);

    let leaves = collect_leaves(&tree.root);
    let total_leaves = leaves.len();
    let shown_strips = leaves_showing_tab_strip(&tree.root, bounds);
    let rects_by_pane = leaf_rects(&tree.root, bounds);

    let cached = ui.ctx().data(|d| d.get_temp::<CachedWorkspaceLayout>(last_layout_id()));
    let tab_pill_rects = cached
        .as_ref()
        .map(|c| c.tab_pill_rects.clone())
        .unwrap_or_default();
    let content_rects = cached
        .as_ref()
        .filter(|c| !c.content_rects.is_empty())
        .map(|c| c.content_rects.clone())
        .unwrap_or_else(|| {
            let mut map = HashMap::with_capacity(leaves.len());
            for leaf in &leaves {
                if let Some(&pane_rect) = rects_by_pane.get(&leaf.pane_id) {
                    let show_strip =
                        shown_strips.contains(&leaf.pane_id) && !st.focus_mode && pane_rect.height() > LEAF_TAB_BAR_HEIGHT + 16.0;
                    let content_top = if show_strip {
                        pane_rect.min.y + LEAF_TAB_BAR_HEIGHT
                    } else {
                        pane_rect.min.y
                    };
                    map.insert(
                        leaf.pane_id,
                        Rect::from_min_max(Pos2::new(pane_rect.min.x, content_top), pane_rect.max),
                    );
                }
            }
            map
        });

    // 1. Crisp 2 pt top accent bar on the focused leaf when tab bars are hidden (UX Audit #1).
    if total_leaves > 1
        && !st.focus_mode
        && !shown_strips.contains(&tree.focused_pane_id)
        && let Some(&focused_rect) = rects_by_pane.get(&tree.focused_pane_id)
        && focused_rect.width() > 4.0
        && focused_rect.height() > 4.0
    {
        let accent_bar = Rect::from_min_max(
            focused_rect.min,
            Pos2::new(focused_rect.max.x, (focused_rect.min.y + 2.0).min(focused_rect.max.y)),
        );
        ui.painter().rect_filled(accent_bar, CornerRadius::ZERO, f.palette.accent);
    }

    // 2. Interactive split dividers in `Order::Middle` Areas so leaf widgets never shadow them.
    render_split_dividers_rec(ui, &tree.root, bounds, st, f, out);

    // 3. Floating Viewer pane controls (`[Grip | Link]` or `[Link]`) in `Order::Foreground`
    //    (rendered BEFORE the drag handler so dragging the Viewer grip shows live overlays immediately).
    if !st.focus_mode && !st.has_open_modal() && total_leaves > 1 {
        for leaf in &leaves {
            let active_tab = leaf
                .tabs
                .iter()
                .find(|t| t.id == leaf.active_tab_id)
                .or_else(|| leaf.tabs.first());
            if active_tab.is_none_or(|t| t.kind != PaneContentKind::Viewer) {
                continue;
            }
            let Some(&content_rect) = content_rects.get(&leaf.pane_id) else {
                continue;
            };
            paint_link_pane_pill(
                ui,
                tree,
                &leaves,
                &shown_strips,
                bounds,
                content_rect,
                leaf.pane_id,
                leaf.linked_peer,
                st,
                f,
                out,
            );
        }
    }

    let drag_state_id = active_tab_drag_id();
    let active_drag: Option<ActiveTabDrag> = ui.ctx().data(|d| d.get_temp(drag_state_id));
    let pointer_pos = ui.ctx().input(|i| i.pointer.interact_pos().or_else(|| i.pointer.latest_pos()));
    let pointer_down = ui.ctx().input(|i| i.pointer.any_down());
    let esc_cancel = ui.ctx().input(|i| i.key_pressed(egui::Key::Escape));
    let window_rect = ui.ctx().content_rect();
    let asset_pos_id = active_asset_drag_pos_id();

    // 4. In-window Tab / Pane Drag (reorder, cross-pane move/split, tear-off & cross-window streaming).
    if let Some(mut drag) = active_drag {
        let tab_still_exists = leaves.iter().any(|l| l.tabs.iter().any(|t| t.id == drag.tab_id));
        if !tab_still_exists || esc_cancel {
            ui.ctx().data_mut(|d| d.remove_temp::<ActiveTabDrag>(drag_state_id));
            out.actions.push(Action::CrossWindowDragEnd);
        } else {
            let tear_off = pointer_pos.is_some_and(|pos| SplitDropGeometry::is_tear_off(pos, window_rect, 12.0));
            let target = if tear_off {
                None
            } else {
                pointer_pos.and_then(|pos| {
                    resolve_drop_target_for_tree(
                        pos,
                        tree,
                        bounds,
                        DragKind::Tab {
                            source_pane_id: drag.source_pane_id,
                            source_pane_tab_count: drag.source_pane_tab_count,
                        },
                        Some(&tab_pill_rects),
                    )
                })
            };

            if pointer_down {
                match target {
                    Some(WorkspaceDropTarget::TabBar { pane_id: bar_pane_id, bar_rect, insert_index: raw_idx, marker_x }) => {
                        let same_pane = bar_pane_id == drag.source_pane_id;
                        let norm_idx = if same_pane {
                            normalize_tab_insertion_index(raw_idx, Some(drag.source_index))
                        } else {
                            raw_idx
                        };
                        if !same_pane || (drag.source_pane_tab_count > 1 && norm_idx != drag.source_index) {
                            paint_tab_insertion_marker_at(ui.ctx(), f.palette, bar_rect, marker_x);
                        }
                    }
                    Some(WorkspaceDropTarget::Pane { preview_rect, .. }) => {
                        paint_drop_preview(ui.ctx(), f.palette, preview_rect);
                    }
                    None => {}
                }
                if let Some(pos) = pointer_pos {
                    paint_drag_ghost_badge(ui.ctx(), f.palette, pos, &drag.title, Icon::Grid);
                    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                    if drag.last_emitted_pos != Some(pos) {
                        out.actions.push(Action::CrossWindowTabDragUpdate {
                            tab_id: drag.tab_id,
                            title: drag.title.clone(),
                            local_pos: [pos.x, pos.y],
                        });
                        drag.last_emitted_pos = Some(pos);
                    }
                }
                ui.ctx().data_mut(|d| d.insert_temp(drag_state_id, drag));
            } else {
                if tear_off {
                    let pos = pointer_pos.unwrap_or(Pos2::ZERO);
                    out.actions.push(Action::TearOffTabAt {
                        tab_id: drag.tab_id,
                        local_pos: [pos.x, pos.y],
                    });
                } else if let Some(t) = target {
                    match t {
                        WorkspaceDropTarget::TabBar { pane_id: bar_pane_id, insert_index: raw_idx, .. } => {
                            if bar_pane_id == drag.source_pane_id {
                                let norm_idx = normalize_tab_insertion_index(raw_idx, Some(drag.source_index));
                                if drag.source_pane_tab_count > 1 && norm_idx != drag.source_index {
                                    out.actions.push(Action::MoveTabToPaneAt {
                                        tab_id: drag.tab_id,
                                        target_pane_id: bar_pane_id,
                                        split: None,
                                        index: Some(norm_idx),
                                    });
                                }
                            } else {
                                out.actions.push(Action::MoveTabToPaneAt {
                                    tab_id: drag.tab_id,
                                    target_pane_id: bar_pane_id,
                                    split: None,
                                    index: Some(raw_idx),
                                });
                            }
                        }
                        WorkspaceDropTarget::Pane { pane_id, zone, .. } => {
                            let split = zone.split_axis().map(|axis| (axis, zone.inserts_first()));
                            out.actions.push(Action::MoveTabToPaneAt {
                                tab_id: drag.tab_id,
                                target_pane_id: pane_id,
                                split,
                                index: None,
                            });
                        }
                    }
                }
                out.actions.push(Action::CrossWindowDragEnd);
                ui.ctx().data_mut(|d| d.remove_temp::<ActiveTabDrag>(drag_state_id));
            }
        }
        ui.ctx().data_mut(|d| d.remove_temp::<Pos2>(asset_pos_id));
    } else if !st.grid_drag_keys.is_empty() || !st.filmstrip_drag_keys.is_empty() {
        // 2. In-window Asset Drag (Grid thumbnails & Filmstrip tiles) — never interfere over Sidebar.
        let prev_asset_pos: Option<Pos2> = ui.ctx().data(|d| d.get_temp(asset_pos_id));
        let in_sidebar = pointer_pos.is_some_and(|pos| pos.x < bounds.min.x && window_rect.contains(pos));
        let in_inspector = pointer_pos.is_some_and(|pos| pos.x > bounds.max.x && window_rect.contains(pos));

        if esc_cancel {
            st.grid_drag_keys.clear();
            st.grid_drag_paths.clear();
            st.filmstrip_drag_keys.clear();
            ui.ctx().data_mut(|d| d.remove_temp::<Pos2>(asset_pos_id));
            out.actions.push(Action::CrossWindowDragEnd);
        } else if in_sidebar {
            if prev_asset_pos.is_some() {
                ui.ctx().data_mut(|d| d.remove_temp::<Pos2>(asset_pos_id));
                out.actions.push(Action::CrossWindowDragEnd);
            }
            if pointer_down {
                if let Some(pos) = pointer_pos {
                    let count = if !st.grid_drag_keys.is_empty() {
                        st.grid_drag_keys.len()
                    } else {
                        st.filmstrip_drag_keys.len()
                    };
                    let label = if count == 1 { "1 photo".to_owned() } else { format!("{count} photos") };
                    paint_drag_ghost_badge(ui.ctx(), f.palette, pos, &label, Icon::Camera);
                    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                }
            } else if !st.filmstrip_drag_keys.is_empty() {
                st.filmstrip_drag_keys.clear();
            }
        } else {
            let source_is_grid = !st.grid_drag_keys.is_empty();
            let item_keys = if source_is_grid {
                st.grid_drag_keys.clone()
            } else {
                st.filmstrip_drag_keys.clone()
            };
            let label = if item_keys.len() == 1 {
                "1 photo".to_owned()
            } else {
                format!("{} photos", item_keys.len())
            };
            let press_origin = ui.ctx().input(|i| i.pointer.press_origin());
            let source_pane_id = find_asset_source_pane_id(
                &leaves,
                &content_rects,
                tree.focused_pane_id,
                press_origin,
                source_is_grid,
            );
            let tear_off = pointer_pos.is_some_and(|pos| {
                SplitDropGeometry::is_tear_off(pos, window_rect, 12.0) || !window_rect.contains(pos)
            });
            let target = if tear_off || in_inspector {
                None
            } else {
                pointer_pos.and_then(|pos| {
                    resolve_drop_target_for_tree(
                        pos,
                        tree,
                        bounds,
                        DragKind::Asset {
                            source_pane_id,
                            target_shows_viewer: false,
                        },
                        Some(&tab_pill_rects),
                    )
                })
            };

            if pointer_down {
                paint_drop_target(ui.ctx(), f.palette, target);
                if let Some(pos) = pointer_pos {
                    paint_drag_ghost_badge(ui.ctx(), f.palette, pos, &label, Icon::Camera);
                    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                    if prev_asset_pos != Some(pos) {
                        out.actions.push(Action::CrossWindowAssetDragUpdate {
                            item_keys,
                            label,
                            local_pos: [pos.x, pos.y],
                        });
                        ui.ctx().data_mut(|d| d.insert_temp(asset_pos_id, pos));
                    }
                }
            } else {
                if tear_off {
                    let pos = pointer_pos.unwrap_or(Pos2::ZERO);
                    out.actions.push(Action::TearOffAssetsAt {
                        item_keys,
                        local_pos: [pos.x, pos.y],
                    });
                } else if let Some(t) = target {
                    out.actions.push(Action::DropAssetsOnPaneAt {
                        item_keys,
                        target_pane_id: t.target_pane_id(),
                        split: t.split(),
                        index: t.tab_index(),
                    });
                }
                if tear_off || target.is_some() || prev_asset_pos.is_some() {
                    out.actions.push(Action::CrossWindowDragEnd);
                }
                st.grid_drag_keys.clear();
                st.grid_drag_paths.clear();
                st.filmstrip_drag_keys.clear();
                ui.ctx().data_mut(|d| d.remove_temp::<Pos2>(asset_pos_id));
            }
        }
    } else {
        ui.ctx().data_mut(|d| d.remove_temp::<Pos2>(asset_pos_id));
        // 3. Cross-window external drag hover preview when another Mirume window drags over this window.
        if let Some(ext) = st.extra.external_workspace_drag.as_ref() {
            let drag = external_drag_kind_to_drag(&ext.kind);
            let target = resolve_drop_target_for_tree(ext.pointer_pos, tree, bounds, drag, Some(&tab_pill_rects));
            paint_drop_target(ui.ctx(), f.palette, target);
            if window_rect.contains(ext.pointer_pos) {
                let (label, icon) = match &ext.kind {
                    ExternalWorkspaceDragKind::Tab { title } => (title.as_str(), Icon::Grid),
                    ExternalWorkspaceDragKind::Asset { label, .. } => (label.as_str(), Icon::Camera),
                };
                paint_drag_ghost_badge(ui.ctx(), f.palette, ext.pointer_pos, label, icon);
            }
        }
    }
}

fn find_asset_source_pane_id(
    leaves: &[LeafView<'_>],
    content_rects: &HashMap<u64, Rect>,
    focused_pane_id: u64,
    press_origin: Option<Pos2>,
    source_is_grid: bool,
) -> Option<u64> {
    let want_kind = if source_is_grid { PaneContentKind::Grid } else { PaneContentKind::Viewer };
    let is_kind = |leaf: &LeafView<'_>| {
        leaf.tabs
            .iter()
            .find(|t| t.id == leaf.active_tab_id)
            .or_else(|| leaf.tabs.first())
            .is_some_and(|t| t.kind == want_kind)
    };
    if let Some(origin) = press_origin
        && let Some((&pid, _)) = content_rects.iter().find(|(_, r)| r.contains(origin))
        && leaves.iter().find(|l| l.pane_id == pid).is_some_and(is_kind)
    {
        return Some(pid);
    }
    leaves
        .iter()
        .find(|l| l.pane_id == focused_pane_id && is_kind(l))
        .or_else(|| leaves.iter().find(|l| is_kind(l)))
        .map(|l| l.pane_id)
}

struct RenderCtx<'a, 'f> {
    tree: &'a WorkspaceTreeUi,
    total_leaves: usize,
    shown_strips: &'a HashSet<u64>,
    titles: &'a HashMap<u64, FormattedTabTitle>,
    st: &'a mut WindowUi,
    f: &'a Frame<'f>,
    out: &'a mut Output,
    active_drag: &'a mut Option<ActiveTabDrag>,
    defer_overlays: bool,
    content_rects: HashMap<u64, Rect>,
    tab_bar_rects: HashMap<u64, Rect>,
    tab_pill_rects: HashMap<u64, Vec<Rect>>,
}

fn render_node(ui: &mut Ui, node: &WorkspaceNodeUi, rect: Rect, ctx: &mut RenderCtx<'_, '_>) {
    match node {
        WorkspaceNodeUi::Leaf { pane_id, tabs, active_tab_id, linked_peer } => {
            render_leaf(ui, rect, *pane_id, tabs, *active_tab_id, *linked_peer, ctx);
        }
        WorkspaceNodeUi::Split { axis, ratio, first, second, .. } => {
            let (first_rect, second_rect) = split_rects(*axis, *ratio, first, second, rect);
            render_node(ui, first, first_rect, ctx);
            render_node(ui, second, second_rect, ctx);
        }
    }
}

fn render_split_dividers_rec(
    ui: &mut Ui,
    node: &WorkspaceNodeUi,
    rect: Rect,
    st: &WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) {
    if let WorkspaceNodeUi::Split { split_id, axis, ratio, first, second } = node {
        let (first_rect, second_rect) = split_rects(*axis, *ratio, first, second, rect);
        render_split_dividers_rec(ui, first, first_rect, st, f, out);
        render_split_dividers_rec(ui, second, second_rect, st, f, out);
        render_split_divider_area(ui, *split_id, *axis, rect, first_rect, st, f, out);
    }
}

#[allow(clippy::too_many_arguments)]
fn render_split_divider_area(
    ui: &mut Ui,
    split_id: u64,
    axis: WorkspaceSplitAxis,
    split_bounds: Rect,
    first_rect: Rect,
    st: &WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) {
    let p = f.palette;
    let hit_rect = split_divider_hit_rect(axis, split_bounds, first_rect);
    if !hit_rect.is_positive() {
        return;
    }

    let interactive = !st.has_open_modal() && !egui::Popup::is_any_open(ui.ctx());
    let resize_cursor = match axis {
        WorkspaceSplitAxis::Horizontal => CursorIcon::ResizeHorizontal,
        WorkspaceSplitAxis::Vertical => CursorIcon::ResizeVertical,
    };

    // Rendered AFTER all leaf panes inside `CentralPanel`, so reverse-order egui hit-testing
    // guarantees this divider sits above every leaf widget (`grid-header-drag`, `gpu-grid`,
    // `date-timeline`, `viewer-canvas`) on Frame 0 with zero `Area` sizing-pass delay,
    // while staying cleanly underneath `Order::Middle`/`Order::Foreground` modals and popups.
    let resp = ui.interact(
        hit_rect,
        egui::Id::unique(("workspace-split-divider", split_id)),
        if interactive { Sense::click_and_drag() } else { Sense::hover() },
    );

    let active = interactive && (resp.hovered() || resp.dragged());
    if active {
        ui.ctx().set_cursor_icon(resize_cursor);
    }

    if interactive {
        if resp.double_clicked() {
            out.actions.push(Action::SetSplitRatio { split_id, ratio: 0.5 });
        } else if resp.dragged()
            && let Some(pos) = resp.interact_pointer_pos()
        {
            let raw_ratio = match axis {
                WorkspaceSplitAxis::Horizontal => {
                    if split_bounds.width() > 1.0 {
                        (pos.x - split_bounds.min.x) / split_bounds.width()
                    } else {
                        0.5
                    }
                }
                WorkspaceSplitAxis::Vertical => {
                    if split_bounds.height() > 1.0 {
                        (pos.y - split_bounds.min.y) / split_bounds.height()
                    } else {
                        0.5
                    }
                }
            };
            out.actions.push(Action::SetSplitRatio {
                split_id,
                ratio: clamp_split_ratio(raw_ratio),
            });
        }
    }

    let hov_t = theme::anim_bool(
        ui.ctx(),
        resp.id.with("hov"),
        active,
        theme::ChromeTiming::QUICK_FADE,
        st.extra.reduce_motion,
    );
    let (stroke_w, line_color) = if hov_t > 0.05 {
        (1.0 + hov_t, p.accent.gamma_multiply(0.35 + 0.50 * hov_t))
    } else {
        (1.0, p.hairline)
    };
    let stroke = Stroke::new(stroke_w, line_color);
    match axis {
        WorkspaceSplitAxis::Horizontal => {
            ui.painter().vline(first_rect.max.x + 0.5, split_bounds.y_range(), stroke);
        }
        WorkspaceSplitAxis::Vertical => {
            ui.painter().hline(split_bounds.x_range(), first_rect.max.y + 0.5, stroke);
        }
    }
}

fn render_leaf(
    ui: &mut Ui,
    pane_rect: Rect,
    pane_id: u64,
    tabs: &[WorkspaceLeafTab],
    active_tab_id: u64,
    linked_peer: Option<u64>,
    ctx: &mut RenderCtx<'_, '_>,
) {
    let is_focused = ctx.tree.focused_pane_id == pane_id;
    let show_strip = ctx.shown_strips.contains(&pane_id) && !ctx.st.focus_mode;
    let mut content_top = pane_rect.min.y;

    if show_strip && pane_rect.height() > LEAF_TAB_BAR_HEIGHT + 16.0 {
        let strip_rect = Rect::from_min_max(
            pane_rect.min,
            Pos2::new(pane_rect.max.x, pane_rect.min.y + LEAF_TAB_BAR_HEIGHT),
        );
        ctx.tab_bar_rects.insert(pane_id, strip_rect);
        render_leaf_tab_bar(ui, strip_rect, pane_id, tabs, active_tab_id, linked_peer.is_some(), is_focused, ctx);
        content_top = strip_rect.max.y;
    }

    let content_rect = Rect::from_min_max(Pos2::new(pane_rect.min.x, content_top), pane_rect.max);
    ctx.content_rects.insert(pane_id, content_rect);

    // Standalone single-pass focus handling (in two-pass mode `chrome.rs` handles focus
    // after leaf layout with Primary/Secondary clicks and divider/pill guards).
    if !ctx.defer_overlays && !is_focused && ctx.total_leaves > 1 {
        let focus_resp = ui.interact(
            content_rect,
            ui.make_persistent_id(("workspace-pane-focus", pane_id)),
            Sense::click(),
        );
        if focus_resp.clicked() && !ctx.out.actions.contains(&Action::FocusPane(pane_id)) {
            ctx.out.actions.push(Action::FocusPane(pane_id));
        }
    }

    let active_tab = tabs
        .iter()
        .find(|t| t.id == active_tab_id)
        .or_else(|| tabs.first());
    let kind = active_tab.map_or(PaneContentKind::Grid, |t| t.kind);

    ctx.out.panes.push(PaneGpuViewport {
        pane_id,
        tab_id: active_tab_id,
        kind,
        rect: content_rect,
        focused: is_focused,
        linked: linked_peer.is_some(),
    });
}

#[allow(clippy::too_many_arguments)]
fn render_leaf_tab_bar(
    ui: &mut Ui,
    rect: Rect,
    pane_id: u64,
    tabs: &[WorkspaceLeafTab],
    active_tab_id: u64,
    is_linked: bool,
    is_focused: bool,
    ctx: &mut RenderCtx<'_, '_>,
) {
    let p = ctx.f.palette;
    let marks_focus = is_focused && ctx.total_leaves > 1;

    // Bar fill & bottom hairline (accent at 0.45 alpha on focused split pane).
    ui.painter().rect_filled(rect, CornerRadius::ZERO, p.bar);
    let hairline_color = if marks_focus { p.accent.gamma_multiply(0.45) } else { p.hairline };
    ui.painter()
        .hline(rect.x_range(), rect.max.y - 0.5, Stroke::new(1.0, hairline_color));

    // Continuous smooth clearance for macOS traffic lights & floating `[Sidebar][+]` / `[Inspector]` chrome.
    let window_rect = ui.ctx().content_rect();
    let touches_top = rect.min.y <= window_rect.min.y + 1.0 && !ctx.st.focus_mode;
    let touches_left = rect.min.x <= window_rect.min.x + 1.0;
    let touches_right = (rect.max.x - window_rect.max.x).abs() <= 2.0;
    let sidebar_t = ui.ctx().animate_bool_with_time(
        egui::Id::unique("sidebar-panel-slide"),
        !ctx.st.focus_mode && ctx.st.sidebar,
        0.20,
    );
    let inspector_t = ui.ctx().animate_bool_with_time(
        egui::Id::unique("inspector-panel-slide"),
        ctx.st.inspector,
        0.20,
    );
    let floating_lead_right = window_rect.min.x + ctx.f.leading_inset.max(10.0) + 64.0;
    let lead_inset = if touches_top
        && ((sidebar_t < 0.98 && rect.min.x < floating_lead_right) || (touches_left && !ctx.st.sidebar))
    {
        (floating_lead_right - rect.min.x).max(6.0)
    } else {
        6.0
    };
    let floating_trail_left = window_rect.max.x - 42.0;
    let trail_inset = if touches_top
        && ((inspector_t < 0.98 && rect.max.x > floating_trail_left) || (touches_right && !ctx.st.inspector))
    {
        (rect.max.x - floating_trail_left).max(6.0)
    } else {
        6.0
    };

    let inner_min_x = rect.min.x + lead_inset;
    let inner_max_x = (rect.max.x - trail_inset).max(inner_min_x);
    let inner = Rect::from_min_max(
        Pos2::new(inner_min_x, rect.min.y + 3.0),
        Pos2::new(inner_max_x, (rect.max.y - 4.0).max(rect.min.y + 3.0)),
    );
    let count = tabs.len().max(1) as f32;
    let min_needed = count * MIN_TAB_PILL_WIDTH + TAB_PILL_GAP * (count - 1.0);
    let overflows = min_needed > (inner.width() - 26.0).max(0.0) + 0.5;
    let strip_avail_w = (inner.width() - if overflows { 52.0 } else { 26.0 }).max(40.0);
    let share = (strip_avail_w - TAB_PILL_GAP * (count - 1.0)) / count;
    let pill_w = share.floor().clamp(MIN_TAB_PILL_WIDTH, MAX_TAB_PILL_WIDTH);

    // Lay out all interactive child widgets FIRST so window drag never hijacks them.
    let mut interactive_rects: Vec<Rect> = Vec::with_capacity(tabs.len() + 3);
    let mut trailing_empty_start = inner.min.x;

    ui.scope_builder(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;

            let used_w = if overflows {
                strip_avail_w
            } else {
                (count * pill_w + TAB_PILL_GAP * (count - 1.0)).min(strip_avail_w)
            };

            let (strip_box, _) = ui.allocate_exact_size(Vec2::new(used_w, TAB_PILL_HEIGHT), Sense::hover());
            interactive_rects.push(strip_box);
            ui.scope_builder(UiBuilder::new().max_rect(strip_box), |ui| {
                egui::ScrollArea::horizontal()
                    .id_salt(("leaf-tab-scroll", pane_id))
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .scroll_source(egui::scroll_area::ScrollSource::MOUSE_WHEEL)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.horizontal_centered(|ui| {
                            ui.spacing_mut().item_spacing.x = TAB_PILL_GAP;
                            for (tab_index, tab) in tabs.iter().enumerate() {
                                let formatted = ctx.titles.get(&tab.id);
                                let pill_rect = render_tab_pill(
                                    ui,
                                    pane_id,
                                    tab_index,
                                    tabs.len(),
                                    tab,
                                    formatted,
                                    tab.id == active_tab_id,
                                    is_focused,
                                    is_linked && tab.id == active_tab_id,
                                    pill_w,
                                    ctx,
                                );
                                interactive_rects.push(pill_rect);
                            }
                        });
                    });
            });

            // Overflow chevron dropdown menu
            if overflows {
                let (ov_rect, ov_resp) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
                interactive_rects.push(ov_rect);
                if ov_resp.hovered() {
                    ui.painter().rect_filled(ov_rect, CornerRadius::same(5), p.hover);
                }
                icons::paint(
                    ui.painter(),
                    Rect::from_center_size(ov_rect.center(), Vec2::splat(11.0)),
                    Icon::ChevronDown,
                    if ov_resp.hovered() { p.text } else { p.secondary },
                );
                egui::Popup::menu(&ov_resp)
                    .id(ui.make_persistent_id(("leaf-tab-overflow", pane_id)))
                    .show(|ui| {
                        for tab in tabs {
                            let title = ctx.titles.get(&tab.id).map_or(tab.title.as_str(), |t| t.title.as_str());
                            let selected = tab.id == active_tab_id;
                            if ui.selectable_label(selected, title).clicked() {
                                ctx.out.actions.push(Action::SelectTab(tab.id));
                                ui.close();
                            }
                        }
                    });
            }

            // Trailing `+` new tab button (⌥-click duplicates active tab)
            let (plus_rect, plus_resp) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
            interactive_rects.push(plus_rect);
            trailing_empty_start = plus_rect.max.x + 2.0;
            if plus_resp.hovered() {
                ui.painter().rect_filled(plus_rect, CornerRadius::same(5), p.hover);
            }
            icons::paint(
                ui.painter(),
                Rect::from_center_size(plus_rect.center(), Vec2::splat(11.0)),
                Icon::Plus,
                if plus_resp.hovered() { p.text } else { p.secondary },
            );
            let plus_resp = plus_resp.on_hover_text("New Tab (⌥-click to duplicate)");
            if plus_resp.clicked() {
                if ui.input(|i| i.modifiers.alt) {
                    ctx.out.actions.push(Action::DuplicateTabInPane {
                        pane_id,
                        tab_id: active_tab_id,
                    });
                } else {
                    ctx.out.actions.push(Action::NewTabInPane(pane_id));
                }
            }
        },
    );

    // AccessKit label for the strip (`Sense::hover()` never intercepts pointer clicks/drags).
    let strip_id = ui.make_persistent_id(("leaf-tab-bar", pane_id));
    let a11y_resp = ui.interact(rect, strip_id, Sense::hover());
    a11y_resp.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::TabList,
            true,
            if marks_focus { "Active Pane Tabs" } else { "Tabs" },
        )
    });

    // Empty trailing drag band registered strictly AFTER & OUTSIDE all child interactive rects.
    let drag_band = Rect::from_min_max(
        Pos2::new(trailing_empty_start.min(inner.max.x), rect.min.y),
        Pos2::new(inner.max.x, rect.max.y),
    );
    if drag_band.width() >= 4.0 && drag_band.height() >= 4.0 {
        let bg_resp = ui.interact(drag_band, strip_id.with("empty-drag"), Sense::click_and_drag());
        let press_origin = ui.ctx().input(|i| i.pointer.press_origin());
        let pointer_in_child = press_origin.is_some_and(|pt| interactive_rects.iter().any(|r| r.contains(pt)));
        let drag_active = ctx.active_drag.is_some()
            || !ctx.st.grid_drag_keys.is_empty()
            || !ctx.st.filmstrip_drag_keys.is_empty();

        if !is_focused && bg_resp.clicked() && !ctx.out.actions.contains(&Action::FocusPane(pane_id)) {
            ctx.out.actions.push(Action::FocusPane(pane_id));
        }
        if touches_top && !pointer_in_child && !drag_active && !ctx.st.has_open_modal() {
            if bg_resp.drag_started() {
                ctx.out.actions.push(Action::StartWindowDrag);
            }
            if bg_resp.double_clicked() {
                ctx.out.actions.push(Action::ZoomWindow);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_tab_pill(
    ui: &mut Ui,
    pane_id: u64,
    tab_index: usize,
    pane_tab_count: usize,
    tab: &WorkspaceLeafTab,
    formatted: Option<&FormattedTabTitle>,
    is_selected: bool,
    is_focused_leaf: bool,
    is_linked: bool,
    width: f32,
    ctx: &mut RenderCtx<'_, '_>,
) -> Rect {
    let p = ctx.f.palette;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, TAB_PILL_HEIGHT), Sense::click_and_drag());
    ctx.tab_pill_rects.entry(pane_id).or_default().push(rect);
    let hovered = resp.hovered();
    let shows_close = hovered || (is_selected && width >= 130.0);

    let close_rect = Rect::from_min_size(Pos2::new(rect.left() + 3.0, rect.center().y - 8.0), Vec2::splat(16.0));
    let close_hit = shows_close && resp.interact_pointer_pos().is_some_and(|pos| close_rect.contains(pos));
    let press_origin = ui.ctx().input(|i| i.pointer.press_origin());
    let started_on_close = shows_close && press_origin.is_some_and(|pos| close_rect.contains(pos));

    if resp.middle_clicked() {
        ctx.out.actions.push(Action::CloseTab(tab.id));
    } else if resp.clicked() {
        if close_hit {
            ctx.out.actions.push(Action::CloseTab(tab.id));
        } else {
            ctx.out.actions.push(Action::SelectTab(tab.id));
        }
    }

    let title_str = formatted.map_or(tab.title.as_str(), |ft| ft.title.as_str());
    if resp.drag_started() && !started_on_close {
        *ctx.active_drag = Some(ActiveTabDrag {
            tab_id: tab.id,
            source_pane_id: pane_id,
            source_pane_tab_count: pane_tab_count,
            source_index: tab_index,
            title: title_str.to_owned(),
            last_emitted_pos: None,
        });
    }

    if ui.is_rect_visible(rect) {
        let radius = CornerRadius::same(6);
        let bg = if is_selected {
            if is_focused_leaf {
                p.sidebar_selected
            } else {
                p.sidebar_selected.gamma_multiply(0.65)
            }
        } else if hovered {
            p.hover
        } else {
            Color32::TRANSPARENT
        };
        if bg.a() > 0 {
            ui.painter().rect_filled(rect, radius, bg);
        }

        // Bottom accent bar on selected tab in focused pane
        if is_selected && is_focused_leaf {
            let accent_bar = Rect::from_min_max(
                Pos2::new(rect.left() + 8.0, rect.bottom() - 2.0),
                Pos2::new(rect.right() - 8.0, rect.bottom()),
            );
            ui.painter().rect_filled(accent_bar, CornerRadius::same(1), p.accent);
        }

        // Leading close button when hovered or wide selected
        if shows_close {
            let close_hov = ui.rect_contains_pointer(close_rect);
            if close_hov {
                ui.painter().circle_filled(close_rect.center(), 7.0, p.hover);
            }
            icons::paint(
                ui.painter(),
                Rect::from_center_size(close_rect.center(), Vec2::splat(7.5)),
                Icon::Close,
                if close_hov { p.text } else { p.secondary },
            );
        }

        // Icon + title + filter dot + optional badge
        let fg = if is_selected && is_focused_leaf { p.text } else { p.secondary };
        let mut x = rect.left() + if shows_close { 21.0 } else { 8.0 };
        let right_edge = rect.right() - 8.0;

        let icon = if is_linked {
            Icon::Link
        } else if tab.kind == PaneContentKind::Viewer {
            Icon::Eye
        } else {
            scope_icon(&tab.scope)
        };
        let icon_color = if is_linked { p.accent } else { fg };
        icons::paint(
            ui.painter(),
            Rect::from_center_size(Pos2::new(x + 6.0, rect.center().y), Vec2::splat(11.5)),
            icon,
            icon_color,
        );
        x += 16.0;

        // Reserve space on the right for filter indicator dot (5×5 pt) and optional badge
        let mut right_limit = right_edge;
        let has_dot = formatted.map_or(tab.filtered, |ft| ft.filtered_dot);
        if let Some(badge) = formatted.and_then(|ft| ft.filter_badge.as_deref()) {
            let b_galley = ui.painter().layout_no_wrap(
                badge.to_owned(),
                FontId::new(9.5, semibold()),
                p.accent,
            );
            let bw = b_galley.size().x + 8.0;
            if right_limit - bw > x + 20.0 {
                let brect = Rect::from_min_size(
                    Pos2::new(right_limit - bw, rect.center().y - 7.5),
                    Vec2::new(bw, 15.0),
                );
                ui.painter()
                    .rect_filled(brect, CornerRadius::same(7), p.accent.gamma_multiply(0.18));
                ui.painter().galley(
                    Pos2::new(brect.center().x - b_galley.size().x * 0.5, brect.center().y - b_galley.size().y * 0.5),
                    b_galley,
                    p.accent,
                );
                right_limit = brect.left() - 4.0;
            }
        }
        if has_dot && right_limit - 8.0 > x + 12.0 {
            let dot_center = Pos2::new(right_limit - 3.0, rect.center().y);
            ui.painter().circle_filled(dot_center, 2.5, p.accent);
            right_limit -= 9.0;
        }

        let title_str = formatted.map_or(tab.title.as_str(), |ft| ft.title.as_str());
        let avail_w = (right_limit - x).max(0.0);
        if avail_w > 6.0 {
            let font = if is_selected {
                FontId::new(11.0, semibold())
            } else {
                FontId::new(11.0, FontFamily::Proportional)
            };
            let mut job = LayoutJob::single_section(
                title_str.to_owned(),
                TextFormat { font_id: font, color: fg, ..Default::default() },
            );
            job.wrap = TextWrapping {
                max_width: avail_w,
                max_rows: 1,
                break_anywhere: true,
                overflow_character: Some('…'),
            };
            let galley = ui.painter().layout_job(job);
            ui.painter()
                .galley(Pos2::new(x, rect.center().y - galley.size().y * 0.5), galley, fg);
        }
    }

    let tooltip = formatted.map_or(tab.title.as_str(), |ft| ft.tooltip.as_str());
    let resp = resp.on_hover_cursor(CursorIcon::Grab).on_hover_text(tooltip);
    if resp.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    }
    ctx_menu::context_menu(&resp, p, |ui| {
        if ctx_menu::item(ui, Lucide::Plus, ctx.f.tr.t("tab-new")).clicked() {
            ctx.out.actions.push(Action::NewTabInPane(pane_id));
            ui.close();
        }
        if ctx_menu::item(ui, Lucide::Copy, ctx.f.tr.t("ctx-duplicate-tab")).clicked() {
            ctx.out.actions.push(Action::DuplicateTabInPane {
                pane_id,
                tab_id: tab.id,
            });
            ui.close();
        }
        ctx_menu::separator(ui);
        if ctx_menu::item(ui, Lucide::Columns2, ctx.f.tr.t("cmd-pane-split-right")).clicked() {
            ctx.out.actions.push(Action::SplitPane {
                pane_id,
                axis: WorkspaceSplitAxis::Horizontal,
            });
            ui.close();
        }
        if ctx_menu::item(ui, Lucide::Rows2, ctx.f.tr.t("cmd-pane-split-down")).clicked() {
            ctx.out.actions.push(Action::SplitPane {
                pane_id,
                axis: WorkspaceSplitAxis::Vertical,
            });
            ui.close();
        }
        if ctx_menu::item(ui, Lucide::AppWindowMac, ctx.f.tr.t("ctx-move-tab-new-window")).clicked() {
            ctx.out.actions.push(Action::TearOffTabToNewWindow(tab.id));
            ui.close();
        }
        ctx_menu::separator(ui);
        if ctx_menu::item(ui, Lucide::X, ctx.f.tr.t("cmd-tab-close")).clicked() {
            ctx.out.actions.push(Action::CloseTab(tab.id));
            ui.close();
        }
        if ctx_menu::item_enabled(ui, pane_tab_count > 1, Lucide::X, ctx.f.tr.t("ctx-close-other-tabs")).clicked() {
            ctx.out.actions.push(Action::CloseOtherTabsInPane {
                pane_id,
                keep_tab_id: tab.id,
            });
            ui.close();
        }
    });
    rect
}

#[allow(clippy::too_many_arguments)]
pub(super) fn viewer_controls_pill_rect(
    leaves: &[LeafView<'_>],
    shown_strips: &HashSet<u64>,
    bounds: Rect,
    content_rect: Rect,
    pane_id: u64,
    linked_peer: Option<u64>,
    st: &WindowUi,
    f: &Frame<'_>,
) -> Option<(Rect, bool)> {
    if st.has_open_modal() || st.focus_mode || leaves.len() <= 1 {
        return None;
    }

    let linked_to_grid = linked_peer.is_some_and(|peer_id| {
        leaves
            .iter()
            .find(|l| l.pane_id == peer_id)
            .is_some_and(|l| {
                l.tabs
                    .iter()
                    .find(|t| t.id == l.active_tab_id)
                    .or_else(|| l.tabs.first())
                    .is_some_and(|t| t.kind == PaneContentKind::Grid)
            })
    });
    let left_fs_docked = !linked_to_grid
        && !f.items.is_empty()
        && st.filmstrip_pinned
        && !st.focus_mode
        && st.filmstrip_edge == crate::state::FilmstripEdge::Left;
    let left_fs_inset = if left_fs_docked {
        let left_max = (content_rect.width() - 120.0).clamp(70.0, 336.0);
        st.filmstrip_left_width.clamp(70.0, left_max).round()
    } else {
        0.0
    };
    let photo_rect = Rect::from_min_max(
        Pos2::new((content_rect.min.x + left_fs_inset).min(content_rect.max.x), content_rect.min.y),
        content_rect.max,
    );
    if photo_rect.width() < 96.0 || photo_rect.height() < 64.0 {
        return None;
    }

    let needs_grip = !shown_strips.contains(&pane_id);
    let pill_w = if needs_grip { 54.0 } else { 28.0 };
    let pill_h = 24.0;

    let mut right_edge = photo_rect.max.x - 10.0;
    let touches_top_right_inspector_closed = !st.inspector
        && !st.inspector_peeked
        && (photo_rect.max.x - bounds.max.x).abs() < 2.0
        && (photo_rect.min.y - bounds.min.y).abs() < 2.0;
    if touches_top_right_inspector_closed {
        right_edge -= 38.0;
    }
    let pill_x = (right_edge - pill_w).max(photo_rect.min.x + 6.0);
    let pill_y = photo_rect.min.y + 6.0;
    Some((Rect::from_min_size(Pos2::new(pill_x, pill_y), Vec2::new(pill_w, pill_h)), needs_grip))
}

#[allow(clippy::too_many_arguments)]
fn paint_link_pane_pill(
    ui: &mut Ui,
    tree: &WorkspaceTreeUi,
    leaves: &[LeafView<'_>],
    shown_strips: &HashSet<u64>,
    bounds: Rect,
    content_rect: Rect,
    pane_id: u64,
    linked_peer: Option<u64>,
    st: &WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) {
    let Some((target_rect, needs_grip)) =
        viewer_controls_pill_rect(leaves, shown_strips, bounds, content_rect, pane_id, linked_peer, st, f)
    else {
        return;
    };

    let linked = linked_peer.is_some();
    let is_light = theme::surround_is_light(f.surround_bg);
    let scheme = SurroundScheme { is_light };
    let tip = if linked { "Unlink Pane (Grid ↔ Viewer)" } else { "Link Pane (Grid ↔ Viewer)" };

    egui::Area::new(egui::Id::unique(("workspace-link-pane-area", pane_id)))
        .order(Order::Foreground)
        .fixed_pos(target_rect.min)
        .interactable(true)
        .show(ui.ctx(), |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            let (pill_rect, _) = ui.allocate_exact_size(target_rect.size(), Sense::hover());

            if needs_grip {
                let grip_rect = Rect::from_min_size(pill_rect.min, Vec2::new(26.0, pill_rect.height()));
                let link_rect = Rect::from_min_size(
                    Pos2::new(pill_rect.min.x + 26.0, pill_rect.min.y),
                    Vec2::new(28.0, pill_rect.height()),
                );
                let grip_resp = ui
                    .interact(grip_rect, egui::Id::unique(("workspace-viewer-grip", pane_id)), Sense::click_and_drag())
                    .on_hover_cursor(CursorIcon::Grab)
                    .on_hover_text(f.tr.t("pane-drag-handle-tooltip"));
                if grip_resp.dragged() {
                    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                }
                let link_resp = ui
                    .interact(link_rect, egui::Id::unique(("workspace-viewer-link", pane_id)), Sense::click())
                    .on_hover_text(tip);

                let hovered = grip_resp.hovered() || grip_resp.dragged() || link_resp.hovered();
                let hov_t = theme::anim_bool(
                    ui.ctx(),
                    egui::Id::unique(("workspace-viewer-pill-hov", pane_id)),
                    hovered,
                    theme::ChromeTiming::QUICK_FADE,
                    st.extra.reduce_motion,
                );
                // Multi-button capsule: interactive_press MUST be 0.0.
                crate::widgets::paint_glass_pill_shell(
                    ui.painter(),
                    out,
                    pill_rect,
                    ui.ctx().pixels_per_point(),
                    is_light,
                    0.0,
                    hov_t,
                    1.0,
                );

                let grip_color = if grip_resp.hovered() || grip_resp.dragged() {
                    scheme.ink_primary()
                } else {
                    scheme.ink_secondary()
                };
                icons::paint(
                    ui.painter(),
                    Rect::from_center_size(grip_rect.center(), Vec2::splat(12.0)),
                    Icon::Grip,
                    grip_color,
                );

                ui.painter().vline(
                    pill_rect.min.x + 26.0,
                    (pill_rect.min.y + 5.0)..=(pill_rect.max.y - 5.0),
                    Stroke::new(1.0, scheme.rim_color(0.0, 1.0)),
                );

                let link_color = if linked { f.palette.accent } else { scheme.ink_primary() };
                icons::paint(
                    ui.painter(),
                    Rect::from_center_size(link_rect.center(), Vec2::splat(13.0)),
                    Icon::Link,
                    link_color,
                );

                if grip_resp.drag_started()
                    && let Some((tab_id, tab_index, pane_tab_count, title)) = active_tab_info_for_pane(tree, pane_id)
                {
                    begin_pane_drag(ui.ctx(), pane_id, tab_id, pane_tab_count, tab_index, title);
                }
                if link_resp.clicked() {
                    out.actions.push(Action::ToggleLinkPanes(pane_id));
                }
            } else {
                let resp = ui
                    .interact(pill_rect, egui::Id::unique(("workspace-viewer-link", pane_id)), Sense::click())
                    .on_hover_text(tip);
                let hovered = resp.hovered();
                let pressed = if resp.is_pointer_button_down_on() { 1.0 } else { 0.0 };
                let hov_t = theme::anim_bool(
                    ui.ctx(),
                    resp.id.with("hov"),
                    hovered,
                    theme::ChromeTiming::QUICK_FADE,
                    st.extra.reduce_motion,
                );
                crate::widgets::paint_glass_pill_shell(
                    ui.painter(),
                    out,
                    pill_rect,
                    ui.ctx().pixels_per_point(),
                    is_light,
                    pressed,
                    hov_t,
                    1.0,
                );

                let icon_color = if linked { f.palette.accent } else { scheme.ink_primary() };
                icons::paint(
                    ui.painter(),
                    Rect::from_center_size(pill_rect.center(), Vec2::splat(13.0)),
                    Icon::Link,
                    icon_color,
                );
                if resp.clicked() {
                    out.actions.push(Action::ToggleLinkPanes(pane_id));
                }
            }
        });
}

fn paint_drop_target(ctx: &egui::Context, p: &Palette, target: Option<WorkspaceDropTarget>) {
    match target {
        Some(WorkspaceDropTarget::TabBar { bar_rect, marker_x, .. }) => {
            paint_tab_insertion_marker_at(ctx, p, bar_rect, marker_x);
        }
        Some(WorkspaceDropTarget::Pane { preview_rect, .. }) => {
            paint_drop_preview(ctx, p, preview_rect);
        }
        None => {}
    }
}

fn paint_drop_preview(ctx: &egui::Context, p: &Palette, preview_rect: Rect) {
    let painter = ctx.layer_painter(egui::LayerId::new(Order::Foreground, egui::Id::unique("workspace-drop-preview")));
    let radius = CornerRadius::same(10);
    painter.rect_filled(preview_rect, radius, p.accent.gamma_multiply(0.16));
    painter.rect_stroke(
        preview_rect,
        radius,
        Stroke::new(2.0, p.accent.gamma_multiply(0.85)),
        StrokeKind::Inside,
    );
}

fn paint_tab_insertion_marker_at(ctx: &egui::Context, p: &Palette, bar_rect: Rect, x: f32) {
    let painter = ctx.layer_painter(egui::LayerId::new(Order::Foreground, egui::Id::unique("workspace-tab-insert")));
    let clamped_x = x.clamp(bar_rect.min.x + 2.0, (bar_rect.max.x - 2.0).max(bar_rect.min.x + 2.0));
    painter.vline(
        clamped_x,
        (bar_rect.min.y + 4.0)..=(bar_rect.max.y - 5.0),
        Stroke::new(2.0, p.accent),
    );
}

fn paint_drag_ghost_badge(ctx: &egui::Context, p: &Palette, ptr: Pos2, label: &str, icon: Icon) {
    let painter = ctx.layer_painter(egui::LayerId::new(Order::Tooltip, egui::Id::unique("workspace-drag-ghost")));
    let mut job = LayoutJob::single_section(
        label.to_owned(),
        TextFormat {
            font_id: FontId::new(11.5, semibold()),
            color: p.text,
            ..Default::default()
        },
    );
    job.wrap = TextWrapping {
        max_width: 180.0,
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let galley = painter.layout_job(job);
    let pad_x = 8.0;
    let icon_w = 12.0;
    let gap = 5.0;
    let w = (pad_x + icon_w + gap + galley.size().x + pad_x).max(48.0);
    let h = 24.0;
    let badge_rect = Rect::from_min_size(Pos2::new(ptr.x + 14.0, ptr.y + 12.0), Vec2::new(w, h));
    let radius = CornerRadius::same(7);
    painter.rect_filled(badge_rect, radius, p.surface_elevated);
    painter.rect_stroke(
        badge_rect,
        radius,
        Stroke::new(1.0, p.accent.gamma_multiply(0.70)),
        StrokeKind::Inside,
    );
    let icon_rect = Rect::from_center_size(
        Pos2::new(badge_rect.min.x + pad_x + icon_w * 0.5, badge_rect.center().y),
        Vec2::splat(icon_w),
    );
    icons::paint(&painter, icon_rect, icon, p.accent);
    painter.galley(
        Pos2::new(
            badge_rect.min.x + pad_x + icon_w + gap,
            badge_rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        p.text,
    );
}

pub(super) fn scope_icon(scope: &SidebarScope) -> Icon {
    match scope {
        SidebarScope::AllMedia => Icon::Grid,
        SidebarScope::Root(_) | SidebarScope::Folder { .. } => Icon::Folder,
        SidebarScope::Album(_) => Icon::Album,
        SidebarScope::SmartAlbum(_) => Icon::SmartAlbum,
        SidebarScope::Camera(_) | SidebarScope::UnknownCamera | SidebarScope::CameraCard(_) => Icon::Camera,
        SidebarScope::MissingFiles => Icon::Warning,
        SidebarScope::Bin => Icon::StagingTray,
        SidebarScope::OsTrash | SidebarScope::ImmichBin => Icon::Trash,
        SidebarScope::ImmichAll | SidebarScope::ImmichAlbum(_) => Icon::Cloud,
    }
}
