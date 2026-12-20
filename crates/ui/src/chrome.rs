//! Borderless macOS window chrome orchestrator (`LibraryWindowController` parity):
//! delegates to the dedicated modules (`sidebar`, `grid_ui`, `viewer_ui`,
//! `inspector`), floating corner chrome buttons when panels are collapsed,
//! floating bottom-left progress pill, empty state, drop overlay, tabbed
//! Settings window (General + Team), Keyboard Shortcuts cheat sheet, and About.
//!
//! The chrome never mutates library state directly: it returns [`Action`]s
//! routed through `App` and the command registry (Design Rule 1).

use std::time::Duration;

use egui::{
    Align, Align2, Color32, CornerRadius, FontFamily, FontId, Key, Layout, Margin, Modifiers, Order, Pos2, Rect,
    RichText, Sense, Stroke, StrokeKind, Ui, Vec2,
};
use mirume_core::{CommandId, catalog};

use crate::design::{self, ButtonVariant, ModalSheetConfig};
use crate::dialogs;
use crate::grid_ui;
use crate::i18n::Language;
use crate::icons::{self, Icon};
use crate::inspector;
use crate::sidebar;
use crate::theme::{Palette, semibold};
use crate::viewer_ui;
use crate::widgets;
use crate::workspace_ui;

pub use crate::state::*;

pub const TOOLBAR_HEIGHT: f32 = grid_ui::GRID_HEADER_HEIGHT;
pub const STATUS_HEIGHT: f32 = 24.0;
pub const TRAFFIC_LIGHT_INSET: f32 = 92.0;

const INSPECTOR_PEEK_ZONE: f32 = 16.0;
const INSPECTOR_PEEK_DWELL_SECS: f64 = 0.18;
const INSPECTOR_PEEK_GRACE_SECS: f64 = 0.18;

#[derive(Clone, Copy, Debug, Default)]
struct InspectorPeekTimer {
    entered_at: Option<f64>,
    left_at: Option<f64>,
}

fn cmd(id: CommandId) -> Action {
    Action::Command(id, Vec::new())
}

pub fn show(ui: &mut egui::Ui, st: &mut WindowUi, f: Frame<'_>) -> Output {
    let mut out = Output::default();
    let p = f.palette;
    let window_rect = ui.max_rect();
    let glass_active = f.settings.liquid_glass_transparency && !st.extra.reduce_transparency;
    crate::theme::set_liquid_glass_active(ui.ctx(), glass_active);
    crate::theme::set_reduce_motion(ui.ctx(), st.extra.reduce_motion);
    crate::theme::set_reduce_transparency(ui.ctx(), st.extra.reduce_transparency);
    crate::theme::set_ui_language(ui.ctx(), f.tr.language());
    // Reset per-frame inspector straighten-drag flag before Inspector widgets run.
    st.straighten_dragging = false;

    // Keep `st.focus_area` consistent when panels hide or the active workspace pane
    // switches between Grid and Viewer.
    let focused_is_viewer = if st.force_viewer {
        true
    } else if st.focus_mode {
        f.viewing && f.selected_item.is_some()
    } else {
        effective_workspace_tree(st, &f)
            .focused_pane_kind()
            .map_or(f.viewing, |k| k == PaneContentKind::Viewer)
    };
    let active_content_focus = if focused_is_viewer {
        KeyboardFocusArea::Viewer
    } else {
        KeyboardFocusArea::Grid
    };
    match st.focus_area {
        KeyboardFocusArea::Grid if focused_is_viewer => st.focus_area = KeyboardFocusArea::Viewer,
        KeyboardFocusArea::Viewer if !focused_is_viewer => st.focus_area = KeyboardFocusArea::Grid,
        KeyboardFocusArea::Sidebar if st.focus_mode || !st.sidebar => st.focus_area = active_content_focus,
        KeyboardFocusArea::Inspector if !st.inspector && !st.inspector_peeked => st.focus_area = active_content_focus,
        _ => {}
    }

    // When zoomed in inside the Viewer, clear non-text keyboard focus on Space so
    // holding Space to pan never accidentally activates a Sidebar or Inspector button.
    if focused_is_viewer
        && f.viewer_zoom_pct.is_some()
        && !ui.ctx().text_edit_focused()
        && !st.has_open_modal()
        && !egui::Popup::is_any_open(ui.ctx())
        && ui.ctx().input(|i| i.key_down(egui::Key::Space) && !i.modifiers.command && !i.modifiers.ctrl && !i.modifiers.alt)
    {
        ui.ctx().memory_mut(|mem| mem.move_focus(egui::FocusDirection::None));
    }

    // Borderless Swift-exact layout with silky 120 Hz slide animations (0% idle CPU);
    // snaps immediately when *Reduce Motion* is active:
    // - Sidebar glides edge-to-edge on the left (owning top-left traffic lights + `+` + toggle).
    // - Inspector glides edge-to-edge on the right (works even in Focus Mode!).
    let want_sidebar = !st.focus_mode && st.sidebar;
    let sidebar_t = crate::theme::anim_bool(
        ui.ctx(),
        egui::Id::unique("sidebar-panel-slide"),
        want_sidebar,
        0.20,
        st.extra.reduce_motion,
    );
    let inspector_t = crate::theme::anim_bool(
        ui.ctx(),
        egui::Id::unique("inspector-panel-slide"),
        st.inspector,
        0.20,
        st.extra.reduce_motion,
    );

    if sidebar_t > 0.001 {
        sidebar::show_animated(ui, st, &f, &mut out, sidebar_t);
    }
    if inspector_t > 0.001 {
        inspector::show_animated(ui, st, &f, &mut out, inspector_t);
    }

    let mut progress_anchor_rect = window_rect;
    let mut leading_viewer_touches_top = false;
    let mut trailing_viewer_touches_top = false;

    egui::CentralPanel::no_frame().show(ui, |ui| {
        let full_rect = ui.max_rect();
        let rect = full_rect;
        progress_anchor_rect = rect;

        if st.force_viewer {
            out.content = Some(rect);
            if st.animate_overlay {
                moving_panel(ui, rect, st, &f);
            }
        } else if f.roots.is_empty() {
            if f.progress.is_some() {
                ui.painter().rect_filled(rect, 0.0, p.content);
                paint_titlebar_drag_band(ui, rect, st, &f, sidebar_t, inspector_t, &mut out);
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(rect)
                        .layout(Layout::centered_and_justified(egui::Direction::TopDown)),
                    |ui| {
                        ui.horizontal_centered(|ui| {
                            ui.add(egui::Spinner::new().size(14.0).color(p.secondary));
                            ui.label(RichText::new(f.progress.unwrap_or_default()).color(p.secondary));
                        });
                    },
                );
            } else {
                empty_state(ui, rect, st, &f, sidebar_t, inspector_t, &mut out);
            }
        } else if st.focus_mode {
            st.rendering_pane_focused = true;
            st.rendering_pane_id = None;
            let modal_or_popup_open = st.has_open_modal() || egui::Popup::is_any_open(ui.ctx());
            if !modal_or_popup_open
                && ui.ctx().input(|i| {
                    (i.pointer.button_pressed(egui::PointerButton::Primary)
                        || i.pointer.button_pressed(egui::PointerButton::Secondary))
                        && i.pointer.interact_pos().is_some_and(|pos| rect.contains(pos))
                })
            {
                st.focus_area = if f.viewing && f.selected_item.is_some() {
                    KeyboardFocusArea::Viewer
                } else {
                    KeyboardFocusArea::Grid
                };
            }
            if f.viewing && f.selected_item.is_some() {
                let photo = viewer_ui::viewer_area(ui, rect, st, &f, &mut out);
                out.content = Some(photo);
            } else {
                let grid_rect = show_grid_column(ui, rect, st, &f, sidebar_t, inspector_t, &mut out);
                out.content = Some(grid_rect);
            }
        } else {
            // Unified N-Pane & Single-Pane Workspace Tree (two-pass):
            // 1. `show_workspace_tree_base` lays out leaf rects & renders per-leaf `LeafTabBar`s.
            // 2. Each leaf renders its inner Grid / Viewer chrome & GPU viewport.
            // 3. `show_workspace_post_leaf_overlays` renders split dividers (`Order::Middle`),
            //    active-pane focus accents, floating Viewer pane controls (`Order::Foreground`),
            //    and drag-to-split / tear-off overlays AFTER leaves so nothing shadows them.
            let effective_tree = effective_workspace_tree(st, &f);
            workspace_ui::show_workspace_tree_base(ui, rect, &effective_tree, st, &f, &mut out);

            let focus_press_pos = ui.ctx().input(|i| {
                (i.pointer.button_pressed(egui::PointerButton::Primary)
                    || i.pointer.button_pressed(egui::PointerButton::Secondary))
                    .then(|| i.pointer.interact_pos())
                    .flatten()
            });
            let modal_or_popup_open = st.has_open_modal() || egui::Popup::is_any_open(ui.ctx());
            let leaf_panes = out.panes.clone();

            leading_viewer_touches_top = leaf_panes.iter().any(|pane| {
                pane.kind == PaneContentKind::Viewer
                    && pane.rect.min.y <= full_rect.min.y + 1.0
                    && (pane.rect.min.x <= full_rect.min.x + 1.0
                        || (sidebar_t < 0.98
                            && pane.rect.min.x < window_rect.min.x + f.leading_inset.max(10.0) + 68.0))
            });
            trailing_viewer_touches_top = leaf_panes.iter().any(|pane| {
                pane.kind == PaneContentKind::Viewer
                    && pane.rect.min.y <= full_rect.min.y + 1.0
                    && ((pane.rect.max.x - full_rect.max.x).abs() <= 2.0
                        || (inspector_t < 0.98 && pane.rect.max.x > window_rect.max.x - 46.0))
            });

            let lead_hit = (sidebar_t < 0.98)
                .then(|| floating_leading_hit_rect(window_rect, &f, leading_viewer_touches_top));
            let trail_hit = (inspector_t < 0.98)
                .then(|| floating_trailing_hit_rect(window_rect, trailing_viewer_touches_top));
            let press_on_overlay = focus_press_pos.is_some_and(|pos| {
                lead_hit.is_some_and(|r| r.contains(pos))
                    || trail_hit.is_some_and(|r| r.contains(pos))
                    || workspace_ui::point_hits_split_divider(&effective_tree.root, rect, pos)
                    || workspace_ui::point_hits_viewer_pane_controls(&effective_tree.root, rect, st, &f, pos)
            });

            let mut updated_panes = Vec::with_capacity(leaf_panes.len());
            for mut pane in leaf_panes {
                if !modal_or_popup_open
                    && !press_on_overlay
                    && focus_press_pos.is_some_and(|pos| pane.rect.contains(pos))
                {
                    st.focus_area = match pane.kind {
                        PaneContentKind::Grid => KeyboardFocusArea::Grid,
                        PaneContentKind::Viewer => KeyboardFocusArea::Viewer,
                    };
                    if !pane.focused && !out.actions.contains(&Action::FocusPane(pane.pane_id)) {
                        out.actions.push(Action::FocusPane(pane.pane_id));
                    }
                }

                st.rendering_pane_focused = pane.focused;
                st.rendering_pane_id = Some(pane.pane_id);

                let snap_opt = if !pane.focused {
                    st.extra.pane_snapshots.get(&pane.pane_id).cloned()
                } else {
                    None
                };

                pane.rect = if let Some(snap) = snap_opt {
                    let snap_selected_item = snap.selected_index.and_then(|idx| snap.items.get(idx));
                    let snap_selected_items_vec: Vec<mirume_session::Item> = if !snap.selected_indices.is_empty() {
                        snap.selected_indices
                            .iter()
                            .filter_map(|&idx| snap.items.get(idx).cloned())
                            .collect()
                    } else if let Some(idx) = snap.selected_index
                        && let Some(item) = snap.items.get(idx)
                    {
                        vec![item.clone()]
                    } else {
                        Vec::new()
                    };
                    let snap_selected_total_bytes: u64 = snap_selected_items_vec.iter().map(|it| it.size).sum();
                    let mut local_f = f;
                    local_f.scope = &snap.scope;
                    local_f.filter = &snap.filter;
                    local_f.items = &snap.items;
                    local_f.total_items = snap.total_items;
                    local_f.selected_index = snap.selected_index;
                    local_f.selected_count = snap.selected_count.max(snap_selected_items_vec.len());
                    local_f.selected_item = snap_selected_item;
                    local_f.selected_items = &snap_selected_items_vec;
                    local_f.selected_total_bytes = snap_selected_total_bytes;
                    local_f.recipe = None;
                    local_f.grid_headers = &snap.grid_headers;
                    local_f.visible_tiles = &snap.visible_tiles;
                    local_f.day_bands = &snap.day_bands;
                    local_f.grid_tile = snap.grid_tile;
                    local_f.grid_scroll_fraction = snap.grid_scroll_fraction;
                    local_f.grid_visible_fraction = snap.grid_visible_fraction;
                    local_f.grid_date_range = snap.grid_date_range;
                    local_f.viewer_zoom_pct = snap.viewer_zoom_pct;
                    local_f.compare = snap.compare;
                    local_f.log_label = snap.log_label.as_deref();
                    local_f.video_playing = snap.video_playing;
                    local_f.video_time = snap.video_time;

                    let saved_day_spans = std::mem::replace(&mut st.extra.day_spans, snap.day_spans);
                    let saved_showing_jpeg =
                        std::mem::replace(&mut st.extra.showing_jpeg_companion, snap.showing_jpeg_companion);
                    let saved_grid_top_inset = st.extra.grid_top_inset;
                    let saved_multi_scopes = std::mem::take(&mut st.extra.multi_scopes);

                    let inner_rect = ui
                        .push_id(("workspace-leaf", pane.pane_id), |ui| match pane.kind {
                            PaneContentKind::Grid => {
                                show_grid_column(ui, pane.rect, st, &local_f, sidebar_t, inspector_t, &mut out)
                            }
                            PaneContentKind::Viewer => viewer_ui::viewer_area(ui, pane.rect, st, &local_f, &mut out),
                        })
                        .inner;

                    st.extra.day_spans = saved_day_spans;
                    st.extra.showing_jpeg_companion = saved_showing_jpeg;
                    st.extra.grid_top_inset = saved_grid_top_inset;
                    st.extra.multi_scopes = saved_multi_scopes;
                    inner_rect
                } else {
                    let saved_grid_top_inset = st.extra.grid_top_inset;
                    let inner_rect = ui
                        .push_id(("workspace-leaf", pane.pane_id), |ui| match pane.kind {
                            PaneContentKind::Grid => {
                                show_grid_column(ui, pane.rect, st, &f, sidebar_t, inspector_t, &mut out)
                            }
                            PaneContentKind::Viewer => viewer_ui::viewer_area(ui, pane.rect, st, &f, &mut out),
                        })
                        .inner;
                    if !pane.focused {
                        st.extra.grid_top_inset = saved_grid_top_inset;
                    }
                    inner_rect
                };

                updated_panes.push(pane);
            }

            st.rendering_pane_focused = true;
            st.rendering_pane_id = None;

            if let Some(first_pane) = updated_panes.first() {
                out.content = Some(first_pane.rect);
            }
            if let Some(second_pane) = updated_panes.get(1) {
                out.split_secondary = Some(second_pane.rect);
            }
            out.panes = updated_panes;

            workspace_ui::show_workspace_post_leaf_overlays(ui, rect, &effective_tree, st, &f, &mut out);
        }
    });

    // Floating corner chrome buttons cross-fade smoothly when Sidebar / Inspector close (Swift parity).
    if !st.focus_mode {
        if sidebar_t < 0.98 {
            paint_floating_leading_chrome(
                ui.ctx(),
                window_rect,
                leading_viewer_touches_top,
                glass_active,
                1.0 - sidebar_t,
                &f,
                &mut out,
            );
        }
        if inspector_t < 0.98 {
            paint_floating_trailing_chrome(
                ui.ctx(),
                window_rect,
                trailing_viewer_touches_top,
                glass_active,
                1.0 - inspector_t,
                &f,
                &mut out,
            );
        }
    }

    // Focus Mode right-edge 16 pt 180 ms Edge-Peek Inspector overlay (`⇧F`).
    update_focus_inspector_peek(ui.ctx(), window_rect, st, &f, &mut out);

    // Flat `.bar` scan status / progress bar while scanning or generating thumbnails.
    if let Some(progress) = f.progress
        && !f.roots.is_empty()
    {
        let bottom_offset = if f.viewing && f.selected_item.is_some() {
            viewer_ui::VIEWER_HUD_HEIGHT + 12.0
        } else {
            0.0
        };
        paint_floating_progress_pill(ui.ctx(), progress_anchor_rect, bottom_offset, progress, st, &f, &mut out);
    }

    viewer_ui::note_popover(ui.ctx(), st, &f, &mut out);
    viewer_ui::export_sheet(ui.ctx(), st, &f, &mut out);
    viewer_ui::paste_edits_sheet(ui.ctx(), st, &f, &mut out);
    dialogs::show_all_dialogs(ui, st, &f, &mut out);
    shortcuts_window(ui.ctx(), st, &f);
    about_window(ui.ctx(), st, &f, &mut out);

    // Full-window Finder drop target (`Order::Foreground`): always spans the full
    // `window_rect` so the left/right split (`window_rect.center().x`, i.e. 50% of
    // window width) matches `WindowEvent::DroppedFile`'s `last_cursor_x_frac < 0.5`
    // identically regardless of whether Sidebar or Inspector is open.
    if st.hovered_files > 0 {
        drop_overlay(ui.ctx(), window_rect, st.hovered_files, st.extra.reduce_transparency, &f);
    }

    // Global non-blocking click-through `ToastHud` at bottom-center, clearing
    // filmstrip, viewer HUD, and scan progress bar.
    if !st.toasts.is_empty() {
        let toast_bottom_offset = if focused_is_viewer && f.selected_item.is_some() {
            let filmstrip_h = if st.filmstrip_edge == FilmstripEdge::Bottom
                && (st.filmstrip_pinned || st.filmstrip_peeked)
            {
                st.filmstrip_bottom_height.clamp(68.0, 180.0) + 10.0
            } else {
                0.0
            };
            viewer_ui::VIEWER_HUD_HEIGHT + filmstrip_h + 18.0
        } else if f.progress.is_some() && !f.roots.is_empty() {
            STATUS_HEIGHT + 22.0
        } else {
            18.0
        };
        let toast_is_light = if focused_is_viewer {
            f.surround_bg.is_light()
        } else {
            !p.dark
        };
        design::toast_hud(
            ui.ctx(),
            p,
            progress_anchor_rect,
            toast_bottom_offset,
            toast_is_light,
            &mut st.toasts,
            &mut out,
        );
    }

    // Fallback `⌘1`–`⌘9` tab switching (`⌘9` = last tab) for empty Grid tabs / empty states
    // where neither `grid_ui` nor `viewer_ui` consumed the key.
    if !st.has_open_modal() && !ui.ctx().egui_wants_keyboard_input() && !egui::Popup::is_any_open(ui.ctx()) {
        ui.ctx().input_mut(|input| {
            let cmd_only = Modifiers { command: true, ..Default::default() };
            for (key, idx) in [
                (Key::Num1, 0usize),
                (Key::Num2, 1),
                (Key::Num3, 2),
                (Key::Num4, 3),
                (Key::Num5, 4),
                (Key::Num6, 5),
                (Key::Num7, 6),
                (Key::Num8, 7),
                (Key::Num9, usize::MAX),
            ] {
                if input.consume_key(cmd_only, key) {
                    out.actions.push(Action::SelectTabByIndex(idx));
                }
            }
        });
    }

    out
}

/// Normalizes an uninitialized single-leaf default `WorkspaceTreeUi` when a legacy
/// caller passes `f.viewing == true` without updating `st.extra.workspace_tree`.
fn effective_workspace_tree(st: &WindowUi, f: &Frame<'_>) -> WorkspaceTreeUi {
    let mut tree = st.extra.workspace_tree.clone();
    if let WorkspaceNodeUi::Leaf { tabs, active_tab_id, .. } = &mut tree.root
        && tabs.len() == 1
        && tabs[0].id == *active_tab_id
        && tabs[0].kind == PaneContentKind::Grid
        && !f.split_active
        && f.tabs.len() <= 1
        && f.viewing
        && f.selected_item.is_some()
    {
        tabs[0].kind = PaneContentKind::Viewer;
    }
    tree
}

fn floating_leading_hit_rect(window_rect: Rect, f: &Frame<'_>, glass: bool) -> Rect {
    let x = window_rect.min.x + f.leading_inset.max(10.0);
    let y = window_rect.min.y + 17.0 - if glass { 13.0 } else { 11.0 };
    Rect::from_min_size(
        Pos2::new(x, y),
        Vec2::new(if glass { 68.0 } else { 60.0 }, if glass { 26.0 } else { 22.0 }),
    )
}

fn floating_trailing_hit_rect(window_rect: Rect, glass: bool) -> Rect {
    let pad = if glass { 4.0 } else { 0.0 };
    let w = 28.0 + pad * 2.0;
    let x = (window_rect.max.x - 10.0 - w).max(window_rect.min.x);
    let y = window_rect.min.y + 17.0 - if glass { 13.0 } else { 11.0 };
    Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, if glass { 26.0 } else { 22.0 }))
}

/// Renders the per-grid `GridHeaderBar`, optional `ScopeChipRow`, and either
/// `empty_collection_state` (when no items match / Bin is empty) or the
/// left-edge Date Timeline Scrubber + transparent GPU `grid_overlay`.
fn show_grid_column(
    ui: &mut egui::Ui,
    area: Rect,
    st: &mut WindowUi,
    f: &Frame<'_>,
    sidebar_t: f32,
    inspector_t: f32,
    out: &mut Output,
) -> Rect {
    let window_rect = ui.ctx().content_rect();
    let touches_top = area.min.y <= window_rect.min.y + 1.0 && !st.focus_mode;
    let touches_left = area.min.x <= window_rect.min.x + 1.0;
    let touches_right = (area.max.x - window_rect.max.x).abs() <= 2.0;
    let floating_lead_right = window_rect.min.x + f.leading_inset.max(10.0) + 64.0;
    let header_lead = if touches_top
        && ((sidebar_t < 0.98 && area.min.x < floating_lead_right) || (touches_left && !st.sidebar))
    {
        (floating_lead_right - area.min.x).max(0.0)
    } else {
        0.0
    };
    let floating_trail_left = window_rect.max.x - 38.0;
    let header_trail = if touches_top
        && ((inspector_t < 0.98 && area.max.x > floating_trail_left) || (touches_right && !st.inspector))
    {
        (area.max.x - floating_trail_left).max(0.0)
    } else {
        0.0
    };
    grid_ui::show_grid_pane_with_insets(ui, area, header_lead, header_trail, st, f, out)
}

// ---- floating corner chrome & progress pill --------------------------------------

fn update_focus_inspector_peek(
    ctx: &egui::Context,
    window_rect: Rect,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) {
    let timer_id = egui::Id::unique("focus-inspector-peek-timer");
    let mut timer = ctx.data(|d| d.get_temp::<InspectorPeekTimer>(timer_id)).unwrap_or_default();

    if !st.focus_mode || st.inspector {
        st.inspector_peeked = false;
        timer = InspectorPeekTimer::default();
    } else {
        let now = ctx.input(|i| i.time);
        let ptr = ctx.input(|i| i.pointer.hover_pos());
        let popup_open = egui::Popup::is_any_open(ctx);
        let peek_w = st.inspector_width.clamp(inspector::MIN_WIDTH, inspector::MAX_WIDTH);
        let peek_panel_rect = Rect::from_min_max(
            Pos2::new((window_rect.max.x - peek_w).max(window_rect.min.x), window_rect.min.y),
            window_rect.max,
        );
        let trigger_rect = Rect::from_min_max(
            Pos2::new((window_rect.max.x - INSPECTOR_PEEK_ZONE).max(window_rect.min.x), window_rect.min.y),
            window_rect.max,
        );

        if st.inspector_peeked {
            let keep_open = popup_open || ptr.is_some_and(|p| peek_panel_rect.expand(12.0).contains(p));
            if keep_open {
                timer.left_at = None;
            } else {
                let left = *timer.left_at.get_or_insert(now);
                let elapsed = (now - left).max(0.0);
                if elapsed >= INSPECTOR_PEEK_GRACE_SECS {
                    st.inspector_peeked = false;
                    timer = InspectorPeekTimer::default();
                } else {
                    let rem_ms = ((INSPECTOR_PEEK_GRACE_SECS - elapsed) * 1000.0).ceil() as u64 + 16;
                    ctx.request_repaint_after(Duration::from_millis(rem_ms));
                }
            }
        } else if ptr.is_some_and(|p| trigger_rect.contains(p)) {
            let entered = *timer.entered_at.get_or_insert(now);
            let elapsed = (now - entered).max(0.0);
            if elapsed >= INSPECTOR_PEEK_DWELL_SECS {
                st.inspector_peeked = true;
                timer.entered_at = None;
                timer.left_at = None;
            } else {
                let rem_ms = ((INSPECTOR_PEEK_DWELL_SECS - elapsed) * 1000.0).ceil() as u64 + 16;
                ctx.request_repaint_after(Duration::from_millis(rem_ms));
            }
        } else {
            timer.entered_at = None;
        }
    }
    ctx.data_mut(|d| d.insert_temp(timer_id, timer));

    let peek_t = crate::theme::anim_bool(
        ctx,
        egui::Id::unique("focus-inspector-peek-slide"),
        st.focus_mode && !st.inspector && st.inspector_peeked,
        0.18,
        st.extra.reduce_motion,
    );
    if peek_t > 0.01 {
        let peek_w = st.inspector_width.clamp(inspector::MIN_WIDTH, inspector::MAX_WIDTH);
        let slide_x = window_rect.max.x - peek_w * peek_t;
        let panel_rect = Rect::from_min_size(Pos2::new(slide_x, window_rect.min.y), Vec2::new(peek_w, window_rect.height()));
        egui::Area::new(egui::Id::unique("focus-inspector-edge-peek"))
            .order(Order::Foreground)
            .fixed_pos(panel_rect.min)
            .show(ctx, |ui| {
                ui.set_clip_rect(window_rect);
                inspector::show_edge_peek_overlay(ui, panel_rect, st, f, out);
            });
    }
}

fn paint_floating_leading_chrome(
    ctx: &egui::Context,
    window_rect: Rect,
    glass: bool,
    glass_active: bool,
    opacity: f32,
    f: &Frame<'_>,
    out: &mut Output,
) {
    let is_light = f.surround_bg.is_light();
    let p = if glass { widgets::glass_ink_palette(f.palette, is_light) } else { *f.palette };
    let hit_rect = floating_leading_hit_rect(window_rect, f, glass);
    let x = hit_rect.min.x;
    let y = hit_rect.min.y;
    let hovered = ctx.input(|i| i.pointer.hover_pos()).is_some_and(|pos| hit_rect.expand(4.0).contains(pos));
    let hover_t = crate::theme::anim_bool(
        ctx,
        egui::Id::unique("floating-leading-hover"),
        hovered,
        0.14,
        crate::theme::is_reduce_motion(ctx),
    );

    let area_resp = egui::Area::new(egui::Id::unique("floating-leading-chrome"))
        .order(Order::Foreground)
        .fixed_pos(Pos2::new(x, y))
        .show(ctx, |ui| {
            ui.multiply_opacity(opacity.clamp(0.0, 1.0));
            let frame = if glass {
                floating_glass_frame(glass_active, hover_t, is_light)
            } else {
                egui::Frame::NONE
            };
            let inner = frame.show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    // Order matching Swift: [Sidebar] FIRST (just right of traffic lights), [+] SECOND.
                    if widgets::chrome_icon_button(ui, &p, Icon::Sidebar, false, &f.tr.t("toolbar-sidebar-tip"))
                        .clicked()
                    {
                        out.actions.push(cmd(catalog::VIEW_TOGGLE_SIDEBAR));
                    }
                    let plus_btn =
                        widgets::chrome_icon_button(ui, &p, Icon::Plus, false, &f.tr.t("cmd-library-add-folder"));
                    egui::Popup::menu(&plus_btn)
                        .id(ui.make_persistent_id("floating-leading-add-menu"))
                        .style(design::macos_menu_style(f.palette))
                        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                        .show(|ui| {
                            ui.set_min_width(196.0);
                            if ui.button("Add Folder in Place…").clicked() {
                                out.actions.push(cmd(catalog::LIBRARY_ADD_FOLDER));
                                ui.close();
                            }
                            if ui.button("Import from Card or Folder…").clicked() {
                                out.actions.push(Action::AddFolderToImport(None));
                                ui.close();
                            }
                        });
                });
            });
            // Multi-button pill -> interactive_press MUST be 0.0!
            if glass && glass_active && opacity >= 0.01 {
                widgets::emit_glass_pill(
                    out,
                    inner.response.rect,
                    ui.ctx().pixels_per_point(),
                    is_light,
                    0.0,
                    hover_t,
                    opacity,
                );
            }
        });
    let _ = area_resp;
}

fn paint_floating_trailing_chrome(
    ctx: &egui::Context,
    window_rect: Rect,
    glass: bool,
    glass_active: bool,
    opacity: f32,
    f: &Frame<'_>,
    out: &mut Output,
) {
    let is_light = f.surround_bg.is_light();
    let p = if glass { widgets::glass_ink_palette(f.palette, is_light) } else { *f.palette };
    let hit_rect = floating_trailing_hit_rect(window_rect, glass);
    let x = hit_rect.min.x;
    let y = hit_rect.min.y;
    let hovered = ctx.input(|i| i.pointer.hover_pos()).is_some_and(|pos| hit_rect.expand(4.0).contains(pos));
    let reduce_motion = crate::theme::is_reduce_motion(ctx);
    let hover_t = crate::theme::anim_bool(ctx, egui::Id::unique("floating-trailing-hover"), hovered, 0.14, reduce_motion);

    egui::Area::new(egui::Id::unique("floating-trailing-chrome"))
        .order(Order::Foreground)
        .fixed_pos(Pos2::new(x, y))
        .show(ctx, |ui| {
            ui.multiply_opacity(opacity.clamp(0.0, 1.0));
            let frame = if glass {
                floating_glass_frame(glass_active, hover_t, is_light)
            } else {
                egui::Frame::NONE
            };
            let mut pressed = false;
            let inner = frame.show(ui, |ui| {
                let btn = widgets::chrome_icon_button(ui, &p, Icon::Inspector, false, &f.tr.t("toolbar-inspector-tip"));
                pressed = btn.is_pointer_button_down_on();
                if btn.clicked() {
                    out.actions.push(cmd(catalog::VIEW_TOGGLE_INSPECTOR));
                }
            });
            // Single-button pill -> interactive_press animates smoothly on press!
            let press_t =
                crate::theme::anim_bool(ctx, egui::Id::unique("floating-trailing-press"), pressed, 0.08, reduce_motion);
            if glass && glass_active && opacity >= 0.01 {
                widgets::emit_glass_pill(
                    out,
                    inner.response.rect,
                    ui.ctx().pixels_per_point(),
                    is_light,
                    press_t,
                    hover_t,
                    opacity,
                );
            }
        });
}

fn floating_glass_frame(glass_active: bool, hover_t: f32, is_light: bool) -> egui::Frame {
    if glass_active {
        egui::Frame::NONE
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::NONE)
            .inner_margin(Margin::symmetric(4, 2))
    } else {
        let (fill, rim) = crate::theme::solid_glass_fallback_colors(is_light, hover_t, 1.0);
        egui::Frame::NONE
            .fill(fill)
            .stroke(Stroke::new(1.0, rim))
            .corner_radius(CornerRadius::same(13))
            .inner_margin(Margin::symmetric(4, 2))
    }
}

fn paint_floating_progress_pill(
    ctx: &egui::Context,
    content_rect: Rect,
    bottom_offset: f32,
    progress: &str,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) {
    let p = f.palette;
    let is_strip = bottom_offset <= 0.5;
    let bar_h = 28.0;
    let pos = if is_strip {
        Pos2::new(content_rect.min.x, (content_rect.max.y - bar_h).max(content_rect.min.y))
    } else {
        Pos2::new(
            content_rect.min.x + 12.0,
            (content_rect.max.y - bottom_offset - bar_h).max(content_rect.min.y + 40.0),
        )
    };
    egui::Area::new(egui::Id::unique("floating-progress-pill"))
        .order(Order::Foreground)
        .fixed_pos(pos)
        .interactable(true)
        .show(ctx, |ui| {
            if is_strip {
                let strip_w = content_rect.width().max(120.0);
                let (rect, _) = ui.allocate_exact_size(Vec2::new(strip_w, bar_h), Sense::click());
                ui.painter().rect_filled(rect, CornerRadius::ZERO, p.bar);
                ui.painter().hline(rect.x_range(), rect.min.y + 0.5, Stroke::new(1.0, p.hairline));
                let inner = rect.shrink2(Vec2::new(12.0, 0.0));
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(inner)
                        .layout(Layout::left_to_right(Align::Center)),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        ui.add(egui::Spinner::new().size(11.0).color(p.accent));
                        ui.label(RichText::new(progress).size(11.5).color(p.text));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            if design::button_small(ui, p, "Stop", ButtonVariant::Secondary).clicked() {
                                out.actions.push(Action::CancelScan);
                            }
                            if design::button_small(ui, p, "Activity", ButtonVariant::Secondary).clicked() {
                                st.activity_sheet.open = true;
                            }
                        });
                    },
                );
            } else {
                egui::Frame::NONE
                    .fill(p.bar)
                    .stroke(Stroke::new(1.0, p.hairline))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(10, 5))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            ui.add(egui::Spinner::new().size(11.0).color(p.accent));
                            ui.label(RichText::new(progress).size(11.5).color(p.text));
                            if design::button_small(ui, p, "Activity", ButtonVariant::Secondary).clicked() {
                                st.activity_sheet.open = true;
                            }
                            if design::button_small(ui, p, "Stop", ButtonVariant::Secondary).clicked() {
                                out.actions.push(Action::CancelScan);
                            }
                        });
                    });
            }
        });
}

fn paint_titlebar_drag_band(
    ui: &mut Ui,
    rect: Rect,
    st: &WindowUi,
    f: &Frame<'_>,
    sidebar_t: f32,
    inspector_t: f32,
    out: &mut Output,
) {
    if st.has_open_modal() || egui::Popup::is_any_open(ui.ctx()) {
        return;
    }
    let window_rect = ui.ctx().content_rect();
    let lead = if !st.focus_mode && (sidebar_t < 0.98 || !st.sidebar) {
        (window_rect.min.x + f.leading_inset.max(10.0) + 68.0 - rect.min.x).max(0.0)
    } else {
        0.0
    };
    let trail = if !st.focus_mode && (inspector_t < 0.98 || !st.inspector) {
        (rect.max.x - (window_rect.max.x - 46.0)).max(0.0)
    } else {
        0.0
    };
    let min_x = (rect.min.x + lead).min(rect.max.x);
    let max_x = (rect.max.x - trail).max(min_x);
    let band = Rect::from_min_max(Pos2::new(min_x, rect.min.y), Pos2::new(max_x, (rect.min.y + 34.0).min(rect.max.y)));
    if band.width() < 8.0 || band.height() < 4.0 {
        return;
    }
    let resp = ui.interact(band, ui.make_persistent_id("empty-titlebar-drag"), Sense::click_and_drag());
    let press_origin = ui.ctx().input(|i| i.pointer.press_origin());
    let in_corner = press_origin.is_some_and(|pos| {
        (!st.focus_mode && sidebar_t < 0.98 && floating_leading_hit_rect(window_rect, f, false).contains(pos))
            || (!st.focus_mode && inspector_t < 0.98 && floating_trailing_hit_rect(window_rect, false).contains(pos))
    });
    if !in_corner {
        if resp.drag_started() {
            out.actions.push(Action::StartWindowDrag);
        }
        if resp.double_clicked() {
            out.actions.push(Action::ZoomWindow);
        }
    }
}

// ---- empty state, drop overlay, test animation -----------------------------------

fn empty_state(
    ui: &mut egui::Ui,
    rect: Rect,
    st: &WindowUi,
    f: &Frame<'_>,
    sidebar_t: f32,
    inspector_t: f32,
    out: &mut Output,
) {
    let p = f.palette;
    ui.painter().rect_filled(rect, 0.0, p.content);
    paint_titlebar_drag_band(ui, rect, st, f, sidebar_t, inspector_t, out);
    let card = Rect::from_center_size(rect.center(), Vec2::new(rect.width().min(440.0) - 32.0, 224.0));
    dashed_round_rect(ui.painter(), card, 14.0, Stroke::new(1.5, p.tertiary));
    ui.scope_builder(
        egui::UiBuilder::new().max_rect(card.shrink(20.0)).layout(Layout::top_down(Align::Center)),
        |ui| {
            ui.add_space(14.0);
            let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(30.0), egui::Sense::hover());
            icons::paint(ui.painter(), icon_rect, Icon::FolderOpen, p.accent);
            ui.add_space(10.0);
            ui.label(RichText::new(f.tr.t("empty-title")).font(FontId::new(19.0, semibold())).color(p.text));
            ui.add_space(4.0);
            ui.label(RichText::new(f.tr.t("empty-body")).color(p.secondary));
            ui.add_space(14.0);
            if design::button_primary(ui, p, &f.tr.t("empty-add")).clicked() {
                out.actions.push(cmd(catalog::LIBRARY_ADD_FOLDER));
            }
        },
    );
}

fn dashed_round_rect(painter: &egui::Painter, rect: Rect, radius: f32, stroke: Stroke) {
    let r = radius;
    let edges = [
        (Pos2::new(rect.min.x + r, rect.min.y), Pos2::new(rect.max.x - r, rect.min.y)),
        (Pos2::new(rect.max.x, rect.min.y + r), Pos2::new(rect.max.x, rect.max.y - r)),
        (Pos2::new(rect.max.x - r, rect.max.y), Pos2::new(rect.min.x + r, rect.max.y)),
        (Pos2::new(rect.min.x, rect.max.y - r), Pos2::new(rect.min.x, rect.min.y + r)),
    ];
    for (a, b) in edges {
        painter.extend(egui::Shape::dashed_line(&[a, b], stroke, 6.0, 5.0));
    }
    let corners = [
        (Pos2::new(rect.min.x + r, rect.min.y + r), 180.0f32),
        (Pos2::new(rect.max.x - r, rect.min.y + r), 270.0),
        (Pos2::new(rect.max.x - r, rect.max.y - r), 0.0),
        (Pos2::new(rect.min.x + r, rect.max.y - r), 90.0),
    ];
    for (c, start) in corners {
        let pts: Vec<Pos2> = (0..=8)
            .map(|i| {
                let a = (start + 90.0 * i as f32 / 8.0).to_radians();
                c + Vec2::new(a.cos(), a.sin()) * r
            })
            .collect();
        painter.add(egui::Shape::line(pts, stroke));
    }
}

fn moving_panel(ui: &mut egui::Ui, rect: Rect, st: &mut WindowUi, f: &Frame<'_>) {
    let t = st.epoch.get_or_insert_with(std::time::Instant::now).elapsed().as_secs_f32();
    let size = Vec2::new(340.0, 76.0);
    let travel = (rect.width() - size.x - 48.0).max(0.0);
    let x = rect.min.x + 24.0 + travel * (0.5 + 0.5 * (t * 1.1).sin());
    let y = rect.min.y + 40.0 + 30.0 * (0.5 + 0.5 * (t * 1.7).cos());
    let panel = Rect::from_min_size(Pos2::new(x, y), size);
    let painter = ui.painter();
    painter.rect(panel, 12.0, f.palette.hud, Stroke::new(1.0, Color32::from_white_alpha(0x40)), StrokeKind::Inside);
    painter.text(
        panel.min + Vec2::new(16.0, 22.0),
        Align2::LEFT_CENTER,
        f.tr.t("viewer-standin"),
        FontId::proportional(13.0),
        Color32::WHITE,
    );
    painter.text(
        panel.min + Vec2::new(16.0, 48.0),
        Align2::LEFT_CENTER,
        format!("t = {t:6.2} s"),
        FontId::proportional(11.0),
        Color32::from_white_alpha(0xb0),
    );
    ui.ctx().request_repaint();
}

/// Two-zone Finder drop target (`FinderDropOverlay.swift` parity):
/// left half `"Copy & Import…"` (`Icon::FolderOpen`) vs right half `"Add in Place"` (`Icon::Plus`),
/// highlighting whichever half the pointer hovers.
/// Renders strictly opaque surfaces when *Reduce Transparency* is enabled.
fn drop_overlay(ctx: &egui::Context, rect: Rect, count: usize, reduce_transparency: bool, f: &Frame<'_>) {
    let p = f.palette;
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("finder-drop-overlay")));
    let scrim = if reduce_transparency {
        crate::design::blend_over_opaque(p.content, Color32::BLACK, if p.dark { 0.35 } else { 0.10 })
    } else {
        Color32::from_black_alpha(if p.dark { 116 } else { 44 })
    };
    painter.rect_filled(rect, 0.0, scrim);

    let pad = 24.0;
    let avail = rect.shrink(pad);
    if avail.width() < 80.0 || avail.height() < 80.0 {
        return;
    }
    let container_size = Vec2::new(avail.width().min(920.0), avail.height().min(480.0));
    let container = Rect::from_center_size(rect.center(), container_size);
    let gap = 18.0;
    let half_w = ((container.width() - gap) * 0.5).max(32.0);
    let left_zone = Rect::from_min_size(container.min, Vec2::new(half_w, container.height()));
    let right_zone = Rect::from_min_size(
        Pos2::new(container.min.x + half_w + gap, container.min.y),
        Vec2::new(half_w, container.height()),
    );

    let ptr = ctx.input(|i| i.pointer.latest_pos().or_else(|| i.pointer.hover_pos()));
    let left_active = ptr.is_some_and(|pos| rect.contains(pos) && pos.x < rect.center().x);
    let right_active = ptr.is_some_and(|pos| rect.contains(pos) && pos.x >= rect.center().x);
    let subtitle = f.tr.count("drop-body", count);

    for (zone_rect, icon, title, hint, is_active) in [
        (
            left_zone,
            Icon::FolderOpen,
            "Copy & Import…",
            "Browse first, then copy into your library.",
            left_active,
        ),
        (
            right_zone,
            Icon::Plus,
            "Add in Place",
            "Stays where it is. Nothing is copied.",
            right_active,
        ),
    ] {
        let radius = 20.0;
        let base_fill = if reduce_transparency {
            if is_active {
                crate::design::blend_over_opaque(p.surface_elevated, p.accent, if p.dark { 0.18 } else { 0.12 })
            } else {
                p.surface_elevated
            }
        } else if is_active {
            if p.dark {
                Color32::from_rgba_unmultiplied(0x28, 0x2c, 0x36, 236)
            } else {
                Color32::from_rgba_unmultiplied(0xf8, 0xfa, 0xff, 242)
            }
        } else {
            p.surface_elevated.gamma_multiply(0.90)
        };
        painter.rect_filled(zone_rect, radius, base_fill);
        if is_active {
            if !reduce_transparency {
                painter.rect_filled(zone_rect, radius, p.accent.gamma_multiply(0.16));
            }
            painter.rect_stroke(zone_rect, radius, Stroke::new(2.5, p.accent), StrokeKind::Inside);
        } else {
            dashed_round_rect(&painter, zone_rect, radius, Stroke::new(1.5, p.tertiary));
        }

        let icon_color = if is_active { p.accent } else { p.secondary };
        let title_color = if is_active { p.accent } else { p.text.gamma_multiply(0.85) };
        let icon_rect = Rect::from_center_size(zone_rect.center() - Vec2::new(0.0, 28.0), Vec2::splat(42.0));
        icons::paint(&painter, icon_rect, icon, icon_color);
        painter.text(
            zone_rect.center() + Vec2::new(0.0, 12.0),
            Align2::CENTER_CENTER,
            title,
            FontId::new(19.0, semibold()),
            title_color,
        );
        painter.text(
            zone_rect.center() + Vec2::new(0.0, 36.0),
            Align2::CENTER_CENTER,
            hint,
            FontId::proportional(12.5),
            p.secondary,
        );
        painter.text(
            zone_rect.center() + Vec2::new(0.0, 56.0),
            Align2::CENTER_CENTER,
            &subtitle,
            FontId::proportional(11.5),
            p.muted,
        );
    }
}

// ---- Keyboard Shortcuts window (`⌘/` / `?`) -------------------------------------

fn shortcuts_window(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>) {
    if !st.shortcuts_open {
        return;
    }

    let p = f.palette;
    let mut close_clicked = false;
    let de = f.tr.language() == Language::German;
    let l = |en: &str, ger: &str| -> String { if de { ger.to_owned() } else { en.to_owned() } };

    let win_h = (ctx.content_rect().height() - 56.0).clamp(360.0, 710.0);
    let title = f.tr.t("shortcuts-title");
    let outcome = design::modal_sheet_frame(
        ctx,
        p,
        ModalSheetConfig::fixed_size("mirume-shortcuts-window", None, 760.0, win_h)
            .with_inner_margin(Margin::symmetric(18, 14)),
        |ui, _handle| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&title).font(FontId::new(15.0, semibold())).color(p.text));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if design::button_small(ui, p, &f.tr.t("about-close"), ButtonVariant::Secondary).clicked() {
                        close_clicked = true;
                    }
                });
            });
            ui.add_space(6.0);
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.columns(2, |cols| {
                    // Left column: Navigation & Views + Rating & Culling
                    let nav_rows = [
                        (f.tr.t("cmd-view-open-selected"), &["Space", "↩"][..]),
                        (f.tr.t("cmd-view-toggle-inspector"), &["I", "⌘I"][..]),
                        (f.tr.t("cmd-view-toggle-edit"), &["E"][..]),
                        (f.tr.t("cmd-view-focus-search"), &["⌘F"][..]),
                        (f.tr.t("cmd-item-note-popover"), &["T"][..]),
                        (f.tr.t("cmd-view-toggle-sidebar"), &["⌃⌘S"][..]),
                        (f.tr.t("cmd-view-zoom-toggle"), &["Z"][..]),
                        (f.tr.t("viewer-back-to-grid"), &["Esc"][..]),
                        (f.tr.t("cmd-window-full-screen"), &["F", "⌃⌘F"][..]),
                        (f.tr.t("cmd-view-shortcuts"), &["⌘/", "?"][..]),
                    ];
                    shortcut_section_card(&mut cols[0], p, Icon::Grid, &f.tr.t("shortcuts-nav"), &nav_rows);
                    cols[0].add_space(7.0);

                    let prev_next = format!("{} / {}", f.tr.t("cmd-select-previous"), f.tr.t("cmd-select-next"));
                    let cull_rows = [
                        (prev_next, &["←", "→", "Space"][..]),
                        (l("Previous / Next Day", "Vorheriger / Nächster Tag"), &["⌥↑", "⌥↓"][..]),
                        (f.tr.t("cmd-item-rate"), &["1–5"][..]),
                        (f.tr.t("filter-rating-unrated"), &["0", "U"][..]),
                        (f.tr.t("shortcuts-raise-rating"), &["↑"][..]),
                        (l("RAW/JPG or LOG Profile", "RAW/JPG oder LOG-Profil"), &["↓"][..]),
                        (f.tr.t("cmd-item-reject"), &["X"][..]),
                        (f.tr.t("cmd-item-label"), &["6–9"][..]),
                        (
                            f.tr.t("cmd-item-bin"),
                            if f.mac { &["⌘⌫"][..] } else { &["⌫", "Del"][..] },
                        ),
                        (f.tr.t("cmd-copy-create"), &["⌘'"][..]),
                    ];
                    shortcut_section_card(&mut cols[0], p, Icon::StarFilled, &f.tr.t("shortcuts-cull"), &cull_rows);

                    // Right column: Develop & Edits + Video + Tabs & Windows
                    let undo_redo = format!("{} / {}", f.tr.t("cmd-edit-undo"), f.tr.t("cmd-edit-redo"));
                    let dev_rows = [
                        (f.tr.t("cmd-view-before-toggle"), &["\\"][..]),
                        (f.tr.t("cmd-view-toggle-compare"), &["⌘Y", "Y"][..]),
                        (
                            format!(
                                "{} / {}",
                                f.tr.t("cmd-view-focus-peaking"),
                                f.tr.t("cmd-view-clipping-warning")
                            ),
                            &["P", "W"][..],
                        ),
                        (f.tr.t("cmd-view-mask-overlay"), &["M"][..]),
                        (l("Delete Layer / Mask", "Ebene / Maske löschen"), &["⌫", "Del"][..]),
                        (l("Crop / Brush / Heal", "Freistellen / Pinsel / Retusche"), &["C", "B", "H"][..]),
                        (l("Brush Size", "Pinselgröße"), &["[", "]"][..]),
                        (
                            l("Copy / Paste / Selective Paste", "Kopieren / Einsetzen / Auswahl"),
                            &["⇧⌘C", "⇧⌘V", "⌥⇧⌘V"][..],
                        ),
                        (f.tr.t("cmd-develop-export-sheet"), &["⌘E"][..]),
                        (undo_redo, &["⌘Z", "⇧⌘Z"][..]),
                    ];
                    shortcut_section_card(&mut cols[1], p, Icon::Sliders, &f.tr.t("shortcuts-develop"), &dev_rows);
                    cols[1].add_space(7.0);

                    let video_rows = [
                        (f.tr.t("cmd-video-toggle-play"), &["Space", "K"][..]),
                        (l("Shuttle Reverse / Pause / Forward", "Spulen Rück / Pause / Vor"), &["J", "K", "L"][..]),
                        (f.tr.t("shortcuts-video-shuttle"), &[",", "."][..]),
                        (l("Step Back / Forward 1 Frame", "1 Bild zurück / vor"), &["<", ">"][..]),
                        (l("Mute / Cycle LOG Profile", "Ton / LOG-Profil"), &["M", "↓"][..]),
                    ];
                    shortcut_section_card(&mut cols[1], p, Icon::Play, &f.tr.t("shortcuts-video"), &video_rows);
                    cols[1].add_space(7.0);

                    let tabs_rows = [
                        (format!("{} / {}", f.tr.t("cmd-tab-new"), f.tr.t("cmd-tab-reopen")), &["⌘T", "⇧⌘T"][..]),
                        (
                            format!("{} / {}", f.tr.t("cmd-tab-close"), f.tr.t("cmd-window-close")),
                            &["⌘W", "⇧⌘W"][..],
                        ),
                        (l("Select / Cycle Tabs", "Tab wählen / wechseln"), &["⌘1–9", "⌃Tab", "⌃⇧Tab"][..]),
                        (
                            format!("{} / {}", f.tr.t("cmd-pane-split-right"), f.tr.t("cmd-pane-split-down")),
                            &["⌘\\", "⇧⌘\\"][..],
                        ),
                        (l("Focus Adjacent Pane", "Nachbarbereich fokussieren"), &["⌥⌘←→↑↓"][..]),
                        (f.tr.t("cmd-view-toggle-focus"), &["⇧F"][..]),
                        (f.tr.t("cmd-window-new"), &["⌘N"][..]),
                    ];
                    shortcut_section_card(&mut cols[1], p, Icon::Split, &f.tr.t("shortcuts-tabs"), &tabs_rows);
                });
            });
        },
    );

    if outcome.dismissed || close_clicked {
        st.shortcuts_open = false;
    }
}

fn shortcut_section_card(ui: &mut Ui, p: &Palette, icon: Icon, title: &str, rows: &[(String, &[&str])]) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        let (ir, _) = ui.allocate_exact_size(Vec2::splat(13.0), Sense::hover());
        icons::paint(ui.painter(), ir, icon, p.secondary);
        ui.label(RichText::new(title).font(FontId::new(12.0, semibold())).color(p.secondary));
    });
    ui.add_space(3.0);

    let card_fill = if p.dark { Color32::from_white_alpha(8) } else { Color32::from_black_alpha(7) };
    egui::Frame::NONE
        .fill(card_fill)
        .stroke(Stroke::new(1.0, p.hairline))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 3))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 1.0;
            for (idx, (action, keys)) in rows.iter().enumerate() {
                if idx > 0 {
                    let w = ui.available_width().max(10.0);
                    let (r, _) = ui.allocate_exact_size(Vec2::new(w, 1.0), Sense::hover());
                    ui.painter().hline(r.x_range(), r.center().y, Stroke::new(1.0, p.hairline));
                }
                ui.horizontal(|ui| {
                    ui.set_min_height(17.0);
                    ui.label(RichText::new(action).size(11.5).color(p.text));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        for key in keys.iter().rev() {
                            paint_keycap(ui, p, key);
                        }
                    });
                });
            }
        });
}

fn paint_keycap(ui: &mut Ui, p: &Palette, text: &str) {
    let font = FontId::new(10.0, FontFamily::Monospace);
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, p.text);
    let size = Vec2::new((galley.size().x + 9.0).max(18.0), 16.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    if ui.is_rect_visible(rect) {
        let radius = CornerRadius::same(4);
        ui.painter().rect_filled(rect, radius, p.pill_bg);
        ui.painter().rect_stroke(rect, radius, Stroke::new(1.0, p.pill_stroke), StrokeKind::Inside);
        let pos = Pos2::new(rect.center().x - galley.size().x * 0.5, rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(pos, galley, p.text);
    }
}

// ---- About window ----------------------------------------------------------------

fn about_window(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    if !st.about_open {
        return;
    }
    let p = f.palette;
    let mut close = false;
    let outcome = design::modal_sheet_frame(
        ctx,
        p,
        ModalSheetConfig::fixed("mirume-about-window", None, 320.0),
        |ui, _handle| {
            ui.vertical_centered(|ui| {
                ui.add_space(6.0);
                if let Some(icon_tex) = st.app_icon {
                    ui.add(egui::Image::new((icon_tex, Vec2::splat(64.0))).corner_radius(CornerRadius::same(14)));
                    ui.add_space(8.0);
                }
                ui.label(RichText::new(f.tr.t("app-name")).font(FontId::new(20.0, semibold())));
                ui.label(RichText::new(f.app_version).size(12.0).color(p.secondary));
                ui.add_space(8.0);
                ui.label(RichText::new(f.tr.t("about-body")).size(12.0));
                ui.add_space(6.0);
                if ui
                    .add(
                        egui::Button::new(RichText::new("mirume.miniml.net").size(11.5).color(p.accent))
                            .frame(false),
                    )
                    .clicked()
                {
                    out.actions.push(Action::OpenUrl("https://mirume.miniml.net/".to_owned()));
                }
                ui.label(RichText::new(f.tr.t("about-copyright")).size(10.5).color(p.tertiary));
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    let show_check = f.updates_available
                        && !matches!(st.update_ui.channel, UpdateChannelUi::LinuxFlatpak);
                    let total_w = if show_check { 200.0 } else { 88.0 };
                    let pad = ((ui.available_width() - total_w) * 0.5).max(0.0);
                    ui.add_space(pad);
                    if show_check && design::button_secondary(ui, p, &f.tr.t("settings-check-now")).clicked() {
                        close = true;
                        out.actions.push(Action::Command(catalog::APP_CHECK_UPDATES, Vec::new()));
                    }
                    if design::button_primary(ui, p, &f.tr.t("about-close")).clicked() {
                        close = true;
                    }
                });
                ui.add_space(2.0);
            });
        },
    );
    if outcome.dismissed || close {
        st.about_open = false;
    }
}

// ---- formatting --------------------------------------------------------------------

pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1000.0 && u < UNITS.len() - 1 {
        v /= 1000.0;
        u += 1;
    }
    if u == 0 { format!("{bytes} B") } else { format!("{v:.1} {}", UNITS[u]) }
}

/// Formats a day number (days since 1970-01-01) as `YYYY-MM-DD`.
pub fn format_day(days: i32) -> String {
    let z = i64::from(days) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// `YYYY-MM-DD HH:MM` in UTC.
pub fn format_time(t: std::time::SystemTime) -> String {
    let secs = match t.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(_) => return String::new(),
    };
    let days = secs.div_euclid(86_400) as i32;
    let rem = secs.rem_euclid(86_400);
    format!("{} {:02}:{:02}", format_day(days), rem / 3600, (rem % 3600) / 60)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;

    use super::*;
    use crate::i18n::{Language, Tr};
    use crate::theme::{Palette, SystemLook};

    #[test]
    fn formats() {
        assert_eq!(format_size(999), "999 B");
        assert_eq!(format_size(1_500_000), "1.5 MB");
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_765_548_000);
        assert_eq!(format_time(t), "2025-12-12 14:00");
        assert_eq!(format_day(0), "1970-01-01");
    }

    #[test]
    fn chrome_windows_and_borderless_layout_render() {
        let tr = Tr::new(Language::English);
        let palette = Palette::new(SystemLook { dark: true, accent: None });
        let sidebar_data = SidebarData::default();
        let scope = SidebarScope::default();
        let filter = GridFilter::default();
        let roots = [PathBuf::from("/photos")];
        let tabs = [TabHeader { id: 1, title: "All Media".into(), kind: TabKind::Grid, active: true, filtered: false }];
        let thumbs = HashMap::new();
        let team = TeamStatusUi {
            connected: true,
            team_name: "Studio".into(),
            author: "Alex".into(),
            folder: Some(PathBuf::from("/shared/studio")),
            pending_ops: 3,
            synced_roots: 2,
            last_message: Some("Synced".into()),
        };

        let ctx = egui::Context::default();
        crate::theme::apply(&ctx, &palette);
        let mut st = WindowUi {
            sidebar: false,
            inspector: false,
            settings_open: true,
            settings_tab: SettingsTab::Team,
            shortcuts_open: true,
            ..WindowUi::default()
        };

        let frame = Frame {
            tr: &tr,
            palette: &palette,
            roots: &roots,
            sidebar_data: &sidebar_data,
            scope: &scope,
            filter: &filter,
            tabs: &tabs,
            items: &[],
            total_items: 0,
            selected_index: None,
            selected_count: 0,
            selected_total_bytes: 0,
            selected_items: &[],
            selected_item: None,
            selected_exif: None,
            selected_note: None,
            selected_tags: &[],
            selected_snapshots: &[],
            selected_copies: &[],
            active_copy_id: None,
            styles: &[],
            has_copied_recipe: false,
            history_entries: &[],
            history_cursor: 0,
            viewing: false,
            split_active: false,
            last_scan: None,
            progress: Some("Scanning…"),
            grid_headers: &[],
            visible_tiles: &[],
            day_bands: &[],
            grid_visible_fraction: 1.0,
            grid_tile: 160.0,
            grid_scroll_fraction: 0.0,
            grid_date_range: None,
            filmstrip_thumbs: &thumbs,
            filmstrip_thumb_sizes: &std::collections::HashMap::new(),
            viewer_zoom_pct: None,
            viewer_visible_rect: [0.0, 0.0, 1.0, 1.0],
            compare: CompareChoice::Off,
            surround_bg: SurroundBg::Dark,
            histogram: None,
            video_playing: None,
            video_time: None,
            video_muted: false,
            video_volume: 1.0,
            log_label: None,
            recipe: None,
            can_undo_edit: false,
            can_redo_edit: false,
            full_screen: false,
            mac: true,
            leading_inset: 84.0,
            surface: "Rgba16Float",
            headroom: None,
            fps: Some(120.0),
            cache_bytes: 42_000_000,
            team_status: Some(&team),
            updates_available: false,
            app_version: "0.1.0",
            settings: Settings::default(),
        };

        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
            ..egui::RawInput::default()
        };
        let mut out = Output::default();
        let mut full = ctx.run_ui(raw, |ui| {
            out = show(ui, &mut st, frame);
        });
        full.textures_delta.clear();
        assert!(out.content.is_some());

        // Frame 2: anchored egui::Window (`shortcuts_window`) completes layout and paints all shortcut keycaps.
        let raw2 = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
            ..egui::RawInput::default()
        };
        let mut full2 = ctx.run_ui(raw2, |ui| {
            let _ = show(ui, &mut st, frame);
        });
        full2.textures_delta.clear();

        let mut texts = Vec::new();
        for cs in &full2.shapes {
            fn collect_text(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
                match shape {
                    egui::epaint::Shape::Vec(v) => {
                        for s in v {
                            collect_text(s, out);
                        }
                    }
                    egui::epaint::Shape::Text(ts) => out.push(ts.galley.text().to_owned()),
                    _ => {}
                }
            }
            collect_text(&cs.shape, &mut texts);
        }
        for expected_key in ["⌘\\", "⇧⌘\\", "⌥⌘←→↑↓", "⌘Y", "⌘1–9", "<", ">", "U"] {
            assert!(
                texts.iter().any(|t| t == expected_key),
                "expected keycap {expected_key:?} in shortcuts_window, got {texts:?}"
            );
        }
        assert!(!texts.iter().any(|t| t == "⌘D"), "stale ⌘D must not appear in shortcuts_window");
    }

    #[test]
    fn unified_single_pane_multi_tab_and_unfocused_pane_snapshot_isolation() {
        let tr = Tr::new(Language::English);
        let palette = Palette::new(SystemLook { dark: true, accent: None });
        let sidebar_data = SidebarData::default();
        let scope = SidebarScope::AllMedia;
        let filter = GridFilter::default();
        let roots = [PathBuf::from("/photos")];
        let thumbs = HashMap::new();
        let thumb_sizes = HashMap::new();

        let item1 = mirume_session::Item {
            key: 1,
            root_key: 1,
            path: PathBuf::from("/photos/A.RAF"),
            rel_path: "A.RAF".into(),
            kind: mirume_core::MediaKind::Raw,
            size: 1000,
            modified: None,
            modified_secs: None,
            pixel_size: Some((6000, 4000)),
            orientation: Some(1),
            rating: Some(5),
            is_rejected: false,
            label: None,
            camera_make: None,
            camera_model: None,
            has_edit: false,
            has_note: false,
            is_binned: false,
            duration_seconds: None,
        };
        let item2 = mirume_session::Item {
            key: 2,
            root_key: 1,
            path: PathBuf::from("/photos/B.MOV"),
            rel_path: "B.MOV".into(),
            kind: mirume_core::MediaKind::Video,
            size: 2000,
            modified: None,
            modified_secs: None,
            pixel_size: Some((3840, 2160)),
            orientation: Some(1),
            rating: Some(3),
            is_rejected: false,
            label: None,
            camera_make: None,
            camera_model: None,
            has_edit: true,
            has_note: false,
            is_binned: false,
            duration_seconds: Some(12.0),
        };

        let ctx = egui::Context::default();
        crate::theme::apply(&ctx, &palette);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));

        // 1. Single-pane multi-tab window (`sidebar = false, inspector = false`) renders via workspace_ui
        //    with `LeafTabBar` below top chrome clearance and emits `Action::NewTabInPane(1)` on `+` click.
        let mut st_single = WindowUi {
            sidebar: false,
            inspector: false,
            ..WindowUi::default()
        };
        st_single.extra.workspace_tree = WorkspaceTreeUi {
            root: WorkspaceNodeUi::Leaf {
                pane_id: 1,
                tabs: vec![
                    WorkspaceLeafTab {
                        id: 1,
                        title: "All Media".into(),
                        kind: PaneContentKind::Grid,
                        scope: SidebarScope::AllMedia,
                        filtered: false,
                    },
                    WorkspaceLeafTab {
                        id: 2,
                        title: "Bin".into(),
                        kind: PaneContentKind::Grid,
                        scope: SidebarScope::Bin,
                        filtered: false,
                    },
                ],
                active_tab_id: 1,
                linked_peer: None,
            },
            focused_pane_id: 1,
            closed_tabs_count: 0,
        };

        let items_main = [item1.clone()];
        let f_single = Frame {
            tr: &tr,
            palette: &palette,
            roots: &roots,
            sidebar_data: &sidebar_data,
            scope: &scope,
            filter: &filter,
            tabs: &[],
            items: &items_main,
            total_items: 1,
            selected_index: Some(0),
            selected_count: 1,
            selected_total_bytes: 1000,
            selected_items: &items_main,
            selected_item: Some(&items_main[0]),
            selected_exif: None,
            selected_note: None,
            selected_tags: &[],
            selected_snapshots: &[],
            selected_copies: &[],
            active_copy_id: None,
            styles: &[],
            has_copied_recipe: false,
            history_entries: &[],
            history_cursor: 0,
            viewing: false,
            split_active: false,
            last_scan: None,
            progress: None,
            grid_headers: &[],
            visible_tiles: &[],
            day_bands: &[],
            grid_visible_fraction: 1.0,
            grid_tile: 160.0,
            grid_scroll_fraction: 0.0,
            grid_date_range: None,
            filmstrip_thumbs: &thumbs,
            filmstrip_thumb_sizes: &thumb_sizes,
            viewer_zoom_pct: None,
            viewer_visible_rect: [0.0, 0.0, 1.0, 1.0],
            compare: CompareChoice::Off,
            surround_bg: SurroundBg::Dark,
            histogram: None,
            video_playing: None,
            video_time: None,
            video_muted: false,
            video_volume: 1.0,
            log_label: None,
            recipe: None,
            can_undo_edit: false,
            can_redo_edit: false,
            full_screen: false,
            mac: true,
            leading_inset: 84.0,
            surface: "EDR",
            headroom: None,
            fps: Some(120.0),
            cache_bytes: 0,
            team_status: None,
            updates_available: false,
            app_version: "0.1.0",
            settings: Settings::default(),
        };

        let mut out_single = Output::default();
        let mut full_s = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                out_single = show(ui, &mut st_single, f_single);
            },
        );
        full_s.textures_delta.clear();
        assert_eq!(out_single.panes.len(), 1);
        assert!(
            out_single.panes[0].rect.min.y > workspace_ui::LEAF_TAB_BAR_HEIGHT,
            "single-pane 2-tab grid content must sit below 29 pt LeafTabBar, got {:?}",
            out_single.panes[0].rect
        );

        // 2. Multi-pane split with independent `PaneSnapshotUi` on unfocused pane 2:
        //    pane 2 must render its own `F-Log2` / `200%` / `B.MOV` HUD and restore `st.extra` & focus flags!
        let mut st_split = WindowUi {
            sidebar: false,
            inspector: false,
            ..WindowUi::default()
        };
        st_split.extra.reduce_motion = true;
        st_split.extra.day_spans = vec![(20_370, 0.0, 1.0)];
        st_split.extra.showing_jpeg_companion = false;
        workspace_ui::split_leaf(
            &mut st_split.extra.workspace_tree,
            1,
            WorkspaceSplitAxis::Horizontal,
            false,
            2,
            10,
            WorkspaceLeafTab {
                id: 2,
                title: "B.MOV".into(),
                kind: PaneContentKind::Viewer,
                scope: SidebarScope::Bin,
                filtered: false,
            },
            0.5,
        );
        st_split.extra.workspace_tree.focused_pane_id = 1;
        st_split.extra.pane_snapshots.insert(
            2,
            PaneSnapshotUi {
                pane_id: 2,
                scope: SidebarScope::Bin,
                filter: GridFilter::default(),
                items: std::sync::Arc::from([item2]),
                total_items: 1,
                selected_index: Some(0),
                selected_count: 1,
                selected_indices: vec![0],
                multi_viewer_items: Vec::new(),
                grid_headers: Vec::new(),
                visible_tiles: Vec::new(),
                day_bands: Vec::new(),
                grid_tile: 160.0,
                grid_scroll_fraction: 0.0,
                grid_visible_fraction: 1.0,
                grid_date_range: None,
                day_spans: vec![(20_400, 0.0, 0.5), (20_410, 0.5, 1.0)],
                viewer_zoom_pct: Some(200),
                compare: CompareChoice::Off,
                log_label: Some("F-Log2".into()),
                video_playing: Some(true),
                video_time: Some((3.0, 12.0)),
                showing_jpeg_companion: true,
            },
        );

        let mut out_split = Output::default();
        let mut full_sp = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                out_split = show(ui, &mut st_split, f_single);
            },
        );
        full_sp.textures_delta.clear();
        assert_eq!(out_split.panes.len(), 2);
        assert!(st_split.rendering_pane_focused);
        assert_eq!(st_split.rendering_pane_id, None);
        assert_eq!(st_split.extra.day_spans, vec![(20_370, 0.0, 1.0)]);
        assert!(!st_split.extra.showing_jpeg_companion);

        let mut split_texts = Vec::new();
        for cs in &full_sp.shapes {
            fn collect_t(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
                match shape {
                    egui::epaint::Shape::Vec(v) => {
                        for s in v {
                            collect_t(s, out);
                        }
                    }
                    egui::epaint::Shape::Text(ts) => out.push(ts.galley.text().to_owned()),
                    _ => {}
                }
            }
            collect_t(&cs.shape, &mut split_texts);
        }
        assert!(
            split_texts.iter().any(|t| t.contains("F-Log2")),
            "unfocused Viewer pane must render its own snapshot log_label F-Log2, got {split_texts:?}"
        );
        assert!(
            split_texts.iter().any(|t| t == "00:03 / 00:12"),
            "unfocused Viewer pane must render its own snapshot video timecode 00:03 / 00:12, got {split_texts:?}"
        );
        assert!(
            split_texts.iter().any(|t| t == "B.MOV"),
            "unfocused Viewer pane must render its own snapshot item B.MOV, got {split_texts:?}"
        );
    }
}
