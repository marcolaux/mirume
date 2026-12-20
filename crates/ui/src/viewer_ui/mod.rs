//! Authentic macOS Mirume Viewer, Edge-Peek & Pinned Filmstrip with Real
//! Thumbnails, Calm Auto-Hiding Top StatusStrip & Floating Bottom Pill, Quick
//! Note Popover, Workspace Tab Strip, Export Sheet, and Selective Paste
//! Adjustments Sheet.
//!
//! All controls use custom vector iconography ([`crate::icons`]) and refined
//! macOS widgets ([`crate::widgets`]) with zero blocking I/O: every user
//! interaction is emitted as an [`Action`].

use std::time::{Duration, Instant};

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    Align, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Key, Layout, Modifiers, Pos2, Rect, Response, Sense,
    Stroke, StrokeKind, Ui, UiBuilder, Vec2,
};
use mirume_core::{CommandId, MediaKind, catalog};
use mirume_session::Item as SessionItem;

use crate::ctx_menu;
use crate::icons::{self, Icon};
use crate::lucide::Lucide;
use crate::state::{
    Action, CompareChoice, EditMode, FilmstripEdge, Frame, InspectorFace, KeyboardFocusArea, Output, OverlayTool,
    PaneContentKind, SurroundBg, TabHeader, TabKind, WindowUi, WorkspaceNodeUi,
};
use crate::theme::{Palette, lerp_color, semibold};
use crate::widgets;

mod filmstrip;
mod hud_pills;
mod sheets;
mod survey;
#[cfg(test)]
mod tests;

pub use sheets::{export_sheet, note_popover, paste_edits_sheet};

use filmstrip::*;
use hud_pills::*;
use survey::*;

/// Height of the workspace tab strip (`LeafTabBarView` parity, shown only with
/// multiple tabs or Split View).
pub const TAB_STRIP_HEIGHT: f32 = 29.0;
/// Clearance height for the floating viewer bottom pill (used by bottom-left
/// progress pill positioning in `chrome.rs`).
pub const VIEWER_HUD_HEIGHT: f32 = 36.0;
/// Generous 44 pt edge-peek dwell trigger band matching Swift `ViewerView.edgeBand`.
pub const FILMSTRIP_PEEK_ZONE: f32 = 44.0;

/// Canonical multi-image full-view layout constants & solver re-exported from
/// `mirume_viewer` so UI hit-targets and GPU tiles share one source of truth.
pub use mirume_viewer::{
    MULTI_GAP_PTS, MULTI_MIN_CELL_PTS, MULTI_PAD_BOTTOM_PTS, MULTI_PAD_SIDE_PTS, MULTI_PAD_TOP_PTS,
    MultiGridLayout, multi_grid_rects,
};

const FILMSTRIP_LEFT_MIN: f32 = 70.0;
const FILMSTRIP_LEFT_MAX: f32 = 336.0;
const FILMSTRIP_BOTTOM_MIN: f32 = 64.0;
const FILMSTRIP_BOTTOM_MAX: f32 = 260.0;
const EDGE_PEEK_ZONE: f32 = FILMSTRIP_PEEK_ZONE;
const PEEK_DWELL_SECS: f64 = 0.18;
const PEEK_GRACE_SECS: f64 = 0.18;

const FLOATING_PILL_HEIGHT: f32 = 34.0;
const FLOATING_PILL_BOTTOM_MARGIN: f32 = 14.0;
const FOCUS_PILL_HEIGHT: f32 = 30.0;
const CHROME_IDLE_SECS: f64 = 2.0;

/// Returns `true` ONLY when this Viewer pane is actively linked to a sibling Grid pane
/// (matching Swift `ViewerView.hidesFilmstripForLink`). Unlinked multi-pane Viewer panes
/// and Focus Mode keep their filmstrip.
fn is_viewer_linked_to_grid(rect: Rect, st: &WindowUi, f: &Frame<'_>, out: &Output) -> bool {
    if st.focus_mode {
        return false;
    }
    let leaves = crate::workspace_ui::collect_leaves(&st.extra.workspace_tree.root);
    let leaf_is_grid = |pane_id: u64| -> bool {
        leaves.iter().find(|l| l.pane_id == pane_id).is_some_and(|l| {
            l.tabs
                .iter()
                .find(|t| t.id == l.active_tab_id)
                .or_else(|| l.tabs.first())
                .is_some_and(|t| t.kind == PaneContentKind::Grid)
        })
    };

    if let Some(pane) = out.panes.iter().find(|p| {
        p.kind == PaneContentKind::Viewer && (p.rect.center() - rect.center()).length() < 8.0
    }) {
        if !pane.linked {
            return false;
        }
        if let Some(leaf) = leaves.iter().find(|l| l.pane_id == pane.pane_id)
            && let Some(peer_id) = leaf.linked_peer
        {
            return leaf_is_grid(peer_id);
        }
        return out
            .panes
            .iter()
            .any(|other| other.pane_id != pane.pane_id && other.kind == PaneContentKind::Grid && other.linked);
    }

    if matches!(st.extra.workspace_tree.root, WorkspaceNodeUi::Split { .. }) {
        let active_pane_id = st.rendering_pane_id.unwrap_or(st.extra.workspace_tree.focused_pane_id);
        if let Some(leaf) = leaves.iter().find(|l| l.pane_id == active_pane_id)
            && let Some(peer_id) = leaf.linked_peer
        {
            return leaf_is_grid(peer_id);
        }
        return false;
    }

    // Legacy 2-pane `f.split_active` is always a Grid + linked Viewer pair.
    f.split_active
}

#[derive(Clone, Copy, Debug, Default)]
struct FilmstripPeekTimer {
    entered_at: Option<f64>,
    left_at: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CanvasPanDrag {
    SpacePrimary,
    Middle,
}

/// Per-pane transient viewer chrome & edge-peek state stored in `egui` temp
/// memory keyed by `pane_id` so two Viewer panes in Split View never fight over
/// shared `WindowUi` hover/fade state.
#[derive(Clone, Copy, Debug, Default)]
struct ViewerPaneChromeState {
    peeked: bool,
    resizing: bool,
    peek_timer: FilmstripPeekTimer,
    last_active: Option<Instant>,
    /// Independent wake timestamp for the floating top status pill when a
    /// rating / reject / JPG-RAW / LOG-709 change happens while the right
    /// Inspector is collapsed (Swift `ViewerView.wakeHeaderRow` parity — lifts
    /// only the top status pill, never the bottom toolbar).
    header_wake_at: Option<Instant>,
    last_pointer: Option<Pos2>,
    /// Active Space+Primary or Middle-button pan drag (persists across frames
    /// even if Space is released before the mouse button).
    pan_drag: Option<CanvasPanDrag>,
    /// True once a Space+Primary drag actually moved the zoomed canvas (used on
    /// video so tapping Space without panning still toggles play/pause).
    space_panned: bool,
}

/// Returns `true` when the single-image viewer is zoomed in larger than the
/// viewport (pannable), distinguishing zoomed-in views from `Fit` and zoomed-out views.
fn is_viewer_zoomed_in(photo_rect: Rect, st: &WindowUi, f: &Frame<'_>) -> bool {
    if f.viewer_zoom_pct.is_none() {
        return false;
    }
    if f.viewer_visible_rect[2] < 0.999 || f.viewer_visible_rect[3] < 0.999 {
        return true;
    }
    if let Some(img) = st.extra.viewer_image_rect {
        return img.width() > photo_rect.width() + 0.5 || img.height() > photo_rect.height() + 0.5;
    }
    true
}

fn cmd(id: CommandId) -> Action {
    Action::Command(id, Vec::new())
}

/// Surround-adaptive Liquid Glass HUD palette: switches to crisp dark ink over
/// `MidGrey` / `LightGrey` / `White` surrounds and luminous light ink over dark surrounds.
fn hud_glass_palette(p: &Palette, surround_bg: SurroundBg) -> Palette {
    widgets::glass_ink_palette(p, surround_bg.is_light())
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

    // Empty-space titlebar drag / double-click zoom, evaluated AFTER child widgets
    // so tab pills, close buttons, `+`, and `Split` never hijack into window drag.
    let bg = ui.interact(rect, ui.make_persistent_id("tab-strip-drag"), Sense::click_and_drag());
    let mut interactive_rects: Vec<Rect> = Vec::new();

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

    // Horizontally scrollable pill strip when tabs overflow (drag-to-scroll disabled).
    ui.scope_builder(UiBuilder::new().max_rect(strip_rect).layout(Layout::left_to_right(Align::Center)), |ui| {
        egui::ScrollArea::horizontal()
            .id_salt("workspace-tab-strip")
            .scroll_source(
                egui::scroll_area::ScrollSource::SCROLL_BAR | egui::scroll_area::ScrollSource::MOUSE_WHEEL,
            )
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = tab_gap;
                    let can_close = f.tabs.len() > 1;
                    for tab in f.tabs {
                        let pill_rect = paint_tab_pill(ui, p, tab, tab_w, can_close, f, out);
                        interactive_rects.push(pill_rect);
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
        let new_tab_btn = widgets::chrome_icon_button(ui, p, Icon::TabPlus, false, &f.tr.t("tab-new"));
        interactive_rects.push(new_tab_btn.rect);
        if new_tab_btn.clicked() {
            out.actions.push(Action::NewTab);
        }
        let split_btn = widgets::chrome_icon_button(ui, p, Icon::Split, f.split_active, &f.tr.t("cmd-tab-split"));
        interactive_rects.push(split_btn.rect);
        if split_btn.clicked() {
            out.actions.push(Action::ToggleSplit);
        }
    });

    let press_origin = ui.ctx().input(|i| i.pointer.press_origin());
    let interact_pos = bg.interact_pointer_pos();
    let other_pointer_active = ui.ctx().dragged_id().is_some_and(|id| id != bg.id)
        || (ui.ctx().egui_is_using_pointer() && !bg.dragged() && !bg.is_pointer_button_down_on());
    let pointer_on_child = interactive_rects.iter().any(|r| {
        let expanded = r.expand(2.0);
        press_origin.is_some_and(|pt| expanded.contains(pt))
            || interact_pos.is_some_and(|pt| expanded.contains(pt))
    });
    if !pointer_on_child && !other_pointer_active {
        if bg.drag_started() {
            out.actions.push(Action::StartWindowDrag);
        }
        if bg.double_clicked() {
            out.actions.push(Action::ZoomWindow);
        }
    }
}

fn paint_tab_pill(
    ui: &mut Ui,
    p: &Palette,
    tab: &TabHeader,
    width: f32,
    can_close: bool,
    f: &Frame<'_>,
    out: &mut Output,
) -> Rect {
    let height = 22.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click_and_drag());
    let hovered = resp.hovered();

    let close_rect = if can_close {
        Some(Rect::from_center_size(Pos2::new(rect.right() - 11.0, rect.center().y), Vec2::splat(16.0)))
    } else {
        None
    };

    let close_resp = close_rect.map(|cr| ui.interact(cr, resp.id.with(("tab-close", tab.id)), Sense::click_and_drag()));
    let close_hovered = close_resp.as_ref().is_some_and(Response::hovered);
    let close_clicked = close_resp.as_ref().is_some_and(Response::clicked);

    if close_clicked || (resp.middle_clicked() && can_close) {
        out.actions.push(Action::CloseTab(tab.id));
    } else if resp.clicked() {
        out.actions.push(Action::SelectTab(tab.id));
    }

    // Tab right-click context menu.
    ctx_menu::context_menu(&resp, p, |ui| {
        if ctx_menu::item(ui, Lucide::Copy, f.tr.t("ctx-duplicate-tab")).clicked() {
            out.actions.push(Action::DuplicateTab(tab.id));
            ui.close();
        }
        if can_close && ctx_menu::item(ui, Lucide::X, f.tr.t("ctx-close-other-tabs")).clicked() {
            out.actions.push(Action::CloseOtherTabs(tab.id));
            ui.close();
        }
        ctx_menu::separator(ui);
        if ctx_menu::item(ui, Lucide::Columns2, f.tr.t("cmd-tab-split")).clicked() {
            out.actions.push(Action::ToggleSplit);
            ui.close();
        }
        if ctx_menu::item(ui, Lucide::Undo2, f.tr.t("ctx-reopen-tab")).clicked() {
            out.actions.push(Action::ReopenClosedTab);
            ui.close();
        }
    });

    if !ui.is_rect_visible(rect) {
        return rect;
    }

    let painter = ui.painter();
    let radius = CornerRadius::same(6);
    let any_hover = hovered || close_hovered;

    let hover_t = ui.ctx().animate_bool_with_time(resp.id.with("tab-hover"), any_hover, 0.12);
    let active_t = ui.ctx().animate_bool_with_time(resp.id.with("tab-active"), tab.active, 0.14);

    let subtle = if p.dark { Color32::from_white_alpha(8) } else { Color32::from_black_alpha(7) };
    let base_fill = lerp_color(subtle, p.hover, hover_t);
    let fill = lerp_color(base_fill, p.pill_active, active_t);
    painter.rect_filled(rect, radius, fill);
    if active_t > 0.01 {
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, p.pill_stroke.gamma_multiply(active_t)),
            StrokeKind::Inside,
        );
    }

    // Subtle kind icon on the left.
    let kind_icon = match tab.kind {
        TabKind::Grid => Icon::Grid,
        TabKind::Viewer => Icon::Eye,
        TabKind::Split => Icon::Split,
    };
    let idle_icon = lerp_color(p.secondary, p.text, hover_t);
    let icon_color = lerp_color(idle_icon, p.accent, active_t);
    let icon_center = Pos2::new(rect.left() + 12.0, rect.center().y);
    icons::paint(painter, Rect::from_center_size(icon_center, Vec2::splat(11.5)), kind_icon, icon_color);

    // Close `×` button when multiple tabs exist (smoothly fades in on active or hovered tab).
    let show_close = can_close && (tab.active || any_hover);
    let close_t = ui.ctx().animate_bool_with_time(resp.id.with("tab-close-vis"), show_close, 0.12);
    let mut right_limit = if can_close { rect.right() - 21.0 } else { rect.right() - 8.0 };
    if close_t > 0.02 && let Some(cr) = close_rect {
        let close_hover_t = ui.ctx().animate_bool_with_time(resp.id.with("tab-close-hov"), close_hovered, 0.10);
        if close_hover_t > 0.02 {
            let dot_bg = if p.dark { Color32::from_white_alpha(24) } else { Color32::from_black_alpha(20) };
            painter.circle_filled(cr.center(), 7.0, dot_bg.gamma_multiply(close_hover_t * close_t));
        }
        let close_fg = lerp_color(p.secondary, p.text, close_hover_t).gamma_multiply(close_t);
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
        let hover_text = lerp_color(p.secondary, p.text.gamma_multiply(0.92), hover_t);
        let text_color = lerp_color(hover_text, p.text, active_t);
        let font = if tab.active {
            FontId::new(11.5, semibold())
        } else {
            FontId::new(11.5, FontFamily::Proportional)
        };
        paint_truncated_text(painter, Pos2::new(text_left, rect.center().y), text_w, &tab.title, font, text_color);
    }
    rect
}

// ============================================================================
// 2. Viewer Area (Edge-Peek/Pinned Filmstrip + Auto-Hiding Floating Chrome)
// ============================================================================

/// Lays out and paints the full Viewer area (100% edge-to-edge photo canvas
/// with auto-hiding floating top StatusStrip & back-to-grid button, serene
/// floating bottom pill, edge-peek or pinned Left/Bottom filmstrip with real
/// 4:3 thumbnails, split/before compare overlay, pointer gestures, and viewer
/// keyboard shortcuts) and returns the exact GPU photo `Rect`.
pub fn viewer_area(ui: &mut Ui, rect: Rect, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) -> Rect {
    // Swallow bare `Tab` / `Shift+Tab` BEFORE creating any interactive canvas/controls
    // so egui's focus system never moves keyboard focus onto hidden/floating widgets.
    swallow_viewer_tab(ui, st);

    let p = f.palette;
    let now = Instant::now();
    let pane_id = st.rendering_pane_id.unwrap_or(st.extra.workspace_tree.focused_pane_id);
    let glass_active = f.settings.liquid_glass_transparency && !st.extra.reduce_transparency;
    crate::theme::set_liquid_glass_active(ui.ctx(), glass_active);
    crate::theme::set_reduce_motion(ui.ctx(), st.extra.reduce_motion);
    crate::theme::set_reduce_transparency(ui.ctx(), st.extra.reduce_transparency);
    crate::theme::set_ui_language(ui.ctx(), f.tr.language());

    // Multi-image locked full-view items for this pane (empty in single-image mode).
    let multi_items: Vec<SessionItem> = if st.rendering_pane_focused {
        st.extra.focused_multi_viewer_items.clone()
    } else {
        st.extra
            .pane_snapshots
            .get(&pane_id)
            .map(|s| s.multi_viewer_items.clone())
            .unwrap_or_default()
    };
    let is_multi_view = multi_items.len() >= 2;

    // Filmstrip is eligible in single-pane Viewer, unlinked multi-pane Viewer panes,
    // AND in Focus Mode (only hidden when actively linked to a sibling Grid pane).
    let is_linked_to_grid = is_viewer_linked_to_grid(rect, st, f, out);
    let eligible = !is_linked_to_grid && !f.items.is_empty();
    let effective_pinned = st.filmstrip_pinned && !st.focus_mode;

    let left_max = (rect.width() - 120.0).clamp(FILMSTRIP_LEFT_MIN, FILMSTRIP_LEFT_MAX);
    let left_w = st.filmstrip_left_width.clamp(FILMSTRIP_LEFT_MIN, left_max);
    let bottom_max = (rect.height() - 96.0).clamp(FILMSTRIP_BOTTOM_MIN, FILMSTRIP_BOTTOM_MAX);
    let bottom_h = st.filmstrip_bottom_height.clamp(FILMSTRIP_BOTTOM_MIN, bottom_max);

    let full_fs_rect = match st.filmstrip_edge {
        FilmstripEdge::Left => {
            Rect::from_min_max(rect.min, Pos2::new((rect.min.x + left_w).min(rect.max.x), rect.max.y))
        }
        FilmstripEdge::Bottom => {
            Rect::from_min_max(Pos2::new(rect.min.x, (rect.max.y - bottom_h).max(rect.min.y)), rect.max)
        }
    };

    let pointer_pos = ui.ctx().input(|i| i.pointer.hover_pos());
    let popup_open = egui::Popup::is_any_open(ui.ctx());
    let now_s = ui.ctx().input(|i| i.time);
    let pane_state_id = ui.make_persistent_id(("viewer-pane-chrome-state", pane_id));
    let mut pane_state = ui
        .ctx()
        .data(|d| d.get_temp::<ViewerPaneChromeState>(pane_state_id))
        .unwrap_or_else(|| {
            if st.rendering_pane_focused || st.rendering_pane_id.is_none() {
                ViewerPaneChromeState {
                    peeked: st.filmstrip_peeked,
                    resizing: st.filmstrip_resizing,
                    peek_timer: FilmstripPeekTimer::default(),
                    last_active: st.viewer_chrome_last_active,
                    header_wake_at: None,
                    last_pointer: st.viewer_last_pointer,
                    pan_drag: None,
                    space_panned: false,
                }
            } else {
                ViewerPaneChromeState::default()
            }
        });

    // Edge-peek hover detection with 180 ms dwell (`PEEK_DWELL_SECS`) & 180 ms grace (`PEEK_GRACE_SECS`),
    // scoped per `pane_id` so two Viewer panes in Split View operate independently.
    // Suppress bottom filmstrip edge-peek whenever an interactive canvas overlay tool is active
    // so hovering the Active Tool HUD's "Done" button never slides the filmstrip over it.
    let suppress_bottom_peek =
        !effective_pinned && st.filmstrip_edge == FilmstripEdge::Bottom && st.overlay_tool != OverlayTool::None;
    if !eligible || suppress_bottom_peek {
        pane_state.peeked = false;
        pane_state.resizing = false;
        pane_state.peek_timer = FilmstripPeekTimer::default();
    } else if effective_pinned {
        pane_state.peeked = false;
        pane_state.peek_timer = FilmstripPeekTimer::default();
    } else if pane_state.resizing {
        pane_state.peeked = true;
        pane_state.peek_timer.left_at = None;
    } else if pane_state.peeked {
        let keep_open = popup_open || pointer_pos.is_some_and(|pos| full_fs_rect.expand(12.0).contains(pos));
        if keep_open {
            pane_state.peek_timer.left_at = None;
        } else {
            let left_since = *pane_state.peek_timer.left_at.get_or_insert(now_s);
            let elapsed = (now_s - left_since).max(0.0);
            if elapsed >= PEEK_GRACE_SECS {
                pane_state.peeked = false;
                pane_state.peek_timer = FilmstripPeekTimer::default();
            } else {
                let rem_ms = ((PEEK_GRACE_SECS - elapsed) * 1000.0).ceil() as u64 + 16;
                ui.ctx().request_repaint_after(Duration::from_millis(rem_ms));
            }
        }
    } else {
        // Start Left edge-peek zone below the 38 pt top HUD band so hovering top-left
        // Back / Sidebar controls never wakes the left filmstrip.
        let peek_zone = match st.filmstrip_edge {
            FilmstripEdge::Left => Rect::from_min_max(
                Pos2::new(rect.min.x, (rect.min.y + 38.0).min(rect.max.y)),
                Pos2::new((rect.min.x + EDGE_PEEK_ZONE).min(rect.max.x), rect.max.y),
            ),
            FilmstripEdge::Bottom => Rect::from_min_max(
                Pos2::new(rect.min.x, (rect.max.y - EDGE_PEEK_ZONE).max(rect.min.y)),
                rect.max,
            ),
        };
        if pointer_pos.is_some_and(|pos| peek_zone.contains(pos)) {
            if pane_state.last_pointer.is_none() {
                // Immediate activation if pointer spawned inside the peek zone on frame 0.
                pane_state.peeked = true;
                pane_state.peek_timer = FilmstripPeekTimer::default();
            } else {
                let entered = *pane_state.peek_timer.entered_at.get_or_insert(now_s);
                let elapsed = (now_s - entered).max(0.0);
                if elapsed >= PEEK_DWELL_SECS {
                    pane_state.peeked = true;
                    pane_state.peek_timer.entered_at = None;
                    pane_state.peek_timer.left_at = None;
                } else {
                    let rem_ms = ((PEEK_DWELL_SECS - elapsed) * 1000.0).ceil() as u64 + 16;
                    ui.ctx().request_repaint_after(Duration::from_millis(rem_ms));
                }
            }
        } else {
            pane_state.peek_timer.entered_at = None;
        }
    }

    let show_target = eligible && (effective_pinned || pane_state.peeked);
    let slide_t = crate::theme::anim_bool(
        ui.ctx(),
        ui.make_persistent_id(("filmstrip-slide", pane_id)),
        show_target,
        0.18,
        st.extra.reduce_motion,
    );

    // Pinned docks beside/below the photo; Edge-Peek slides OVER the photo with ZERO resizing!
    let is_overlay = !effective_pinned;
    let photo_rect = if eligible && effective_pinned && slide_t > 0.001 {
        match st.filmstrip_edge {
            FilmstripEdge::Left => {
                let inset = (left_w * slide_t).round();
                Rect::from_min_max(Pos2::new((rect.min.x + inset).min(rect.max.x), rect.min.y), rect.max)
            }
            FilmstripEdge::Bottom => {
                let inset = (bottom_h * slide_t).round();
                Rect::from_min_max(rect.min, Pos2::new(rect.max.x, (rect.max.y - inset).max(rect.min.y)))
            }
        }
    } else {
        rect
    };

    let filmstrip_rect = if eligible && slide_t > 0.01 {
        Some(match st.filmstrip_edge {
            FilmstripEdge::Left => Rect::from_min_size(
                Pos2::new(rect.min.x - left_w * (1.0 - slide_t), rect.min.y),
                Vec2::new(left_w, rect.height()),
            ),
            FilmstripEdge::Bottom => Rect::from_min_size(
                Pos2::new(rect.min.x, rect.max.y - bottom_h * slide_t),
                Vec2::new(rect.width(), bottom_h),
            ),
        })
    } else {
        None
    };

    // Calm auto-hide idle fade for viewer chrome (Swift `ViewerView` parity), per pane.
    let moved = match (pointer_pos, pane_state.last_pointer) {
        (Some(cur), Some(prev)) => cur.distance(prev) > 1.5 && rect.contains(cur),
        (Some(cur), None) => rect.contains(cur),
        _ => false,
    };
    if let Some(cur) = pointer_pos {
        pane_state.last_pointer = Some(cur);
    }

    let in_chrome_band = pointer_pos.is_some_and(|pos| {
        photo_rect.contains(pos) && (pos.y <= photo_rect.min.y + 56.0 || pos.y >= photo_rect.max.y - 56.0)
    });
    let video_paused = !is_multi_view && f.video_playing == Some(false);
    let compare_drag_id = ui.make_persistent_id(("viewer-split-divider", pane_id));
    let compare_dragging = !is_multi_view && ui.ctx().is_being_dragged(compare_drag_id);
    let keep_awake = in_chrome_band || video_paused || popup_open || compare_dragging || pane_state.resizing;

    if moved || keep_awake || pane_state.last_active.is_none() {
        pane_state.last_active = Some(now);
    }
    let elapsed = pane_state.last_active.map_or(0.0, |t| now.saturating_duration_since(t).as_secs_f64());
    let chrome_wanted = keep_awake || elapsed < CHROME_IDLE_SECS;
    let chrome_alpha = crate::theme::anim_bool(
        ui.ctx(),
        ui.make_persistent_id(("viewer-chrome-fade", pane_id)),
        chrome_wanted,
        0.24,
        st.extra.reduce_motion,
    );

    // Auto-hide cursor in Focus Mode once pointer rests idle over the photo canvas.
    if st.focus_mode
        && !keep_awake
        && st.overlay_tool == OverlayTool::None
        && !st.has_open_modal()
        && pointer_pos.is_some_and(|pos| photo_rect.contains(pos))
        && elapsed >= f64::from(crate::theme::ChromeTiming::CURSOR_HOLD)
    {
        ui.ctx().set_cursor_icon(CursorIcon::None);
    }

    // Two-Home Rule: when the right Inspector sidebar is open for this focused
    // single-item Viewer pane, the Inspector's top header hosts the status strip.
    let chrome_in_panel = crate::status_strip::viewer_pane_hands_strip_to_panel(st, f, is_multi_view);

    // Observe rating / reject / JPG-RAW / LOG-709 changes BEFORE computing top-pill
    // visibility so that changing any of them while the right sidebar is collapsed
    // immediately wakes the floating top status pill and plays the celebration!
    if !is_multi_view
        && !chrome_in_panel
        && let Some(item) = f.selected_item
    {
        let obs = crate::status_strip::observation_for(item, st, f);
        let changed = crate::status_strip::observe_status_changes(ui.ctx(), pane_id, obs, st.extra.reduce_motion);
        if changed.any() {
            pane_state.header_wake_at = Some(now);
        }
    }

    let header_wake_elapsed = pane_state
        .header_wake_at
        .map_or(f64::INFINITY, |t| now.saturating_duration_since(t).as_secs_f64());
    let header_wake_wanted = !chrome_in_panel
        && (header_wake_elapsed < CHROME_IDLE_SECS || crate::status_strip::has_active_animation(ui.ctx(), pane_id));
    let raw_wake_alpha = if st.extra.reduce_motion {
        if header_wake_wanted { 1.0 } else { 0.0 }
    } else {
        let dur = if header_wake_wanted { 0.10 } else { 0.24 };
        ui.ctx().animate_bool_with_time(
            ui.make_persistent_id(("viewer-header-wake-fade", pane_id)),
            header_wake_wanted,
            dur,
        )
    };
    // Ensure the very first frame of a status-change wake renders the pill immediately
    // so sparkle bursts spawn at exact star/switcher coordinates on frame 0.
    let header_wake_alpha = if header_wake_wanted { raw_wake_alpha.max(0.28) } else { raw_wake_alpha };
    let top_pill_alpha = chrome_alpha.max(header_wake_alpha);

    // Schedule a single wake-up when resting over the middle of the photo so the
    // HUD fades out smoothly after 2.0 s without polling.
    if chrome_wanted && !keep_awake {
        let remaining_ms = ((CHROME_IDLE_SECS - elapsed).max(0.05) * 1000.0).ceil() as u64 + 60;
        ui.ctx().request_repaint_after(Duration::from_millis(remaining_ms.min(2500)));
    }
    if header_wake_wanted && !keep_awake && header_wake_elapsed < CHROME_IDLE_SECS {
        let remaining_ms = ((CHROME_IDLE_SECS - header_wake_elapsed).max(0.05) * 1000.0).ceil() as u64 + 60;
        ui.ctx().request_repaint_after(Duration::from_millis(remaining_ms.min(2500)));
    }

    // 1. Photo canvas interaction sits BELOW floating pills and overlay filmstrip.
    let canvas_id = ui.make_persistent_id(("viewer-canvas", pane_id));
    let canvas_resp = if !is_multi_view && photo_rect.width() > 2.0 && photo_rect.height() > 2.0 {
        Some(ui.interact(photo_rect, canvas_id, Sense::click_and_drag()))
    } else {
        None
    };

    // Determine whether Space+drag or Middle-button drag overrides canvas overlays
    // (masks, layers, brush, crop, keystone, eyedropper, compare divider) for panning.
    let zoomed_in = !is_multi_view && is_viewer_zoomed_in(photo_rect, st, f);
    let (space_down, space_mods_clear, primary_down, middle_down, pointer_in_photo) = ui.ctx().input(|i| {
        let m = i.modifiers;
        let ptr = i.pointer.interact_pos().or_else(|| i.pointer.hover_pos());
        (
            i.key_down(Key::Space),
            !m.command && !m.ctrl && !m.alt,
            i.pointer.button_down(egui::PointerButton::Primary),
            i.pointer.button_down(egui::PointerButton::Middle),
            ptr.is_some_and(|pt| photo_rect.contains(pt)),
        )
    });
    if !zoomed_in
        || (matches!(pane_state.pan_drag, Some(CanvasPanDrag::SpacePrimary)) && !primary_down)
        || (matches!(pane_state.pan_drag, Some(CanvasPanDrag::Middle)) && !middle_down)
    {
        pane_state.pan_drag = None;
    }
    let typing = ui.ctx().text_edit_focused();
    let modal_open = st.has_open_modal();
    let space_pan_ready = zoomed_in && !typing && !modal_open && !popup_open && space_down && space_mods_clear;
    let other_widget_dragging = ui.ctx().dragged_id().is_some_and(|id| id != canvas_id);
    let pan_override = pane_state.pan_drag.is_some()
        || (zoomed_in && !modal_open && !popup_open && middle_down && pointer_in_photo)
        || (space_pan_ready && !other_widget_dragging);
    crate::overlays::set_canvas_pan_override(ui.ctx(), pan_override);

    let mut overlay_blocked = false;
    let mut chrome_blocked = false;
    let mut pending_multi_click: Option<Action> = None;

    // 2. Multi-Image Locked Full View OR Single-Image Compare & Canvas Overlays.
    if is_multi_view {
        if photo_rect.width() > 2.0 && photo_rect.height() > 2.0 {
            let pointer_in_fs = filmstrip_rect.is_some_and(|fs| {
                let vis = fs.intersect(rect);
                pointer_pos.is_some_and(|pos| vis.contains(pos))
            });
            pending_multi_click =
                paint_multi_viewer_overlay(ui, photo_rect, pane_id, &multi_items, pointer_in_fs, st, p, f);
        }
    } else {
        st.viewer_multi_scroll_pts.remove(&pane_id);
        if photo_rect.width() > 2.0 && photo_rect.height() > 2.0 {
            // 2a. Compare split divider & Before/After badges.
            overlay_blocked |= paint_compare_overlay(ui, photo_rect, pane_id, pan_override, st, p, f, out);
            // 2b. 120 Hz On-Canvas Tools & Overlays (`overlays.rs`).
            overlay_blocked |= crate::overlays::show_canvas_overlays(ui, photo_rect, st, f, out);
        }
    }
    crate::overlays::set_canvas_pan_override(ui.ctx(), false);

    // 3. Auto-hiding floating Top StatusStrip & Back-to-Grid button.
    // In Focus Mode (`st.focus_mode`), Back-to-Grid and top-right Info/Edit are
    // suppressed, while the centered floating StatusStrip pill still wakes when
    // the right Inspector is collapsed and the user changes rating / JPG-RAW / LOG.
    let left_fs_docked =
        eligible && effective_pinned && st.filmstrip_edge == FilmstripEdge::Left && slide_t > 0.5;
    let show_any_top_chrome =
        (!st.focus_mode && chrome_alpha > 0.01) || (!chrome_in_panel && top_pill_alpha > 0.01);
    if show_any_top_chrome && photo_rect.width() > 2.0 && photo_rect.height() > 2.0 {
        chrome_blocked |= paint_floating_top_chrome(
            ui,
            photo_rect,
            pane_id,
            is_linked_to_grid,
            &multi_items,
            st,
            left_fs_docked,
            chrome_in_panel,
            chrome_alpha,
            top_pill_alpha,
            p,
            f,
            out,
        );
    }

    // 4. Auto-hiding Floating Viewer Bottom Pill (suppressed while an on-canvas
    // OverlayTool is active so Crop/Keystone/Mask/Brush bottom pills never overlap).
    let bottom_overlay_lift =
        if is_overlay && eligible && st.filmstrip_edge == FilmstripEdge::Bottom && slide_t > 0.01 {
            bottom_h * slide_t
        } else {
            0.0
        };
    if chrome_alpha > 0.01
        && photo_rect.width() > 2.0
        && photo_rect.height() > 2.0
        && (is_multi_view || st.overlay_tool == OverlayTool::None)
    {
        if st.focus_mode {
            chrome_blocked |=
                paint_floating_focus_pill(ui, photo_rect, pane_id, is_multi_view, &multi_items, st, chrome_alpha, p, f, out);
        } else {
            chrome_blocked |= paint_floating_bottom_pill(
                ui,
                photo_rect,
                pane_id,
                is_linked_to_grid,
                is_multi_view,
                bottom_overlay_lift,
                &mut pane_state.peeked,
                st,
                chrome_alpha,
                p,
                f,
                out,
            );
        }
    }

    // 5. Filmstrip (docked beside/below photo, or translucent edge-peek overlay ON TOP).
    if let Some(fs_rect) = filmstrip_rect {
        chrome_blocked |= paint_filmstrip(
            ui,
            fs_rect,
            rect,
            pane_id,
            is_overlay,
            slide_t,
            &mut pane_state.peeked,
            &mut pane_state.resizing,
            st,
            f,
            out,
        );
    }
    overlay_blocked |= chrome_blocked;

    // 5b. Clear Filmstrip drag keys on pointer release (unified drag ghost is rendered by `workspace_ui`).
    if !st.filmstrip_drag_keys.is_empty() && !ui.ctx().input(|i| i.pointer.any_down()) {
        st.filmstrip_drag_keys.clear();
    }

    // 6. Emit multi-viewer click OR single-image gestures ONLY when not hitting HUD or filmstrip.
    if is_multi_view {
        if !overlay_blocked
            && let Some(act) = pending_multi_click
        {
            out.actions.push(act);
        }
    } else if let Some(resp) = canvas_resp {
        handle_photo_gestures(
            ui,
            photo_rect,
            &resp,
            overlay_blocked,
            chrome_blocked,
            zoomed_in,
            space_pan_ready,
            pan_override,
            other_widget_dragging,
            &mut pane_state,
            st,
            f,
            out,
        );
    }

    let woke_header = handle_viewer_shortcuts(ui, photo_rect, is_multi_view, zoomed_in, &mut pane_state, st, f, out);
    if woke_header && !chrome_in_panel {
        pane_state.header_wake_at = Some(now);
        ui.ctx().request_repaint();
    }

    // Persist per-pane state (including pan drag & wake timers) and mirror to `WindowUi`
    // ONLY for the focused/primary pane.
    ui.ctx().data_mut(|d| d.insert_temp(pane_state_id, pane_state));
    if st.rendering_pane_focused || st.rendering_pane_id.is_none() {
        st.filmstrip_peeked = pane_state.peeked;
        st.filmstrip_resizing = pane_state.resizing;
        st.viewer_chrome_last_active = pane_state.last_active;
        st.viewer_last_pointer = pane_state.last_pointer;
    }

    photo_rect
}

// ---- Edge-Peek & Pinned Filmstrip ------------------------------------------


#[allow(clippy::too_many_arguments)]
fn handle_photo_gestures(
    ui: &Ui,
    photo: Rect,
    resp: &Response,
    overlay_blocked: bool,
    chrome_blocked: bool,
    zoomed_in: bool,
    space_pan_ready: bool,
    pan_override: bool,
    other_widget_dragging: bool,
    pane_state: &mut ViewerPaneChromeState,
    st: &WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) {
    let to_local = |pos: Pos2| [pos.x - photo.min.x, pos.y - photo.min.y];

    let (primary_down, middle_down, press_origin, ptr_delta, hover_pos) = ui.ctx().input(|i| {
        (
            i.pointer.button_down(egui::PointerButton::Primary),
            i.pointer.button_down(egui::PointerButton::Middle),
            i.pointer.press_origin(),
            i.pointer.delta(),
            i.pointer.hover_pos(),
        )
    });
    let press_in_photo = press_origin.or(hover_pos).is_some_and(|pt| photo.contains(pt));

    if pane_state.pan_drag.is_none() && zoomed_in && !chrome_blocked && press_in_photo {
        if middle_down {
            pane_state.pan_drag = Some(CanvasPanDrag::Middle);
        } else if space_pan_ready && primary_down && !other_widget_dragging {
            pane_state.pan_drag = Some(CanvasPanDrag::SpacePrimary);
        }
    }

    if let Some(kind) = pane_state.pan_drag {
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        if ptr_delta.x.abs() > 0.01 || ptr_delta.y.abs() > 0.01 {
            out.actions.push(Action::ViewerPan { delta: [ptr_delta.x, ptr_delta.y] });
            if kind == CanvasPanDrag::SpacePrimary {
                pane_state.space_panned = true;
            }
        }
    } else if pan_override && !chrome_blocked && hover_pos.is_some_and(|pt| photo.contains(pt)) {
        ui.ctx().set_cursor_icon(CursorIcon::Grab);
    } else if !overlay_blocked {
        if resp.double_clicked() {
            if let Some(pos) = resp.interact_pointer_pos() {
                out.actions.push(Action::ViewerToggleZoom { pos: to_local(pos) });
            }
        } else if resp.clicked() && f.video_playing.is_some() && st.overlay_tool == OverlayTool::None {
            // Single-clicking the video canvas (outside transport HUD) toggles play/pause.
            out.actions.push(Action::VideoTogglePlay);
        }

        if zoomed_in && resp.dragged_by(egui::PointerButton::Primary) {
            let d = resp.drag_delta();
            if d.x.abs() > 0.01 || d.y.abs() > 0.01 {
                out.actions.push(Action::ViewerPan { delta: [d.x, d.y] });
            }
        }

        // Grab / Grabbing cursor affordance when zoomed photo canvas is pannable.
        if zoomed_in && st.overlay_tool == OverlayTool::None {
            if resp.dragged_by(egui::PointerButton::Primary) {
                ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            } else if resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::Grab);
            }
        }
    }

    if resp.hovered() || ui.rect_contains_pointer(photo) {
        let (zoom_delta, raw_scroll, smooth_scroll, wheel_is_trackpad, cmd_held, alt_held, pointer, now_s) =
            ui.ctx().input(|i| {
                let mut raw_wheel = Vec2::ZERO;
                let mut wheel_cmd = false;
                let mut wheel_alt = false;
                let mut trackpad = false;
                for ev in &i.raw.events {
                    if let egui::Event::MouseWheel { unit, delta, source, modifiers, .. } = ev {
                        let scale = match unit {
                            egui::MouseWheelUnit::Point => 1.0,
                            egui::MouseWheelUnit::Line => 24.0,
                            egui::MouseWheelUnit::Page => 200.0,
                        };
                        raw_wheel += *delta * scale;
                        wheel_cmd |= modifiers.command || modifiers.mac_cmd;
                        wheel_alt |= modifiers.alt;
                        trackpad |= matches!(
                            source,
                            egui::MouseWheelSource::Trackpad | egui::MouseWheelSource::Momentum
                        );
                    }
                }
                (
                    i.zoom_delta(),
                    raw_wheel,
                    i.smooth_scroll_delta,
                    trackpad,
                    i.modifiers.command || i.modifiers.mac_cmd || wheel_cmd,
                    i.modifiers.alt || wheel_alt,
                    i.pointer.hover_pos(),
                    i.time,
                )
            });
        let scroll = if raw_scroll != Vec2::ZERO { raw_scroll } else { smooth_scroll };
        let anchor = pointer.map(to_local).unwrap_or([photo.width() * 0.5, photo.height() * 0.5]);
        let is_precise = st.extra.scroll_event_is_precise || wheel_is_trackpad;

        if (zoom_delta - 1.0).abs() > 0.001 {
            out.actions.push(Action::ViewerZoom { factor: zoom_delta, pos: anchor });
        } else if cmd_held && scroll.y.abs() > 0.5 {
            let factor = (1.0_f32 + scroll.y * 0.004_f32).clamp(0.5, 2.0);
            out.actions.push(Action::ViewerZoom { factor, pos: anchor });
        } else if !cmd_held && !alt_held {
            if zoomed_in {
                // Zoomed in: two-finger trackpad scroll pans the photo canvas.
                if scroll.x.abs() > 0.1 || scroll.y.abs() > 0.1 {
                    out.actions.push(Action::ViewerPan { delta: [scroll.x, scroll.y] });
                }
            } else if !overlay_blocked && f.video_playing.is_none() && !is_precise && scroll.y.abs() > 0.1 && scroll.x.abs() < 2.0 {
                // At Fit on a still photo: ONLY discrete mouse-wheel detents step prev/next photo
                // (`scroll_event_is_precise` / trackpad inertia NEVER blasts through photos).
                const WHEEL_DETENT: f32 = 24.0;
                const WHEEL_IDLE_RESET_SECS: f64 = 0.25;
                let accum_id = resp.id.with("wheel-step-accum");
                let (last_t, mut travel) = ui
                    .ctx()
                    .data(|d| d.get_temp::<(f64, f32)>(accum_id))
                    .unwrap_or((0.0, 0.0));
                if (now_s - last_t) > WHEEL_IDLE_RESET_SECS
                    || (travel != 0.0 && travel.signum() != scroll.y.signum())
                {
                    travel = 0.0;
                }
                travel += scroll.y;
                if travel >= WHEEL_DETENT {
                    out.actions.push(cmd(catalog::SELECT_PREVIOUS));
                    travel = 0.0;
                } else if travel <= -WHEEL_DETENT {
                    out.actions.push(cmd(catalog::SELECT_NEXT));
                    travel = 0.0;
                }
                ui.ctx().data_mut(|d| d.insert_temp(accum_id, (now_s, travel)));
            }
        }
    }
}


// ---- Viewer Keyboard Shortcuts ----------------------------------------------

fn swallow_viewer_tab(ui: &Ui, st: &WindowUi) {
    if !st.rendering_pane_focused || st.has_open_modal() || ui.ctx().text_edit_focused() {
        return;
    }
    let swallowed = ui.ctx().input_mut(|input| {
        let m = input.modifiers;
        if m.command || m.ctrl || m.alt {
            return false;
        }
        input.consume_key(Modifiers::NONE, Key::Tab)
    });
    if swallowed {
        ui.ctx().memory_mut(|mem| mem.move_focus(egui::FocusDirection::None));
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_viewer_shortcuts(
    ui: &mut Ui,
    photo_rect: Rect,
    is_multi_view: bool,
    zoomed_in: bool,
    pane_state: &mut ViewerPaneChromeState,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) -> bool {
    if !st.rendering_pane_focused
        || st.has_open_modal()
        || egui::Popup::is_any_open(ui.ctx())
        || ui.ctx().text_edit_focused()
    {
        return false;
    }

    let cur_label = f.selected_item.and_then(|it| it.label.as_deref());
    let is_video = !is_multi_view && f.video_playing.is_some();
    let mut delete_layer_pressed = false;
    let mut woke_header = false;

    ui.ctx().input_mut(|input| {
        // `⌥↑` / `⌥↓` step backward / forward by capture day.
        let alt_only = Modifiers { alt: true, ..Default::default() };
        if input.consume_key(alt_only, Key::ArrowUp) {
            out.actions.push(Action::NavigateDay(-1));
        }
        if input.consume_key(alt_only, Key::ArrowDown) {
            out.actions.push(Action::NavigateDay(1));
        }

        // `⌘1`–`⌘9` switch tabs in focused pane (`⌘9` selects last tab).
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

        // `⌘0` Fit, `⌘-` zoom out, `⌘+`/`⌘=` zoom in (single-image full view).
        if !is_multi_view {
            let center_local = [photo_rect.width() * 0.5, photo_rect.height() * 0.5];
            let cmd_shift = Modifiers { command: true, shift: true, ..Default::default() };
            if input.consume_key(cmd_only, Key::Num0) {
                out.actions.push(Action::ViewerSetFit);
            }
            if input.consume_key(cmd_only, Key::Minus) {
                out.actions.push(Action::ViewerZoomStep { factor: 0.8, pos: center_local });
            }
            if input.consume_key(cmd_only, Key::Equals)
                || input.consume_key(cmd_only, Key::Plus)
                || input.consume_key(cmd_shift, Key::Equals)
            {
                out.actions.push(Action::ViewerZoomStep { factor: 1.25, pos: center_local });
            }
        }

        // `⌘←` / `⌘→` on video skip ±5s (leaving `⌥⌘←/→` pane navigation untouched).
        if is_video {
            if input.consume_key(cmd_only, Key::ArrowLeft) {
                out.actions.push(Action::VideoStepSecs(-5.0));
            }
            if input.consume_key(cmd_only, Key::ArrowRight) {
                out.actions.push(Action::VideoStepSecs(5.0));
            }
        }

        let m = input.modifiers;
        if m.command || m.ctrl || m.alt {
            return;
        }

        // Esc fallback -> exit active canvas tool first, else exit Focus Mode, else close viewer.
        if input.consume_key(Modifiers::NONE, Key::Escape) {
            if st.overlay_tool != OverlayTool::None {
                let was_crop = st.overlay_tool == OverlayTool::Crop;
                st.overlay_tool = OverlayTool::None;
                if was_crop {
                    out.actions.push(Action::SetCropEditing(false));
                }
                out.actions.push(Action::SetOverlayTool(OverlayTool::None));
            } else if st.focus_mode {
                out.actions.push(Action::ToggleFocusMode);
            } else {
                out.actions.push(Action::ViewerClose);
            }
        }

        // Space:
        // - When zoomed in: Space acts as the temporary Hand-pan modifier (never advances to next photo).
        //   On videos, a quick Space tap without panning still toggles play/pause on release.
        // - When not zoomed in and no overlay tool is active: Space toggles play/pause on video,
        //   or advances to the next photo on stills.
        if zoomed_in {
            let _ = input.consume_key(Modifiers::NONE, Key::Space);
            if input.key_released(Key::Space) {
                if is_video && st.overlay_tool == OverlayTool::None && !pane_state.space_panned {
                    out.actions.push(Action::VideoTogglePlay);
                }
                pane_state.space_panned = false;
            }
        } else if st.overlay_tool == OverlayTool::None && input.consume_key(Modifiers::NONE, Key::Space) {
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
                woke_header = true;
            }
        }
        if input.consume_key(Modifiers::NONE, Key::U) {
            out.actions.push(Action::SetRating(0));
            woke_header = true;
        }

        // Up arrow -> raise rating. (`Down` on video/still is handled canonically by `shortcuts.rs`.)
        if input.consume_key(Modifiers::NONE, Key::ArrowUp) {
            out.actions.push(Action::RaiseRating);
            woke_header = true;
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
                woke_header = true;
            }
        }

        // X -> toggle reject.
        if input.consume_key(Modifiers::NONE, Key::X) {
            out.actions.push(Action::ToggleReject);
            woke_header = true;
        }

        // Backspace / Delete never removes images in the Viewer (only Grid focus removes images).
        // Guard against silent deletion when the Inspector is closed and no mask canvas tool is active:
        // only allow deleting the selected layer or mask component when the Inspector (or its Focus
        // Mode peek) is open or a mask-editing canvas tool is actively engaged.
        let inspector_visible = st.inspector || st.inspector_peeked;
        let mask_tool_active = matches!(
            st.overlay_tool,
            OverlayTool::MaskLinear
                | OverlayTool::MaskRadial
                | OverlayTool::MaskControlPoint
                | OverlayTool::MaskBrush
                | OverlayTool::MaskAiSelect
        );
        if !is_multi_view
            && !st.extra.edit_mode_disabled
            && st.edit_mode == EditMode::Advanced
            && st.inspector_face == InspectorFace::Edit
            && st.active_layer_idx.is_some()
            && st.renaming_layer_idx.is_none()
            && (inspector_visible || mask_tool_active)
            && matches!(st.focus_area, KeyboardFocusArea::Viewer | KeyboardFocusArea::Inspector)
            && f.recipe.is_some()
            && (input.consume_key(Modifiers::NONE, Key::Backspace) || input.consume_key(Modifiers::NONE, Key::Delete))
        {
            delete_layer_pressed = true;
        }

        // Video: `M` toggles mute, bare `,`/`.` skip ±5s (`<`/`>` single-frame step & J/K/L live in `shortcuts.rs`).
        if is_video {
            if input.consume_key(Modifiers::NONE, Key::M) {
                out.actions.push(Action::VideoToggleMute);
            }
            if input.consume_key(Modifiers::NONE, Key::Comma) {
                out.actions.push(Action::VideoStepSecs(-5.0));
            }
            if input.consume_key(Modifiers::NONE, Key::Period) {
                out.actions.push(Action::VideoStepSecs(5.0));
            }
        }

        // `Shift+\` -> toggle Split(0.5); bare `\` lives in `shortcuts.rs`.
        if !is_multi_view
            && !st.extra.edit_mode_disabled
            && input.consume_key(Modifiers::SHIFT, Key::Backslash)
        {
            let next = match f.compare {
                CompareChoice::Split(_) => CompareChoice::Off,
                _ => CompareChoice::Split(0.5),
            };
            out.actions.push(Action::SetCompare(next));
        }
    });

    if delete_layer_pressed
        && let Some(recipe_ref) = f.recipe
    {
        let mut updated = recipe_ref.clone();
        if crate::inspector::delete_selected_layer_or_mask(st, &mut updated, out) {
            out.actions.push(Action::DevelopCommit(updated));
        }
    }
    woke_header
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

