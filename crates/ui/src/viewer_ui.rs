//! Authentic macOS Mirume Viewer, Resizable Filmstrip with Real Thumbnails,
//! Floating StatusStrip, Compact Bottom HUD, Quick Note Popover, Workspace Tab
//! Strip, Export Sheet, and Selective Paste Adjustments Sheet.
//!
//! All controls use custom vector iconography ([`crate::icons`]) and refined
//! macOS widgets ([`crate::widgets`]) with zero blocking I/O: every user
//! interaction is emitted as an [`Action`].

use egui::epaint::{Mesh, RectShape, Vertex};
use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Key, Layout, Margin, Modifiers, Pos2,
    Rect, Response, RichText, Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder, Vec2,
};
use mirume_core::{CommandId, MediaKind, catalog};
use mirume_session::Item as SessionItem;

use crate::icons::{self, Icon};
use crate::state::{
    Action, CompareChoice, ExportFormatChoice, ExportResizeChoice, FilmstripEdge, Frame, Output, SurroundBg,
    TabHeader, TabKind, WindowUi,
};
use crate::theme::{Palette, color_label_rgb, semibold};
use crate::widgets;

/// Height of the workspace tab strip (`LeafTabBarView` parity, shown only with
/// multiple tabs or Split View).
pub const TAB_STRIP_HEIGHT: f32 = 29.0;
/// Height of the viewer bottom HUD strip (sits below the photo so HDR
/// highlights are never dimmed or covered).
pub const VIEWER_HUD_HEIGHT: f32 = 36.0;
/// Slimmer bottom strip height when Focus Mode is active.
const FOCUS_HUD_HEIGHT: f32 = 28.0;

const FILMSTRIP_LEFT_MIN: f32 = 76.0;
const FILMSTRIP_LEFT_MAX: f32 = 260.0;
const FILMSTRIP_BOTTOM_MIN: f32 = 68.0;
const FILMSTRIP_BOTTOM_MAX: f32 = 180.0;

fn cmd(id: CommandId) -> Action {
    Action::Command(id, Vec::new())
}

// ============================================================================
// 1. Workspace Tab Strip (29 pt, shown ONLY when tabs.len() > 1 || split_active)
// ============================================================================

/// Renders the compact 29 pt macOS workspace tab strip (`LeafTabBarView` parity)
/// inside `rect`, leaving clearance for floating corner chrome buttons when the
/// Sidebar or Inspector are collapsed.
pub fn workspace_tab_strip(ui: &mut Ui, rect: Rect, st: &WindowUi, f: &Frame<'_>, out: &mut Output) {
    if st.focus_mode {
        return;
    }
    let p = f.palette;

    // Background & bottom hairline.
    ui.painter().rect_filled(rect, CornerRadius::ZERO, p.toolbar);
    ui.painter().hline(rect.x_range(), rect.max.y - 0.5, Stroke::new(1.0, p.separator));

    // Empty-space titlebar drag / double-click zoom (interacted first so tab pills sit above).
    let bg = ui.interact(rect, ui.make_persistent_id("tab-strip-drag"), Sense::click_and_drag());
    if bg.drag_started() {
        out.actions.push(Action::StartWindowDrag);
    }
    if bg.double_clicked() {
        out.actions.push(Action::ZoomWindow);
    }

    // Reserve clearance for top-left / top-right corner chrome when collapsed.
    let leading_pad = if !st.sidebar { f.leading_inset.max(10.0) + 68.0 } else { 8.0 };
    let trailing_pad = if !st.inspector { 42.0 } else { 8.0 };
    let inner_left = (rect.min.x + leading_pad).min(rect.max.x);
    let inner_right = (rect.max.x - trailing_pad).max(inner_left);
    let inner = Rect::from_min_max(Pos2::new(inner_left, rect.min.y), Pos2::new(inner_right, rect.max.y - 1.0));
    if inner.width() < 44.0 {
        return;
    }

    let controls_w = 28.0 + 4.0 + 28.0 + 6.0;
    let tabs_avail_w = (inner.width() - controls_w).max(40.0);
    let tab_count = f.tabs.len().max(1);
    let tab_gap = 3.0;
    let min_tab_w = 96.0;
    let max_tab_w = 196.0;
    let share = (tabs_avail_w - tab_gap * (tab_count.saturating_sub(1) as f32)) / (tab_count as f32);
    let tab_w = share.clamp(min_tab_w, max_tab_w);
    let total_tabs_w = tab_w * (f.tabs.len() as f32) + tab_gap * (f.tabs.len().saturating_sub(1) as f32);
    let strip_w = total_tabs_w.min(tabs_avail_w);
    let strip_rect = Rect::from_min_max(
        inner.min,
        Pos2::new((inner.min.x + strip_w).min((inner.max.x - controls_w).max(inner.min.x)), inner.max.y),
    );

    // Horizontally scrollable pill strip when tabs overflow.
    ui.scope_builder(UiBuilder::new().max_rect(strip_rect).layout(Layout::left_to_right(Align::Center)), |ui| {
        egui::ScrollArea::horizontal()
            .id_salt("workspace-tab-strip")
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = tab_gap;
                    let can_close = f.tabs.len() > 1;
                    for tab in f.tabs {
                        paint_tab_pill(ui, p, tab, tab_w, can_close, f, out);
                    }
                });
            });
    });

    // `+` New Tab and Split View buttons immediately after the tab pills.
    let buttons_left = (strip_rect.max.x + 6.0).min((inner.max.x - controls_w + 6.0).max(inner.min.x));
    let buttons_rect = Rect::from_min_max(
        Pos2::new(buttons_left, inner.min.y),
        Pos2::new((buttons_left + 64.0).min(inner.max.x), inner.max.y),
    );
    ui.scope_builder(UiBuilder::new().max_rect(buttons_rect).layout(Layout::left_to_right(Align::Center)), |ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        if widgets::chrome_icon_button(ui, p, Icon::TabPlus, false, &f.tr.t("tab-new")).clicked() {
            out.actions.push(Action::NewTab);
        }
        if widgets::chrome_icon_button(ui, p, Icon::Split, f.split_active, &f.tr.t("cmd-tab-split")).clicked() {
            out.actions.push(Action::ToggleSplit);
        }
    });
}

fn paint_tab_pill(
    ui: &mut Ui,
    p: &Palette,
    tab: &TabHeader,
    width: f32,
    can_close: bool,
    f: &Frame<'_>,
    out: &mut Output,
) {
    let height = 22.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    let hovered = resp.hovered();

    let close_rect = if can_close {
        Some(Rect::from_center_size(Pos2::new(rect.right() - 11.0, rect.center().y), Vec2::splat(16.0)))
    } else {
        None
    };

    let close_resp = close_rect.map(|cr| ui.interact(cr, resp.id.with(("tab-close", tab.id)), Sense::click()));
    let close_hovered = close_resp.as_ref().is_some_and(Response::hovered);
    let close_clicked = close_resp.as_ref().is_some_and(Response::clicked);

    if close_clicked || (resp.middle_clicked() && can_close) {
        out.actions.push(Action::CloseTab(tab.id));
    } else if resp.clicked() {
        out.actions.push(Action::SelectTab(tab.id));
    }

    // Tab right-click context menu.
    resp.context_menu(|ui| {
        if ui.button(f.tr.t("ctx-duplicate-tab")).clicked() {
            out.actions.push(Action::DuplicateTab(tab.id));
            ui.close();
        }
        if can_close && ui.button(f.tr.t("ctx-close-other-tabs")).clicked() {
            out.actions.push(Action::CloseOtherTabs(tab.id));
            ui.close();
        }
        ui.separator();
        if ui.button(f.tr.t("cmd-tab-split")).clicked() {
            out.actions.push(Action::ToggleSplit);
            ui.close();
        }
        if ui.button(f.tr.t("ctx-reopen-tab")).clicked() {
            out.actions.push(Action::ReopenClosedTab);
            ui.close();
        }
    });

    if !ui.is_rect_visible(rect) {
        return;
    }

    let painter = ui.painter();
    let radius = CornerRadius::same(6);
    let any_hover = hovered || close_hovered;

    if tab.active {
        painter.rect_filled(rect, radius, p.pill_active);
        painter.rect_stroke(rect, radius, Stroke::new(1.0, p.pill_stroke), StrokeKind::Inside);
    } else if any_hover {
        painter.rect_filled(rect, radius, p.hover);
    } else {
        let subtle = if p.dark { Color32::from_white_alpha(8) } else { Color32::from_black_alpha(7) };
        painter.rect_filled(rect, radius, subtle);
    }

    // Subtle kind icon on the left.
    let kind_icon = match tab.kind {
        TabKind::Grid => Icon::Grid,
        TabKind::Viewer => Icon::Eye,
        TabKind::Split => Icon::Split,
    };
    let icon_color = if tab.active {
        p.accent
    } else if any_hover {
        p.text
    } else {
        p.secondary
    };
    let icon_center = Pos2::new(rect.left() + 12.0, rect.center().y);
    icons::paint(painter, Rect::from_center_size(icon_center, Vec2::splat(11.5)), kind_icon, icon_color);

    // Close `×` button when multiple tabs exist (visible on active or hovered tab).
    let show_close = can_close && (tab.active || any_hover);
    let mut right_limit = if can_close { rect.right() - 21.0 } else { rect.right() - 8.0 };
    if show_close && let Some(cr) = close_rect {
        if close_hovered {
            painter.circle_filled(
                cr.center(),
                7.0,
                if p.dark { Color32::from_white_alpha(24) } else { Color32::from_black_alpha(20) },
            );
        }
        let close_fg = if close_hovered { p.text } else { p.secondary };
        icons::paint(painter, Rect::from_center_size(cr.center(), Vec2::splat(8.0)), Icon::Close, close_fg);
    }

    // Subtle accent filter indicator dot when this tab has active filters.
    if tab.filtered {
        let dot_x = right_limit - 3.5;
        painter.circle_filled(Pos2::new(dot_x, rect.center().y), 2.5, p.accent);
        right_limit = dot_x - 6.0;
    }

    // Truncated tab title.
    let text_left = rect.left() + 23.0;
    let text_w = (right_limit - text_left).max(0.0);
    if text_w > 6.0 {
        let text_color = if tab.active {
            p.text
        } else if any_hover {
            p.text.gamma_multiply(0.92)
        } else {
            p.secondary
        };
        let font = if tab.active {
            FontId::new(11.5, semibold())
        } else {
            FontId::new(11.5, FontFamily::Proportional)
        };
        paint_truncated_text(painter, Pos2::new(text_left, rect.center().y), text_w, &tab.title, font, text_color);
    }
}

// ============================================================================
// 2. Viewer Area (Resizable Filmstrip + Floating Top StatusStrip + Bottom HUD)
// ============================================================================

/// Lays out and paints the full Viewer area (edge-to-edge photo canvas with
/// floating top StatusStrip & back-to-grid button, resizable Left/Bottom
/// filmstrip with real thumbnails, compact bottom HUD strip, split/before
/// compare overlay, pointer gestures, and viewer keyboard shortcuts) and
/// returns the exact GPU photo `Rect`.
pub fn viewer_area(ui: &mut Ui, rect: Rect, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) -> Rect {
    let p = f.palette;
    let hud_h = if st.focus_mode { FOCUS_HUD_HEIGHT } else { VIEWER_HUD_HEIGHT };
    let show_filmstrip = st.filmstrip_open && !st.focus_mode && !f.split_active && !f.items.is_empty();

    let (photo_rect, hud_rect, filmstrip_rect) = if show_filmstrip {
        match st.filmstrip_edge {
            FilmstripEdge::Left => {
                let max_w = (rect.width() - 120.0).clamp(FILMSTRIP_LEFT_MIN, FILMSTRIP_LEFT_MAX);
                let w = st.filmstrip_size.clamp(FILMSTRIP_LEFT_MIN, max_w);
                let fs = Rect::from_min_max(rect.min, Pos2::new((rect.min.x + w).min(rect.max.x), rect.max.y));
                let right = Rect::from_min_max(Pos2::new(fs.max.x, rect.min.y), rect.max);
                let hud_top = (right.max.y - hud_h).max(right.min.y);
                let photo = Rect::from_min_max(right.min, Pos2::new(right.max.x, hud_top));
                let hud = Rect::from_min_max(Pos2::new(right.min.x, hud_top), right.max);
                (photo, hud, Some(fs))
            }
            FilmstripEdge::Bottom => {
                let hud_top = (rect.max.y - hud_h).max(rect.min.y);
                let hud = Rect::from_min_max(Pos2::new(rect.min.x, hud_top), rect.max);
                let above_hud = Rect::from_min_max(rect.min, Pos2::new(rect.max.x, hud_top));
                let max_h = (above_hud.height() - 96.0).clamp(FILMSTRIP_BOTTOM_MIN, FILMSTRIP_BOTTOM_MAX);
                let h = st.filmstrip_size.clamp(FILMSTRIP_BOTTOM_MIN, max_h);
                let fs_top = (above_hud.max.y - h).max(above_hud.min.y);
                let photo = Rect::from_min_max(above_hud.min, Pos2::new(above_hud.max.x, fs_top));
                let fs = Rect::from_min_max(Pos2::new(above_hud.min.x, fs_top), above_hud.max);
                (photo, hud, Some(fs))
            }
        }
    } else {
        let hud_top = (rect.max.y - hud_h).max(rect.min.y);
        let photo = Rect::from_min_max(rect.min, Pos2::new(rect.max.x, hud_top));
        let hud = Rect::from_min_max(Pos2::new(rect.min.x, hud_top), rect.max);
        (photo, hud, None)
    };

    if let Some(fs_rect) = filmstrip_rect {
        paint_filmstrip(ui, fs_rect, st, f, out);
    }

    if st.focus_mode {
        paint_focus_hud(ui, hud_rect, photo_rect, st, p, f, out);
    } else {
        paint_viewer_hud(ui, hud_rect, photo_rect, st, f, out);
    }

    paint_photo_overlay(ui, photo_rect, st, show_filmstrip, p, f, out);
    handle_viewer_shortcuts(ui, st, f, out);

    photo_rect
}

// ---- Resizable Filmstrip ----------------------------------------------------

fn paint_filmstrip(ui: &mut Ui, rect: Rect, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;
    let edge = st.filmstrip_edge;
    let painter = ui.painter();

    painter.rect_filled(rect, CornerRadius::ZERO, p.sidebar);

    // Leave top clearance when Left filmstrip touches the window's top-left corner
    // (sidebar closed, single tab) so floating chrome buttons never cover card #1.
    let top_inset = if edge == FilmstripEdge::Left && !st.sidebar && f.tabs.len() <= 1 && !f.split_active {
        34.0
    } else {
        0.0
    };

    // Split filmstrip into scroll run + compact controls bar.
    let (scroll_rect, controls_rect) = match edge {
        FilmstripEdge::Left => {
            let ctrl_h = 32.0;
            let split_y = (rect.max.y - ctrl_h).max(rect.min.y + top_inset);
            (
                Rect::from_min_max(Pos2::new(rect.min.x, rect.min.y + top_inset), Pos2::new(rect.max.x - 1.0, split_y)),
                Rect::from_min_max(Pos2::new(rect.min.x, split_y), Pos2::new(rect.max.x - 1.0, rect.max.y)),
            )
        }
        FilmstripEdge::Bottom => {
            let ctrl_w = 34.0;
            let split_x = (rect.max.x - ctrl_w).max(rect.min.x);
            (
                Rect::from_min_max(Pos2::new(rect.min.x, rect.min.y + 1.0), Pos2::new(split_x, rect.max.y)),
                Rect::from_min_max(Pos2::new(split_x, rect.min.y + 1.0), rect.max),
            )
        }
    };

    let selection_changed = st.last_filmstrip_selected != f.selected_index;
    if selection_changed {
        st.last_filmstrip_selected = f.selected_index;
    }

    // Virtualized filmstrip cards.
    match edge {
        FilmstripEdge::Left => paint_filmstrip_vertical(ui, scroll_rect, p, f, selection_changed, out),
        FilmstripEdge::Bottom => paint_filmstrip_horizontal(ui, scroll_rect, p, f, selection_changed, out),
    }

    // Filmstrip edge toggle & hide controls.
    match edge {
        FilmstripEdge::Left => {
            ui.painter().hline(controls_rect.x_range(), controls_rect.min.y + 0.5, Stroke::new(1.0, p.hairline));
            ui.scope_builder(
                UiBuilder::new()
                    .max_rect(controls_rect.shrink2(Vec2::new(6.0, 2.0)))
                    .layout(Layout::left_to_right(Align::Center)),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if widgets::chrome_icon_button(ui, p, Icon::Filmstrip, false, &f.tr.t("viewer-filmstrip-bottom"))
                        .clicked()
                    {
                        st.filmstrip_edge = FilmstripEdge::Bottom;
                        st.filmstrip_size = st.filmstrip_size.clamp(FILMSTRIP_BOTTOM_MIN, FILMSTRIP_BOTTOM_MAX);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::chrome_icon_button(ui, p, Icon::Close, false, &f.tr.t("cmd-view-toggle-filmstrip"))
                            .clicked()
                        {
                            st.filmstrip_open = false;
                        }
                    });
                },
            );
        }
        FilmstripEdge::Bottom => {
            ui.painter().vline(controls_rect.min.x + 0.5, controls_rect.y_range(), Stroke::new(1.0, p.hairline));
            ui.scope_builder(
                UiBuilder::new()
                    .max_rect(controls_rect.shrink2(Vec2::new(2.0, 6.0)))
                    .layout(Layout::top_down(Align::Center)),
                |ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    if widgets::chrome_icon_button(ui, p, Icon::Close, false, &f.tr.t("cmd-view-toggle-filmstrip"))
                        .clicked()
                    {
                        st.filmstrip_open = false;
                    }
                    if widgets::chrome_icon_button(ui, p, Icon::Filmstrip, false, &f.tr.t("viewer-filmstrip-left"))
                        .clicked()
                    {
                        st.filmstrip_edge = FilmstripEdge::Left;
                        st.filmstrip_size = st.filmstrip_size.clamp(FILMSTRIP_LEFT_MIN, FILMSTRIP_LEFT_MAX);
                    }
                },
            );
        }
    }

    // Inner 5 px draggable resize handle + separator line.
    let handle_rect = match edge {
        FilmstripEdge::Left => {
            Rect::from_min_max(Pos2::new(rect.max.x - 3.0, rect.min.y), Pos2::new(rect.max.x + 2.0, rect.max.y))
        }
        FilmstripEdge::Bottom => {
            Rect::from_min_max(Pos2::new(rect.min.x, rect.min.y - 2.0), Pos2::new(rect.max.x, rect.min.y + 3.0))
        }
    };
    let handle_resp = ui.interact(handle_rect, ui.make_persistent_id("filmstrip-resize"), Sense::drag());
    let resize_cursor = match edge {
        FilmstripEdge::Left => CursorIcon::ResizeHorizontal,
        FilmstripEdge::Bottom => CursorIcon::ResizeVertical,
    };
    if handle_resp.hovered() || handle_resp.dragged() {
        ui.ctx().set_cursor_icon(resize_cursor);
    }
    if handle_resp.dragged() {
        let delta = handle_resp.drag_delta();
        match edge {
            FilmstripEdge::Left => {
                st.filmstrip_size = (st.filmstrip_size + delta.x).clamp(FILMSTRIP_LEFT_MIN, FILMSTRIP_LEFT_MAX);
            }
            FilmstripEdge::Bottom => {
                st.filmstrip_size = (st.filmstrip_size - delta.y).clamp(FILMSTRIP_BOTTOM_MIN, FILMSTRIP_BOTTOM_MAX);
            }
        }
    }

    let sep_color = if handle_resp.hovered() || handle_resp.dragged() {
        p.accent.gamma_multiply(0.75)
    } else {
        p.separator
    };
    let sep_w = if handle_resp.hovered() || handle_resp.dragged() { 1.5 } else { 1.0 };
    match edge {
        FilmstripEdge::Left => {
            ui.painter().vline(rect.max.x - 0.5, rect.y_range(), Stroke::new(sep_w, sep_color));
        }
        FilmstripEdge::Bottom => {
            ui.painter().hline(rect.x_range(), rect.min.y + 0.5, Stroke::new(sep_w, sep_color));
        }
    }
}

fn paint_filmstrip_vertical(
    ui: &mut Ui,
    rect: Rect,
    p: &Palette,
    f: &Frame<'_>,
    selection_changed: bool,
    out: &mut Output,
) {
    let h_pad = 10.0;
    let v_pad = 10.0;
    let gap = 8.0;
    let card_w = (rect.width() - h_pad * 2.0).max(48.0);
    let card_h = (card_w * 0.75).round().max(36.0);
    let stride = card_h + gap;
    let total_h = v_pad * 2.0 + (f.items.len() as f32) * stride - if f.items.is_empty() { 0.0 } else { gap };

    ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
        egui::ScrollArea::vertical()
            .id_salt("filmstrip-vertical-scroll")
            .auto_shrink([false, false])
            .show_viewport(ui, |ui, viewport| {
                let (content_rect, _) =
                    ui.allocate_exact_size(Vec2::new(rect.width(), total_h.max(rect.height())), Sense::hover());

                if selection_changed && let Some(sel) = f.selected_index && sel < f.items.len() {
                    let y = content_rect.min.y + v_pad + (sel as f32) * stride;
                    let sel_rect = Rect::from_min_size(Pos2::new(content_rect.min.x + h_pad, y), Vec2::new(card_w, card_h));
                    ui.scroll_to_rect(sel_rect, Some(Align::Center));
                }

                let first = (((viewport.min.y - v_pad) / stride).floor() as isize).max(0) as usize;
                let last = (((viewport.max.y - v_pad) / stride).ceil() as isize)
                    .clamp(0, f.items.len().saturating_sub(1) as isize) as usize;

                for idx in first..=last {
                    let Some(item) = f.items.get(idx) else { break };
                    let y = content_rect.min.y + v_pad + (idx as f32) * stride;
                    let card_rect = Rect::from_min_size(Pos2::new(content_rect.min.x + h_pad, y), Vec2::new(card_w, card_h));
                    paint_filmstrip_card(ui, p, card_rect, idx, item, f.selected_index == Some(idx), f, out);
                }
            });
    });
}

fn paint_filmstrip_horizontal(
    ui: &mut Ui,
    rect: Rect,
    p: &Palette,
    f: &Frame<'_>,
    selection_changed: bool,
    out: &mut Output,
) {
    let h_pad = 10.0;
    let v_pad = 9.0;
    let gap = 8.0;
    let card_h = (rect.height() - v_pad * 2.0).max(38.0);
    let card_w = (card_h * 4.0 / 3.0).round().max(52.0);
    let stride = card_w + gap;
    let total_w = h_pad * 2.0 + (f.items.len() as f32) * stride - if f.items.is_empty() { 0.0 } else { gap };

    // Convert vertical mouse wheel into horizontal scrolling while hovering bottom filmstrip.
    let wheel_to_horiz = ui.ctx().input(|i| {
        if i.pointer.hover_pos().is_some_and(|pos| rect.contains(pos))
            && i.smooth_scroll_delta.y.abs() > 0.1
            && i.smooth_scroll_delta.x.abs() < 0.5
        {
            i.smooth_scroll_delta.y
        } else {
            0.0
        }
    });

    ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
        egui::ScrollArea::horizontal()
            .id_salt("filmstrip-horizontal-scroll")
            .auto_shrink([false, false])
            .show_viewport(ui, |ui, viewport| {
                let (content_rect, _) =
                    ui.allocate_exact_size(Vec2::new(total_w.max(rect.width()), rect.height()), Sense::hover());

                if wheel_to_horiz.abs() > 0.1 {
                    ui.scroll_with_delta(Vec2::new(wheel_to_horiz, 0.0));
                }

                if selection_changed && let Some(sel) = f.selected_index && sel < f.items.len() {
                    let x = content_rect.min.x + h_pad + (sel as f32) * stride;
                    let sel_rect = Rect::from_min_size(Pos2::new(x, content_rect.min.y + v_pad), Vec2::new(card_w, card_h));
                    ui.scroll_to_rect(sel_rect, Some(Align::Center));
                }

                let first = (((viewport.min.x - h_pad) / stride).floor() as isize).max(0) as usize;
                let last = (((viewport.max.x - h_pad) / stride).ceil() as isize)
                    .clamp(0, f.items.len().saturating_sub(1) as isize) as usize;

                for idx in first..=last {
                    let Some(item) = f.items.get(idx) else { break };
                    let x = content_rect.min.x + h_pad + (idx as f32) * stride;
                    let card_rect = Rect::from_min_size(Pos2::new(x, content_rect.min.y + v_pad), Vec2::new(card_w, card_h));
                    paint_filmstrip_card(ui, p, card_rect, idx, item, f.selected_index == Some(idx), f, out);
                }
            });
    });
}

#[allow(clippy::too_many_arguments)]
fn paint_filmstrip_card(
    ui: &mut Ui,
    p: &Palette,
    rect: Rect,
    idx: usize,
    item: &SessionItem,
    active: bool,
    f: &Frame<'_>,
    out: &mut Output,
) {
    let id = ui.make_persistent_id(("filmstrip-card", item.key, idx));
    let mut resp = ui.interact(rect, id, Sense::click());
    let name = item.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();

    if resp.clicked() {
        out.actions.push(Action::SelectFilmstripIndex(idx));
    }

    // Filmstrip card context menu.
    resp.context_menu(|ui| {
        if ui.button(f.tr.t("sidebar-reveal")).clicked() {
            out.actions.push(Action::Reveal(item.path.clone()));
            ui.close();
        }
        ui.separator();
        ui.menu_button(f.tr.t("cmd-item-rate"), |ui| {
            if ui.button(f.tr.t("filter-rating-unrated")).clicked() {
                if !active {
                    out.actions.push(Action::SelectFilmstripIndex(idx));
                }
                out.actions.push(Action::SetRating(0));
                ui.close();
            }
            for stars in 1u8..=5 {
                let label = "★".repeat(usize::from(stars));
                if ui.button(label).clicked() {
                    if !active {
                        out.actions.push(Action::SelectFilmstripIndex(idx));
                    }
                    out.actions.push(Action::SetRating(stars));
                    ui.close();
                }
            }
        });
        if ui.button(f.tr.t("ctx-reject")).clicked() {
            if !active {
                out.actions.push(Action::SelectFilmstripIndex(idx));
            }
            out.actions.push(Action::ToggleReject);
            ui.close();
        }
        let bin_label = if item.is_binned {
            f.tr.t("ctx-restore-from-bin")
        } else {
            f.tr.t("ctx-move-to-bin")
        };
        if ui.button(bin_label).clicked() {
            if !active {
                out.actions.push(Action::SelectFilmstripIndex(idx));
            }
            out.actions.push(Action::ToggleBin);
            ui.close();
        }
        ui.separator();
        if ui.button(f.tr.t("ctx-create-copy")).clicked() {
            if !active {
                out.actions.push(Action::SelectFilmstripIndex(idx));
            }
            out.actions.push(Action::CreateVirtualCopy);
            ui.close();
        }
    });

    if !name.is_empty() {
        resp = resp.on_hover_text(&name);
    }

    if !ui.is_rect_visible(rect) {
        return;
    }

    let painter = ui.painter();
    let hovered = resp.hovered();
    let radius = CornerRadius::same(5);

    // Dark photographic film frame surface.
    let fill = if p.dark {
        if active { Color32::from_rgb(0x25, 0x26, 0x2b) } else { Color32::from_rgb(0x18, 0x18, 0x1b) }
    } else if active {
        Color32::from_rgb(0xd8, 0xdc, 0xe4)
    } else {
        Color32::from_rgb(0xe3, 0xe3, 0xe8)
    };
    painter.rect_filled(rect, radius, fill);

    let rating = item.rating.unwrap_or(0).min(5);
    let label_rgb = item.label.as_deref().and_then(color_label_rgb);

    if let Some(&tex_id) = f.filmstrip_thumbs.get(&item.key) {
        // Aspect-fit real thumbnail with crisp 4 px corner rounding.
        let inner = rect.shrink(1.5);
        let box_aspect = inner.width() / inner.height().max(1.0);
        let img_aspect = match item.pixel_size {
            Some((w, h)) if w > 0 && h > 0 => {
                let rotated = matches!(item.orientation, Some(5..=8));
                if rotated { h as f32 / w as f32 } else { w as f32 / h as f32 }
            }
            _ => box_aspect,
        };
        let (iw, ih) = if img_aspect > box_aspect {
            (inner.width(), (inner.width() / img_aspect.max(0.05)).min(inner.height()))
        } else {
            ((inner.height() * img_aspect).min(inner.width()), inner.height())
        };
        let image_rect = Rect::from_center_size(inner.center(), Vec2::new(iw, ih));
        let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        painter.add(Shape::Rect(
            RectShape::filled(image_rect, CornerRadius::same(4), Color32::WHITE).with_texture(tex_id, uv),
        ));

        // Subtle video indicator badge at top-right if video.
        if item.kind == MediaKind::Video && rect.width() >= 68.0 && !item.is_rejected {
            let badge_rect = Rect::from_min_size(Pos2::new(rect.max.x - 28.0, rect.min.y + 4.0), Vec2::new(23.0, 13.0));
            painter.rect_filled(badge_rect, CornerRadius::same(3), p.badge_bg);
            painter.text(
                badge_rect.center(),
                Align2::CENTER_CENTER,
                "VID",
                FontId::new(8.5, semibold()),
                Color32::from_rgb(0xe8, 0xe8, 0xec),
            );
        }

        // Subtle bottom gradient strip ONLY when small star/color/edit pips exist.
        if rating > 0 || label_rgb.is_some() || item.has_edit {
            let grad_h = 16.0f32.min(rect.height() * 0.45);
            let grad_rect = Rect::from_min_max(
                Pos2::new(rect.min.x + 1.5, rect.max.y - grad_h - 1.0),
                Pos2::new(rect.max.x - 1.5, rect.max.y - 1.0),
            );
            paint_bottom_gradient(painter, grad_rect, Color32::from_black_alpha(155));
        }
    } else {
        // Fallback placeholder frame + filename while thumbnail is loading.
        let mat = rect.shrink(2.0);
        if mat.width() > 8.0 && mat.height() > 8.0 {
            let mat_color = if p.dark { Color32::from_white_alpha(7) } else { Color32::from_black_alpha(7) };
            painter.rect_filled(mat, CornerRadius::same(3), mat_color);
        }

        let top_y = rect.min.y + 5.0;
        let idx_label = format!("#{}", idx + 1);
        let idx_color = if active { p.accent } else { p.tertiary };
        painter.text(
            Pos2::new(rect.min.x + 6.0, top_y),
            Align2::LEFT_TOP,
            idx_label,
            FontId::new(9.5, FontFamily::Monospace),
            idx_color,
        );

        if matches!(item.kind, MediaKind::Raw | MediaKind::Video) && rect.width() >= 68.0 {
            let kind_tag = match item.kind {
                MediaKind::Raw => "RAW",
                MediaKind::Video => "VID",
                _ => "",
            };
            let badge_w = 24.0;
            let badge_rect = Rect::from_min_size(Pos2::new(rect.max.x - badge_w - 5.0, top_y - 1.0), Vec2::new(badge_w, 13.0));
            painter.rect_filled(badge_rect, CornerRadius::same(3), p.badge_bg);
            painter.text(
                badge_rect.center(),
                Align2::CENTER_CENTER,
                kind_tag,
                FontId::new(8.5, semibold()),
                Color32::from_rgb(0xe8, 0xe8, 0xec),
            );
        }

        let label_w = (rect.width() - 12.0).max(0.0);
        if label_w > 12.0 && rect.height() >= 42.0 {
            let short_name = strip_extension(&name);
            let text_color = if item.is_rejected {
                p.tertiary
            } else if active {
                p.text
            } else {
                p.secondary
            };
            paint_truncated_text(
                painter,
                Pos2::new(rect.min.x + 6.0, rect.center().y),
                label_w,
                short_name,
                FontId::new(10.5, if active { semibold() } else { FontFamily::Proportional }),
                text_color,
            );
        }
    }

    // Bottom indicators: gold star pips on left, color label dot + edited dot on right.
    let bottom_y = rect.max.y - 8.5;
    if rating > 0 {
        let star_s = if rect.width() < 76.0 { 6.5 } else { 7.5 };
        let star_step = star_s + 1.5;
        let mut sx = rect.min.x + 6.0;
        for _ in 0..rating {
            if sx + star_s > rect.max.x - 18.0 {
                break;
            }
            let sr = Rect::from_min_size(Pos2::new(sx, bottom_y - star_s * 0.5), Vec2::splat(star_s));
            icons::paint(painter, sr, Icon::StarFilled, p.star_gold);
            sx += star_step;
        }
    }

    let mut rx = rect.max.x - 7.5;
    if let Some(rgb) = label_rgb {
        let center = Pos2::new(rx, bottom_y);
        painter.circle_filled(center, 3.5, rgb);
        painter.circle_stroke(center, 3.5, Stroke::new(0.8, Color32::from_black_alpha(120)));
        rx -= 10.0;
    }
    if item.has_edit {
        let center = Pos2::new(rx, bottom_y);
        painter.circle_filled(center, 2.8, p.accent);
    }

    // Rejected dim veil + top-right reject glyph.
    if item.is_rejected {
        painter.rect_filled(rect, radius, Color32::from_black_alpha(if p.dark { 115 } else { 72 }));
        let rej_rect = Rect::from_center_size(Pos2::new(rect.max.x - 10.0, rect.min.y + 10.0), Vec2::splat(11.0));
        icons::paint(painter, rej_rect, Icon::Reject, p.danger);
    }

    // Border: crisp 2 px accent when active, subtle rim otherwise.
    if active {
        painter.rect_stroke(rect, radius, Stroke::new(2.0, p.accent), StrokeKind::Inside);
    } else if hovered {
        painter.rect_stroke(rect, radius, Stroke::new(1.0, p.pill_stroke), StrokeKind::Inside);
    } else {
        painter.rect_stroke(rect, radius, Stroke::new(1.0, p.hairline), StrokeKind::Inside);
    }
}

fn paint_bottom_gradient(painter: &egui::Painter, rect: Rect, bottom_color: Color32) {
    let top_color = Color32::TRANSPARENT;
    let mut mesh = Mesh::default();
    mesh.vertices.push(Vertex { pos: rect.left_top(), uv: egui::epaint::WHITE_UV, color: top_color });
    mesh.vertices.push(Vertex { pos: rect.right_top(), uv: egui::epaint::WHITE_UV, color: top_color });
    mesh.vertices.push(Vertex { pos: rect.right_bottom(), uv: egui::epaint::WHITE_UV, color: bottom_color });
    mesh.vertices.push(Vertex { pos: rect.left_bottom(), uv: egui::epaint::WHITE_UV, color: bottom_color });
    mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
    painter.add(Shape::mesh(mesh));
}

// ---- Viewer Bottom HUD Strip ------------------------------------------------

fn paint_focus_hud(
    ui: &mut Ui,
    rect: Rect,
    photo_rect: Rect,
    st: &WindowUi,
    p: &Palette,
    f: &Frame<'_>,
    out: &mut Output,
) {
    let painter = ui.painter();
    let bg = if p.dark {
        Color32::from_rgba_unmultiplied(0x16, 0x16, 0x18, 232)
    } else {
        p.toolbar
    };
    painter.rect_filled(rect, CornerRadius::ZERO, bg);
    painter.hline(rect.x_range(), rect.min.y + 0.5, Stroke::new(1.0, p.hairline));

    let inner = rect.shrink2(Vec2::new(12.0, 2.0));
    ui.scope_builder(UiBuilder::new().max_rect(inner).layout(Layout::left_to_right(Align::Center)), |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if let Some(item) = f.selected_item {
            let name = item.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            paint_truncated_inline_label(
                ui,
                &name,
                (inner.width() * 0.35).clamp(80.0, 260.0),
                FontId::new(11.5, FontFamily::Proportional),
                p.tertiary,
            );
        }
        if let Some(idx) = f.selected_index {
            ui.label(
                RichText::new(format!("{} / {}", idx + 1, f.total_items))
                    .font(FontId::new(11.0, FontFamily::Monospace))
                    .color(p.tertiary),
            );
        }

        // Minimal video playback controls in Focus Mode.
        if let Some(playing) = f.video_playing {
            paint_vertical_hairline(ui, p, 12.0);
            let play_icon = if playing { Icon::Pause } else { Icon::Play };
            if widgets::chrome_icon_button(ui, p, play_icon, playing, &f.tr.t("cmd-video-toggle-play")).clicked() {
                out.actions.push(Action::VideoTogglePlay);
            }
            let vol_icon = if f.video_muted { Icon::Mute } else { Icon::Volume };
            if widgets::chrome_icon_button(ui, p, vol_icon, f.video_muted, &f.tr.t("viewer-mute")).clicked() {
                out.actions.push(Action::VideoToggleMute);
            }
        }

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let exit_label = format!("{}  ⇧F", f.tr.t("viewer-exit-focus"));
            if widgets::toolbar_pill_button(ui, p, Some(Icon::Focus), &exit_label, true).clicked() {
                out.actions.push(Action::ToggleFocusMode);
            }
            // Inspector toggle works even in Focus Mode!
            if widgets::chrome_icon_button(
                ui,
                p,
                Icon::Inspector,
                st.inspector,
                &f.tr.t("toolbar-inspector-tip"),
            )
            .clicked()
            {
                out.actions.push(cmd(catalog::VIEW_TOGGLE_INSPECTOR));
            }
            let zoom_text = match f.viewer_zoom_pct {
                Some(pct) => format!("{pct}%"),
                None => f.tr.t("viewer-fit"),
            };
            if paint_zoom_badge(ui, p, &zoom_text, f.viewer_zoom_pct.is_some(), &f.tr.t("cmd-view-zoom-toggle"))
                .clicked()
            {
                out.actions.push(Action::ViewerToggleZoom {
                    pos: [photo_rect.width() * 0.5, photo_rect.height() * 0.5],
                });
            }
        });
    });
}

fn paint_viewer_hud(
    ui: &mut Ui,
    rect: Rect,
    photo_rect: Rect,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) {
    let p = f.palette;
    let painter = ui.painter();
    let bg = if p.dark {
        Color32::from_rgba_unmultiplied(0x22, 0x22, 0x25, 236)
    } else {
        Color32::from_rgba_unmultiplied(0xf4, 0xf4, 0xf6, 240)
    };
    painter.rect_filled(rect, CornerRadius::ZERO, bg);
    painter.hline(rect.x_range(), rect.min.y + 0.5, Stroke::new(1.0, p.separator));

    let inner = rect.shrink2(Vec2::new(10.0, 2.0));
    let compact = inner.width() < 620.0;
    let very_compact = inner.width() < 460.0;

    ui.scope_builder(UiBuilder::new().max_rect(inner).layout(Layout::left_to_right(Align::Center)), |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;

        // ---- Left / center cluster: video transport OR photo triage quick buttons ----
        if let Some(playing) = f.video_playing {
            let play_icon = if playing { Icon::Pause } else { Icon::Play };
            if widgets::chrome_icon_button(ui, p, play_icon, playing, &f.tr.t("cmd-video-toggle-play")).clicked() {
                out.actions.push(Action::VideoTogglePlay);
            }

            if !compact {
                if paint_micro_step_button(ui, p, "-5s", &f.tr.t("viewer-step-back")).clicked() {
                    out.actions.push(Action::VideoStepSecs(-5.0));
                }
                if paint_micro_step_button(ui, p, "+5s", &f.tr.t("viewer-step-forward")).clicked() {
                    out.actions.push(Action::VideoStepSecs(5.0));
                }
            }

            if !very_compact
                && let Some((pos_s, dur_s)) = f.video_time
                && dur_s > 0.05
            {
                let scrub_w = (inner.width() * 0.16).clamp(72.0, 170.0);
                if let Some(seek_to) = paint_video_scrub_bar(ui, p, pos_s, dur_s, scrub_w) {
                    out.actions.push(Action::VideoSeek(seek_to));
                }
                ui.label(
                    RichText::new(format!("{} / {}", format_mm_ss(pos_s), format_mm_ss(dur_s)))
                        .font(FontId::new(11.0, FontFamily::Monospace))
                        .color(p.secondary),
                );
            }

            let vol_icon = if f.video_muted || f.video_volume <= 0.001 { Icon::Mute } else { Icon::Volume };
            if widgets::chrome_icon_button(ui, p, vol_icon, f.video_muted, &f.tr.t("viewer-mute")).clicked() {
                out.actions.push(Action::VideoToggleMute);
            }

            if !compact {
                let effective_vol = if f.video_muted { 0.0 } else { f.video_volume };
                if let Some(next_vol) = paint_volume_slider(ui, p, effective_vol, 56.0, &f.tr.t("viewer-volume")) {
                    out.actions.push(Action::VideoSetVolume(next_vol));
                }
            }

            let (log_text, log_active) = match f.log_label {
                Some(lbl) => (format!("LOG · {lbl}"), true),
                None => ("LOG".to_owned(), false),
            };
            if widgets::toolbar_pill_button(ui, p, None, &log_text, log_active)
                .on_hover_text(f.tr.t("cmd-view-cycle-log"))
                .clicked()
            {
                out.actions.push(Action::CycleLogProfile);
            }
        } else if let Some(item) = f.selected_item {
            paint_color_label_hud_button(ui, p, item.label.as_deref(), f, out);
            let rej_resp = paint_reject_hud_button(ui, p, item.is_rejected, &f.tr.t("ctx-reject"));
            if rej_resp.clicked() {
                out.actions.push(Action::ToggleReject);
            }
        }

        // ---- Right cluster: Compare, Surround BG, Filmstrip, Focus, Inspector, Zoom ----
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 5.0;

            // Zoom badge (`100%` / `Fit`).
            let zoom_text = match f.viewer_zoom_pct {
                Some(pct) => format!("{pct}%"),
                None => f.tr.t("viewer-fit"),
            };
            if paint_zoom_badge(ui, p, &zoom_text, f.viewer_zoom_pct.is_some(), &f.tr.t("cmd-view-zoom-toggle"))
                .clicked()
            {
                out.actions.push(Action::ViewerToggleZoom {
                    pos: [photo_rect.width() * 0.5, photo_rect.height() * 0.5],
                });
            }

            paint_vertical_hairline(ui, p, 14.0);

            // Inspector toggle button (works in both normal & Focus Mode).
            if widgets::chrome_icon_button(
                ui,
                p,
                Icon::Inspector,
                st.inspector,
                &f.tr.t("toolbar-inspector-tip"),
            )
            .clicked()
            {
                out.actions.push(cmd(catalog::VIEW_TOGGLE_INSPECTOR));
            }

            // Focus Mode button (`⇧F`).
            if widgets::chrome_icon_button(
                ui,
                p,
                Icon::Focus,
                st.focus_mode,
                &format!("{} (⇧F)", f.tr.t("viewer-focus")),
            )
            .clicked()
            {
                out.actions.push(Action::ToggleFocusMode);
            }

            // Filmstrip toggle button.
            if widgets::chrome_icon_button(ui, p, Icon::Filmstrip, st.filmstrip_open, &f.tr.t("viewer-filmstrip"))
                .clicked()
            {
                st.filmstrip_open = !st.filmstrip_open;
            }

            // Surround Background swatch (`Dark -> Black -> MidGrey -> White`).
            let next_bg = next_surround_bg(f.surround_bg);
            let bg_tip = format!("{}: {}", f.tr.t("viewer-bg"), surround_bg_label(f, f.surround_bg));
            if paint_surround_bg_button(ui, p, f.surround_bg, &bg_tip).clicked() {
                out.actions.push(Action::SetSurroundBg(next_bg));
            }

            // Compare segmented pill (`Off` / `Before` / `Split`) when edited or active.
            let has_edit = f.selected_item.is_some_and(|it| it.has_edit)
                || f.recipe.is_some_and(|r| !r.is_visually_neutral());
            if !very_compact && (has_edit || f.compare != CompareChoice::Off) {
                paint_compare_pill(ui, p, f, out);
            }
        });
    });
}

fn paint_micro_step_button(ui: &mut Ui, p: &Palette, label: &str, tooltip: &str) -> Response {
    let font = FontId::new(10.5, FontFamily::Monospace);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, p.secondary);
    let size = Vec2::new((galley.size().x + 10.0).max(28.0), 20.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let radius = CornerRadius::same(5);
        if resp.hovered() {
            ui.painter().rect_filled(rect, radius, p.hover);
        }
        let fg = if resp.hovered() { p.text } else { p.secondary };
        let pos = Pos2::new(rect.center().x - galley.size().x * 0.5, rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(pos, galley, fg);
    }
    resp.on_hover_text(tooltip)
}

fn paint_volume_slider(ui: &mut Ui, p: &Palette, volume: f32, width: f32, tooltip: &str) -> Option<f32> {
    let height = 20.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click_and_drag());
    let thumb_r = 4.2;
    let left = rect.min.x + thumb_r;
    let right = (rect.max.x - thumb_r).max(left + 1.0);
    let track_w = (right - left).max(1.0);

    let mut next_vol = None;
    if (resp.clicked() || resp.dragged())
        && let Some(ptr) = resp.interact_pointer_pos()
    {
        next_vol = Some(((ptr.x - left) / track_w).clamp(0.0, 1.0));
    }

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let cy = rect.center().y;
        let frac = next_vol.unwrap_or(volume).clamp(0.0, 1.0);
        let fill_x = left + frac * track_w;

        let groove = Rect::from_min_max(Pos2::new(left, cy - 1.5), Pos2::new(right, cy + 1.5));
        painter.rect_filled(groove, CornerRadius::same(2), p.slider_track);

        if fill_x > left + 0.5 {
            let filled = Rect::from_min_max(Pos2::new(left, cy - 1.5), Pos2::new(fill_x, cy + 1.5));
            painter.rect_filled(filled, CornerRadius::same(2), p.accent);
        }

        let r = if resp.hovered() || resp.dragged() { 4.8 } else { thumb_r };
        let thumb_fill = if p.dark { Color32::from_rgb(0xf2, 0xf2, 0xf5) } else { Color32::WHITE };
        painter.circle_filled(Pos2::new(fill_x, cy), r, thumb_fill);
        painter.circle_stroke(
            Pos2::new(fill_x, cy),
            r,
            Stroke::new(1.0, if resp.dragged() { p.accent } else { Color32::from_black_alpha(100) }),
        );
    }

    let _ = resp.on_hover_text(tooltip);
    next_vol
}

fn paint_color_label_hud_button(ui: &mut Ui, p: &Palette, current: Option<&str>, f: &Frame<'_>, out: &mut Output) {
    let size = Vec2::new(24.0, 22.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    let hovered = resp.hovered();

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if hovered || resp.is_pointer_button_down_on() {
            painter.rect_filled(rect, CornerRadius::same(6), p.hover);
        }
        let center = rect.center();
        if let Some(rgb) = current.and_then(color_label_rgb) {
            painter.circle_filled(center, 5.2, rgb);
            painter.circle_stroke(
                center,
                5.2,
                Stroke::new(1.0, Color32::from_black_alpha(if p.dark { 100 } else { 55 })),
            );
        } else {
            let ring_col = if hovered { p.text } else { p.secondary };
            painter.circle_stroke(center, 4.8, Stroke::new(1.3, ring_col));
        }
    }

    resp = resp.on_hover_text(f.tr.t("inspector-label"));

    egui::Popup::menu(&resp)
        .id(ui.make_persistent_id("viewer-color-label-popup"))
        .align(egui::RectAlign::TOP_START)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_min_width(142.0);
            if let Some(choice) = widgets::color_label_picker(ui, p, current) {
                out.actions.push(Action::SetColorLabel(choice.map(str::to_owned)));
                ui.close();
            }
        });
}

fn paint_reject_hud_button(ui: &mut Ui, p: &Palette, rejected: bool, tooltip: &str) -> Response {
    let size = Vec2::new(26.0, 22.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let radius = CornerRadius::same(6);
        if rejected {
            let bg = p.danger.gamma_multiply(if hovered { 0.30 } else { 0.22 });
            ui.painter().rect_filled(rect, radius, bg);
            ui.painter().rect_stroke(rect, radius, Stroke::new(1.0, p.danger.gamma_multiply(0.55)), StrokeKind::Inside);
        } else if hovered {
            ui.painter().rect_filled(rect, radius, p.hover);
        }
        let fg = if rejected {
            p.danger
        } else if hovered {
            p.text
        } else {
            p.secondary
        };
        icons::paint(ui.painter(), Rect::from_center_size(rect.center(), Vec2::splat(13.5)), Icon::Reject, fg);
    }
    resp = resp.on_hover_text(tooltip);
    resp
}

fn paint_video_scrub_bar(ui: &mut Ui, p: &Palette, pos_s: f64, dur_s: f64, width: f32) -> Option<f64> {
    let height = 20.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click_and_drag());
    let thumb_r = 5.0;
    let left = rect.min.x + thumb_r;
    let right = (rect.max.x - thumb_r).max(left + 1.0);
    let track_w = (right - left).max(1.0);

    let mut seek = None;
    if (resp.clicked() || resp.dragged())
        && let Some(ptr) = resp.interact_pointer_pos()
    {
        let t = f64::from(((ptr.x - left) / track_w).clamp(0.0, 1.0));
        seek = Some(t * dur_s);
    }

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let cy = rect.center().y;
        let frac = (seek.unwrap_or(pos_s) / dur_s).clamp(0.0, 1.0) as f32;
        let fill_x = left + frac * track_w;

        let groove = Rect::from_min_max(Pos2::new(left, cy - 1.5), Pos2::new(right, cy + 1.5));
        painter.rect_filled(groove, CornerRadius::same(2), p.slider_track);

        if fill_x > left + 0.5 {
            let played = Rect::from_min_max(Pos2::new(left, cy - 1.5), Pos2::new(fill_x, cy + 1.5));
            painter.rect_filled(played, CornerRadius::same(2), p.accent);
        }

        let r = if resp.hovered() || resp.dragged() { 5.5 } else { 4.5 };
        let thumb_fill = if p.dark { Color32::from_rgb(0xf2, 0xf2, 0xf5) } else { Color32::WHITE };
        painter.circle_filled(Pos2::new(fill_x, cy), r, thumb_fill);
        painter.circle_stroke(
            Pos2::new(fill_x, cy),
            r,
            Stroke::new(1.0, if resp.dragged() { p.accent } else { Color32::from_black_alpha(100) }),
        );
    }

    seek
}

fn paint_compare_pill(ui: &mut Ui, p: &Palette, f: &Frame<'_>, out: &mut Output) {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum CmpSeg {
        Off,
        Before,
        Split,
    }

    let current = match f.compare {
        CompareChoice::Off => CmpSeg::Off,
        CompareChoice::Before => CmpSeg::Before,
        CompareChoice::Split(_) => CmpSeg::Split,
    };

    let labels = [
        (CmpSeg::Off, f.tr.t("viewer-compare-off")),
        (CmpSeg::Before, f.tr.t("viewer-before")),
        (CmpSeg::Split, f.tr.t("viewer-split")),
    ];

    let outer_pad = 2.0;
    let seg_h = 18.0;
    let total_h = seg_h + outer_pad * 2.0;
    let mut widths = [0.0f32; 3];
    let mut galleys = Vec::with_capacity(3);

    for (i, (seg, lbl)) in labels.iter().enumerate() {
        let active = *seg == current;
        let font = if active { FontId::new(11.0, semibold()) } else { FontId::new(11.0, FontFamily::Proportional) };
        let col = if active { p.text } else { p.secondary };
        let g = ui.painter().layout_no_wrap(lbl.clone(), font, col);
        widths[i] = g.size().x + 14.0;
        galleys.push(g);
    }

    let total_w = outer_pad * 2.0 + widths.iter().sum::<f32>() + 4.0;
    let (outer_rect, outer_resp) = ui.allocate_exact_size(Vec2::new(total_w, total_h), Sense::hover());
    let outer_r = CornerRadius::same(11);

    if ui.is_rect_visible(outer_rect) {
        ui.painter().rect_filled(outer_rect, outer_r, p.pill_bg);
        ui.painter().rect_stroke(outer_rect, outer_r, Stroke::new(1.0, p.pill_stroke), StrokeKind::Inside);
    }

    let mut x = outer_rect.left() + outer_pad;
    let seg_r = CornerRadius::same(9);
    for (i, ((seg, _), galley)) in labels.iter().zip(galleys).enumerate() {
        let seg_rect = Rect::from_min_size(Pos2::new(x, outer_rect.top() + outer_pad), Vec2::new(widths[i], seg_h));
        let resp = ui.interact(seg_rect, outer_resp.id.with(("cmp", i)), Sense::click());
        let active = *seg == current;
        if resp.clicked() && !active {
            let next = match seg {
                CmpSeg::Off => CompareChoice::Off,
                CmpSeg::Before => CompareChoice::Before,
                CmpSeg::Split => CompareChoice::Split(0.5),
            };
            out.actions.push(Action::SetCompare(next));
        }

        if ui.is_rect_visible(seg_rect) {
            if active {
                let fill = if *seg == CmpSeg::Off {
                    p.pill_active
                } else {
                    p.accent.gamma_multiply(if p.dark { 0.34 } else { 0.22 })
                };
                ui.painter().rect_filled(seg_rect, seg_r, fill);
                if *seg != CmpSeg::Off {
                    ui.painter().rect_stroke(
                        seg_rect,
                        seg_r,
                        Stroke::new(1.0, p.accent.gamma_multiply(0.55)),
                        StrokeKind::Inside,
                    );
                }
            } else if resp.hovered() {
                ui.painter().rect_filled(seg_rect, seg_r, p.hover);
            }
            let fg = if active && *seg != CmpSeg::Off {
                p.accent
            } else if active || resp.hovered() {
                p.text
            } else {
                p.secondary
            };
            let pos = Pos2::new(seg_rect.center().x - galley.size().x * 0.5, seg_rect.center().y - galley.size().y * 0.5);
            ui.painter().galley(pos, galley, fg);
        }
        x += widths[i] + 2.0;
    }
}

fn paint_surround_bg_button(ui: &mut Ui, p: &Palette, bg: SurroundBg, tooltip: &str) -> Response {
    let size = Vec2::new(26.0, 22.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        if hovered || resp.is_pointer_button_down_on() {
            ui.painter().rect_filled(rect, CornerRadius::same(6), p.hover);
        }
        let swatch = match bg {
            SurroundBg::Black => Color32::from_rgb(0x06, 0x06, 0x07),
            SurroundBg::Dark => Color32::from_rgb(0x1b, 0x1b, 0x1e),
            SurroundBg::MidGrey => Color32::from_rgb(0x7d, 0x7d, 0x82),
            SurroundBg::White => Color32::from_rgb(0xf4, 0xf4, 0xf6),
        };
        let center = rect.center();
        ui.painter().circle_filled(center, 5.5, swatch);
        let rim = if hovered { p.text } else { p.secondary };
        ui.painter().circle_stroke(center, 5.5, Stroke::new(1.2, rim));
    }
    resp = resp.on_hover_text(tooltip);
    resp
}

fn paint_zoom_badge(ui: &mut Ui, p: &Palette, label: &str, zoomed: bool, tooltip: &str) -> Response {
    let font = FontId::new(11.0, FontFamily::Monospace);
    let color = if zoomed { p.accent } else { p.secondary };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, color);
    let w = (galley.size().x + 14.0).max(38.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 20.0), Sense::click());

    if ui.is_rect_visible(rect) {
        let radius = CornerRadius::same(10);
        let bg = if zoomed {
            p.accent.gamma_multiply(if p.dark { 0.20 } else { 0.14 })
        } else if resp.hovered() {
            p.hover
        } else {
            p.pill_bg
        };
        let stroke = if zoomed {
            Stroke::new(1.0, p.accent.gamma_multiply(0.45))
        } else {
            Stroke::new(1.0, p.pill_stroke)
        };
        ui.painter().rect_filled(rect, radius, bg);
        ui.painter().rect_stroke(rect, radius, stroke, StrokeKind::Inside);
        let pos = Pos2::new(rect.center().x - galley.size().x * 0.5, rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(pos, galley, color);
    }

    resp.on_hover_text(tooltip)
}

fn next_surround_bg(bg: SurroundBg) -> SurroundBg {
    match bg {
        SurroundBg::Dark => SurroundBg::Black,
        SurroundBg::Black => SurroundBg::MidGrey,
        SurroundBg::MidGrey => SurroundBg::White,
        SurroundBg::White => SurroundBg::Dark,
    }
}

fn surround_bg_label(f: &Frame<'_>, bg: SurroundBg) -> String {
    f.tr.t(match bg {
        SurroundBg::Black => "viewer-bg-black",
        SurroundBg::Dark => "viewer-bg-dark",
        SurroundBg::MidGrey => "viewer-bg-grey",
        SurroundBg::White => "viewer-bg-white",
    })
}

// ---- Photo Interactive Overlay, Floating Top StatusStrip & Compare Split ----

#[allow(clippy::too_many_arguments)]
fn paint_photo_overlay(
    ui: &mut Ui,
    photo: Rect,
    st: &WindowUi,
    show_filmstrip: bool,
    p: &Palette,
    f: &Frame<'_>,
    out: &mut Output,
) {
    if photo.width() <= 2.0 || photo.height() <= 2.0 {
        return;
    }

    let mut overlay_blocked = false;

    // 1. Floating top chrome: back-to-grid button + centered translucent StatusStrip.
    if !st.focus_mode {
        overlay_blocked |= paint_floating_top_chrome(ui, photo, st, show_filmstrip, p, f, out);
    }

    // 2. Interactive split compare handle MUST be interacted before photo pan.
    let compare_pill_y = if st.focus_mode { photo.min.y + 12.0 } else { photo.min.y + 42.0 };
    if let CompareChoice::Split(pos) = f.compare {
        let clamped = pos.clamp(0.05, 0.95);
        let div_x = photo.min.x + photo.width() * clamped;
        let hit_rect = Rect::from_min_max(
            Pos2::new((div_x - 12.0).max(photo.min.x), photo.min.y),
            Pos2::new((div_x + 12.0).min(photo.max.x), photo.max.y),
        );
        let handle_resp = ui.interact(hit_rect, ui.make_persistent_id("viewer-split-divider"), Sense::click_and_drag());
        if handle_resp.hovered() || handle_resp.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
        }
        if handle_resp.dragged() {
            overlay_blocked = true;
            if let Some(ptr) = handle_resp.interact_pointer_pos() {
                let next_pos = ((ptr.x - photo.min.x) / photo.width().max(1.0)).clamp(0.05, 0.95);
                out.actions.push(Action::SetCompare(CompareChoice::Split(next_pos)));
            }
        }

        let painter = ui.painter().with_clip_rect(photo);
        painter.vline(div_x - 1.5, photo.y_range(), Stroke::new(1.0, Color32::from_black_alpha(120)));
        painter.vline(div_x + 1.5, photo.y_range(), Stroke::new(1.0, Color32::from_black_alpha(120)));
        painter.vline(div_x, photo.y_range(), Stroke::new(2.0, Color32::from_white_alpha(235)));

        let center = Pos2::new(div_x, photo.center().y);
        let radius = if handle_resp.hovered() || handle_resp.dragged() { 14.5 } else { 13.0 };
        painter.circle_filled(Pos2::new(center.x, center.y + 1.0), radius, Color32::from_black_alpha(110));
        painter.circle_filled(center, radius, Color32::from_rgba_unmultiplied(0x18, 0x18, 0x1c, 210));
        let ring = if handle_resp.dragged() { p.accent } else { Color32::from_white_alpha(230) };
        painter.circle_stroke(center, radius, Stroke::new(1.5, ring));

        let arrow_stroke = Stroke::new(1.5, Color32::WHITE);
        let left_arrow = vec![
            Pos2::new(center.x - 3.0, center.y - 3.5),
            Pos2::new(center.x - 6.8, center.y),
            Pos2::new(center.x - 3.0, center.y + 3.5),
        ];
        let right_arrow = vec![
            Pos2::new(center.x + 3.0, center.y - 3.5),
            Pos2::new(center.x + 6.8, center.y),
            Pos2::new(center.x + 3.0, center.y + 3.5),
        ];
        painter.add(Shape::line(left_arrow, arrow_stroke));
        painter.add(Shape::line(right_arrow, arrow_stroke));

        paint_dark_glass_pill(&painter, Pos2::new(photo.min.x + 12.0, compare_pill_y), Align2::LEFT_TOP, &f.tr.t("viewer-before"));
        paint_dark_glass_pill(&painter, Pos2::new(photo.max.x - 12.0, compare_pill_y), Align2::RIGHT_TOP, &f.tr.t("viewer-after"));
    } else if f.compare == CompareChoice::Before {
        let painter = ui.painter().with_clip_rect(photo);
        paint_dark_glass_pill(&painter, Pos2::new(photo.min.x + 12.0, compare_pill_y), Align2::LEFT_TOP, &f.tr.t("viewer-before"));
    }

    // 3. Photo zoom / pan / double-click gestures.
    let resp = ui.interact(photo, ui.make_persistent_id("viewer-canvas"), Sense::click_and_drag());
    let to_local = |pos: Pos2| [pos.x - photo.min.x, pos.y - photo.min.y];

    if !overlay_blocked {
        if resp.double_clicked()
            && let Some(pos) = resp.interact_pointer_pos()
        {
            out.actions.push(Action::ViewerToggleZoom { pos: to_local(pos) });
        }
        if resp.dragged() {
            let d = resp.drag_delta();
            if d.x.abs() > 0.01 || d.y.abs() > 0.01 {
                out.actions.push(Action::ViewerPan { delta: [d.x, d.y] });
            }
        }
    }

    if resp.hovered() && !overlay_blocked {
        let (zoom_delta, scroll_y, pointer) =
            ui.ctx().input(|i| (i.zoom_delta(), i.smooth_scroll_delta.y, i.pointer.hover_pos()));
        let anchor = pointer.map(to_local).unwrap_or([photo.width() * 0.5, photo.height() * 0.5]);
        if (zoom_delta - 1.0).abs() > 0.001 {
            out.actions.push(Action::ViewerZoom { factor: zoom_delta, pos: anchor });
        } else if scroll_y.abs() > 0.5 {
            let factor = (1.0 + scroll_y * 0.004).clamp(0.5, 2.0);
            out.actions.push(Action::ViewerZoom { factor, pos: anchor });
        }
    }
}

/// Paints the subtle top-left Back-to-Grid (`←`) pill button and the centered
/// floating translucent `StatusStrip` capsule over the top of `photo`.
/// Returns `true` if the pointer is interacting with either floating control.
#[allow(clippy::too_many_arguments)]
fn paint_floating_top_chrome(
    ui: &mut Ui,
    photo: Rect,
    st: &WindowUi,
    show_filmstrip: bool,
    p: &Palette,
    f: &Frame<'_>,
    out: &mut Output,
) -> bool {
    let mut blocked = false;
    let center_y = photo.min.y + 18.0;
    let touches_top = f.tabs.len() <= 1 && !f.split_active;

    // Back-to-grid button (`←`) on top-left (clearing floating corner buttons if needed).
    let back_left = if touches_top && !st.sidebar && !show_filmstrip {
        photo.min.x + f.leading_inset.max(10.0) + 68.0
    } else {
        photo.min.x + 12.0
    };
    let back_rect = Rect::from_min_size(Pos2::new(back_left, center_y - 12.0), Vec2::new(28.0, 24.0));
    if !f.split_active && back_rect.max.x < photo.max.x - 16.0 {
        let back_resp = ui
            .interact(back_rect, ui.make_persistent_id("viewer-back-to-grid"), Sense::click())
            .on_hover_text(f.tr.t("viewer-back-to-grid"));
        if back_resp.hovered() || back_resp.is_pointer_button_down_on() {
            blocked = true;
        }
        if back_resp.clicked() {
            out.actions.push(Action::ViewerClose);
        }
        let painter = ui.painter().with_clip_rect(photo);
        let glass_fill = if back_resp.hovered() {
            Color32::from_rgba_unmultiplied(0x28, 0x28, 0x2e, 214)
        } else {
            Color32::from_rgba_unmultiplied(0x16, 0x16, 0x1a, 184)
        };
        painter.rect_filled(back_rect, CornerRadius::same(12), glass_fill);
        painter.rect_stroke(back_rect, CornerRadius::same(12), Stroke::new(1.0, Color32::from_white_alpha(38)), StrokeKind::Inside);
        // Crisp vector left arrow `←`.
        let c = back_rect.center();
        let fg = if back_resp.hovered() { Color32::WHITE } else { Color32::from_rgb(0xdc, 0xdc, 0xe2) };
        let sw = Stroke::new(1.5, fg);
        painter.line_segment([Pos2::new(c.x - 4.5, c.y), Pos2::new(c.x + 5.0, c.y)], sw);
        painter.add(Shape::line(
            vec![
                Pos2::new(c.x - 0.8, c.y - 3.8),
                Pos2::new(c.x - 4.8, c.y),
                Pos2::new(c.x - 0.8, c.y + 3.8),
            ],
            sw,
        ));
    }

    // Centered floating StatusStrip capsule.
    let Some(item) = f.selected_item else {
        return blocked;
    };
    let left_bound = if f.split_active { photo.min.x + 10.0 } else { back_rect.max.x + 10.0 };
    let right_bound = photo.max.x - if touches_top && !st.inspector { 46.0 } else { 10.0 };
    let avail_w = (right_bound - left_bound).max(0.0);
    if avail_w < 120.0 {
        return blocked;
    }

    let name = item.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let is_video = f.video_playing.is_some();
    let has_edit = item.has_edit || f.recipe.is_some_and(|r| !r.is_visually_neutral());
    let show_compare = has_edit || f.compare != CompareChoice::Off;
    let counter_str = f.selected_index.map(|i| format!("{} / {}", i + 1, f.total_items));

    // Measure compact pill width so we can optically center it over the photo.
    let show_name = avail_w >= 260.0 && !name.is_empty();
    let show_stars = avail_w >= 190.0;
    let name_max_w = if show_name {
        (avail_w - 230.0).clamp(72.0, 190.0)
    } else {
        0.0
    };
    let name_w = if show_name {
        let g = ui.painter().layout_no_wrap(name.clone(), FontId::new(12.0, semibold()), Color32::WHITE);
        g.size().x.min(name_max_w) + 6.0
    } else {
        0.0
    };
    let stars_w = if show_stars { 5.0 * 14.0 + 4.0 * 2.0 + 6.0 } else { 0.0 };
    let log_w = if is_video {
        let txt = match f.log_label {
            Some(l) => format!("LOG · {l}"),
            None => "LOG".to_owned(),
        };
        ui.painter().layout_no_wrap(txt, FontId::new(10.5, semibold()), Color32::WHITE).size().x + 18.0
    } else {
        0.0
    };
    let cmp_w = if show_compare {
        let txt = match f.compare {
            CompareChoice::Off => f.tr.t("viewer-compare"),
            CompareChoice::Before => f.tr.t("viewer-before"),
            CompareChoice::Split(_) => f.tr.t("viewer-split"),
        };
        ui.painter().layout_no_wrap(txt, FontId::new(10.5, semibold()), Color32::WHITE).size().x + 18.0
    } else {
        0.0
    };
    let counter_w = counter_str.as_deref().map_or(0.0, |c| {
        ui.painter().layout_no_wrap(c.to_owned(), FontId::new(11.0, FontFamily::Monospace), Color32::WHITE).size().x + 8.0
    });

    let pill_w = (20.0 + name_w + stars_w + log_w + cmp_w + counter_w).min(avail_w);
    let pill_h = 26.0;
    let ideal_left = (photo.center().x - pill_w * 0.5).clamp(left_bound, (right_bound - pill_w).max(left_bound));
    let pill_rect = Rect::from_min_size(Pos2::new(ideal_left, center_y - pill_h * 0.5), Vec2::new(pill_w, pill_h));

    // Reserve pointer hits on the glass capsule so clicks never fall through to the photo.
    let pill_bg_resp = ui.interact(pill_rect, ui.make_persistent_id("viewer-status-strip-bg"), Sense::click());
    if pill_bg_resp.hovered() || pill_bg_resp.is_pointer_button_down_on() {
        blocked = true;
    }

    let glass_bg = Color32::from_rgba_unmultiplied(0x16, 0x16, 0x1a, 196);
    let glass_stroke = Stroke::new(1.0, Color32::from_white_alpha(40));
    ui.painter().rect_filled(pill_rect, CornerRadius::same(13), glass_bg);
    ui.painter().rect_stroke(pill_rect, CornerRadius::same(13), glass_stroke, StrokeKind::Inside);

    let inner = pill_rect.shrink2(Vec2::new(10.0, 2.0));
    ui.scope_builder(UiBuilder::new().max_rect(inner).layout(Layout::left_to_right(Align::Center)), |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;

        if show_name {
            paint_truncated_inline_label(ui, &name, name_max_w, FontId::new(12.0, semibold()), Color32::from_rgb(0xf0, 0xf0, 0xf4));
        }

        if show_stars {
            let cur_rating = item.rating.unwrap_or(0);
            if let Some(next_rating) = widgets::star_rating_bar(ui, p, cur_rating, 12.5) {
                out.actions.push(Action::SetRating(next_rating));
            }
        }

        if is_video {
            let (log_text, log_active) = match f.log_label {
                Some(lbl) => (format!("LOG · {lbl}"), true),
                None => ("LOG".to_owned(), false),
            };
            if paint_glass_micro_pill(ui, p, &log_text, log_active)
                .on_hover_text(f.tr.t("cmd-view-cycle-log"))
                .clicked()
            {
                out.actions.push(Action::CycleLogProfile);
            }
        }

        if show_compare {
            let (cmp_text, cmp_active) = match f.compare {
                CompareChoice::Off => (f.tr.t("viewer-compare"), false),
                CompareChoice::Before => (f.tr.t("viewer-before"), true),
                CompareChoice::Split(_) => (f.tr.t("viewer-split"), true),
            };
            if paint_glass_micro_pill(ui, p, &cmp_text, cmp_active)
                .on_hover_text(f.tr.t("cmd-view-toggle-compare"))
                .clicked()
            {
                let next = match f.compare {
                    CompareChoice::Off => CompareChoice::Before,
                    CompareChoice::Before => CompareChoice::Split(0.5),
                    CompareChoice::Split(_) => CompareChoice::Off,
                };
                out.actions.push(Action::SetCompare(next));
            }
        }

        if let Some(counter) = counter_str {
            ui.label(
                RichText::new(counter)
                    .font(FontId::new(11.0, FontFamily::Monospace))
                    .color(Color32::from_rgb(0xb0, 0xb0, 0xb8)),
            );
        }
    });

    blocked
}

fn paint_glass_micro_pill(ui: &mut Ui, p: &Palette, text: &str, active: bool) -> Response {
    let font = FontId::new(10.5, semibold());
    let fg = if active { p.accent } else { Color32::from_rgb(0xd8, 0xd8, 0xde) };
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, fg);
    let size = Vec2::new(galley.size().x + 12.0, 18.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let radius = CornerRadius::same(9);
        let fill = if active {
            p.accent.gamma_multiply(0.28)
        } else if resp.hovered() {
            Color32::from_white_alpha(28)
        } else {
            Color32::from_white_alpha(16)
        };
        ui.painter().rect_filled(rect, radius, fill);
        if active {
            ui.painter().rect_stroke(rect, radius, Stroke::new(1.0, p.accent.gamma_multiply(0.55)), StrokeKind::Inside);
        }
        let pos = Pos2::new(rect.center().x - galley.size().x * 0.5, rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(pos, galley, fg);
    }
    resp
}

fn paint_dark_glass_pill(painter: &egui::Painter, anchor: Pos2, align: Align2, text: &str) {
    let font = FontId::new(11.5, semibold());
    let galley = painter.layout_no_wrap(text.to_owned(), font, Color32::WHITE);
    let size = Vec2::new(galley.size().x + 18.0, 22.0);
    let rect = align.anchor_size(anchor, size);
    let radius = CornerRadius::same(11);
    painter.rect_filled(rect, radius, Color32::from_rgba_unmultiplied(0x14, 0x14, 0x17, 188));
    painter.rect_stroke(rect, radius, Stroke::new(1.0, Color32::from_white_alpha(44)), StrokeKind::Inside);
    let pos = Pos2::new(rect.center().x - galley.size().x * 0.5, rect.center().y - galley.size().y * 0.5);
    painter.galley(pos, galley, Color32::WHITE);
}

// ---- Viewer Keyboard Shortcuts ----------------------------------------------

fn handle_viewer_shortcuts(ui: &mut Ui, st: &WindowUi, f: &Frame<'_>, out: &mut Output) {
    if ui.ctx().egui_wants_keyboard_input()
        || st.export_sheet.open
        || st.paste_sheet.open
        || st.note_popover_open
        || st.shortcuts_open
        || st.settings_open
        || st.about_open
    {
        return;
    }

    let cur_label = f.selected_item.and_then(|it| it.label.as_deref());
    let is_video = f.video_playing.is_some();

    ui.ctx().input_mut(|input| {
        let m = input.modifiers;
        if m.command || m.ctrl || m.alt {
            return;
        }

        // Esc -> close viewer.
        if input.consume_key(Modifiers::NONE, Key::Escape) {
            out.actions.push(Action::ViewerClose);
        }

        // Space -> toggle play/pause for video, or next photo for stills.
        if input.consume_key(Modifiers::NONE, Key::Space) {
            if is_video {
                out.actions.push(Action::VideoTogglePlay);
            } else {
                out.actions.push(cmd(catalog::SELECT_NEXT));
            }
        }

        // 0..=5 -> star rating; U -> unrate (0).
        for (key, rating) in [
            (Key::Num0, 0u8),
            (Key::Num1, 1),
            (Key::Num2, 2),
            (Key::Num3, 3),
            (Key::Num4, 4),
            (Key::Num5, 5),
        ] {
            if input.consume_key(Modifiers::NONE, key) {
                out.actions.push(Action::SetRating(rating));
            }
        }
        if input.consume_key(Modifiers::NONE, Key::U) {
            out.actions.push(Action::SetRating(0));
        }

        // Up arrow -> raise rating; Down arrow -> cycle LOG profile on video.
        if input.consume_key(Modifiers::NONE, Key::ArrowUp) {
            out.actions.push(Action::RaiseRating);
        }
        if is_video && input.consume_key(Modifiers::NONE, Key::ArrowDown) {
            out.actions.push(Action::CycleLogProfile);
        }

        // 6..=9 -> color labels (red, orange, yellow, green).
        for (key, label_name) in [
            (Key::Num6, "red"),
            (Key::Num7, "orange"),
            (Key::Num8, "yellow"),
            (Key::Num9, "green"),
        ] {
            if input.consume_key(Modifiers::NONE, key) {
                let next = if cur_label.is_some_and(|l| l.eq_ignore_ascii_case(label_name)) {
                    None
                } else {
                    Some(label_name.to_owned())
                };
                out.actions.push(Action::SetColorLabel(next));
            }
        }

        // X -> toggle reject.
        if input.consume_key(Modifiers::NONE, Key::X) {
            out.actions.push(Action::ToggleReject);
        }

        // Backspace -> toggle bin.
        if input.consume_key(Modifiers::NONE, Key::Backspace) {
            out.actions.push(Action::ToggleBin);
        }

        // Video shuttle & step: J (-5s), K (play/pause), L (+5s), M (mute), `,`/`.` (-1s/+1s).
        if is_video {
            if input.consume_key(Modifiers::NONE, Key::J) {
                out.actions.push(Action::VideoStepSecs(-5.0));
            }
            if input.consume_key(Modifiers::NONE, Key::K) {
                out.actions.push(Action::VideoTogglePlay);
            }
            if input.consume_key(Modifiers::NONE, Key::L) {
                out.actions.push(Action::VideoStepSecs(5.0));
            }
            if input.consume_key(Modifiers::NONE, Key::M) {
                out.actions.push(Action::VideoToggleMute);
            }
            if input.consume_key(Modifiers::NONE, Key::Comma) {
                out.actions.push(Action::VideoStepSecs(-1.0));
            }
            if input.consume_key(Modifiers::NONE, Key::Period) {
                out.actions.push(Action::VideoStepSecs(1.0));
            }
        } else {
            // `,` / `.` step previous / next photo in stills.
            if input.consume_key(Modifiers::NONE, Key::Comma) {
                out.actions.push(cmd(catalog::SELECT_PREVIOUS));
            }
            if input.consume_key(Modifiers::NONE, Key::Period) {
                out.actions.push(cmd(catalog::SELECT_NEXT));
            }
        }

        // Shift+\ -> toggle Split(0.5); bare \ -> toggle Before / Off.
        if input.consume_key(Modifiers::SHIFT, Key::Backslash) {
            let next = match f.compare {
                CompareChoice::Split(_) => CompareChoice::Off,
                _ => CompareChoice::Split(0.5),
            };
            out.actions.push(Action::SetCompare(next));
        } else if input.consume_key(Modifiers::NONE, Key::Backslash) {
            let next = match f.compare {
                CompareChoice::Off => CompareChoice::Before,
                CompareChoice::Before | CompareChoice::Split(_) => CompareChoice::Off,
            };
            out.actions.push(Action::SetCompare(next));
        }
    });
}

// ============================================================================
// 3. Quick Note Popover (`T`)
// ============================================================================

/// Floating Quick Note card centered near the bottom of the window (`T`).
///
/// Opens when `st.note_popover_open` is true and an item is selected.
/// Auto-focuses the multiline editor; `Return` saves (`Action::SaveNote`) and
/// closes, `Shift+Return` inserts a newline, and `Esc` closes without saving.
pub fn note_popover(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    if !st.note_popover_open {
        return;
    }
    let Some(item) = f.selected_item else {
        st.note_popover_open = false;
        return;
    };

    let mut just_opened = false;
    if st.notes_item_key != Some(item.key) {
        st.notes_item_key = Some(item.key);
        st.notes_draft = f.selected_note.unwrap_or_default().to_owned();
        just_opened = true;
    }

    // Intercept Esc (cancel without saving) and bare Return (save & close) before
    // TextEdit sees them; Shift+Return passes straight through to insert `\n`.
    if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        st.note_popover_open = false;
        st.notes_item_key = None;
        return;
    }
    let commit_by_enter = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
    if commit_by_enter {
        out.actions.push(Action::SaveNote(st.notes_draft.clone()));
        st.note_popover_open = false;
        return;
    }

    let p = f.palette;
    let mut close_cancel = false;
    let mut close_save = false;
    let filename = item.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();

    egui::Window::new(f.tr.t("note-popover-title"))
        .id(egui::Id::unique("quick-note-popover"))
        .collapsible(false)
        .resizable(false)
        .title_bar(false)
        .anchor(Align2::CENTER_BOTTOM, [0.0, -52.0])
        .fixed_size([368.0, 0.0])
        .frame(sheet_frame(p))
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(f.tr.t("note-popover-title"))
                        .font(FontId::new(13.5, semibold()))
                        .color(p.text),
                );
                if !filename.is_empty() {
                    paint_truncated_inline_label(ui, &filename, 170.0, FontId::new(11.5, FontFamily::Proportional), p.tertiary);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::chrome_icon_button(ui, p, Icon::Close, false, &f.tr.t("export-cancel")).clicked() {
                        close_cancel = true;
                    }
                });
            });

            ui.add_space(6.0);

            let edit_resp = ui.add(
                egui::TextEdit::multiline(&mut st.notes_draft)
                    .id_salt("quick-note-text-edit")
                    .hint_text(f.tr.t("inspector-notes-hint"))
                    .desired_width(f32::INFINITY)
                    .desired_rows(4)
                    .margin(Margin::symmetric(8, 6)),
            );
            if just_opened || !edit_resp.has_focus() {
                edit_resp.request_focus();
            }

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(f.tr.t("note-popover-hint")).size(10.5).color(p.secondary));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if sheet_primary_button(ui, p, &f.tr.t("inspector-save"), true).clicked() {
                        close_save = true;
                    }
                });
            });
        });

    if close_save {
        out.actions.push(Action::SaveNote(st.notes_draft.clone()));
        st.note_popover_open = false;
    } else if close_cancel {
        st.note_popover_open = false;
        st.notes_item_key = None;
    }
}

// ============================================================================
// 4. Export Sheet Modal (`⌘E`)
// ============================================================================

/// Centered macOS Export modal sheet (`st.export_sheet.open`) supporting
/// single & batch export, format, JPEG quality, and Resize (`Original`,
/// `Long Edge`, `Short Edge`, `Percent`).
pub fn export_sheet(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    if !st.export_sheet.open {
        return;
    }

    let p = f.palette;
    let mut close = false;
    if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        close = true;
    }

    let is_batch = st.export_sheet.batch_count > 1;
    let header_title = if is_batch {
        f.tr.count("export-batch-title", st.export_sheet.batch_count)
    } else {
        f.tr.t("export-title")
    };

    egui::Window::new(&header_title)
        .id(egui::Id::unique("export-sheet-window"))
        .collapsible(false)
        .resizable(false)
        .title_bar(false)
        .anchor(Align2::CENTER_CENTER, [0.0, -24.0])
        .fixed_size([444.0, 0.0])
        .frame(sheet_frame(p))
        .show(ctx, |ui| {
            // Sheet header.
            ui.horizontal(|ui| {
                let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                icons::paint(ui.painter(), icon_rect, Icon::Export, p.accent);
                ui.add_space(2.0);
                ui.label(RichText::new(&header_title).font(FontId::new(15.0, semibold())).color(p.text));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::chrome_icon_button(ui, p, Icon::Close, false, &f.tr.t("export-cancel")).clicked() {
                        close = true;
                    }
                });
            });

            sheet_hairline(ui, p);

            // Format selector.
            ui.label(RichText::new(f.tr.t("export-format")).font(FontId::new(12.0, semibold())).color(p.secondary));
            ui.add_space(4.0);
            let prev_format = st.export_sheet.format;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                for fmt in [
                    ExportFormatChoice::Jpeg,
                    ExportFormatChoice::Png8,
                    ExportFormatChoice::Png16,
                    ExportFormatChoice::Tiff16,
                ] {
                    let active = st.export_sheet.format == fmt;
                    if widgets::toolbar_pill_button(ui, p, None, fmt.label(), active).clicked() {
                        st.export_sheet.format = fmt;
                    }
                }
            });
            if st.export_sheet.format != prev_format && !st.export_sheet.filename.trim().is_empty() {
                st.export_sheet.filename = replace_extension(&st.export_sheet.filename, st.export_sheet.format.extension());
            }

            // JPEG quality slider.
            if st.export_sheet.format == ExportFormatChoice::Jpeg {
                ui.add_space(10.0);
                let mut q = f32::from(st.export_sheet.quality);
                let _ = widgets::precision_slider(
                    ui,
                    p,
                    "export-jpeg-quality",
                    &f.tr.t("export-quality"),
                    &mut q,
                    10.0..=100.0,
                    92.0,
                    0,
                    "%",
                );
                st.export_sheet.quality = q.round().clamp(10.0, 100.0) as u8;
            }

            // Resize row (`Original`, `Long Edge`, `Short Edge`, `Percent`).
            ui.add_space(12.0);
            ui.label(RichText::new(f.tr.t("export-resize")).font(FontId::new(12.0, semibold())).color(p.secondary));
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                let choices = [
                    (ExportResizeChoice::Original, f.tr.t("export-resize-original")),
                    (ExportResizeChoice::LongEdge, f.tr.t("export-resize-long")),
                    (ExportResizeChoice::ShortEdge, f.tr.t("export-resize-short")),
                    (ExportResizeChoice::Percent, f.tr.t("export-resize-percent")),
                ];
                for (choice, lbl) in choices {
                    let active = st.export_sheet.resize == choice;
                    if widgets::toolbar_pill_button(ui, p, None, &lbl, active).clicked() {
                        st.export_sheet.resize = choice;
                    }
                }
            });

            match st.export_sheet.resize {
                ExportResizeChoice::Original => {}
                ExportResizeChoice::LongEdge | ExportResizeChoice::ShortEdge => {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.add(
                            egui::DragValue::new(&mut st.export_sheet.resize_px)
                                .range(128..=16384)
                                .speed(16)
                                .suffix(" px"),
                        );
                        for preset in [1080u32, 2048, 3840, 4096] {
                            let active = st.export_sheet.resize_px == preset;
                            if widgets::toolbar_pill_button(ui, p, None, &format!("{preset}"), active).clicked() {
                                st.export_sheet.resize_px = preset;
                            }
                        }
                    });
                }
                ExportResizeChoice::Percent => {
                    ui.add_space(6.0);
                    let mut pct = f32::from(st.export_sheet.resize_percent);
                    let _ = widgets::precision_slider(
                        ui,
                        p,
                        "export-resize-percent",
                        &f.tr.t("export-resize-percent"),
                        &mut pct,
                        10.0..=100.0,
                        100.0,
                        0,
                        "%",
                    );
                    st.export_sheet.resize_percent = pct.round().clamp(10.0, 100.0) as u8;
                }
            }

            // Filename input (single-photo export).
            if !is_batch {
                ui.add_space(12.0);
                ui.label(RichText::new(f.tr.t("export-filename")).font(FontId::new(12.0, semibold())).color(p.secondary));
                ui.add_space(4.0);
                ui.add(
                    egui::TextEdit::singleline(&mut st.export_sheet.filename)
                        .hint_text(format!("export.{}", st.export_sheet.format.extension()))
                        .desired_width(f32::INFINITY)
                        .margin(Margin::symmetric(10, 6)),
                );
            }

            // Destination folder picker.
            ui.add_space(12.0);
            ui.label(RichText::new(f.tr.t("export-destination")).font(FontId::new(12.0, semibold())).color(p.secondary));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let dest_text = st
                    .export_sheet
                    .destination
                    .as_ref()
                    .map(|d| d.display().to_string())
                    .unwrap_or_else(|| f.tr.t("export-no-folder"));
                let has_dest = st.export_sheet.destination.is_some();
                let btn_reserve = 128.0;
                let path_w = (ui.available_width() - btn_reserve - 8.0).max(100.0);

                let (path_rect, _) = ui.allocate_exact_size(Vec2::new(path_w, 28.0), Sense::hover());
                if ui.is_rect_visible(path_rect) {
                    let fill = if p.dark { Color32::from_rgb(0x1f, 0x1f, 0x22) } else { Color32::WHITE };
                    ui.painter().rect_filled(path_rect, CornerRadius::same(6), fill);
                    ui.painter().rect_stroke(path_rect, CornerRadius::same(6), Stroke::new(1.0, p.hairline), StrokeKind::Inside);
                    let ic_rect = Rect::from_center_size(Pos2::new(path_rect.min.x + 13.0, path_rect.center().y), Vec2::splat(13.0));
                    icons::paint(ui.painter(), ic_rect, Icon::Folder, if has_dest { p.accent } else { p.tertiary });
                    paint_truncated_text(
                        ui.painter(),
                        Pos2::new(path_rect.min.x + 25.0, path_rect.center().y),
                        (path_rect.width() - 32.0).max(12.0),
                        &dest_text,
                        FontId::new(12.0, FontFamily::Proportional),
                        if has_dest { p.text } else { p.tertiary },
                    );
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if sheet_secondary_button(ui, p, &f.tr.t("export-choose-folder")).clicked() {
                        out.actions.push(Action::PickExportDestination);
                    }
                });
            });

            // Optional status feedback line.
            if let Some(status) = st.export_sheet.status.as_deref()
                && !status.is_empty()
            {
                ui.add_space(10.0);
                let is_err = status.to_ascii_lowercase().contains("error") || status.to_ascii_lowercase().contains("fail");
                let status_color = if is_err { p.danger } else { p.secondary };
                ui.label(RichText::new(status).size(11.5).color(status_color));
            }

            sheet_hairline(ui, p);

            // Footer: Cancel + primary Export button.
            let can_export =
                st.export_sheet.destination.is_some() && (is_batch || !st.export_sheet.filename.trim().is_empty());
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if sheet_primary_button(ui, p, &f.tr.t("export-run"), can_export).clicked()
                        && let Some(destination) = st.export_sheet.destination.clone()
                    {
                        out.actions.push(Action::RunExport {
                            format: st.export_sheet.format,
                            quality: st.export_sheet.quality,
                            resize: st.export_sheet.resize,
                            resize_px: st.export_sheet.resize_px,
                            resize_percent: st.export_sheet.resize_percent,
                            destination,
                            filename: st.export_sheet.filename.trim().to_owned(),
                        });
                    }
                    if sheet_secondary_button(ui, p, &f.tr.t("export-cancel")).clicked() {
                        close = true;
                    }
                });
            });
        });

    if close {
        st.export_sheet.open = false;
    }
}

// ============================================================================
// 5. Selective Paste Adjustments Sheet (`⌥⇧⌘V`)
// ============================================================================

/// Centered macOS modal sheet for selectively pasting copied adjustments
/// (`st.paste_sheet.open`).
pub fn paste_edits_sheet(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    if !st.paste_sheet.open {
        return;
    }

    let p = f.palette;
    let mut close = false;
    if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        close = true;
    }

    egui::Window::new(f.tr.t("inspector-paste-edits"))
        .id(egui::Id::unique("paste-edits-sheet-window"))
        .collapsible(false)
        .resizable(false)
        .title_bar(false)
        .anchor(Align2::CENTER_CENTER, [0.0, -24.0])
        .fixed_size([340.0, 0.0])
        .frame(sheet_frame(p))
        .show(ctx, |ui| {
            // Sheet header.
            ui.horizontal(|ui| {
                let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                icons::paint(ui.painter(), icon_rect, Icon::Paste, p.accent);
                ui.add_space(2.0);
                ui.label(
                    RichText::new(f.tr.t("inspector-paste-edits"))
                        .font(FontId::new(15.0, semibold()))
                        .color(p.text),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::chrome_icon_button(ui, p, Icon::Close, false, &f.tr.t("export-cancel")).clicked() {
                        close = true;
                    }
                });
            });

            sheet_hairline(ui, p);

            // 7 adjustment group checkboxes (fully localized).
            ui.spacing_mut().item_spacing.y = 3.0;
            mac_checkbox_row(ui, p, &f.tr.t("paste-group-wb"), &mut st.paste_sheet.include_wb);
            mac_checkbox_row(ui, p, &f.tr.t("paste-group-tone"), &mut st.paste_sheet.include_tone);
            mac_checkbox_row(ui, p, &f.tr.t("paste-group-hdr"), &mut st.paste_sheet.include_hdr);
            mac_checkbox_row(ui, p, &f.tr.t("paste-group-clarity"), &mut st.paste_sheet.include_clarity);
            mac_checkbox_row(ui, p, &f.tr.t("paste-group-color-bw"), &mut st.paste_sheet.include_color_bw);
            mac_checkbox_row(ui, p, &f.tr.t("paste-group-effects"), &mut st.paste_sheet.include_effects);
            mac_checkbox_row(ui, p, &f.tr.t("paste-group-masks"), &mut st.paste_sheet.include_masks);

            // Select All / None quick controls.
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                if subtle_link_button(ui, p, &f.tr.t("paste-select-all")).clicked() {
                    st.paste_sheet.include_wb = true;
                    st.paste_sheet.include_tone = true;
                    st.paste_sheet.include_hdr = true;
                    st.paste_sheet.include_clarity = true;
                    st.paste_sheet.include_color_bw = true;
                    st.paste_sheet.include_effects = true;
                    st.paste_sheet.include_masks = true;
                }
                if subtle_link_button(ui, p, &f.tr.t("filter-none")).clicked() {
                    st.paste_sheet.include_wb = false;
                    st.paste_sheet.include_tone = false;
                    st.paste_sheet.include_hdr = false;
                    st.paste_sheet.include_clarity = false;
                    st.paste_sheet.include_color_bw = false;
                    st.paste_sheet.include_effects = false;
                    st.paste_sheet.include_masks = false;
                }
            });

            sheet_hairline(ui, p);

            let any_selected = st.paste_sheet.include_wb
                || st.paste_sheet.include_tone
                || st.paste_sheet.include_hdr
                || st.paste_sheet.include_clarity
                || st.paste_sheet.include_color_bw
                || st.paste_sheet.include_effects
                || st.paste_sheet.include_masks;

            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if sheet_primary_button(ui, p, &f.tr.t("paste-apply"), any_selected).clicked() {
                        out.actions.push(Action::PasteEditsSelective(st.paste_sheet.clone()));
                        close = true;
                    }
                    if sheet_secondary_button(ui, p, &f.tr.t("export-cancel")).clicked() {
                        close = true;
                    }
                });
            });
        });

    if close {
        st.paste_sheet.open = false;
    }
}

// ============================================================================
// Shared macOS Sheet & Typography Helpers
// ============================================================================

fn sheet_frame(p: &Palette) -> egui::Frame {
    egui::Frame::window(&egui::Style::default())
        .fill(p.surface_elevated)
        .stroke(Stroke::new(1.0, p.pill_stroke))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(18))
}

fn sheet_hairline(ui: &mut Ui, p: &Palette) {
    ui.add_space(10.0);
    let w = ui.available_width().max(20.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 1.0), Sense::hover());
    ui.painter().hline(rect.x_range(), rect.center().y, Stroke::new(1.0, p.hairline));
    ui.add_space(10.0);
}

fn sheet_primary_button(ui: &mut Ui, p: &Palette, label: &str, enabled: bool) -> Response {
    let font = FontId::new(12.5, semibold());
    let fg = if enabled { p.on_accent } else { p.tertiary };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, fg);
    let size = Vec2::new((galley.size().x + 24.0).max(76.0), 28.0);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);

    if ui.is_rect_visible(rect) {
        let radius = CornerRadius::same(7);
        let fill = if !enabled {
            if p.dark { Color32::from_white_alpha(16) } else { Color32::from_black_alpha(16) }
        } else if resp.is_pointer_button_down_on() {
            p.accent.gamma_multiply(0.84)
        } else if resp.hovered() {
            p.accent.gamma_multiply(1.08)
        } else {
            p.accent
        };
        ui.painter().rect_filled(rect, radius, fill);
        let pos = Pos2::new(rect.center().x - galley.size().x * 0.5, rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(pos, galley, fg);
    }

    resp
}

fn sheet_secondary_button(ui: &mut Ui, p: &Palette, label: &str) -> Response {
    let font = FontId::new(12.5, FontFamily::Proportional);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, p.text);
    let size = Vec2::new((galley.size().x + 22.0).max(72.0), 28.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());

    if ui.is_rect_visible(rect) {
        let radius = CornerRadius::same(7);
        let fill = if resp.is_pointer_button_down_on() {
            p.pill_active
        } else if resp.hovered() {
            if p.dark { Color32::from_rgb(0x45, 0x45, 0x4b) } else { Color32::from_rgb(0xe6, 0xe6, 0xeb) }
        } else {
            p.pill_bg
        };
        ui.painter().rect_filled(rect, radius, fill);
        ui.painter().rect_stroke(rect, radius, Stroke::new(1.0, p.pill_stroke), StrokeKind::Inside);
        let pos = Pos2::new(rect.center().x - galley.size().x * 0.5, rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(pos, galley, p.text);
    }

    resp
}

fn mac_checkbox_row(ui: &mut Ui, p: &Palette, label: &str, checked: &mut bool) {
    let w = ui.available_width().max(80.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 26.0), Sense::click());
    if resp.clicked() {
        *checked = !*checked;
    }

    if !ui.is_rect_visible(rect) {
        return;
    }

    let painter = ui.painter();
    if resp.hovered() {
        painter.rect_filled(rect, CornerRadius::same(6), p.hover);
    }

    let box_rect = Rect::from_center_size(Pos2::new(rect.left() + 13.0, rect.center().y), Vec2::splat(15.0));
    let box_r = CornerRadius::same(4);
    if *checked {
        painter.rect_filled(box_rect, box_r, p.accent);
        icons::paint(painter, box_rect.shrink(2.5), Icon::Check, p.on_accent);
    } else {
        let fill = if p.dark { Color32::from_rgb(0x22, 0x22, 0x26) } else { Color32::WHITE };
        painter.rect_filled(box_rect, box_r, fill);
        painter.rect_stroke(box_rect, box_r, Stroke::new(1.0, p.pill_stroke), StrokeKind::Inside);
    }

    painter.text(
        Pos2::new(box_rect.right() + 9.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::new(13.0, FontFamily::Proportional),
        p.text,
    );
}

fn subtle_link_button(ui: &mut Ui, p: &Palette, label: &str) -> Response {
    let font = FontId::new(12.0, FontFamily::Proportional);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, p.accent);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(galley.size().x + 4.0, 20.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let color = if resp.hovered() { p.accent.gamma_multiply(1.15) } else { p.accent };
        let pos = Pos2::new(rect.left() + 2.0, rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(pos, galley, color);
        if resp.hovered() {
            ui.painter().hline(rect.x_range(), rect.bottom() - 2.0, Stroke::new(1.0, color));
        }
    }
    resp
}

fn paint_vertical_hairline(ui: &mut Ui, p: &Palette, height: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(5.0, height), Sense::hover());
    ui.painter().vline(rect.center().x, rect.y_range(), Stroke::new(1.0, p.hairline));
}

fn paint_truncated_inline_label(ui: &mut Ui, text: &str, max_width: f32, font: FontId, color: Color32) {
    let mut job = LayoutJob::single_section(text.to_owned(), TextFormat { font_id: font, color, ..Default::default() });
    job.wrap = TextWrapping {
        max_width: max_width.max(12.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let galley = ui.painter().layout_job(job);
    let size = Vec2::new(galley.size().x.min(max_width), galley.size().y.max(18.0));
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    if ui.is_rect_visible(rect) {
        let pos = Pos2::new(rect.left(), rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(pos, galley, color);
    }
}

fn paint_truncated_text(
    painter: &egui::Painter,
    left_center: Pos2,
    max_width: f32,
    text: &str,
    font: FontId,
    color: Color32,
) {
    let mut job = LayoutJob::single_section(text.to_owned(), TextFormat { font_id: font, color, ..Default::default() });
    job.wrap = TextWrapping {
        max_width: max_width.max(4.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let galley = painter.layout_job(job);
    let pos = Pos2::new(left_center.x, left_center.y - galley.size().y * 0.5);
    painter.galley(pos, galley, color);
}

fn strip_extension(filename: &str) -> &str {
    match filename.rfind('.') {
        Some(dot) if dot > 0 => &filename[..dot],
        _ => filename,
    }
}

fn replace_extension(filename: &str, new_ext: &str) -> String {
    let trimmed = filename.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let stem = strip_extension(trimmed);
    format!("{stem}.{new_ext}")
}

fn format_mm_ss(seconds: f64) -> String {
    let secs = if seconds.is_finite() && seconds > 0.0 { seconds as u64 } else { 0 };
    format!("{:02}:{:02}", secs / 60, secs % 60)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;

    use super::*;
    use crate::i18n::{Language, Tr};
    use crate::state::{GridFilter, Settings, SidebarData, SidebarScope};
    use crate::theme::{Palette, SystemLook};

    fn sample_item(key: i64, name: &str) -> SessionItem {
        SessionItem {
            key,
            root_key: 1,
            path: PathBuf::from(format!("/photos/{name}")),
            rel_path: name.to_owned(),
            kind: MediaKind::Raw,
            size: 24_000_000,
            modified: None,
            modified_secs: None,
            pixel_size: Some((6000, 4000)),
            orientation: Some(1),
            rating: Some(4),
            is_rejected: false,
            label: Some("blue".to_owned()),
            camera_make: Some("Fujifilm".to_owned()),
            camera_model: Some("X-T5".to_owned()),
            has_edit: true,
            has_note: false,
            is_binned: false,
            duration_seconds: None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn test_frame<'a>(
        tr: &'a Tr,
        palette: &'a Palette,
        sidebar_data: &'a SidebarData,
        scope: &'a SidebarScope,
        filter: &'a GridFilter,
        tabs: &'a [TabHeader],
        items: &'a [SessionItem],
        thumbs: &'a HashMap<i64, egui::TextureId>,
    ) -> Frame<'a> {
        Frame {
            tr,
            palette,
            roots: &[],
            sidebar_data,
            scope,
            filter,
            tabs,
            items,
            total_items: items.len(),
            selected_index: items.first().map(|_| 0),
            selected_count: usize::from(!items.is_empty()),
            selected_total_bytes: items.first().map_or(0, |i| i.size),
            selected_items: items.get(..1).unwrap_or(&[]),
            selected_item: items.first(),
            selected_exif: None,
            selected_note: Some("Golden hour"),
            selected_tags: &[],
            selected_snapshots: &[],
            selected_copies: &[],
            active_copy_id: None,
            styles: &[],
            has_copied_recipe: true,
            history_entries: &[],
            history_cursor: 0,
            viewing: true,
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
            filmstrip_thumbs: thumbs,
            viewer_zoom_pct: Some(100),
            compare: CompareChoice::Split(0.5),
            surround_bg: SurroundBg::Dark,
            histogram: None,
            video_playing: Some(true),
            video_time: Some((14.0, 95.0)),
            video_muted: false,
            video_volume: 0.75,
            log_label: Some("S-Log3"),
            recipe: None,
            can_undo_edit: true,
            can_redo_edit: false,
            full_screen: false,
            mac: true,
            leading_inset: 84.0,
            surface: "Rgba16Float",
            headroom: Some(2.0),
            fps: Some(120.0),
            cache_bytes: 12_500_000,
            team_status: None,
            updates_available: false,
            app_version: "0.0.0",
            settings: Settings::default(),
        }
    }

    #[test]
    fn extension_replacement_and_timecode_formatting() {
        assert_eq!(replace_extension("DSCF1234.jpg", "tiff"), "DSCF1234.tiff");
        assert_eq!(replace_extension("portrait", "png"), "portrait.png");
        assert_eq!(replace_extension(".hidden", "jpg"), ".hidden.jpg");
        assert_eq!(replace_extension("   ", "jpg"), "");
        assert_eq!(format_mm_ss(0.0), "00:00");
        assert_eq!(format_mm_ss(65.9), "01:05");
        assert_eq!(format_mm_ss(-4.0), "00:00");
    }

    #[test]
    fn tab_strip_viewer_and_sheets_render_in_all_modes() {
        let tr = Tr::new(Language::English);
        let sidebar_data = SidebarData::default();
        let scope = SidebarScope::default();
        let filter = GridFilter::default();
        let items = vec![sample_item(1, "DSCF0001.RAF"), sample_item(2, "DSCF0002.RAF")];
        let mut thumbs = HashMap::new();
        thumbs.insert(1, egui::TextureId::Managed(1));
        let tabs = [
            TabHeader { id: 1, title: "All Media".into(), kind: TabKind::Grid, active: false, filtered: true },
            TabHeader { id: 2, title: "DSCF0001.RAF".into(), kind: TabKind::Viewer, active: true, filtered: false },
        ];

        for dark in [true, false] {
            let palette = Palette::new(SystemLook { dark, accent: None });
            let ctx = egui::Context::default();
            crate::theme::apply(&ctx, &palette);

            for (edge, focus_mode, multi_tab) in [
                (FilmstripEdge::Left, false, false),
                (FilmstripEdge::Bottom, false, true),
                (FilmstripEdge::Left, true, false),
            ] {
                let mut st = WindowUi { filmstrip_edge: edge, focus_mode, ..WindowUi::default() };
                st.export_sheet.open = true;
                st.export_sheet.batch_count = if multi_tab { 4 } else { 1 };
                st.export_sheet.resize = ExportResizeChoice::LongEdge;
                st.export_sheet.filename = "DSCF0001.jpg".into();
                st.export_sheet.destination = Some(PathBuf::from("/tmp"));
                st.paste_sheet.open = true;
                st.note_popover_open = true;

                let tab_slice = if multi_tab { &tabs[..] } else { &tabs[..1] };
                let f = test_frame(&tr, &palette, &sidebar_data, &scope, &filter, tab_slice, &items, &thumbs);
                let mut out = Output::default();
                let mut photo_rect = Rect::NOTHING;

                let raw = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
                    ..egui::RawInput::default()
                };
                let mut full = ctx.run_ui(raw, |ui| {
                    egui::CentralPanel::no_frame().show(ui, |ui| {
                        let mut rect = ui.max_rect();
                        if multi_tab && !st.focus_mode {
                            let tab_rect = Rect::from_min_max(rect.min, Pos2::new(rect.max.x, rect.min.y + TAB_STRIP_HEIGHT));
                            workspace_tab_strip(ui, tab_rect, &st, &f, &mut out);
                            rect = Rect::from_min_max(Pos2::new(rect.min.x, tab_rect.max.y), rect.max);
                        }
                        photo_rect = viewer_area(ui, rect, &mut st, &f, &mut out);
                    });
                    note_popover(ui.ctx(), &mut st, &f, &mut out);
                    export_sheet(ui.ctx(), &mut st, &f, &mut out);
                    paste_edits_sheet(ui.ctx(), &mut st, &f, &mut out);
                });
                full.textures_delta.clear();

                assert!(photo_rect.width() > 100.0, "photo rect too narrow: {photo_rect:?}");
                assert!(photo_rect.height() > 100.0, "photo rect too short: {photo_rect:?}");
            }
        }
    }

    #[test]
    fn note_popover_return_saves_and_esc_cancels() {
        let tr = Tr::new(Language::English);
        let palette = Palette::new(SystemLook { dark: true, accent: None });
        let sidebar_data = SidebarData::default();
        let scope = SidebarScope::default();
        let filter = GridFilter::default();
        let items = vec![sample_item(1, "DSCF0001.RAF")];
        let thumbs = HashMap::new();
        let tabs = [TabHeader { id: 1, title: "All Media".into(), kind: TabKind::Grid, active: true, filtered: false }];
        let f = test_frame(&tr, &palette, &sidebar_data, &scope, &filter, &tabs, &items, &thumbs);

        // Return saves and closes.
        let ctx = egui::Context::default();
        let mut st = WindowUi { note_popover_open: true, ..WindowUi::default() };
        let mut out = Output::default();
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
            ..egui::RawInput::default()
        };
        raw.events.push(egui::Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        let mut full = ctx.run_ui(raw, |ui| {
            note_popover(ui.ctx(), &mut st, &f, &mut out);
        });
        full.textures_delta.clear();
        assert!(!st.note_popover_open);
        assert_eq!(out.actions, vec![Action::SaveNote("Golden hour".to_owned())]);

        // Escape cancels without saving.
        let mut st2 = WindowUi { note_popover_open: true, ..WindowUi::default() };
        let mut out2 = Output::default();
        let mut raw2 = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
            ..egui::RawInput::default()
        };
        raw2.events.push(egui::Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        let mut full2 = ctx.run_ui(raw2, |ui| {
            note_popover(ui.ctx(), &mut st2, &f, &mut out2);
        });
        full2.textures_delta.clear();
        assert!(!st2.note_popover_open);
        assert!(out2.actions.is_empty());
    }
}
