//! Authentic macOS Mirume Viewer, Edge-Peek & Pinned Filmstrip with Real
//! Thumbnails, Calm Auto-Hiding Top StatusStrip & Floating Bottom Pill, Quick
//! Note Popover, Workspace Tab Strip, Export Sheet, and Selective Paste
//! Adjustments Sheet.
//!
//! All controls use custom vector iconography ([`crate::icons`]) and refined
//! macOS widgets ([`crate::widgets`]) with zero blocking I/O: every user
//! interaction is emitted as an [`Action`].

use std::time::{Duration, Instant};

use egui::epaint::{Mesh, RectShape, Vertex};
use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Key, Layout, Margin, Modifiers, Pos2,
    Rect, Response, RichText, Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder, Vec2,
};
use mirume_core::{CommandId, MediaKind, catalog};
use mirume_session::Item as SessionItem;

use crate::ctx_menu;
use crate::design::{self, ModalSheetConfig};
use crate::icons::{self, Icon};
use crate::lucide::Lucide;
use crate::state::{
    Action, CompareChoice, EditMode, ExportFormatChoice, ExportResizeChoice, FilmstripEdge, Frame, InspectorFace,
    KeyboardFocusArea, Output, OverlayTool, PaneContentKind, PasteToolGroup, SurroundBg, TabHeader, TabKind, WindowUi,
    WorkspaceNodeUi,
};
use crate::theme::{Palette, color_label_rgb, lerp_color, semibold};
use crate::widgets;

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
fn paint_filmstrip(
    ui: &mut Ui,
    fs_rect: Rect,
    clip_rect: Rect,
    pane_id: u64,
    is_overlay: bool,
    slide_t: f32,
    pane_peeked: &mut bool,
    pane_resizing: &mut bool,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) -> bool {
    let p = f.palette;
    let edge = st.filmstrip_edge;
    let visible_rect = fs_rect.intersect(clip_rect);
    let pointer_in_fs = ui.ctx().input(|i| i.pointer.hover_pos()).is_some_and(|pos| visible_rect.contains(pos));

    // Drop shadow behind translucent edge-peek overlay (clipped to viewer area).
    if is_overlay && slide_t > 0.01 {
        let shadow_painter = ui.painter().with_clip_rect(clip_rect);
        let shadow_alpha = (108.0 * slide_t).round().clamp(0.0, 255.0) as u8;
        match edge {
            FilmstripEdge::Left => {
                let sh = Rect::from_min_max(
                    Pos2::new(fs_rect.max.x, fs_rect.min.y),
                    Pos2::new(fs_rect.max.x + 16.0, fs_rect.max.y),
                );
                paint_horizontal_gradient(&shadow_painter, sh, Color32::from_black_alpha(shadow_alpha), Color32::TRANSPARENT);
            }
            FilmstripEdge::Bottom => {
                let sh = Rect::from_min_max(
                    Pos2::new(fs_rect.min.x, fs_rect.min.y - 16.0),
                    Pos2::new(fs_rect.max.x, fs_rect.min.y),
                );
                paint_bottom_gradient(&shadow_painter, sh, Color32::from_black_alpha(shadow_alpha));
            }
        }
    }

    let mut blocked = pointer_in_fs;

    // Clipped scope so sliding off-edge never bleeds outside the viewer area.
    ui.scope_builder(UiBuilder::new().max_rect(clip_rect), |ui| {
        ui.set_clip_rect(clip_rect);

        // Absorb pointer clicks on the filmstrip background so they never reach the photo canvas.
        if visible_rect.width() > 1.0 && visible_rect.height() > 1.0 {
            let bg_resp = ui.interact(visible_rect, ui.make_persistent_id(("filmstrip-bg-blocker", pane_id)), Sense::click());
            if bg_resp.hovered() || bg_resp.is_pointer_button_down_on() {
                blocked = true;
            }
        }

        let surface = if is_overlay {
            if st.extra.reduce_transparency {
                p.panel
            } else if p.dark {
                Color32::from_rgba_unmultiplied(0x1c, 0x1c, 0x20, (228.0 * slide_t.clamp(0.2, 1.0)) as u8)
            } else {
                Color32::from_rgba_unmultiplied(0xf0, 0xf0, 0xf4, (232.0 * slide_t.clamp(0.2, 1.0)) as u8)
            }
        } else {
            p.sidebar
        };
        ui.painter().rect_filled(fs_rect, CornerRadius::ZERO, surface);

        // Leave top clearance when Left filmstrip touches the window's top-left corner
        // (sidebar closed, not in Focus Mode — including Split View) so floating `[Sidebar][+]`
        // never overlaps filmstrip card #1.
        let touches_window_top_left = clip_rect.min.y <= 2.0 && clip_rect.min.x <= 2.0;
        let top_inset = if edge == FilmstripEdge::Left && !st.focus_mode && !st.sidebar && touches_window_top_left {
            34.0
        } else {
            0.0
        };

        // Split filmstrip into scroll run + compact controls bar at the far end.
        let (scroll_rect, controls_rect) = match edge {
            FilmstripEdge::Left => {
                let ctrl_h = 32.0;
                let split_y = (fs_rect.max.y - ctrl_h).max(fs_rect.min.y + top_inset);
                (
                    Rect::from_min_max(
                        Pos2::new(fs_rect.min.x, fs_rect.min.y + top_inset),
                        Pos2::new(fs_rect.max.x - 1.0, split_y),
                    ),
                    Rect::from_min_max(Pos2::new(fs_rect.min.x, split_y), Pos2::new(fs_rect.max.x - 1.0, fs_rect.max.y)),
                )
            }
            FilmstripEdge::Bottom => {
                let ctrl_w = 34.0;
                let split_x = (fs_rect.max.x - ctrl_w).max(fs_rect.min.x);
                (
                    Rect::from_min_max(Pos2::new(fs_rect.min.x, fs_rect.min.y + 1.0), Pos2::new(split_x, fs_rect.max.y)),
                    Rect::from_min_max(Pos2::new(split_x, fs_rect.min.y + 1.0), fs_rect.max),
                )
            }
        };

        let selection_changed = st.last_filmstrip_selected != f.selected_index;
        if selection_changed {
            st.last_filmstrip_selected = f.selected_index;
        }

        // Virtualized 4:3 filmstrip cards (preferring `edited_preview_tex` for the active edited item).
        let edited_preview = st.extra.edited_preview_tex;
        match edge {
            FilmstripEdge::Left => {
                paint_filmstrip_vertical(ui, scroll_rect, pane_id, p, st, f, edited_preview, selection_changed, out);
            }
            FilmstripEdge::Bottom => {
                paint_filmstrip_horizontal(ui, scroll_rect, pane_id, p, st, f, edited_preview, selection_changed, out);
            }
        }

        // Filmstrip Pin/Unpin & Edge-switch controls bar.
        let pin_tip = if st.filmstrip_pinned {
            f.tr.t("viewer-unpin-filmstrip")
        } else {
            f.tr.t("viewer-pin-filmstrip")
        };
        match edge {
            FilmstripEdge::Left => {
                ui.painter().hline(controls_rect.x_range(), controls_rect.min.y + 0.5, Stroke::new(1.0, p.hairline));
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(controls_rect.shrink2(Vec2::new(4.0, 2.0)))
                        .layout(Layout::left_to_right(Align::Center)),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if widgets::chrome_icon_button(ui, p, Icon::Pin, st.filmstrip_pinned, &pin_tip).clicked() {
                            st.filmstrip_pinned = !st.filmstrip_pinned;
                            if !st.filmstrip_pinned {
                                *pane_peeked = false;
                            }
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if widgets::chrome_icon_button(ui, p, Icon::Filmstrip, false, &f.tr.t("viewer-filmstrip-bottom"))
                                .clicked()
                            {
                                st.filmstrip_edge = FilmstripEdge::Bottom;
                            }
                        });
                    },
                );
            }
            FilmstripEdge::Bottom => {
                ui.painter().vline(controls_rect.min.x + 0.5, controls_rect.y_range(), Stroke::new(1.0, p.hairline));
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(controls_rect.shrink2(Vec2::new(2.0, 4.0)))
                        .layout(Layout::top_down(Align::Center)),
                    |ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        if widgets::chrome_icon_button(ui, p, Icon::Pin, st.filmstrip_pinned, &pin_tip).clicked() {
                            st.filmstrip_pinned = !st.filmstrip_pinned;
                            if !st.filmstrip_pinned {
                                *pane_peeked = false;
                            }
                        }
                        if widgets::chrome_icon_button(ui, p, Icon::Filmstrip, false, &f.tr.t("viewer-filmstrip-left"))
                            .clicked()
                        {
                            st.filmstrip_edge = FilmstripEdge::Left;
                        }
                    },
                );
            }
        }

        // Inner 5 px draggable resize handle + separator line.
        let handle_rect = match edge {
            FilmstripEdge::Left => Rect::from_min_max(
                Pos2::new(fs_rect.max.x - 3.0, fs_rect.min.y),
                Pos2::new(fs_rect.max.x + 2.0, fs_rect.max.y),
            ),
            FilmstripEdge::Bottom => Rect::from_min_max(
                Pos2::new(fs_rect.min.x, fs_rect.min.y - 2.0),
                Pos2::new(fs_rect.max.x, fs_rect.min.y + 3.0),
            ),
        };
        let handle_resp = ui.interact(handle_rect, ui.make_persistent_id(("filmstrip-resize", pane_id)), Sense::drag());
        let resize_cursor = match edge {
            FilmstripEdge::Left => CursorIcon::ResizeHorizontal,
            FilmstripEdge::Bottom => CursorIcon::ResizeVertical,
        };
        if handle_resp.hovered() || handle_resp.dragged() {
            ui.ctx().set_cursor_icon(resize_cursor);
            blocked = true;
        }
        *pane_resizing = handle_resp.dragged();
        if handle_resp.dragged() {
            let delta = handle_resp.drag_delta();
            match edge {
                FilmstripEdge::Left => {
                    st.filmstrip_left_width =
                        (st.filmstrip_left_width + delta.x).clamp(FILMSTRIP_LEFT_MIN, FILMSTRIP_LEFT_MAX);
                }
                FilmstripEdge::Bottom => {
                    st.filmstrip_bottom_height =
                        (st.filmstrip_bottom_height - delta.y).clamp(FILMSTRIP_BOTTOM_MIN, FILMSTRIP_BOTTOM_MAX);
                }
            }
        }

        let sep_hot = ui.ctx().animate_bool_with_time(
            ui.make_persistent_id(("filmstrip-sep-hover", pane_id)),
            handle_resp.hovered() || handle_resp.dragged(),
            0.12,
        );
        let base_sep = if is_overlay { p.pill_stroke } else { p.separator };
        let sep_color = lerp_color(base_sep, p.accent.gamma_multiply(0.80), sep_hot);
        let sep_w = 1.0 + 0.6 * sep_hot;
        match edge {
            FilmstripEdge::Left => {
                ui.painter().vline(fs_rect.max.x - 0.5, fs_rect.y_range(), Stroke::new(sep_w, sep_color));
            }
            FilmstripEdge::Bottom => {
                ui.painter().hline(fs_rect.x_range(), fs_rect.min.y + 0.5, Stroke::new(sep_w, sep_color));
            }
        }
    });

    blocked
}

#[allow(clippy::too_many_arguments)]
fn paint_filmstrip_vertical(
    ui: &mut Ui,
    rect: Rect,
    pane_id: u64,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    edited_preview_tex: Option<(i64, egui::TextureId, [u32; 2])>,
    selection_changed: bool,
    out: &mut Output,
) {
    let v_pad = 10.0;
    let gap = 8.0;
    let card_w = (rect.width() - 20.0).max(40.0);
    let card_h = (card_w * 0.75).round().max(30.0);
    let h_pad = ((rect.width() - card_w) * 0.5).max(4.0);
    let stride = card_h + gap;
    let total_h = v_pad * 2.0 + (f.items.len() as f32) * stride - if f.items.is_empty() { 0.0 } else { gap };

    ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
        egui::ScrollArea::vertical()
            .id_salt(("filmstrip-vertical-scroll", pane_id))
            .scroll_source(
                egui::scroll_area::ScrollSource::SCROLL_BAR | egui::scroll_area::ScrollSource::MOUSE_WHEEL,
            )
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
                    paint_filmstrip_card(
                        ui,
                        p,
                        card_rect,
                        idx,
                        item,
                        f.selected_index == Some(idx),
                        edited_preview_tex,
                        &mut st.filmstrip_drag_keys,
                        f,
                        out,
                    );
                }
            });
    });
}

#[allow(clippy::too_many_arguments)]
fn paint_filmstrip_horizontal(
    ui: &mut Ui,
    rect: Rect,
    pane_id: u64,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    edited_preview_tex: Option<(i64, egui::TextureId, [u32; 2])>,
    selection_changed: bool,
    out: &mut Output,
) {
    let h_pad = 10.0;
    let gap = 8.0;
    let card_h = (rect.height() - 20.0).max(34.0);
    let card_w = (card_h * 4.0 / 3.0).round().max(45.0);
    let v_pad = ((rect.height() - card_h) * 0.5).max(4.0);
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
            .id_salt(("filmstrip-horizontal-scroll", pane_id))
            .scroll_source(
                egui::scroll_area::ScrollSource::SCROLL_BAR | egui::scroll_area::ScrollSource::MOUSE_WHEEL,
            )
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
                    paint_filmstrip_card(
                        ui,
                        p,
                        card_rect,
                        idx,
                        item,
                        f.selected_index == Some(idx),
                        edited_preview_tex,
                        &mut st.filmstrip_drag_keys,
                        f,
                        out,
                    );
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
    edited_preview_tex: Option<(i64, egui::TextureId, [u32; 2])>,
    filmstrip_drag_keys: &mut Vec<i64>,
    f: &Frame<'_>,
    out: &mut Output,
) {
    let id = ui.make_persistent_id(("filmstrip-card", item.key, idx));
    let mut resp = ui.interact(rect, id, Sense::click_and_drag());
    let name = item.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();

    if resp.clicked() {
        out.actions.push(Action::SelectFilmstripIndex(idx));
    }

    // Filmstrip tile drag initiation (> 6 pt threshold) for Workspace drop zones & tear-off.
    let drag_origin_id = id.with("drag-origin");
    if resp.drag_started() {
        let origin = ui
            .ctx()
            .input(|i| i.pointer.press_origin())
            .or_else(|| resp.interact_pointer_pos());
        if let Some(pos) = origin {
            ui.ctx().data_mut(|d| d.insert_temp(drag_origin_id, pos));
        }
    }
    if resp.dragged() {
        let origin = ui
            .ctx()
            .data(|d| d.get_temp::<Pos2>(drag_origin_id))
            .or_else(|| ui.ctx().input(|i| i.pointer.press_origin()));
        let cur = resp
            .interact_pointer_pos()
            .or_else(|| ui.ctx().input(|i| i.pointer.latest_pos()));
        if let (Some(start), Some(cur_pos)) = (origin, cur)
            && cur_pos.distance(start) > 6.0
        {
            *filmstrip_drag_keys = vec![item.key];
        }
    } else if !ui.ctx().input(|i| i.pointer.any_down()) {
        ui.ctx().data_mut(|d| d.remove_temp::<Pos2>(drag_origin_id));
    }

    // Full filmstrip card context menu.
    ctx_menu::context_menu(&resp, p, |ui| {
        if ctx_menu::item(ui, Lucide::AppWindowPlus, f.tr.t("sidebar-open-new-tab")).clicked() {
            out.actions.push(Action::OpenItemInNewTab(item.key));
            ui.close();
        }
        if ctx_menu::item(ui, Lucide::Columns2, f.tr.t("sidebar-open-split")).clicked() {
            out.actions.push(Action::OpenItemInSplit(item.key));
            ui.close();
        }
        if ctx_menu::item(ui, Lucide::AppWindowMac, f.tr.t("ctx-open-new-window")).clicked() {
            out.actions.push(Action::OpenItemInNewWindow(item.key));
            ui.close();
        }
        ctx_menu::separator(ui);
        if ctx_menu::item(ui, Lucide::FolderSearch, f.tr.t("sidebar-reveal")).clicked() {
            out.actions.push(Action::Reveal(item.path.clone()));
            ui.close();
        }
        ctx_menu::separator(ui);
        ctx_menu::submenu(ui, Lucide::Star, f.tr.t("cmd-item-rate"), |ui| {
            let cur_rating = item.rating.unwrap_or(0);
            if ctx_menu::check(ui, f.tr.t("filter-rating-unrated"), cur_rating == 0).clicked() {
                if !active {
                    out.actions.push(Action::SelectFilmstripIndex(idx));
                }
                out.actions.push(Action::SetRating(0));
                ui.close();
            }
            for stars in 1u8..=5 {
                let label = "★".repeat(usize::from(stars));
                if ctx_menu::check(ui, label, cur_rating == stars).clicked() {
                    if !active {
                        out.actions.push(Action::SelectFilmstripIndex(idx));
                    }
                    out.actions.push(Action::SetRating(stars));
                    ui.close();
                }
            }
        });
        if ctx_menu::item(ui, Lucide::Ban, f.tr.t("ctx-reject")).clicked() {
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
        if ctx_menu::item(ui, if item.is_binned { Lucide::Undo2 } else { Lucide::Trash }, bin_label).clicked() {
            if !active {
                out.actions.push(Action::SelectFilmstripIndex(idx));
            }
            out.actions.push(Action::ToggleBin);
            ui.close();
        }
        ctx_menu::separator(ui);
        if ctx_menu::item(ui, Lucide::CopyPlus, f.tr.t("ctx-create-copy")).clicked() {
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
    let hover_t = ui.ctx().animate_bool_with_time(id.with("card-hover"), hovered, 0.11);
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

    // Prefer live `st.extra.edited_preview_tex` for the active edited item when matching `item.key`.
    let resolved_thumb: Option<(egui::TextureId, Option<[u32; 2]>)> = match edited_preview_tex {
        Some((ekey, etex, esize)) if ekey == item.key => Some((etex, Some(esize))),
        _ => f
            .filmstrip_thumbs
            .get(&item.key)
            .copied()
            .map(|tex| (tex, f.filmstrip_thumb_sizes.get(&item.key).copied())),
    };

    if let Some((tex_id, tex_size)) = resolved_thumb {
        // Aspect-fit real thumbnail with crisp 4 px corner rounding.
        let inner = rect.shrink(1.5);
        let box_aspect = inner.width() / inner.height().max(1.0);
        let img_aspect = match tex_size {
            Some([tw, th]) if tw > 0 && th > 0 => tw as f32 / th as f32,
            _ => match item.pixel_size {
                Some((w, h)) if w > 0 && h > 0 => {
                    let rotated = matches!(item.orientation, Some(5..=8));
                    if rotated { h as f32 / w as f32 } else { w as f32 / h as f32 }
                }
                _ => box_aspect,
            },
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

    // Border: crisp 2 px accent when active, smoothly animated hover rim otherwise.
    if active {
        painter.rect_stroke(rect, radius, Stroke::new(2.0, p.accent), StrokeKind::Inside);
    } else {
        let rim = lerp_color(p.hairline, p.pill_stroke, hover_t);
        painter.rect_stroke(rect, radius, Stroke::new(1.0 + 0.35 * hover_t, rim), StrokeKind::Inside);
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

fn paint_horizontal_gradient(painter: &egui::Painter, rect: Rect, left_color: Color32, right_color: Color32) {
    let mut mesh = Mesh::default();
    mesh.vertices.push(Vertex { pos: rect.left_top(), uv: egui::epaint::WHITE_UV, color: left_color });
    mesh.vertices.push(Vertex { pos: rect.right_top(), uv: egui::epaint::WHITE_UV, color: right_color });
    mesh.vertices.push(Vertex { pos: rect.right_bottom(), uv: egui::epaint::WHITE_UV, color: right_color });
    mesh.vertices.push(Vertex { pos: rect.left_bottom(), uv: egui::epaint::WHITE_UV, color: left_color });
    mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
    painter.add(Shape::mesh(mesh));
}

// ---- Serene Floating Bottom Pill & Focus Pill ------------------------------

fn paint_floating_capsule_shell(
    ui: &Ui,
    rect: Rect,
    is_light_surround: bool,
    opacity: f32,
    interactive_press: f32,
    out: &mut Output,
) {
    widgets::paint_glass_pill_shell(
        ui.painter(),
        out,
        rect,
        ui.ctx().pixels_per_point(),
        is_light_surround,
        interactive_press,
        0.0,
        opacity,
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_floating_focus_pill(
    ui: &mut Ui,
    photo: Rect,
    pane_id: u64,
    is_multi_view: bool,
    multi_items: &[SessionItem],
    st: &WindowUi,
    chrome_alpha: f32,
    p: &Palette,
    f: &Frame<'_>,
    out: &mut Output,
) -> bool {
    let max_pill_w = (photo.width() - 28.0).max(0.0);
    if max_pill_w < 120.0 {
        return false;
    }

    let is_light = f.surround_bg.is_light();
    let glass_p = hud_glass_palette(p, f.surround_bg);
    let name = if is_multi_view {
        f.tr.count("viewer-multi-selected", multi_items.len())
    } else {
        f.selected_item
            .and_then(|it| it.path.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let counter_str = if is_multi_view {
        None
    } else {
        f.selected_index.map(|idx| format!("{} / {}", idx + 1, f.total_items))
    };
    let exit_label = format!("{}  ⇧F", f.tr.t("viewer-exit-focus"));
    let is_video = !is_multi_view && f.video_playing.is_some();

    let exit_w = ui
        .painter()
        .layout_no_wrap(exit_label.clone(), FontId::new(10.5, semibold()), glass_p.accent)
        .size()
        .x
        + 14.0;
    let counter_w = counter_str.as_deref().map_or(0.0, |c| {
        ui.painter()
            .layout_no_wrap(c.to_owned(), FontId::new(11.0, FontFamily::Monospace), glass_p.secondary)
            .size()
            .x
    });
    let show_inspector_btn = !st.inspector && !st.inspector_peeked;
    let video_w = if is_video { 5.0 + 6.0 + 28.0 + 6.0 + 28.0 } else { 0.0 };
    let right_fixed = 5.0 + 6.0 + if show_inspector_btn { 28.0 + 6.0 } else { 0.0 } + exit_w;
    let show_name = !name.is_empty() && max_pill_w >= (24.0 + counter_w + video_w + right_fixed + 72.0);
    let name_max_w = if show_name {
        (max_pill_w - 24.0 - counter_w - video_w - right_fixed - 18.0).clamp(56.0, 180.0)
    } else {
        0.0
    };
    let name_w = if show_name {
        ui.painter()
            .layout_no_wrap(name.clone(), FontId::new(11.5, FontFamily::Proportional), glass_p.text)
            .size()
            .x
            .min(name_max_w)
    } else {
        0.0
    };

    let gap = 6.0;
    let mut content_w = 0.0f32;
    let mut add_item = |w: f32| {
        if w > 0.0 {
            if content_w > 0.0 {
                content_w += gap;
            }
            content_w += w;
        }
    };
    add_item(name_w);
    add_item(counter_w);
    if is_video {
        add_item(5.0);
        add_item(28.0);
        add_item(28.0);
    }
    add_item(5.0);
    if show_inspector_btn {
        add_item(28.0);
    }
    add_item(exit_w);

    let pill_w = (content_w + 22.0).min(max_pill_w);
    let pill_h = FOCUS_PILL_HEIGHT;
    let pill_rect = Rect::from_center_size(
        Pos2::new(photo.center().x, photo.max.y - FLOATING_PILL_BOTTOM_MARGIN - pill_h * 0.5),
        Vec2::new(pill_w, pill_h),
    );

    let pointer_in_pill = ui.ctx().input(|i| i.pointer.hover_pos()).is_some_and(|pos| pill_rect.contains(pos));
    let mut blocked = pointer_in_pill;

    ui.scope_builder(UiBuilder::new().max_rect(pill_rect), |ui| {
        ui.multiply_opacity(chrome_alpha);
        ui.set_clip_rect(photo);

        let bg_resp = ui.interact(pill_rect, ui.make_persistent_id(("viewer-focus-pill-bg", pane_id)), Sense::click());
        if bg_resp.hovered() || bg_resp.is_pointer_button_down_on() {
            blocked = true;
        }

        paint_floating_capsule_shell(ui, pill_rect, is_light, chrome_alpha, 0.0, out);

        let inner = pill_rect.shrink2(Vec2::new(11.0, 2.0));
        ui.scope_builder(UiBuilder::new().max_rect(inner).layout(Layout::left_to_right(Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = gap;

            if show_name {
                paint_truncated_inline_label(
                    ui,
                    &name,
                    name_max_w,
                    FontId::new(11.5, FontFamily::Proportional),
                    glass_p.text,
                );
            }
            if let Some(counter) = counter_str {
                ui.label(
                    RichText::new(counter)
                        .font(FontId::new(11.0, FontFamily::Monospace))
                        .color(glass_p.secondary),
                );
            }

            if !is_multi_view && let Some(playing) = f.video_playing {
                paint_vertical_hairline(ui, &glass_p, 14.0);
                let play_icon = if playing { Icon::Pause } else { Icon::Play };
                if widgets::chrome_icon_button(ui, &glass_p, play_icon, playing, &f.tr.t("cmd-video-toggle-play"))
                    .clicked()
                {
                    out.actions.push(Action::VideoTogglePlay);
                }
                let vol_icon = if f.video_muted || f.video_volume <= 0.001 { Icon::Mute } else { Icon::Volume };
                if widgets::chrome_icon_button(ui, &glass_p, vol_icon, f.video_muted, &f.tr.t("viewer-mute"))
                    .clicked()
                {
                    out.actions.push(Action::VideoToggleMute);
                }
            }

            paint_vertical_hairline(ui, &glass_p, 14.0);

            if show_inspector_btn
                && widgets::chrome_icon_button(
                    ui,
                    &glass_p,
                    Icon::Inspector,
                    st.inspector,
                    &f.tr.t("toolbar-inspector-tip"),
                )
                .clicked()
            {
                out.actions.push(cmd(catalog::VIEW_TOGGLE_INSPECTOR));
            }

            if paint_glass_micro_pill(ui, &glass_p, &exit_label, true).clicked() {
                out.actions.push(Action::ToggleFocusMode);
            }
        });
    });

    blocked
}

#[allow(clippy::too_many_arguments)]
fn paint_floating_bottom_pill(
    ui: &mut Ui,
    photo: Rect,
    pane_id: u64,
    is_linked_to_grid: bool,
    is_multi_view: bool,
    bottom_overlay_lift: f32,
    pane_peeked: &mut bool,
    st: &mut WindowUi,
    chrome_alpha: f32,
    p: &Palette,
    f: &Frame<'_>,
    out: &mut Output,
) -> bool {
    let max_pill_w = (photo.width() - 28.0).max(0.0);
    if max_pill_w < 120.0 {
        return false;
    }

    let is_light = f.surround_bg.is_light();
    let glass_p = hud_glass_palette(p, f.surround_bg);
    let is_video = !is_multi_view && f.video_playing.is_some();
    let has_edit = !is_multi_view
        && (f.selected_item.is_some_and(|it| it.has_edit)
            || f.recipe.is_some_and(|r| !r.is_visually_neutral()));
    let show_filmstrip_pin = !is_linked_to_grid && !f.items.is_empty();
    let show_zoom = !is_multi_view;

    let zoom_text = match f.viewer_zoom_pct {
        Some(100) => f.tr.t("viewer-zoom-actual"),
        Some(pct) => format!("{pct}%"),
        None => f.tr.t("viewer-fit"),
    };
    let zoom_w = if show_zoom {
        (ui.painter()
            .layout_no_wrap(zoom_text.clone(), FontId::new(11.0, FontFamily::Monospace), glass_p.secondary)
            .size()
            .x
            + 14.0)
            .max(40.0)
    } else {
        0.0
    };

    let compact_overflow = max_pill_w < 460.0;
    let show_inline_secondary = !compact_overflow || max_pill_w >= 300.0;
    let show_inline_log = is_video && !compact_overflow;

    let show_video_step_shuttle = is_video && !compact_overflow;
    let shuttle_rate = st.extra.video_shuttle_rate;
    let shuttle_label = if shuttle_rate.abs() < 0.05 {
        "1×".to_owned()
    } else {
        format!("{shuttle_rate:.0}×")
    };
    let shuttle_w = if show_video_step_shuttle {
        (ui
            .painter()
            .layout_no_wrap(shuttle_label.clone(), FontId::new(10.5, semibold()), glass_p.text)
            .size()
            .x
            + 12.0)
            .max(28.0)
    } else {
        0.0
    };

    let show_scrub = is_video
        && !compact_overflow
        && f.video_time.is_some_and(|(_, dur)| dur > 0.05)
        && max_pill_w >= 520.0;
    let scrub_w = if show_scrub { (max_pill_w * 0.16).clamp(64.0, 128.0) } else { 0.0 };
    let timecode_str = if show_scrub {
        f.video_time.map(|(pos, dur)| format!("{} / {}", format_mm_ss(pos), format_mm_ss(dur)))
    } else {
        None
    };
    let timecode_w = timecode_str.as_deref().map_or(0.0, |tc| {
        ui.painter()
            .layout_no_wrap(tc.to_owned(), FontId::new(11.0, FontFamily::Monospace), glass_p.secondary)
            .size()
            .x
    });
    let show_volume_slider = is_video && !compact_overflow && max_pill_w >= 680.0;
    let log_text = match f.log_label {
        Some(lbl) => format!("LOG · {lbl}"),
        None => "LOG".to_owned(),
    };
    let log_w = if show_inline_log {
        ui.painter()
            .layout_no_wrap(log_text.clone(), FontId::new(10.5, semibold()), glass_p.text)
            .size()
            .x
            + 12.0
    } else {
        0.0
    };

    let show_compare = !is_multi_view && !compact_overflow && (has_edit || f.compare != CompareChoice::Off);
    let compare_w = if show_compare { measure_compare_pill_width(ui, &glass_p, f) } else { 0.0 };
    let show_diag = !is_multi_view && !is_video && !compact_overflow;
    let diag_w = if show_diag { 24.0 + 4.0 + 24.0 + 4.0 + 44.0 } else { 0.0 };
    let overflow_w = if compact_overflow {
        ui.painter()
            .layout_no_wrap("•••".to_owned(), FontId::new(10.5, semibold()), glass_p.secondary)
            .size()
            .x
            + 12.0
    } else {
        0.0
    };

    let gap = 6.0;
    let mut content_w = 0.0f32;
    let mut add_item = |w: f32| {
        if w > 0.0 {
            if content_w > 0.0 {
                content_w += gap;
            }
            content_w += w;
        }
    };

    if is_video {
        if show_video_step_shuttle {
            add_item(22.0); // `<` prev frame
        }
        add_item(28.0); // play/pause
        if show_video_step_shuttle {
            add_item(22.0); // `>` next frame
            add_item(shuttle_w); // J/K/L shuttle speed pill
        }
        if show_scrub {
            add_item(scrub_w);
            add_item(timecode_w);
        }
        add_item(28.0); // mute
        if show_volume_slider {
            add_item(52.0);
        }
        if show_inline_log {
            add_item(log_w);
        }
        add_item(5.0); // hairline
    }
    if show_compare {
        add_item(compare_w);
        add_item(5.0); // hairline
    }
    if show_diag {
        add_item(diag_w);
        add_item(5.0); // hairline
    }
    if show_inline_secondary {
        add_item(26.0); // surround bg swatch
        if show_filmstrip_pin {
            add_item(28.0); // filmstrip pin toggle
        }
        add_item(28.0); // focus mode
    }
    if compact_overflow {
        add_item(overflow_w); // `•••` overflow menu
    }
    if show_zoom {
        add_item(5.0); // hairline
        add_item(zoom_w);
    }

    let pill_w = (content_w + 22.0).min(max_pill_w);
    let pill_h = FLOATING_PILL_HEIGHT;
    let center_y = (photo.max.y - FLOATING_PILL_BOTTOM_MARGIN - bottom_overlay_lift - pill_h * 0.5)
        .max(photo.min.y + 44.0);
    let pill_rect = Rect::from_center_size(Pos2::new(photo.center().x, center_y), Vec2::new(pill_w, pill_h));

    let pointer_in_pill = ui.ctx().input(|i| i.pointer.hover_pos()).is_some_and(|pos| pill_rect.contains(pos));
    let mut blocked = pointer_in_pill;

    ui.scope_builder(UiBuilder::new().max_rect(pill_rect), |ui| {
        ui.multiply_opacity(chrome_alpha);
        ui.set_clip_rect(photo);

        let bg_resp = ui.interact(pill_rect, ui.make_persistent_id(("viewer-bottom-pill-bg", pane_id)), Sense::click());
        if bg_resp.hovered() || bg_resp.is_pointer_button_down_on() {
            blocked = true;
        }

        paint_floating_capsule_shell(ui, pill_rect, is_light, chrome_alpha, 0.0, out);

        let inner = pill_rect.shrink2(Vec2::new(11.0, 2.0));
        ui.scope_builder(UiBuilder::new().max_rect(inner).layout(Layout::left_to_right(Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = gap;

            // Video transport (ONLY when single-image video): `<`, Play/Pause, `>`, J/K/L Shuttle, Scrub, Volume, LOG.
            if is_video && let Some(playing) = f.video_playing {
                if show_video_step_shuttle
                    && paint_glass_micro_pill(ui, &glass_p, "<", false)
                        .on_hover_text("Previous frame (<)")
                        .clicked()
                {
                    out.actions.push(Action::VideoStepFrames(-1));
                }

                let play_icon = if playing { Icon::Pause } else { Icon::Play };
                if widgets::chrome_icon_button(ui, &glass_p, play_icon, playing, &f.tr.t("cmd-video-toggle-play"))
                    .clicked()
                {
                    out.actions.push(Action::VideoTogglePlay);
                }

                if show_video_step_shuttle {
                    if paint_glass_micro_pill(ui, &glass_p, ">", false)
                        .on_hover_text("Next frame (>)")
                        .clicked()
                    {
                        out.actions.push(Action::VideoStepFrames(1));
                    }
                    let shuttle_active = (shuttle_rate - 1.0).abs() > 0.05 && shuttle_rate.abs() > 0.05;
                    if paint_glass_micro_pill(ui, &glass_p, &shuttle_label, shuttle_active)
                        .on_hover_text("Shuttle speed (J / K / L, -8×..+8×)")
                        .clicked()
                    {
                        let next_rate = next_shuttle_forward(shuttle_rate);
                        st.extra.video_shuttle_rate = next_rate;
                        out.actions.push(Action::VideoShuttle(next_rate));
                    }
                }

                if show_scrub
                    && let Some((pos_s, dur_s)) = f.video_time
                    && dur_s > 0.05
                {
                    if let Some(seek_to) = paint_video_scrub_bar(ui, &glass_p, pos_s, dur_s, scrub_w) {
                        out.actions.push(Action::VideoSeek(seek_to));
                    }
                    if let Some(tc) = &timecode_str {
                        ui.label(
                            RichText::new(tc)
                                .font(FontId::new(11.0, FontFamily::Monospace))
                                .color(glass_p.secondary),
                        );
                    }
                }

                let vol_icon = if f.video_muted || f.video_volume <= 0.001 { Icon::Mute } else { Icon::Volume };
                if widgets::chrome_icon_button(ui, &glass_p, vol_icon, f.video_muted, &f.tr.t("viewer-mute"))
                    .clicked()
                {
                    out.actions.push(Action::VideoToggleMute);
                }

                if show_volume_slider {
                    let effective_vol = if f.video_muted { 0.0 } else { f.video_volume };
                    if let Some(next_vol) = paint_volume_slider(ui, &glass_p, effective_vol, 52.0, &f.tr.t("viewer-volume"))
                    {
                        out.actions.push(Action::VideoSetVolume(next_vol));
                    }
                }

                if show_inline_log
                    && paint_glass_micro_pill(ui, &glass_p, &log_text, f.log_label.is_some())
                        .on_hover_text(f.tr.t("cmd-view-cycle-log"))
                        .clicked()
                {
                    out.actions.push(Action::CycleLogProfile);
                }

                paint_vertical_hairline(ui, &glass_p, 14.0);
            }

            // Compare pill (`Off | Side | Wipe | Before`) ONLY when edited or active.
            if show_compare {
                paint_compare_pill(ui, &glass_p, f, out);
                paint_vertical_hairline(ui, &glass_p, 14.0);
            }

            // Diagnostics quick toggles (`P` Focus Peaking, `W` Clipping, `Loupe`).
            if show_diag {
                let mut next_diag = st.diagnostics;
                let mut diag_changed = false;
                if paint_glass_micro_pill(ui, &glass_p, "P", st.diagnostics.focus_peaking)
                    .on_hover_text("Focus Peaking (P)")
                    .clicked()
                {
                    next_diag.focus_peaking = !next_diag.focus_peaking;
                    diag_changed = true;
                }
                if paint_glass_micro_pill(ui, &glass_p, "W", st.diagnostics.clipping_warnings)
                    .on_hover_text("Shadow & Highlight Clipping (W)")
                    .clicked()
                {
                    next_diag.clipping_warnings = !next_diag.clipping_warnings;
                    diag_changed = true;
                }
                if paint_glass_micro_pill(ui, &glass_p, "Loupe", st.diagnostics.loupe_100)
                    .on_hover_text("100% Inspection Loupe")
                    .clicked()
                {
                    next_diag.loupe_100 = !next_diag.loupe_100;
                    diag_changed = true;
                }
                if diag_changed {
                    st.diagnostics = next_diag;
                    out.actions.push(Action::SetDiagnostics(next_diag));
                }
                paint_vertical_hairline(ui, &glass_p, 14.0);
            }

            if show_inline_secondary {
                // Surround Background 5-step neutral picker (`Black / Dark / MidGrey / LightGrey / White`).
                let next_bg = next_surround_bg(f.surround_bg);
                let bg_tip = format!("{}: {}", f.tr.t("viewer-bg"), surround_bg_label(f, f.surround_bg));
                let bg_btn = paint_surround_bg_button(ui, &glass_p, f.surround_bg, &bg_tip);
                if bg_btn.clicked() {
                    out.actions.push(Action::SetSurroundBg(next_bg));
                }
                ctx_menu::context_menu(&bg_btn, &glass_p, |ui| {
                    for choice in SurroundBg::ALL {
                        let lbl = surround_bg_label(f, choice);
                        if ctx_menu::check(ui, lbl, f.surround_bg == choice).clicked() {
                            out.actions.push(Action::SetSurroundBg(choice));
                            ui.close();
                        }
                    }
                });

                // Filmstrip Pin toggle (shows active when `st.filmstrip_pinned`).
                if show_filmstrip_pin {
                    let pin_tip = if st.filmstrip_pinned {
                        f.tr.t("viewer-unpin-filmstrip")
                    } else {
                        f.tr.t("viewer-pin-filmstrip")
                    };
                    if widgets::chrome_icon_button(ui, &glass_p, Icon::Filmstrip, st.filmstrip_pinned, &pin_tip).clicked() {
                        st.filmstrip_pinned = !st.filmstrip_pinned;
                        if !st.filmstrip_pinned {
                            *pane_peeked = false;
                        }
                    }
                }

                // Focus Mode (`⇧F`).
                if widgets::chrome_icon_button(
                    ui,
                    &glass_p,
                    Icon::Focus,
                    st.focus_mode,
                    &format!("{} (⇧F)", f.tr.t("viewer-focus")),
                )
                .clicked()
                {
                    out.actions.push(Action::ToggleFocusMode);
                }
            }

            // Compact overflow `•••` menu when Viewer bottom pill narrows below 460 px.
            if compact_overflow {
                let any_overflow_active = f.compare != CompareChoice::Off
                    || st.diagnostics.focus_peaking
                    || st.diagnostics.clipping_warnings
                    || st.diagnostics.loupe_100
                    || (is_video && f.log_label.is_some());
                let overflow_btn = paint_glass_micro_pill(ui, &glass_p, "•••", any_overflow_active)
                    .on_hover_text(f.tr.t("viewer-more-controls"));
                egui::Popup::menu(&overflow_btn)
                    .id(ui.make_persistent_id(("viewer-bottom-overflow-menu", pane_id)))
                    .style(design::macos_menu_style(p))
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| {
                        ui.set_min_width(188.0);
                        let mut needs_sep = false;

                        if !is_multi_view && (has_edit || f.compare != CompareChoice::Off) {
                            let cmp_items = [
                                (f.tr.t("viewer-compare-off"), matches!(f.compare, CompareChoice::Off), CompareChoice::Off),
                                (f.tr.t("viewer-compare-side-by-side"), matches!(f.compare, CompareChoice::SideBySide), CompareChoice::SideBySide),
                                (f.tr.t("viewer-compare-split-wipe"), matches!(f.compare, CompareChoice::Split(_)), CompareChoice::Split(0.5)),
                                (f.tr.t("viewer-before"), matches!(f.compare, CompareChoice::Before), CompareChoice::Before),
                            ];
                            for (lbl, active, choice) in cmp_items {
                                if ctx_menu::check(ui, lbl, active).clicked() {
                                    out.actions.push(Action::SetCompare(choice));
                                    ui.close();
                                }
                            }
                            needs_sep = true;
                        }

                        if !is_multi_view && !is_video {
                            if needs_sep {
                                design::menu_separator(ui, p);
                            }
                            let mut next_diag = st.diagnostics;
                            let mut diag_changed = false;
                            if ctx_menu::check(ui, f.tr.t("viewer-focus-peaking-shortcut"), st.diagnostics.focus_peaking).clicked() {
                                next_diag.focus_peaking = !next_diag.focus_peaking;
                                diag_changed = true;
                            }
                            if ctx_menu::check(ui, f.tr.t("viewer-clipping-warnings-shortcut"), st.diagnostics.clipping_warnings).clicked() {
                                next_diag.clipping_warnings = !next_diag.clipping_warnings;
                                diag_changed = true;
                            }
                            if ctx_menu::check(ui, f.tr.t("viewer-inspection-loupe"), st.diagnostics.loupe_100).clicked() {
                                next_diag.loupe_100 = !next_diag.loupe_100;
                                diag_changed = true;
                            }
                            if diag_changed {
                                st.diagnostics = next_diag;
                                out.actions.push(Action::SetDiagnostics(next_diag));
                                ui.close();
                            }
                            needs_sep = true;
                        } else if is_video {
                            if needs_sep {
                                design::menu_separator(ui, p);
                            }
                            if ctx_menu::plain(ui, f.tr.t("viewer-prev-frame-shortcut")).clicked() {
                                out.actions.push(Action::VideoStepFrames(-1));
                                ui.close();
                            }
                            if ctx_menu::plain(ui, f.tr.t("viewer-next-frame-shortcut")).clicked() {
                                out.actions.push(Action::VideoStepFrames(1));
                                ui.close();
                            }
                            if ctx_menu::check(ui, &log_text, f.log_label.is_some()).clicked() {
                                out.actions.push(Action::CycleLogProfile);
                                ui.close();
                            }
                            needs_sep = true;
                        }

                        if !show_inline_secondary {
                            if needs_sep {
                                design::menu_separator(ui, p);
                            }
                            for choice in SurroundBg::ALL {
                                let lbl = format!("{}: {}", f.tr.t("viewer-bg"), surround_bg_label(f, choice));
                                if ctx_menu::check(ui, lbl, f.surround_bg == choice).clicked() {
                                    out.actions.push(Action::SetSurroundBg(choice));
                                    ui.close();
                                }
                            }
                            if show_filmstrip_pin {
                                design::menu_separator(ui, p);
                                let pin_lbl = if st.filmstrip_pinned {
                                    f.tr.t("viewer-unpin-filmstrip")
                                } else {
                                    f.tr.t("viewer-pin-filmstrip")
                                };
                                if ctx_menu::check(ui, pin_lbl, st.filmstrip_pinned).clicked() {
                                    st.filmstrip_pinned = !st.filmstrip_pinned;
                                    if !st.filmstrip_pinned {
                                        *pane_peeked = false;
                                    }
                                    ui.close();
                                }
                            }
                            if ctx_menu::check(ui, format!("{} (⇧F)", f.tr.t("viewer-focus")), st.focus_mode).clicked() {
                                out.actions.push(Action::ToggleFocusMode);
                                ui.close();
                            }
                        }
                    });
            }

            if show_zoom {
                paint_vertical_hairline(ui, &glass_p, 14.0);

                // Zoom badge (`Fit` / `100%`).
                if paint_zoom_badge(
                    ui,
                    &glass_p,
                    &zoom_text,
                    f.viewer_zoom_pct.is_some(),
                    &f.tr.t("cmd-view-zoom-toggle"),
                )
                .clicked()
                {
                    if f.viewer_zoom_pct.is_some() {
                        out.actions.push(Action::ViewerSetFit);
                    } else {
                        out.actions.push(Action::ViewerSetActual);
                    }
                }
            }
        });
    });

    blocked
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

        let hot = ui.ctx().animate_bool_with_time(resp.id.with("vol-hot"), resp.hovered() || resp.dragged(), 0.10);
        let r = thumb_r + 0.7 * hot;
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

        let hot = ui.ctx().animate_bool_with_time(resp.id.with("scrub-hot"), resp.hovered() || resp.dragged(), 0.10);
        let r = 4.4 + 1.1 * hot;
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

fn next_shuttle_forward(cur: f32) -> f32 {
    if !(1.0..8.0).contains(&cur) {
        1.0
    } else if cur < 2.0 {
        2.0
    } else if cur < 4.0 {
        4.0
    } else {
        8.0
    }
}

fn measure_compare_pill_width(ui: &Ui, p: &Palette, f: &Frame<'_>) -> f32 {
    let labels = [
        (matches!(f.compare, CompareChoice::Off), f.tr.t("viewer-compare-off")),
        (matches!(f.compare, CompareChoice::SideBySide), "Side".to_owned()),
        (matches!(f.compare, CompareChoice::Split(_)), "Wipe".to_owned()),
        (matches!(f.compare, CompareChoice::Before), f.tr.t("viewer-before")),
    ];
    let mut sum = 0.0f32;
    for (active, lbl) in labels {
        let font = if active { FontId::new(11.0, semibold()) } else { FontId::new(11.0, FontFamily::Proportional) };
        sum += ui.painter().layout_no_wrap(lbl, font, p.text).size().x + 12.0;
    }
    4.0 + sum + 6.0
}

fn paint_compare_pill(ui: &mut Ui, p: &Palette, f: &Frame<'_>, out: &mut Output) {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum CmpSeg {
        Off,
        SideBySide,
        Wipe,
        Before,
    }

    let current = match f.compare {
        CompareChoice::Off => CmpSeg::Off,
        CompareChoice::SideBySide => CmpSeg::SideBySide,
        CompareChoice::Split(_) => CmpSeg::Wipe,
        CompareChoice::Before => CmpSeg::Before,
    };

    let labels = [
        (CmpSeg::Off, f.tr.t("viewer-compare-off")),
        (CmpSeg::SideBySide, "Side".to_owned()),
        (CmpSeg::Wipe, "Wipe".to_owned()),
        (CmpSeg::Before, f.tr.t("viewer-before")),
    ];

    let outer_pad = 2.0;
    let seg_h = 18.0;
    let total_h = seg_h + outer_pad * 2.0;
    let mut widths = [0.0f32; 4];
    let mut galleys = Vec::with_capacity(4);

    for (i, (seg, lbl)) in labels.iter().enumerate() {
        let active = *seg == current;
        let font = if active { FontId::new(11.0, semibold()) } else { FontId::new(11.0, FontFamily::Proportional) };
        let col = if active { p.text } else { p.secondary };
        let g = ui.painter().layout_no_wrap(lbl.clone(), font, col);
        widths[i] = g.size().x + 12.0;
        galleys.push(g);
    }

    let total_w = outer_pad * 2.0 + widths.iter().sum::<f32>() + 6.0;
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
                CmpSeg::SideBySide => CompareChoice::SideBySide,
                CmpSeg::Wipe => CompareChoice::Split(0.5),
                CmpSeg::Before => CompareChoice::Before,
            };
            out.actions.push(Action::SetCompare(next));
        }

        if ui.is_rect_visible(seg_rect) {
            let hover_t = ui.ctx().animate_bool_with_time(resp.id.with("cmp-hov"), resp.hovered(), 0.11);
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
            } else if hover_t > 0.01 {
                ui.painter().rect_filled(seg_rect, seg_r, p.hover.gamma_multiply(hover_t));
            }
            let fg = if active && *seg != CmpSeg::Off {
                p.accent
            } else if active {
                p.text
            } else {
                lerp_color(p.secondary, p.text, hover_t)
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
        let hover_t = ui
            .ctx()
            .animate_bool_with_time(resp.id.with("bg-hov"), resp.hovered() || resp.is_pointer_button_down_on(), 0.11);
        if hover_t > 0.01 {
            ui.painter().rect_filled(rect, CornerRadius::same(6), p.hover.gamma_multiply(hover_t));
        }
        let swatch = match bg {
            SurroundBg::Black => Color32::from_rgb(0x00, 0x00, 0x00),
            SurroundBg::Dark => Color32::from_rgb(0x33, 0x33, 0x33),
            SurroundBg::MidGrey => Color32::from_rgb(0x80, 0x80, 0x80),
            SurroundBg::LightGrey => Color32::from_rgb(0xcc, 0xcc, 0xcc),
            SurroundBg::White => Color32::from_rgb(0xff, 0xff, 0xff),
        };
        let center = rect.center();
        ui.painter().circle_filled(center, 5.5, swatch);
        let rim = lerp_color(p.secondary, p.text, hover_t);
        ui.painter().circle_stroke(center, 5.5, Stroke::new(1.2, rim));
    }
    resp = resp.on_hover_text(tooltip);
    resp
}

fn paint_zoom_badge(ui: &mut Ui, p: &Palette, label: &str, zoomed: bool, tooltip: &str) -> Response {
    let font = FontId::new(11.0, FontFamily::Monospace);
    let color = if zoomed { p.accent } else { p.secondary };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, color);
    let w = (galley.size().x + 14.0).max(40.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 20.0), Sense::click());

    if ui.is_rect_visible(rect) {
        let hover_t = ui.ctx().animate_bool_with_time(resp.id.with("zoom-hov"), resp.hovered(), 0.11);
        let radius = CornerRadius::same(10);
        let bg = if zoomed {
            p.accent.gamma_multiply(0.20 + 0.08 * hover_t)
        } else {
            lerp_color(p.pill_bg, p.hover, hover_t)
        };
        let stroke = if zoomed {
            Stroke::new(1.0, p.accent.gamma_multiply(0.48))
        } else {
            Stroke::new(1.0, p.pill_stroke)
        };
        ui.painter().rect_filled(rect, radius, bg);
        ui.painter().rect_stroke(rect, radius, stroke, StrokeKind::Inside);
        let fg = if zoomed { p.accent } else { lerp_color(p.secondary, p.text, hover_t) };
        let pos = Pos2::new(rect.center().x - galley.size().x * 0.5, rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(pos, galley, fg);
    }

    resp.on_hover_text(tooltip)
}

fn next_surround_bg(bg: SurroundBg) -> SurroundBg {
    bg.next()
}

fn surround_bg_label(f: &Frame<'_>, bg: SurroundBg) -> String {
    match bg {
        SurroundBg::Black => f.tr.t("viewer-bg-black"),
        SurroundBg::Dark => f.tr.t("viewer-bg-dark"),
        SurroundBg::MidGrey => f.tr.t("viewer-bg-grey"),
        SurroundBg::LightGrey => f.tr.t("viewer-bg-light-grey"),
        SurroundBg::White => f.tr.t("viewer-bg-white"),
    }
}

// ---- Multi-Image Locked Full View Overlay -----------------------------------

/// Renders tile borders, compact caption pills, mouse-wheel scroll, and click
/// hit-testing for locked multi-image full-view mode (`multi_items.len() >= 2`).
/// Uses the exact same `multi_grid_rects` geometry as `mirume_viewer` so UI
/// tile borders and hit targets align 1:1 with the GPU tiles underneath.
#[allow(clippy::too_many_arguments)]
fn paint_multi_viewer_overlay(
    ui: &mut Ui,
    photo: Rect,
    pane_id: u64,
    multi_items: &[SessionItem],
    pointer_in_filmstrip: bool,
    st: &mut WindowUi,
    p: &Palette,
    f: &Frame<'_>,
) -> Option<Action> {
    let viewport = [photo.min.x, photo.min.y, photo.width(), photo.height()];
    let mut scroll_pts = st.viewer_multi_scroll_pts.get(&pane_id).copied().unwrap_or(0.0);
    let mut layout = multi_grid_rects(
        multi_items.len(),
        viewport,
        MULTI_PAD_TOP_PTS,
        MULTI_PAD_BOTTOM_PTS,
        MULTI_PAD_SIDE_PTS,
        MULTI_GAP_PTS,
        MULTI_MIN_CELL_PTS,
        scroll_pts,
    );

    if layout.max_scroll > 0.0 {
        let pointer_in_photo = !pointer_in_filmstrip
            && ui.ctx().input(|i| i.pointer.hover_pos()).is_some_and(|pos| photo.contains(pos));
        if pointer_in_photo {
            let scroll_y = ui.ctx().input(|i| {
                let mut raw_y = 0.0_f32;
                for ev in &i.raw.events {
                    if let egui::Event::MouseWheel { unit, delta, .. } = ev {
                        let scale = match unit {
                            egui::MouseWheelUnit::Point => 1.0,
                            egui::MouseWheelUnit::Line => 24.0,
                            egui::MouseWheelUnit::Page => 200.0,
                        };
                        raw_y += delta.y * scale;
                    }
                }
                if raw_y.abs() > 0.01 { raw_y } else { i.smooth_scroll_delta.y }
            });
            if scroll_y.abs() > 0.05 {
                let next_scroll = (scroll_pts - scroll_y).clamp(0.0, layout.max_scroll);
                if (next_scroll - scroll_pts).abs() > 0.01 {
                    scroll_pts = next_scroll;
                    layout = multi_grid_rects(
                        multi_items.len(),
                        viewport,
                        MULTI_PAD_TOP_PTS,
                        MULTI_PAD_BOTTOM_PTS,
                        MULTI_PAD_SIDE_PTS,
                        MULTI_GAP_PTS,
                        MULTI_MIN_CELL_PTS,
                        scroll_pts,
                    );
                }
            }
        }
        st.viewer_multi_scroll_pts.insert(pane_id, scroll_pts.clamp(0.0, layout.max_scroll));
    } else {
        st.viewer_multi_scroll_pts.remove(&pane_id);
    }

    let primary_key = f.selected_item.map(|i| i.key);
    let is_light_surround = f.surround_bg.is_light();
    let painter = ui.painter().with_clip_rect(photo);
    let radius = CornerRadius::same(6);
    let mut pending_click: Option<Action> = None;

    // Suppress Survey View tile `double_clicked()` for ~300 ms right after clicking
    // a hover `×` remove button so fast double-clicking `×` never accidentally opens
    // whichever tile reflows under the cursor.
    let remove_cooldown_key = ui.make_persistent_id(("viewer-multi-remove-cooldown", pane_id));
    let now_s = ui.ctx().input(|i| i.time);
    let last_remove_s: Option<f64> = ui.ctx().data(|d| d.get_temp(remove_cooldown_key));
    let suppress_double_click = last_remove_s.is_some_and(|t| now_s >= t && (now_s - t) < 0.30);
    let remove_tip = f.tr.t("viewer-survey-remove");

    for (idx, (item, cell)) in multi_items.iter().zip(layout.cells.iter()).enumerate() {
        let cell_rect = Rect::from_min_size(Pos2::new(cell[0], cell[1]), Vec2::new(cell[2], cell[3]));
        if !cell_rect.intersects(photo) {
            continue;
        }
        let hit_rect = cell_rect.intersect(photo);
        let id = ui.make_persistent_id(("viewer-multi-cell", pane_id, item.key, idx));
        let resp = ui.interact(hit_rect, id, Sense::click());
        let is_primary = primary_key == Some(item.key);

        // Subtle hover `×` "Remove from selection" corner button when >1 tile is selected.
        let remove_rect = if multi_items.len() > 1 && cell_rect.width() >= 48.0 && cell_rect.height() >= 48.0 {
            let candidate = Rect::from_center_size(
                Pos2::new(cell_rect.max.x - 16.0, cell_rect.min.y + 16.0),
                Vec2::splat(20.0),
            );
            photo.contains_rect(candidate).then_some(candidate)
        } else {
            None
        };
        let remove_resp = remove_rect.map(|rr| {
            ui.interact(rr, id.with("survey-remove"), Sense::click())
                .on_hover_text(remove_tip.as_str())
        });
        let remove_hovered = remove_resp.as_ref().is_some_and(Response::hovered);
        let remove_clicked = remove_resp.as_ref().is_some_and(Response::clicked);
        let hovered = resp.hovered() || remove_hovered || ui.rect_contains_pointer(hit_rect);

        if remove_clicked {
            ui.ctx().data_mut(|d| d.insert_temp(remove_cooldown_key, now_s));
            pending_click = Some(Action::ViewerMultiClick {
                pane_id,
                file_key: item.key,
                double: false,
                toggle: true,
            });
        } else if resp.double_clicked() {
            if !suppress_double_click {
                let toggle = ui.ctx().input(|i| i.modifiers.command || i.modifiers.mac_cmd || i.modifiers.ctrl);
                pending_click = Some(Action::ViewerMultiClick {
                    pane_id,
                    file_key: item.key,
                    double: true,
                    toggle,
                });
            }
        } else if resp.clicked() {
            let toggle = ui.ctx().input(|i| i.modifiers.command || i.modifiers.mac_cmd || i.modifiers.ctrl);
            pending_click = Some(Action::ViewerMultiClick {
                pane_id,
                file_key: item.key,
                double: false,
                toggle,
            });
        }

        // Rejected dim veil + crisp top-left `✕` badge matching Grid rejection craft.
        if item.is_rejected {
            painter.rect_filled(cell_rect, radius, Color32::from_black_alpha(if p.dark { 104 } else { 68 }));
            if cell_rect.width() >= 36.0 && cell_rect.height() >= 36.0 {
                let rej_pill = Rect::from_min_size(
                    Pos2::new(cell_rect.min.x + 7.0, cell_rect.min.y + 7.0),
                    Vec2::splat(20.0),
                );
                let rej_r = CornerRadius::same(6);
                painter.rect_filled(rej_pill, rej_r, Color32::from_rgba_unmultiplied(0x14, 0x14, 0x18, 212));
                painter.rect_stroke(
                    rej_pill,
                    rej_r,
                    Stroke::new(1.0, p.danger.gamma_multiply(0.75)),
                    StrokeKind::Inside,
                );
                icons::paint(
                    &painter,
                    Rect::from_center_size(rej_pill.center(), Vec2::splat(11.0)),
                    Icon::Reject,
                    p.danger,
                );
            }
        }

        // Subtle rounded tile border (brighter / accent ring for primary or hovered tile).
        if is_primary {
            painter.rect_stroke(cell_rect, radius, Stroke::new(2.0, p.accent), StrokeKind::Outside);
        } else if hovered {
            let hover_col = if is_light_surround {
                Color32::from_black_alpha(128)
            } else {
                Color32::from_white_alpha(165)
            };
            painter.rect_stroke(cell_rect, radius, Stroke::new(1.5, hover_col), StrokeKind::Inside);
        } else {
            let idle_col = if is_light_surround {
                Color32::from_black_alpha(40)
            } else {
                Color32::from_white_alpha(36)
            };
            painter.rect_stroke(cell_rect, radius, Stroke::new(1.0, idle_col), StrokeKind::Inside);
        }

        // Paint hover `×` corner button smoothly on tile hover.
        if let Some(rr) = remove_rect {
            let vis_t = crate::theme::anim_bool(
                ui.ctx(),
                id.with("survey-remove-vis"),
                hovered,
                0.12,
                st.extra.reduce_motion,
            );
            if vis_t > 0.02 {
                let btn_hov_t = crate::theme::anim_bool(
                    ui.ctx(),
                    id.with("survey-remove-hov"),
                    remove_hovered,
                    0.09,
                    st.extra.reduce_motion,
                );
                let bg_alpha = ((176.0 + 48.0 * btn_hov_t) * vis_t).round().clamp(0.0, 255.0) as u8;
                let bg = Color32::from_rgba_unmultiplied(0x14, 0x14, 0x18, bg_alpha);
                let rim = Color32::from_white_alpha(((52.0 + 44.0 * btn_hov_t) * vis_t).round().clamp(0.0, 255.0) as u8);
                let fg = Color32::from_white_alpha(((205.0 + 50.0 * btn_hov_t) * vis_t).round().clamp(0.0, 255.0) as u8);
                painter.circle_filled(rr.center(), 9.5, bg);
                painter.circle_stroke(rr.center(), 9.5, Stroke::new(1.0, rim));
                icons::paint(
                    &painter,
                    Rect::from_center_size(rr.center(), Vec2::splat(8.5)),
                    Icon::Close,
                    fg,
                );
            }
        }

        // Compact bottom scrim/caption pill when cell is wide enough (`>= 100 pt`).
        if cell_rect.width() >= 100.0 && cell_rect.height() >= 48.0 {
            let pill_h = 20.0;
            let pill_rect = Rect::from_min_max(
                Pos2::new(cell_rect.min.x + 6.0, cell_rect.max.y - pill_h - 6.0),
                Pos2::new(cell_rect.max.x - 6.0, cell_rect.max.y - 6.0),
            );
            let pill_r = CornerRadius::same(10);
            painter.rect_filled(pill_rect, pill_r, Color32::from_rgba_unmultiplied(0x14, 0x14, 0x18, 192));
            painter.rect_stroke(
                pill_rect,
                pill_r,
                Stroke::new(0.8, Color32::from_white_alpha(32)),
                StrokeKind::Inside,
            );

            let cy = pill_rect.center().y;
            let mut right_x = pill_rect.max.x - 7.0;

            if item.kind == MediaKind::Video && pill_rect.width() >= 96.0 {
                let badge_w = 24.0;
                let badge_rect = Rect::from_min_size(
                    Pos2::new(right_x - badge_w, cy - 6.5),
                    Vec2::new(badge_w, 13.0),
                );
                painter.rect_filled(badge_rect, CornerRadius::same(3), Color32::from_white_alpha(28));
                painter.text(
                    badge_rect.center(),
                    Align2::CENTER_CENTER,
                    "VID",
                    FontId::new(8.5, semibold()),
                    Color32::from_rgb(0xf0, 0xf0, 0xf4),
                );
                right_x = badge_rect.min.x - 5.0;
            }

            if let Some(rgb) = item.label.as_deref().and_then(color_label_rgb) {
                let dot_c = Pos2::new(right_x - 3.5, cy);
                painter.circle_filled(dot_c, 3.5, rgb);
                painter.circle_stroke(dot_c, 3.5, Stroke::new(0.8, Color32::from_black_alpha(120)));
                right_x -= 11.0;
            }

            let rating = item.rating.unwrap_or(0).min(5);
            if rating > 0 {
                let star_s = 7.5;
                let star_step = star_s + 1.5;
                let stars_w = f32::from(rating) * star_step - 1.5;
                if right_x - stars_w > pill_rect.min.x + 36.0 {
                    let mut sx = right_x - stars_w;
                    for _ in 0..rating {
                        let sr = Rect::from_min_size(Pos2::new(sx, cy - star_s * 0.5), Vec2::splat(star_s));
                        icons::paint(&painter, sr, Icon::StarFilled, p.star_gold);
                        sx += star_step;
                    }
                    right_x -= stars_w + 6.0;
                }
            }

            let name = item.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let text_left = pill_rect.min.x + 8.0;
            let text_w = (right_x - text_left).max(0.0);
            if text_w > 14.0 && !name.is_empty() {
                paint_truncated_text(
                    &painter,
                    Pos2::new(text_left, cy),
                    text_w,
                    &name,
                    FontId::new(10.5, if is_primary { semibold() } else { FontFamily::Proportional }),
                    Color32::from_rgb(0xf2, 0xf2, 0xf6),
                );
            }
        }
    }

    pending_click
}

// ---- Compare Split Overlay, Photo Gestures & Floating Top StatusStrip ------

#[allow(clippy::too_many_arguments)]
fn paint_compare_overlay(
    ui: &mut Ui,
    photo: Rect,
    pane_id: u64,
    pan_override: bool,
    st: &WindowUi,
    p: &Palette,
    f: &Frame<'_>,
    out: &mut Output,
) -> bool {
    let mut blocked = false;
    let image_rect = st
        .extra
        .viewer_image_rect
        .unwrap_or_else(|| crate::overlays::active_image_rect(photo, st, f));
    let badge_bounds = image_rect.intersect(photo);
    let badge_box = if badge_bounds.width() > 24.0 && badge_bounds.height() > 24.0 {
        badge_bounds
    } else {
        photo
    };
    let compare_pill_y = if st.focus_mode {
        badge_box.min.y.max(photo.min.y + 12.0) + 12.0
    } else {
        badge_box.min.y.max(photo.min.y + 36.0) + 10.0
    };

    if let CompareChoice::Split(pos) = f.compare {
        let clamped = pos.clamp(0.0, 1.0);
        let div_x = (image_rect.min.x + image_rect.width() * clamped).clamp(photo.min.x, photo.max.x);
        let hit_top = image_rect.min.y.max(photo.min.y);
        let hit_bottom = image_rect.max.y.min(photo.max.y);
        let hit_rect = Rect::from_min_max(
            Pos2::new((div_x - 12.0).max(photo.min.x), hit_top),
            Pos2::new((div_x + 12.0).min(photo.max.x), hit_bottom.max(hit_top + 1.0)),
        );
        let handle_resp = ui.interact(
            hit_rect,
            ui.make_persistent_id(("viewer-split-divider", pane_id)),
            if pan_override { Sense::hover() } else { Sense::click_and_drag() },
        );
        if !pan_override && (handle_resp.hovered() || handle_resp.dragged()) {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
            blocked = true;
        }
        if !pan_override && handle_resp.double_clicked() {
            out.actions.push(Action::SetCompare(CompareChoice::Split(0.5)));
            blocked = true;
        } else if !pan_override
            && handle_resp.dragged()
            && let Some(ptr) = handle_resp.interact_pointer_pos()
        {
            let raw_pos = ((ptr.x - image_rect.min.x) / image_rect.width().max(1.0)).clamp(0.0, 1.0);
            let next_pos = if (raw_pos - 0.5).abs() <= 0.015 { 0.5 } else { raw_pos };
            out.actions.push(Action::SetCompare(CompareChoice::Split(next_pos)));
        }

        let painter = ui.painter().with_clip_rect(photo);
        let line_range = hit_top..=hit_bottom.max(hit_top);
        painter.vline(div_x - 1.5, line_range.clone(), Stroke::new(1.0, Color32::from_black_alpha(120)));
        painter.vline(div_x + 1.5, line_range.clone(), Stroke::new(1.0, Color32::from_black_alpha(120)));
        painter.vline(div_x, line_range, Stroke::new(2.0, Color32::from_white_alpha(235)));

        let center = Pos2::new(div_x, ((hit_top + hit_bottom) * 0.5).clamp(photo.min.y + 16.0, photo.max.y - 16.0));
        let hot = crate::theme::anim_bool(
            ui.ctx(),
            handle_resp.id.with("split-hot"),
            handle_resp.hovered() || handle_resp.dragged(),
            0.10,
            st.extra.reduce_motion,
        );
        let radius = 13.0 + 1.6 * hot;
        let light_sur = f.surround_bg.is_light();
        let knob_fill = if light_sur {
            Color32::from_rgba_unmultiplied(0xf4, 0xf4, 0xf7, 232)
        } else {
            Color32::from_rgba_unmultiplied(0x18, 0x18, 0x1c, 210)
        };
        let ring = if handle_resp.dragged() {
            p.accent
        } else if light_sur {
            Color32::from_black_alpha(150)
        } else {
            Color32::from_white_alpha(230)
        };
        let arrow_col = if light_sur { Color32::from_rgb(0x1c, 0x1c, 0x20) } else { Color32::WHITE };
        painter.circle_filled(Pos2::new(center.x, center.y + 1.0), radius, Color32::from_black_alpha(if light_sur { 54 } else { 110 }));
        painter.circle_filled(center, radius, knob_fill);
        painter.circle_stroke(center, radius, Stroke::new(1.5, ring));

        let arrow_stroke = Stroke::new(1.5, arrow_col);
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

        paint_compare_glass_badge(ui, &painter, Pos2::new(badge_box.min.x + 12.0, compare_pill_y), Align2::LEFT_TOP, &f.tr.t("viewer-before"), f.surround_bg, out);
        paint_compare_glass_badge(ui, &painter, Pos2::new(badge_box.max.x - 12.0, compare_pill_y), Align2::RIGHT_TOP, &f.tr.t("viewer-after"), f.surround_bg, out);
    } else if f.compare == CompareChoice::SideBySide {
        let painter = ui.painter().with_clip_rect(photo);
        let mid_x = photo.center().x;
        let divider_col = if crate::theme::surround_is_light(f.surround_bg) {
            Color32::from_black_alpha(120)
        } else {
            Color32::from_white_alpha(120)
        };
        painter.vline(mid_x, photo.y_range(), Stroke::new(1.0, divider_col));
        paint_compare_glass_badge(ui, &painter, Pos2::new(photo.min.x + 12.0, compare_pill_y), Align2::LEFT_TOP, &f.tr.t("viewer-before"), f.surround_bg, out);
        paint_compare_glass_badge(ui, &painter, Pos2::new(photo.max.x - 12.0, compare_pill_y), Align2::RIGHT_TOP, &f.tr.t("viewer-after"), f.surround_bg, out);
    } else if f.compare == CompareChoice::Before {
        let painter = ui.painter().with_clip_rect(photo);
        paint_compare_glass_badge(ui, &painter, Pos2::new(badge_box.min.x + 12.0, compare_pill_y), Align2::LEFT_TOP, &f.tr.t("viewer-before"), f.surround_bg, out);
    }

    blocked
}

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

/// Paints the subtle top-left Back-to-Grid (`←`) pill button, centered
/// floating translucent `StatusStrip` capsule (ONLY when `!chrome_in_panel` —
/// Swift's two-home rule), and (ONLY when `!st.focus_mode && !st.inspector && !st.inspector_peeked`)
/// the top-right `[Info][Edit][Inspector]` quick capsule over `photo`.
#[allow(clippy::too_many_arguments)]
fn paint_floating_top_chrome(
    ui: &mut Ui,
    photo: Rect,
    pane_id: u64,
    is_linked_to_grid: bool,
    multi_items: &[SessionItem],
    st: &mut WindowUi,
    left_fs_docked: bool,
    chrome_in_panel: bool,
    chrome_alpha: f32,
    top_pill_alpha: f32,
    p: &Palette,
    f: &Frame<'_>,
    out: &mut Output,
) -> bool {
    let mut blocked = false;
    let is_light = f.surround_bg.is_light();
    let glass_p = hud_glass_palette(p, f.surround_bg);
    let center_y = photo.min.y + 18.0;
    let is_multi_view = multi_items.len() >= 2;
    let touches_top_left = !st.focus_mode && photo.min.y <= 2.0 && photo.min.x <= 2.0 && !st.sidebar && !left_fs_docked;
    let touches_top_right = !st.focus_mode && photo.min.y <= 2.0 && (photo.max.x - ui.ctx().content_rect().max.x).abs() <= 2.0;

    // Back-to-grid button (`←`) on top-left whenever this Viewer pane is NOT linked to a Grid pane
    // (including unlinked split Viewer panes!). Clears `[Sidebar][+]` with `leading_inset + 74.0`.
    let back_left = if touches_top_left {
        photo.min.x + f.leading_inset.max(10.0) + 74.0
    } else {
        photo.min.x + 12.0
    };
    let back_rect = Rect::from_min_size(Pos2::new(back_left, center_y - 12.0), Vec2::new(28.0, 24.0));
    let show_back = !st.focus_mode && chrome_alpha > 0.01 && !is_linked_to_grid && back_rect.max.x < photo.max.x - 16.0;
    if show_back {
        let pointer_in_back = ui.ctx().input(|i| i.pointer.hover_pos()).is_some_and(|pos| back_rect.contains(pos));
        if pointer_in_back {
            blocked = true;
        }
        ui.scope_builder(UiBuilder::new().max_rect(back_rect), |ui| {
            ui.multiply_opacity(chrome_alpha);
            ui.set_clip_rect(photo);

            let back_resp = ui
                .interact(back_rect, ui.make_persistent_id(("viewer-back-to-grid", pane_id)), Sense::click())
                .on_hover_text(f.tr.t("viewer-back-to-grid"));
            if back_resp.hovered() || back_resp.is_pointer_button_down_on() {
                blocked = true;
            }
            if back_resp.clicked() {
                if !st.rendering_pane_focused {
                    out.actions.push(Action::FocusPane(pane_id));
                }
                out.actions.push(Action::ViewerClose);
            }
            let hover_t = ui.ctx().animate_bool_with_time(back_resp.id.with("back-hov"), back_resp.hovered(), 0.12);
            let press_t = ui
                .ctx()
                .animate_bool_with_time(back_resp.id.with("back-press"), back_resp.is_pointer_button_down_on(), 0.08);
            paint_floating_capsule_shell(ui, back_rect, is_light, chrome_alpha, press_t, out);
            let painter = ui.painter();
            let c = back_rect.center();
            let fg = lerp_color(glass_p.secondary, glass_p.text, hover_t);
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
        });
    }

    let left_bound = if show_back {
        back_rect.max.x + 10.0
    } else if touches_top_left {
        photo.min.x + f.leading_inset.max(10.0) + 74.0
    } else {
        photo.min.x + 12.0
    };

    // Reserve clearance for the relocated top-right `[Grip?][Link]` pill in split-pane mode
    // so `[Info][Edit]` and `StatusStrip` never collide with pane controls.
    let right_pane_controls_w =
        crate::workspace_ui::viewer_top_right_reserved_width(&st.extra.workspace_tree, pane_id);
    let base_right_pad = if touches_top_right && !st.inspector { 48.0 } else { 10.0 };
    let mut trailing_used_left = photo.max.x - base_right_pad - right_pane_controls_w;

    // Two-Home Rule: floating top-right viewer `[Info][Edit][Inspector]` controls ONLY appear
    // when the Inspector panel is CLOSED (`!st.inspector && !st.inspector_peeked`). When open,
    // the Inspector's own header & mode switch own those controls so they are never duplicated!
    if !st.focus_mode && chrome_alpha > 0.01 && !st.inspector && !st.inspector_peeked {
        let window_has_floating_inspector = !st.focus_mode
            && !st.inspector
            && (photo.max.x - ui.ctx().content_rect().max.x).abs() <= 2.0
            && photo.min.y <= crate::workspace_ui::LEAF_TAB_BAR_HEIGHT + 4.0;
        let include_inspector_btn = !touches_top_right && !window_has_floating_inspector;
        let btn_count = if include_inspector_btn { 3 } else { 2 };
        let tr_w = 12.0 + (btn_count as f32) * 28.0 + ((btn_count - 1) as f32) * 4.0;
        let tr_right = trailing_used_left;
        let tr_left = tr_right - tr_w;
        if tr_left > left_bound + 130.0 {
            let tr_rect = Rect::from_min_size(Pos2::new(tr_left, center_y - 13.0), Vec2::new(tr_w, 26.0));
            trailing_used_left = tr_left - 10.0;
            let ptr_in_tr = ui.ctx().input(|i| i.pointer.hover_pos()).is_some_and(|pos| tr_rect.contains(pos));
            if ptr_in_tr {
                blocked = true;
            }
            ui.scope_builder(UiBuilder::new().max_rect(tr_rect), |ui| {
                ui.multiply_opacity(chrome_alpha);
                ui.set_clip_rect(photo);
                let bg_resp = ui.interact(
                    tr_rect,
                    ui.make_persistent_id(("viewer-top-right-chrome-bg", pane_id)),
                    Sense::click(),
                );
                if bg_resp.hovered() || bg_resp.is_pointer_button_down_on() {
                    blocked = true;
                }
                paint_floating_capsule_shell(ui, tr_rect, is_light, chrome_alpha, 0.0, out);
                let inner = tr_rect.shrink2(Vec2::new(6.0, 2.0));
                ui.scope_builder(UiBuilder::new().max_rect(inner).layout(Layout::left_to_right(Align::Center)), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if widgets::chrome_icon_button(ui, &glass_p, Icon::Info, false, &f.tr.t("inspector-info"))
                        .clicked()
                    {
                        st.inspector_face = InspectorFace::Info;
                        out.actions.push(cmd(catalog::VIEW_TOGGLE_INSPECTOR));
                    }
                    if st.extra.edit_mode_disabled {
                        let (r, resp) = ui.allocate_exact_size(Vec2::new(28.0, 22.0), Sense::hover());
                        if ui.is_rect_visible(r) {
                            let icon_rect = Rect::from_center_size(r.center(), Vec2::splat(13.5));
                            icons::paint(
                                ui.painter(),
                                icon_rect,
                                Icon::Sliders,
                                glass_p.secondary.gamma_multiply(0.35),
                            );
                        }
                        let _ = resp.on_hover_text(f.tr.t("viewer-edit-disabled-multi"));
                    } else if widgets::chrome_icon_button(
                        ui,
                        &glass_p,
                        Icon::Sliders,
                        false,
                        &f.tr.t("cmd-view-toggle-edit"),
                    )
                    .clicked()
                    {
                        st.inspector_face = InspectorFace::Edit;
                        out.actions.push(cmd(catalog::VIEW_TOGGLE_EDIT));
                    }
                    if include_inspector_btn
                        && widgets::chrome_icon_button(
                            ui,
                            &glass_p,
                            Icon::Inspector,
                            false,
                            &f.tr.t("toolbar-inspector-tip"),
                        )
                        .clicked()
                    {
                        out.actions.push(cmd(catalog::VIEW_TOGGLE_INSPECTOR));
                    }
                });
            });
        }
    }

    // Two-Home Rule: when the right Inspector sidebar is open for this focused
    // Viewer pane, the StatusStrip lives in the Inspector's top header, never
    // duplicated over the photo.
    if chrome_in_panel || top_pill_alpha <= 0.01 {
        return blocked;
    }

    let right_bound = trailing_used_left;
    let avail_w = (right_bound - left_bound).max(0.0);
    if avail_w < 110.0 {
        return blocked;
    }

    // Multi-Image StatusStrip (`"N selected" · shared 5-star rating bar`).
    if is_multi_view {
        let count_label = f.tr.count("viewer-multi-selected", multi_items.len());
        let first_r = multi_items.first().and_then(|i| i.rating).unwrap_or(0);
        let shared_rating = if multi_items.iter().all(|i| i.rating.unwrap_or(0) == first_r) {
            first_r
        } else {
            0
        };
        let show_stars = avail_w >= 180.0;
        let label_w = ui
            .painter()
            .layout_no_wrap(count_label.clone(), FontId::new(12.0, semibold()), glass_p.text)
            .size()
            .x
            + 6.0;
        let stars_w = if show_stars { 5.0 * 14.0 + 4.0 * 2.0 + 6.0 } else { 0.0 };
        let pill_w = (22.0 + label_w + stars_w).min(avail_w);
        let pill_h = 26.0;
        let ideal_left = (photo.center().x - pill_w * 0.5).clamp(left_bound, (right_bound - pill_w).max(left_bound));
        let pill_rect = Rect::from_min_size(Pos2::new(ideal_left, center_y - pill_h * 0.5), Vec2::new(pill_w, pill_h));

        let pointer_in_pill = ui.ctx().input(|i| i.pointer.hover_pos()).is_some_and(|pos| pill_rect.contains(pos));
        if pointer_in_pill {
            blocked = true;
        }

        ui.scope_builder(UiBuilder::new().max_rect(pill_rect), |ui| {
            ui.multiply_opacity(top_pill_alpha);
            ui.set_clip_rect(photo);

            let pill_bg_resp = ui.interact(
                pill_rect,
                ui.make_persistent_id(("viewer-status-strip-bg", pane_id)),
                Sense::click(),
            );
            if pill_bg_resp.hovered() || pill_bg_resp.is_pointer_button_down_on() {
                blocked = true;
            }

            paint_floating_capsule_shell(ui, pill_rect, is_light, top_pill_alpha, 0.0, out);

            let inner = pill_rect.shrink2(Vec2::new(10.0, 2.0));
            ui.scope_builder(UiBuilder::new().max_rect(inner).layout(Layout::left_to_right(Align::Center)), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(
                    RichText::new(&count_label)
                        .font(FontId::new(12.0, semibold()))
                        .color(glass_p.text),
                );
                if show_stars
                    && let Some(next_rating) = widgets::star_rating_bar(ui, &glass_p, shared_rating, 12.5)
                {
                    out.actions.push(Action::SetRating(next_rating));
                }
            });
        });

        return blocked;
    }

    // Centered floating StatusStrip capsule (TitleBand home: animated JPG|RAW,
    // LOG|709, and macOS glitter 5-star RatingPill; plus filename/counter in
    // normal full view when space permits).
    let Some(item) = f.selected_item else {
        return blocked;
    };

    let name = item.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let label_rgb = item.label.as_deref().and_then(color_label_rgb);
    let counter_str = f.selected_index.map(|i| format!("{} / {}", i + 1, f.total_items));

    let show_log_chip = f.video_playing.is_some() && f.log_label.is_some() && avail_w >= 210.0;
    let controls_w = crate::status_strip::measure_controls_width(
        ui,
        item,
        st,
        f,
        crate::status_strip::StatusStripHome::TitleBand,
        show_log_chip,
    );
    let dot_w = if !st.focus_mode && label_rgb.is_some() { 10.0 } else { 0.0 };
    let show_counter = !st.focus_mode && counter_str.is_some() && avail_w >= controls_w + 74.0;
    let counter_w = if show_counter {
        counter_str.as_deref().map_or(0.0, |c| {
            ui.painter()
                .layout_no_wrap(c.to_owned(), FontId::new(11.0, FontFamily::Monospace), glass_p.secondary)
                .size()
                .x
        })
    } else {
        0.0
    };
    let show_name = !st.focus_mode && !name.is_empty() && avail_w >= controls_w + dot_w + counter_w + 96.0;
    let name_max_w = if show_name {
        (avail_w - controls_w - dot_w - counter_w - 48.0).clamp(56.0, 200.0)
    } else {
        0.0
    };
    let name_w = if show_name {
        ui.painter()
            .layout_no_wrap(name.clone(), FontId::new(12.0, semibold()), glass_p.text)
            .size()
            .x
            .min(name_max_w)
    } else {
        0.0
    };

    let gap = 6.0;
    let mut content_w = 0.0f32;
    let mut add_part = |w: f32| {
        if w > 0.0 {
            if content_w > 0.0 {
                content_w += gap;
            }
            content_w += w;
        }
    };
    add_part(name_w);
    add_part(dot_w);
    add_part(controls_w);
    add_part(counter_w);

    let pill_w = (22.0 + content_w).min(avail_w);
    let pill_h = 26.0;
    let ideal_left = (photo.center().x - pill_w * 0.5).clamp(left_bound, (right_bound - pill_w).max(left_bound));
    let pill_rect = Rect::from_min_size(Pos2::new(ideal_left, center_y - pill_h * 0.5), Vec2::new(pill_w, pill_h));

    let pointer_in_pill = ui.ctx().input(|i| i.pointer.hover_pos()).is_some_and(|pos| pill_rect.contains(pos));
    if pointer_in_pill {
        blocked = true;
    }

    ui.scope_builder(UiBuilder::new().max_rect(pill_rect), |ui| {
        ui.multiply_opacity(top_pill_alpha);
        ui.set_clip_rect(photo);

        let pill_bg_resp = ui.interact(
            pill_rect,
            ui.make_persistent_id(("viewer-status-strip-bg", pane_id)),
            Sense::click(),
        );
        if pill_bg_resp.hovered() || pill_bg_resp.is_pointer_button_down_on() {
            blocked = true;
        }

        paint_floating_capsule_shell(ui, pill_rect, is_light, top_pill_alpha, 0.0, out);

        let inner = pill_rect.shrink2(Vec2::new(10.0, 2.0));
        ui.scope_builder(UiBuilder::new().max_rect(inner).layout(Layout::left_to_right(Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = gap;

            if show_name {
                paint_truncated_inline_label(
                    ui,
                    &name,
                    name_max_w,
                    FontId::new(12.0, semibold()),
                    glass_p.text,
                );
            }

            if !st.focus_mode && let Some(rgb) = label_rgb {
                let (dr, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                ui.painter().circle_filled(dr.center(), 4.2, rgb);
                ui.painter().circle_stroke(dr.center(), 4.2, Stroke::new(0.8, glass_p.pill_stroke));
            }

            let _ = crate::status_strip::paint_status_controls(
                ui,
                &glass_p,
                pane_id,
                item,
                st,
                f,
                crate::status_strip::StatusStripHome::TitleBand,
                top_pill_alpha,
                show_log_chip,
                out,
            );

            if show_counter && let Some(counter) = counter_str {
                ui.label(
                    RichText::new(counter)
                        .font(FontId::new(11.0, FontFamily::Monospace))
                        .color(glass_p.secondary),
                );
            }
        });
    });

    blocked
}

fn paint_glass_micro_pill(ui: &mut Ui, p: &Palette, text: &str, active: bool) -> Response {
    let font = FontId::new(10.5, semibold());
    let fg = if active { p.accent } else { p.secondary };
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, fg);
    let size = Vec2::new(galley.size().x + 12.0, 18.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let hover_t = ui.ctx().animate_bool_with_time(resp.id.with("mpill-hov"), resp.hovered(), 0.11);
        let radius = CornerRadius::same(9);
        let fill = if active {
            p.accent.gamma_multiply(if p.dark { 0.26 + 0.08 * hover_t } else { 0.18 + 0.08 * hover_t })
        } else {
            lerp_color(p.pill_bg, p.hover, hover_t)
        };
        ui.painter().rect_filled(rect, radius, fill);
        if active {
            ui.painter().rect_stroke(rect, radius, Stroke::new(1.0, p.accent.gamma_multiply(0.55)), StrokeKind::Inside);
        }
        let draw_fg = if active { p.accent } else { lerp_color(p.secondary, p.text, hover_t) };
        let pos = Pos2::new(rect.center().x - galley.size().x * 0.5, rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(pos, galley, draw_fg);
    }
    resp
}

fn paint_compare_glass_badge(
    ui: &Ui,
    painter: &egui::Painter,
    anchor: Pos2,
    align: Align2,
    text: &str,
    surround_bg: SurroundBg,
    out: &mut Output,
) {
    let is_light = surround_bg.is_light();
    let fg = if is_light { Color32::from_rgb(0x16, 0x16, 0x1a) } else { Color32::WHITE };
    let font = FontId::new(11.5, semibold());
    let galley = painter.layout_no_wrap(text.to_owned(), font, fg);
    let size = Vec2::new(galley.size().x + 18.0, 22.0);
    let rect = align.anchor_size(anchor, size);
    // Use `paint_glass_pill_shell` so NO opaque egui fills/borders are painted behind
    // `LiquidGlassPass` pills when `liquid_glass_transparency && !reduce_transparency` is active.
    widgets::paint_glass_pill_shell(painter, out, rect, ui.ctx().pixels_per_point(), is_light, 0.0, 0.0, 1.0);
    let pos = Pos2::new(rect.center().x - galley.size().x * 0.5, rect.center().y - galley.size().y * 0.5);
    painter.galley(pos, galley, fg);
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

// ============================================================================
// 3. Quick Note Popover (`T`)
// ============================================================================

/// Floating Quick Note card centered near the bottom of the window (`T`).
///
/// Opens when `st.note_popover_open` is true and an item is selected.
/// Auto-focuses the multiline editor; `Return`, `Esc`, clicking `×`, or
/// clicking outside the popover all autosave (`Action::SaveNote(trimmed)`,
/// where empty clears the note) and dismiss the popover (`NotePopover.swift` parity).
pub fn note_popover(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    if !st.note_popover_open {
        return;
    }
    let Some(item) = f.selected_item else {
        st.note_popover_open = false;
        st.notes_item_key = None;
        return;
    };

    let mut just_opened = false;
    if st.notes_item_key != Some(item.key) {
        if let Some(prev_key) = st.notes_item_key {
            out.actions.push(Action::SaveNoteForItem {
                item_key: prev_key,
                text: st.notes_draft.trim().to_owned(),
            });
        }
        st.notes_item_key = Some(item.key);
        st.notes_draft = f.selected_note.unwrap_or_default().to_owned();
        just_opened = true;
    }

    // Intercept Esc and bare Return before TextEdit sees them; Shift+Return passes
    // straight through to insert `\n`. Both autosave the trimmed draft and close.
    let dismiss_by_esc = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
    let commit_by_enter = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
    if dismiss_by_esc || commit_by_enter {
        out.actions.push(Action::SaveNote(st.notes_draft.trim().to_owned()));
        st.note_popover_open = false;
        st.notes_item_key = None;
        return;
    }

    let p = f.palette;
    let mut close_and_save = false;
    let filename = item.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();

    let win_resp = egui::Window::new(f.tr.t("note-popover-title"))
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
                    if widgets::chrome_icon_button(ui, p, Icon::Close, false, &f.tr.t("inspector-save")).clicked() {
                        close_and_save = true;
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
                    if design::button_primary(ui, p, &f.tr.t("inspector-save")).clicked() {
                        close_and_save = true;
                    }
                });
            });
        });

    if !just_opened
        && let Some(win_resp) = win_resp
        && ctx.input(|i| {
            i.pointer.any_pressed()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|pos| !win_resp.response.rect.expand(4.0).contains(pos))
        })
    {
        close_and_save = true;
    }

    if close_and_save {
        out.actions.push(Action::SaveNote(st.notes_draft.trim().to_owned()));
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

    let is_batch = st.export_sheet.batch_count > 1;
    let header_title = if is_batch {
        f.tr.count("export-batch-title", st.export_sheet.batch_count)
    } else {
        f.tr.t("export-title")
    };

    let outcome = design::modal_sheet_frame(
        ctx,
        p,
        ModalSheetConfig::fixed("export-sheet-window", None, 444.0),
        |ui, _handle| {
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
                    if design::button_secondary(ui, p, &f.tr.t("export-choose-folder")).clicked() {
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
                    if design::button_primary_enabled(ui, p, &f.tr.t("export-run"), can_export).clicked()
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
                    if design::button_secondary(ui, p, &f.tr.t("export-cancel")).clicked() {
                        close = true;
                    }
                });
            });
        },
    );

    if close || outcome.dismissed {
        st.export_sheet.open = false;
    }
}

// ============================================================================
// 5. Selective Paste Adjustments Sheet (`⌥⇧⌘V`)
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PasteCatCheckState {
    None,
    Some,
    All,
}

fn paste_tri_state_checkbox(ui: &mut Ui, p: &Palette, state: PasteCatCheckState) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(14.5), Sense::click());
    if ui.is_rect_visible(rect) {
        let radius = CornerRadius::same(4);
        match state {
            PasteCatCheckState::None => {
                let fill = if p.dark { Color32::from_rgb(0x22, 0x22, 0x26) } else { Color32::WHITE };
                ui.painter().rect_filled(rect, radius, fill);
                ui.painter()
                    .rect_stroke(rect, radius, Stroke::new(1.0, p.pill_stroke), StrokeKind::Inside);
            }
            PasteCatCheckState::Some => {
                ui.painter().rect_filled(rect, radius, p.accent);
                ui.painter().line_segment(
                    [Pos2::new(rect.left() + 3.5, rect.center().y), Pos2::new(rect.right() - 3.5, rect.center().y)],
                    Stroke::new(1.8, p.on_accent),
                );
            }
            PasteCatCheckState::All => {
                ui.painter().rect_filled(rect, radius, p.accent);
                icons::paint(ui.painter(), rect.shrink(2.5), Icon::Check, p.on_accent);
            }
        }
    }
    resp
}

/// Centered macOS modal sheet for selectively pasting copied adjustments
/// (`st.paste_sheet.open`) across all 28 `PasteToolGroup`s grouped by category.
pub fn paste_edits_sheet(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    if !st.paste_sheet.open {
        return;
    }

    const CATEGORIES: [&str; 7] = [
        "Base",
        "Geometry & Optics",
        "Tone & Presence",
        "Color & Looks",
        "Effects",
        "Detail",
        "Local Adjustments",
    ];

    // Upgrade into 28-tool mask granularity immediately when opened.
    if !st.paste_sheet.use_tool_mask {
        let all_legacy_on = st.paste_sheet.include_wb
            && st.paste_sheet.include_tone
            && st.paste_sheet.include_hdr
            && st.paste_sheet.include_clarity
            && st.paste_sheet.include_color_bw
            && st.paste_sheet.include_effects
            && st.paste_sheet.include_masks;
        if all_legacy_on {
            st.paste_sheet.tool_mask = if st.paste_sheet.modified_mask != 0 {
                st.paste_sheet.modified_mask & PasteToolGroup::ALL_MASK
            } else {
                PasteToolGroup::ALL_MASK
            };
        } else {
            let mut migrated = 0u32;
            for g in PasteToolGroup::ALL {
                if st.paste_sheet.is_checked(g) {
                    migrated |= g.bit();
                }
            }
            st.paste_sheet.tool_mask = migrated;
        }
        st.paste_sheet.use_tool_mask = true;
    }

    let p = f.palette;
    let mut close = false;

    let outcome = design::modal_sheet_frame(
        ctx,
        p,
        ModalSheetConfig::fixed("paste-edits-sheet-window", None, 388.0),
        |ui, _handle| {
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

            ui.add_space(6.0);
            // Quick selection bar: Modified Only / All / None.
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                if subtle_link_button(ui, p, &f.tr.t("paste-modified-only")).clicked() {
                    st.paste_sheet.use_tool_mask = true;
                    st.paste_sheet.tool_mask = st.paste_sheet.modified_mask & PasteToolGroup::ALL_MASK;
                }
                if subtle_link_button(ui, p, &f.tr.t("paste-select-all")).clicked() {
                    st.paste_sheet.use_tool_mask = true;
                    st.paste_sheet.tool_mask = PasteToolGroup::ALL_MASK;
                }
                if subtle_link_button(ui, p, &f.tr.t("filter-none")).clicked() {
                    st.paste_sheet.use_tool_mask = true;
                    st.paste_sheet.tool_mask = 0;
                }
                let selected_count = (st.paste_sheet.tool_mask & PasteToolGroup::ALL_MASK).count_ones();
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{selected_count} / 28"))
                            .font(FontId::new(11.0, FontFamily::Monospace))
                            .color(p.tertiary),
                    );
                });
            });

            sheet_hairline(ui, p);

            // Scrollable 28-tool checklist grouped by `PasteToolGroup::category()`.
            let partial_modified = (st.paste_sheet.modified_mask & PasteToolGroup::ALL_MASK) != PasteToolGroup::ALL_MASK;
            egui::ScrollArea::vertical()
                .id_salt("paste-edits-28-tools-scroll")
                .max_height(356.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for (cat_idx, &cat) in CATEGORIES.iter().enumerate() {
                        if cat_idx > 0 {
                            ui.add_space(8.0);
                        }
                        let cat_groups: Vec<PasteToolGroup> = PasteToolGroup::ALL
                            .into_iter()
                            .filter(|g| g.category() == cat)
                            .collect();
                        let cat_mask: u32 = cat_groups.iter().fold(0u32, |m, g| m | g.bit());
                        let checked_in_cat = (st.paste_sheet.tool_mask & cat_mask).count_ones() as usize;
                        let all_checked = checked_in_cat == cat_groups.len();
                        let check_state = if all_checked {
                            PasteCatCheckState::All
                        } else if checked_in_cat > 0 {
                            PasteCatCheckState::Some
                        } else {
                            PasteCatCheckState::None
                        };
                        let mut toggled_cat = false;
                        let toggle_cat_tip = f.tr.t("paste-toggle-category");
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 7.0;
                            if paste_tri_state_checkbox(ui, p, check_state)
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text(toggle_cat_tip.as_str())
                                .clicked()
                            {
                                toggled_cat = true;
                            }
                            let lbl_resp = ui
                                .add(
                                    egui::Label::new(
                                        RichText::new(cat)
                                            .font(FontId::new(11.5, semibold()))
                                            .color(if check_state != PasteCatCheckState::None { p.text } else { p.secondary }),
                                    )
                                    .sense(Sense::click()),
                                )
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text(toggle_cat_tip.as_str());
                            if lbl_resp.clicked() {
                                toggled_cat = true;
                            }
                        });
                        if toggled_cat {
                            st.paste_sheet.use_tool_mask = true;
                            if all_checked {
                                st.paste_sheet.tool_mask &= !cat_mask;
                            } else {
                                st.paste_sheet.tool_mask |= cat_mask;
                            }
                        }
                        ui.add_space(2.0);
                        for group in cat_groups {
                            let mut checked = st.paste_sheet.is_checked(group);
                            let is_modified = (st.paste_sheet.modified_mask & group.bit()) != 0;
                            let prev = checked;
                            mac_paste_tool_row(ui, p, group.label(), &mut checked, !is_modified, partial_modified && is_modified);
                            if checked != prev {
                                st.paste_sheet.set_checked(group, checked);
                            }
                        }
                    }
                });

            sheet_hairline(ui, p);

            let any_selected = (st.paste_sheet.tool_mask & PasteToolGroup::ALL_MASK) != 0;
            let enter_apply = any_selected && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
            let apply_label = if f.selected_count > 1 {
                format!("{} ({})", f.tr.t("paste-apply"), f.selected_count)
            } else {
                f.tr.t("paste-apply")
            };
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if design::button_primary_enabled(ui, p, &apply_label, any_selected).clicked() || enter_apply {
                        st.paste_sheet.use_tool_mask = true;
                        out.actions.push(Action::PasteEditsSelective(st.paste_sheet.clone()));
                        close = true;
                    }
                    if design::button_secondary(ui, p, &f.tr.t("export-cancel")).clicked() {
                        close = true;
                    }
                });
            });
        },
    );

    if close || outcome.dismissed {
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

fn mac_paste_tool_row(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    checked: &mut bool,
    dimmed: bool,
    show_modified_dot: bool,
) {
    let w = (ui.available_width() - 6.0).max(80.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 24.0), Sense::click());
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

    let box_rect = Rect::from_center_size(Pos2::new(rect.left() + 13.0, rect.center().y), Vec2::splat(14.5));
    let box_r = CornerRadius::same(4);
    let alpha = if dimmed { 0.45 } else { 1.0 };
    if *checked {
        painter.rect_filled(box_rect, box_r, p.accent.gamma_multiply(alpha));
        icons::paint(painter, box_rect.shrink(2.5), Icon::Check, p.on_accent.gamma_multiply(alpha));
    } else {
        let fill = if p.dark { Color32::from_rgb(0x22, 0x22, 0x26) } else { Color32::WHITE };
        painter.rect_filled(box_rect, box_r, fill.gamma_multiply(alpha));
        painter.rect_stroke(box_rect, box_r, Stroke::new(1.0, p.pill_stroke.gamma_multiply(alpha)), StrokeKind::Inside);
    }

    let text_color = if dimmed { p.tertiary } else { p.text };
    painter.text(
        Pos2::new(box_rect.right() + 9.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::new(12.5, FontFamily::Proportional),
        text_color,
    );

    if show_modified_dot {
        painter.circle_filled(Pos2::new(rect.right() - 8.0, rect.center().y), 2.8, p.accent);
    }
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
            filmstrip_thumb_sizes: {
                static EMPTY: std::sync::OnceLock<HashMap<i64, [u32; 2]>> = std::sync::OnceLock::new();
                EMPTY.get_or_init(HashMap::new)
            },
            viewer_zoom_pct: Some(100),
            viewer_visible_rect: [0.0, 0.0, 1.0, 1.0],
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

            for (edge, pinned, focus_mode, multi_tab) in [
                (FilmstripEdge::Left, false, false, false),
                (FilmstripEdge::Left, true, false, false),
                (FilmstripEdge::Bottom, true, false, true),
                (FilmstripEdge::Bottom, false, false, false),
                (FilmstripEdge::Left, false, true, false),
            ] {
                let mut st = WindowUi {
                    filmstrip_edge: edge,
                    filmstrip_pinned: pinned,
                    focus_mode,
                    ..WindowUi::default()
                };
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
                if !pinned && !multi_tab {
                    assert_eq!(photo_rect, Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0)));
                }
            }
        }
    }

    #[test]
    fn filmstrip_edge_peek_overlays_without_resizing_and_pinned_docks() {
        let tr = Tr::new(Language::English);
        let palette = Palette::new(SystemLook { dark: true, accent: None });
        let sidebar_data = SidebarData::default();
        let scope = SidebarScope::default();
        let filter = GridFilter::default();
        let items = vec![sample_item(1, "DSCF0001.RAF"), sample_item(2, "DSCF0002.RAF")];
        let thumbs = HashMap::new();
        let tabs = [TabHeader { id: 1, title: "All Media".into(), kind: TabKind::Viewer, active: true, filtered: false }];
        let f = test_frame(&tr, &palette, &sidebar_data, &scope, &filter, &tabs, &items, &thumbs);

        // Unpinned default: hovering inside Left EDGE_PEEK_ZONE triggers peek without resizing photo_rect.
        let ctx = egui::Context::default();
        let mut st = WindowUi::default();
        assert!(!st.filmstrip_pinned);
        assert!(!st.filmstrip_peeked);

        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));
        let mut raw = egui::RawInput { screen_rect: Some(screen), ..egui::RawInput::default() };
        raw.events.push(egui::Event::PointerMoved(Pos2::new(6.0, 400.0)));
        let mut out = Output::default();
        let mut photo_rect = Rect::NOTHING;
        let mut full = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                photo_rect = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut out);
            });
        });
        full.textures_delta.clear();
        assert!(st.filmstrip_peeked, "hovering near left edge should peek filmstrip");
        assert_eq!(photo_rect, screen, "edge-peek filmstrip must never resize photo_rect");

        // Pinned mode: docks beside photo and shrinks photo_rect cleanly by filmstrip_left_width.
        let ctx2 = egui::Context::default();
        let mut st2 = WindowUi { filmstrip_pinned: true, filmstrip_left_width: 140.0, ..WindowUi::default() };
        let mut out2 = Output::default();
        let mut photo_rect2 = Rect::NOTHING;
        let raw2 = egui::RawInput { screen_rect: Some(screen), ..egui::RawInput::default() };
        let mut full2 = ctx2.run_ui(raw2, |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                photo_rect2 = viewer_area(ui, ui.max_rect(), &mut st2, &f, &mut out2);
            });
        });
        full2.textures_delta.clear();
        assert!((photo_rect2.min.x - 140.0).abs() < 1.5, "pinned left filmstrip should dock cleanly: {photo_rect2:?}");
        assert_eq!(photo_rect2.height(), screen.height(), "viewer photo should use full vertical height");
    }

    #[test]
    fn note_popover_autosaves_on_return_esc_and_click_outside() {
        let tr = Tr::new(Language::English);
        let palette = Palette::new(SystemLook { dark: true, accent: None });
        let sidebar_data = SidebarData::default();
        let scope = SidebarScope::default();
        let filter = GridFilter::default();
        let items = vec![sample_item(1, "DSCF0001.RAF")];
        let thumbs = HashMap::new();
        let tabs = [TabHeader { id: 1, title: "All Media".into(), kind: TabKind::Grid, active: true, filtered: false }];
        let f = test_frame(&tr, &palette, &sidebar_data, &scope, &filter, &tabs, &items, &thumbs);

        // 1. Return saves trimmed draft and closes.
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

        // 2. Escape autosaves trimmed draft (and empty draft clears note) instead of discarding!
        let mut st2 = WindowUi {
            note_popover_open: true,
            notes_item_key: Some(1),
            notes_draft: "  Keep exposure +0.7 EV  ".to_owned(),
            ..WindowUi::default()
        };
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
        assert_eq!(out2.actions, vec![Action::SaveNote("Keep exposure +0.7 EV".to_owned())]);

        // 3. Clicking outside the popover autosaves (with whitespace-only clearing the note).
        let ctx3 = egui::Context::default();
        let mut st3 = WindowUi {
            note_popover_open: true,
            notes_item_key: Some(1),
            notes_draft: "   ".to_owned(),
            ..WindowUi::default()
        };
        let mut out3 = Output::default();
        let mut raw3 = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
            ..egui::RawInput::default()
        };
        let outside = Pos2::new(30.0, 30.0);
        raw3.events.push(egui::Event::PointerMoved(outside));
        raw3.events.push(egui::Event::PointerButton {
            pos: outside,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        let mut full3 = ctx3.run_ui(raw3, |ui| {
            note_popover(ui.ctx(), &mut st3, &f, &mut out3);
        });
        full3.textures_delta.clear();
        assert!(!st3.note_popover_open);
        assert_eq!(out3.actions, vec![Action::SaveNote(String::new())]);
    }

    #[test]
    fn viewer_scroll_gestures_video_single_click_and_still_calm_canvas() {
        let tr = Tr::new(Language::English);
        let palette = Palette::new(SystemLook { dark: true, accent: None });
        let sidebar_data = SidebarData::default();
        let scope = SidebarScope::default();
        let filter = GridFilter::default();
        let items = vec![sample_item(1, "DSCF0001.RAF"), sample_item(2, "DSCF0002.RAF")];
        let thumbs = HashMap::new();
        let tabs = [TabHeader { id: 1, title: "All Media".into(), kind: TabKind::Viewer, active: true, filtered: false }];
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));

        // 1. Zoomed in: two-finger trackpad scroll pans (`Action::ViewerPan`), while Cmd+scroll zooms (`Action::ViewerZoom`).
        let mut f_zoomed = test_frame(&tr, &palette, &sidebar_data, &scope, &filter, &tabs, &items, &thumbs);
        f_zoomed.video_playing = None;
        f_zoomed.viewer_zoom_pct = Some(200);
        f_zoomed.compare = CompareChoice::Off;

        let ctx = egui::Context::default();
        let mut st = WindowUi { inspector: true, ..WindowUi::default() };
        let mut raw_pan = egui::RawInput { screen_rect: Some(screen), ..egui::RawInput::default() };
        raw_pan.events.push(egui::Event::PointerMoved(Pos2::new(640.0, 400.0)));
        raw_pan.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: Vec2::new(-18.0, 24.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Trackpad,
            modifiers: Modifiers::NONE,
        });
        let mut out_pan = Output::default();
        let mut full = ctx.run_ui(raw_pan, |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_area(ui, ui.max_rect(), &mut st, &f_zoomed, &mut out_pan);
            });
        });
        full.textures_delta.clear();
        assert!(
            out_pan.actions.contains(&Action::ViewerPan { delta: [-18.0, 24.0] }),
            "zoomed two-finger scroll should pan, got {:?}",
            out_pan.actions
        );
        // Still-photo Viewer HUD & Two-Home Rule: on a still photo with `st.inspector = true`
        // and `compare = Off`, the StatusStrip lives in the open right Inspector header, so
        // only the Back pill + floating bottom pill emit 2 glass primitives over the photo.
        assert_eq!(out_pan.glass_primitives.len(), 2);

        // Cmd+scroll zooms even when zoomed in.
        let mut raw_cmd_zoom = egui::RawInput {
            screen_rect: Some(screen),
            ..egui::RawInput::default()
        };
        raw_cmd_zoom.events.push(egui::Event::PointerMoved(Pos2::new(640.0, 400.0)));
        raw_cmd_zoom.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: Vec2::new(0.0, 30.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Trackpad,
            modifiers: Modifiers { command: true, ..Modifiers::NONE },
        });
        let mut out_zoom = Output::default();
        let mut full_z = ctx.run_ui(raw_cmd_zoom, |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_area(ui, ui.max_rect(), &mut st, &f_zoomed, &mut out_zoom);
            });
        });
        full_z.textures_delta.clear();
        assert!(
            out_zoom.actions.iter().any(|a| matches!(a, Action::ViewerZoom { .. })),
            "Cmd+scroll should zoom, got {:?}",
            out_zoom.actions
        );

        // 2. At Fit on still photo: discrete vertical wheel step >= 12 pt navigates next/previous photo.
        let mut f_fit = f_zoomed;
        f_fit.viewer_zoom_pct = None;
        let mut raw_step = egui::RawInput { screen_rect: Some(screen), ..egui::RawInput::default() };
        raw_step.events.push(egui::Event::PointerMoved(Pos2::new(640.0, 400.0)));
        raw_step.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: Vec2::new(0.0, -24.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: Modifiers::NONE,
        });
        let mut out_step = Output::default();
        let mut full_s = ctx.run_ui(raw_step, |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_area(ui, ui.max_rect(), &mut st, &f_fit, &mut out_step);
            });
        });
        full_s.textures_delta.clear();
        assert!(
            out_step.actions.contains(&Action::Command(catalog::SELECT_NEXT, Vec::new())),
            "discrete downward wheel step at Fit should select next photo, got {:?}",
            out_step.actions
        );

        // 3. Video single-click on canvas toggles play/pause.
        let ctx_vid = egui::Context::default();
        let mut f_vid = f_fit;
        f_vid.video_playing = Some(true);
        let mut st_vid = WindowUi::default();
        let click_pos = Pos2::new(640.0, 400.0);
        // Warm-up layout pass so egui registers `viewer-canvas` before press + release.
        let mut d_warm = ctx_vid.run_ui(
            egui::RawInput { screen_rect: Some(screen), ..egui::RawInput::default() },
            |ui| {
                let mut o = Output::default();
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let _ = viewer_area(ui, ui.max_rect(), &mut st_vid, &f_vid, &mut o);
                });
            },
        );
        d_warm.textures_delta.clear();

        let mut raw_down = egui::RawInput { screen_rect: Some(screen), ..egui::RawInput::default() };
        raw_down.events.push(egui::Event::PointerMoved(click_pos));
        raw_down.events.push(egui::Event::PointerButton {
            pos: click_pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        let mut d0 = ctx_vid.run_ui(raw_down, |ui| {
            let mut o = Output::default();
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_area(ui, ui.max_rect(), &mut st_vid, &f_vid, &mut o);
            });
        });
        d0.textures_delta.clear();

        let mut raw_up = egui::RawInput { screen_rect: Some(screen), ..egui::RawInput::default() };
        raw_up.events.push(egui::Event::PointerButton {
            pos: click_pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        });
        let mut out_click = Output::default();
        let mut d1 = ctx_vid.run_ui(raw_up, |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_area(ui, ui.max_rect(), &mut st_vid, &f_vid, &mut out_click);
            });
        });
        d1.textures_delta.clear();
        assert!(
            out_click.actions.contains(&Action::VideoTogglePlay),
            "single-clicking video canvas should toggle play/pause, got {:?}",
            out_click.actions
        );
    }

    #[test]
    fn split_wipe_maps_through_viewer_image_rect_and_paste_sheet_exposes_28_tools() {
        assert_eq!(FILMSTRIP_PEEK_ZONE, 44.0);

        let tr = Tr::new(Language::English);
        let palette = Palette::new(SystemLook { dark: true, accent: None });
        let sidebar_data = SidebarData::default();
        let scope = SidebarScope::default();
        let filter = GridFilter::default();
        let items = vec![sample_item(1, "DSCF0001.RAF")];
        let thumbs = HashMap::new();
        let tabs = [TabHeader { id: 1, title: "All Media".into(), kind: TabKind::Viewer, active: true, filtered: false }];
        let mut f = test_frame(&tr, &palette, &sidebar_data, &scope, &filter, &tabs, &items, &thumbs);
        f.video_playing = None;
        f.compare = CompareChoice::Split(0.5);

        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));
        // Pillarbox portrait image rect: x in 440..840 (width = 400, center = 640).
        let img_rect = Rect::from_min_max(Pos2::new(440.0, 50.0), Pos2::new(840.0, 750.0));
        let mut st = WindowUi::default();
        st.extra.viewer_image_rect = Some(img_rect);

        // First verify 28-tool `paste_edits_sheet` activates `use_tool_mask` and defaults to `modified_mask`.
        st.paste_sheet.open = true;
        st.paste_sheet.modified_mask = PasteToolGroup::Exposure.bit() | PasteToolGroup::FilmLuts.bit();
        st.paste_sheet.use_tool_mask = false;
        let ctx_paste = egui::Context::default();
        let mut out_paste = Output::default();
        let mut dp = ctx_paste.run_ui(
            egui::RawInput { screen_rect: Some(screen), ..egui::RawInput::default() },
            |ui| {
                paste_edits_sheet(ui.ctx(), &mut st, &f, &mut out_paste);
            },
        );
        dp.textures_delta.clear();
        assert!(st.paste_sheet.use_tool_mask, "paste_edits_sheet must activate 28-tool mask mode");
        assert_eq!(
            st.paste_sheet.tool_mask,
            PasteToolGroup::Exposure.bit() | PasteToolGroup::FilmLuts.bit()
        );
        st.paste_sheet.open = false;

        // Now warm up `viewer_area` so `viewer-split-divider` hit rect is registered, then drag from x=640
        // to x=644 (raw_pos = 204/400 = 0.51 -> within ±0.015 snap -> 0.5), and to x=740 (300/400 = 0.75).
        let ctx = egui::Context::default();
        let mut dw = ctx.run_ui(
            egui::RawInput { screen_rect: Some(screen), ..egui::RawInput::default() },
            |ui| {
                let mut o = Output::default();
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut o);
                });
            },
        );
        dw.textures_delta.clear();

        let start = Pos2::new(640.0, 400.0);
        let mut r0 = egui::RawInput { screen_rect: Some(screen), ..egui::RawInput::default() };
        r0.events.push(egui::Event::PointerMoved(start));
        r0.events.push(egui::Event::PointerButton {
            pos: start,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        let mut out0 = Output::default();
        let mut d0 = ctx.run_ui(r0, |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut out0);
            });
        });
        d0.textures_delta.clear();

        // Cross egui's 8 pt drag hysteresis first (`x=740` -> `0.75` in 440..840 image_rect, NOT `740/1280`!),
        // then drag back to `x=644` (`204/400 = 0.51`, within `±0.015` snap -> `0.5`).
        let three_quarter = Pos2::new(740.0, 400.0);
        let mut r1 = egui::RawInput { screen_rect: Some(screen), ..egui::RawInput::default() };
        r1.events.push(egui::Event::PointerMoved(three_quarter));
        let mut out1 = Output::default();
        let mut d1 = ctx.run_ui(r1, |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut out1);
            });
        });
        d1.textures_delta.clear();
        assert!(
            out1.actions.iter().any(|a| matches!(a, Action::SetCompare(CompareChoice::Split(p)) if (*p - 0.75).abs() < 1e-3)),
            "split wipe at x=740 inside 440..840 image_rect must emit Split(0.75), got {:?}",
            out1.actions
        );

        let near_center = Pos2::new(644.0, 400.0);
        let mut r2 = egui::RawInput { screen_rect: Some(screen), ..egui::RawInput::default() };
        r2.events.push(egui::Event::PointerMoved(near_center));
        let mut out2 = Output::default();
        let mut d2 = ctx.run_ui(r2, |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut out2);
            });
        });
        d2.textures_delta.clear();
        assert!(
            out2.actions.contains(&Action::SetCompare(CompareChoice::Split(0.5))),
            "split wipe within ±0.015 of center should snap to 0.5, got {:?}",
            out2.actions
        );
    }

    #[test]
    fn trackpad_precise_scroll_ignored_at_fit_and_discrete_wheel_accumulates_detent() {
        let tr = Tr::new(Language::English);
        let palette = Palette::new(SystemLook { dark: true, accent: None });
        let sidebar_data = SidebarData::default();
        let scope = SidebarScope::default();
        let filter = GridFilter::default();
        let items = vec![sample_item(1, "DSCF0001.RAF"), sample_item(2, "DSCF0002.RAF")];
        let thumbs = HashMap::new();
        let tabs = [TabHeader { id: 1, title: "All Media".into(), kind: TabKind::Viewer, active: true, filtered: false }];
        let mut f = test_frame(&tr, &palette, &sidebar_data, &scope, &filter, &tabs, &items, &thumbs);
        f.video_playing = None;
        f.viewer_zoom_pct = None;
        f.compare = CompareChoice::Off;
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));

        // 1. Trackpad / precise scroll at Fit NEVER triggers SELECT_NEXT / SELECT_PREVIOUS.
        let ctx = egui::Context::default();
        let mut st_precise = WindowUi::default();
        st_precise.extra.scroll_event_is_precise = true;
        let mut raw_t = egui::RawInput {
            screen_rect: Some(screen),
            time: Some(0.1),
            ..Default::default()
        };
        raw_t.events.push(egui::Event::PointerMoved(Pos2::new(640.0, 400.0)));
        raw_t.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: Vec2::new(0.0, -80.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Trackpad,
            modifiers: Modifiers::NONE,
        });
        let mut out_t = Output::default();
        let mut full_t = ctx.run_ui(raw_t, |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_area(ui, ui.max_rect(), &mut st_precise, &f, &mut out_t);
            });
        });
        full_t.textures_delta.clear();
        assert!(
            !out_t.actions.contains(&Action::Command(catalog::SELECT_NEXT, Vec::new()))
                && !out_t.actions.contains(&Action::Command(catalog::SELECT_PREVIOUS, Vec::new())),
            "precise trackpad scroll at Fit must not change photos: {:?}",
            out_t.actions
        );

        // 2. Discrete wheel (`scroll_event_is_precise = false`, `MouseWheelSource::Wheel`) accumulates to 24.0 detent.
        let mut st_disc = WindowUi::default();
        st_disc.extra.scroll_event_is_precise = false;
        let mut raw_1 = egui::RawInput {
            screen_rect: Some(screen),
            time: Some(0.2),
            ..Default::default()
        };
        raw_1.events.push(egui::Event::PointerMoved(Pos2::new(640.0, 400.0)));
        raw_1.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: Vec2::new(0.0, -14.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: Modifiers::NONE,
        });
        let mut out_1 = Output::default();
        let mut full_1 = ctx.run_ui(raw_1, |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_area(ui, ui.max_rect(), &mut st_disc, &f, &mut out_1);
            });
        });
        full_1.textures_delta.clear();
        assert!(
            !out_1.actions.contains(&Action::Command(catalog::SELECT_NEXT, Vec::new())),
            "sub-detent -14 pt discrete wheel should accumulate first"
        );

        let mut raw_2 = egui::RawInput {
            screen_rect: Some(screen),
            time: Some(0.25),
            ..Default::default()
        };
        raw_2.events.push(egui::Event::PointerMoved(Pos2::new(640.0, 400.0)));
        raw_2.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: Vec2::new(0.0, -14.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: Modifiers::NONE,
        });
        let mut out_2 = Output::default();
        let mut full_2 = ctx.run_ui(raw_2, |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_area(ui, ui.max_rect(), &mut st_disc, &f, &mut out_2);
            });
        });
        full_2.textures_delta.clear();
        assert_eq!(
            out_2
                .actions
                .iter()
                .filter(|a| **a == Action::Command(catalog::SELECT_NEXT, Vec::new()))
                .count(),
            1,
            "accumulated 28 pt discrete wheel should emit exactly 1 SELECT_NEXT"
        );
    }

    #[test]
    fn viewer_shortcuts_swallow_tab_support_delete_video_skip_day_nav_and_tabs() {
        let tr = Tr::new(Language::English);
        let palette = Palette::new(SystemLook { dark: true, accent: None });
        let sidebar_data = SidebarData::default();
        let scope = SidebarScope::default();
        let filter = GridFilter::default();
        let items = vec![sample_item(1, "CLIP_0001.MOV")];
        let thumbs = HashMap::new();
        let tabs = [TabHeader { id: 1, title: "All Media".into(), kind: TabKind::Viewer, active: true, filtered: false }];
        let f = test_frame(&tr, &palette, &sidebar_data, &scope, &filter, &tabs, &items, &thumbs);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));

        // 1. Unfocused viewer pane suppresses all shortcuts.
        let ctx = egui::Context::default();
        let mut st_unfocused = WindowUi {
            rendering_pane_focused: false,
            ..WindowUi::default()
        };
        let mut raw_u = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        raw_u.events.push(egui::Event::Key {
            key: Key::Delete,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        let mut out_u = Output::default();
        let mut full_u = ctx.run_ui(raw_u, |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_area(ui, ui.max_rect(), &mut st_unfocused, &f, &mut out_u);
            });
        });
        full_u.textures_delta.clear();
        assert!(out_u.actions.is_empty());

        // 2. Focused video viewer: bare `,`/`.` and `⌘←`/`⌘→` emit ±5s VideoStepSecs,
        //    `Delete`/`Backspace` never emits ToggleBin (image removal is Grid-only),
        //    `⌥↑/↓` emits NavigateDay, `⌘2` emits SelectTabByIndex(1),
        //    and `Tab` is swallowed cleanly.
        let mut st = WindowUi {
            rendering_pane_focused: true,
            ..WindowUi::default()
        };
        let mut raw = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        for (key, modifiers) in [
            (Key::Comma, Modifiers::NONE),
            (Key::Period, Modifiers::NONE),
            (Key::ArrowLeft, Modifiers { command: true, ..Modifiers::NONE }),
            (Key::ArrowRight, Modifiers { command: true, ..Modifiers::NONE }),
            (Key::Delete, Modifiers::NONE),
            (Key::Backspace, Modifiers::NONE),
            (Key::Backspace, Modifiers { command: true, ..Modifiers::NONE }),
            (Key::ArrowUp, Modifiers { alt: true, ..Modifiers::NONE }),
            (Key::ArrowDown, Modifiers { alt: true, ..Modifiers::NONE }),
            (Key::Num2, Modifiers { command: true, ..Modifiers::NONE }),
            (Key::Tab, Modifiers::NONE),
        ] {
            raw.events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            });
        }
        let mut out = Output::default();
        let mut tab_still_unconsumed = true;
        let mut full = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut out);
                tab_still_unconsumed = ui.ctx().input_mut(|i| i.consume_key(Modifiers::NONE, Key::Tab));
            });
        });
        full.textures_delta.clear();

        assert!(!tab_still_unconsumed, "Viewer must swallow Key::Tab so focus cycling does not steal keys");
        assert_eq!(
            out.actions.iter().filter(|a| **a == Action::VideoStepSecs(-5.0)).count(),
            2
        );
        assert_eq!(
            out.actions.iter().filter(|a| **a == Action::VideoStepSecs(5.0)).count(),
            2
        );
        assert!(
            !out.actions.contains(&Action::ToggleBin),
            "Backspace/Delete/Cmd+Backspace in Viewer must never remove images"
        );
        assert!(out.actions.contains(&Action::NavigateDay(-1)));
        assert!(out.actions.contains(&Action::NavigateDay(1)));
        assert!(out.actions.contains(&Action::SelectTabByIndex(1)));
    }

    #[test]
    fn filmstrip_card_drag_populates_keys_and_tab_strip_never_hijacks_tab_drag() {
        let tr = Tr::new(Language::English);
        let palette = Palette::new(SystemLook { dark: true, accent: None });
        let sidebar_data = SidebarData::default();
        let scope = SidebarScope::default();
        let filter = GridFilter::default();
        let items = vec![sample_item(42, "DSCF0042.RAF"), sample_item(43, "DSCF0043.RAF")];
        let thumbs = HashMap::new();
        let tabs = [
            TabHeader { id: 1, title: "All Media".into(), kind: TabKind::Grid, active: false, filtered: false },
            TabHeader { id: 2, title: "DSCF0042.RAF".into(), kind: TabKind::Viewer, active: true, filtered: false },
        ];
        let mut f = test_frame(&tr, &palette, &sidebar_data, &scope, &filter, &tabs, &items, &thumbs);
        f.video_playing = None;
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));

        // 1. Dragging a filmstrip card > 6 pt populates `st.filmstrip_drag_keys` with `item.key`.
        let ctx = egui::Context::default();
        let mut st = WindowUi {
            filmstrip_pinned: true,
            filmstrip_edge: FilmstripEdge::Left,
            filmstrip_left_width: 120.0,
            ..WindowUi::default()
        };
        let card_center = Pos2::new(60.0, 48.0);
        let drag_to = Pos2::new(180.0, 120.0);
        // Warm-up layout pass
        let mut dw = ctx.run_ui(
            egui::RawInput { screen_rect: Some(screen), ..Default::default() },
            |ui| {
                let mut o = Output::default();
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut o);
                });
            },
        );
        dw.textures_delta.clear();

        let mut d0 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![
                    egui::Event::PointerMoved(card_center),
                    egui::Event::PointerButton {
                        pos: card_center,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ui| {
                let mut o = Output::default();
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut o);
                });
            },
        );
        d0.textures_delta.clear();

        let mut d1 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![egui::Event::PointerMoved(drag_to)],
                ..Default::default()
            },
            |ui| {
                let mut o = Output::default();
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut o);
                });
            },
        );
        d1.textures_delta.clear();
        assert_eq!(st.filmstrip_drag_keys, vec![42]);

        // 2. Dragging across a tab pill in `workspace_tab_strip` must NEVER trigger `StartWindowDrag`.
        let ctx_tab = egui::Context::default();
        let tab_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, TAB_STRIP_HEIGHT));
        let st_tab = WindowUi { sidebar: true, ..WindowUi::default() };
        let tab_pt = Pos2::new(60.0, 14.0);
        let tab_drag = Pos2::new(90.0, 14.0);
        let mut out_tab = Output::default();
        for events in [
            vec![],
            vec![
                egui::Event::PointerMoved(tab_pt),
                egui::Event::PointerButton {
                    pos: tab_pt,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
            vec![egui::Event::PointerMoved(tab_drag)],
        ] {
            let mut full = ctx_tab.run_ui(
                egui::RawInput { screen_rect: Some(screen), events, ..Default::default() },
                |ui| {
                    workspace_tab_strip(ui, tab_rect, &st_tab, &f, &mut out_tab);
                },
            );
            full.textures_delta.clear();
        }
        assert!(
            !out_tab.actions.contains(&Action::StartWindowDrag),
            "dragging a tab pill must never hijack into StartWindowDrag: {:?}",
            out_tab.actions
        );

        // 3. Filmstrip card context menu emits `OpenItemInNewTab(item.key)` and `OpenItemInSplit(item.key)`.
        let mut st_ctx = WindowUi {
            filmstrip_pinned: true,
            filmstrip_edge: FilmstripEdge::Left,
            filmstrip_left_width: 120.0,
            ..WindowUi::default()
        };
        let ctx_menu = egui::Context::default();
        let mut out_menu = Output::default();
        for (t, events) in [
            (0.0, vec![]),
            (
                0.05,
                vec![
                    egui::Event::PointerMoved(card_center),
                    egui::Event::PointerButton {
                        pos: card_center,
                        button: egui::PointerButton::Secondary,
                        pressed: true,
                        modifiers: Modifiers::NONE,
                    },
                ],
            ),
            (
                0.08,
                vec![egui::Event::PointerButton {
                    pos: card_center,
                    button: egui::PointerButton::Secondary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                }],
            ),
        ] {
            let mut full_cm = ctx_menu.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(t),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let mut o = Output::default();
                    egui::CentralPanel::no_frame().show(ui, |ui| {
                        let _ = viewer_area(ui, ui.max_rect(), &mut st_ctx, &f, &mut o);
                    });
                },
            );
            full_cm.textures_delta.clear();
        }
        // Render one frame to capture context menu shapes & locate "Open in New Tab".
        let mut full_open = ctx_menu.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(0.10),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let _ = viewer_area(ui, ui.max_rect(), &mut st_ctx, &f, &mut out_menu);
                });
            },
        );
        full_open.textures_delta.clear();
        let mut menu_btn_pos = None;
        fn find_text_center(shape: &Shape, needle: &str, out: &mut Option<Pos2>) {
            match shape {
                Shape::Vec(v) => v.iter().for_each(|s| find_text_center(s, needle, out)),
                Shape::Text(ts) if ts.galley.text() == needle => {
                    *out = Some(Pos2::new(ts.pos.x + ts.galley.size().x * 0.5, ts.pos.y + ts.galley.size().y * 0.5));
                }
                _ => {}
            }
        }
        let target_label = tr.t("sidebar-open-new-tab");
        for cs in &full_open.shapes {
            find_text_center(&cs.shape, &target_label, &mut menu_btn_pos);
        }
        if let Some(btn_pos) = menu_btn_pos {
            let mut click_out = Output::default();
            for (t, pressed) in [(0.12, true), (0.14, false)] {
                let mut f_click = ctx_menu.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        time: Some(t),
                        events: vec![
                            egui::Event::PointerMoved(btn_pos),
                            egui::Event::PointerButton {
                                pos: btn_pos,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: Modifiers::NONE,
                            },
                        ],
                        ..Default::default()
                    },
                    |ui| {
                        egui::CentralPanel::no_frame().show(ui, |ui| {
                            let _ = viewer_area(ui, ui.max_rect(), &mut st_ctx, &f, &mut click_out);
                        });
                    },
                );
                f_click.textures_delta.clear();
            }
            assert!(
                click_out.actions.contains(&Action::OpenItemInNewTab(42)),
                "filmstrip context menu should emit OpenItemInNewTab(42), got {:?}",
                click_out.actions
            );
        } else {
            panic!("expected filmstrip context menu item {target_label:?}");
        }
    }

    #[test]
    fn status_strip_two_home_placement_and_wake_on_rating_or_switcher_change() {
        let tr = Tr::new(Language::English);
        let palette = Palette::new(SystemLook { dark: true, accent: None });
        let sidebar_data = SidebarData::default();
        let scope = SidebarScope::default();
        let filter = GridFilter::default();
        let mut items = vec![sample_item(1, "DSCF0001.RAF")];
        items[0].rating = Some(0);
        let thumbs = HashMap::new();
        let tabs = [TabHeader { id: 1, title: "All Media".into(), kind: TabKind::Viewer, active: true, filtered: false }];
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));

        fn collect_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, Pos2)> {
            let mut out = Vec::new();
            fn walk(shape: &Shape, out: &mut Vec<(String, Pos2)>) {
                match shape {
                    Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                    Shape::Text(ts) => out.push((ts.galley.text().to_owned(), ts.pos)),
                    _ => {}
                }
            }
            for cs in shapes {
                walk(&cs.shape, &mut out);
            }
            out
        }

        // 1. Right sidebar OPEN in full view -> JPG|RAW + rating live in Inspector top header (right edge),
        //    and are NOT duplicated in the floating top pill over the photo.
        let ctx_open = egui::Context::default();
        let mut st_open = WindowUi { sidebar: false, inspector: true, ..WindowUi::default() };
        st_open.extra.reduce_motion = true;
        st_open.extra.raw_jpg_paired_keys.insert(1);
        let mut f_open = test_frame(&tr, &palette, &sidebar_data, &scope, &filter, &tabs, &items, &thumbs);
        f_open.video_playing = None;
        let mut out_open = Output::default();
        let mut full_open = ctx_open.run_ui(
            egui::RawInput { screen_rect: Some(screen), time: Some(0.1), ..Default::default() },
            |ui| {
                out_open = crate::chrome::show(ui, &mut st_open, f_open);
            },
        );
        full_open.textures_delta.clear();
        let texts_open = collect_texts(&full_open.shapes);
        let jpg_top_positions: Vec<Pos2> =
            texts_open.iter().filter(|(t, p)| t == "JPG" && p.y < 34.0).map(|(_, p)| *p).collect();
        let raw_top_positions: Vec<Pos2> =
            texts_open.iter().filter(|(t, p)| t == "RAW" && p.y < 34.0).map(|(_, p)| *p).collect();
        assert_eq!(
            jpg_top_positions.len(),
            1,
            "JPG should appear once in the top band (in right sidebar header), got {jpg_top_positions:?}"
        );
        assert_eq!(
            raw_top_positions.len(),
            1,
            "RAW should appear once in the top band (in right sidebar header), got {raw_top_positions:?}"
        );
        assert!(
            jpg_top_positions[0].x > 950.0 && raw_top_positions[0].x > 950.0,
            "JPG|RAW switcher must sit in the top of the right sidebar, not over the photo: jpg={:?}, raw={:?}",
            jpg_top_positions[0],
            raw_top_positions[0]
        );

        // 2. Right sidebar COLLAPSED and pointer idle (chrome faded out):
        //    changing rating or JPG/RAW wakes the top status pill and starts animations!
        let ctx_idle = egui::Context::default();
        let mut st_idle = WindowUi { sidebar: false, inspector: false, ..WindowUi::default() };
        st_idle.extra.raw_jpg_paired_keys.insert(1);
        st_idle.viewer_chrome_last_active = Some(Instant::now() - Duration::from_secs(5));
        st_idle.viewer_last_pointer = Some(Pos2::new(640.0, 400.0));
        let pane_id = st_idle.extra.workspace_tree.focused_pane_id;

        // Establish baseline while idle so chrome_alpha reaches 0.0.
        let mut f_idle = test_frame(&tr, &palette, &sidebar_data, &scope, &filter, &tabs, &items, &thumbs);
        f_idle.video_playing = None;
        f_idle.compare = CompareChoice::Off;
        for t in [1.0, 2.0] {
            let mut out = Output::default();
            let mut full = ctx_idle.run_ui(
                egui::RawInput { screen_rect: Some(screen), time: Some(t), ..Default::default() },
                |ui| {
                    egui::CentralPanel::no_frame().show(ui, |ui| {
                        let _ = viewer_area(ui, ui.max_rect(), &mut st_idle, &f_idle, &mut out);
                    });
                },
            );
            full.textures_delta.clear();
            if t == 2.0 {
                assert!(
                    out.glass_primitives.is_empty(),
                    "idle collapsed viewer should hide chrome before rating change, got {}",
                    out.glass_primitives.len()
                );
            }
        }

        // Now rate the item 4 stars -> top pill wakes (1 glass pill ONLY, bottom bar stays hidden!) & animates.
        items[0].rating = Some(4);
        let mut f_rated = test_frame(&tr, &palette, &sidebar_data, &scope, &filter, &tabs, &items, &thumbs);
        f_rated.video_playing = None;
        f_rated.compare = CompareChoice::Off;
        let mut out_rated = Output::default();
        let mut full_rated = ctx_idle.run_ui(
            egui::RawInput { screen_rect: Some(screen), time: Some(2.1), ..Default::default() },
            |ui| {
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let _ = viewer_area(ui, ui.max_rect(), &mut st_idle, &f_rated, &mut out_rated);
                });
            },
        );
        full_rated.textures_delta.clear();
        let rated_texts = collect_texts(&full_rated.shapes);
        assert!(
            rated_texts.iter().any(|(t, p)| t == "RAW" && p.y < 40.0),
            "woken top pill should display JPG/RAW switcher at top, got {rated_texts:?}"
        );
        assert_eq!(
            out_rated.glass_primitives.len(),
            1,
            "rating while idle should wake ONLY the top status pill (not bottom toolbar)"
        );
        assert!(
            crate::status_strip::has_active_animation(&ctx_idle, pane_id),
            "rating change must trigger active star celebration & glitter animation"
        );

        // Now toggle JPG/RAW while still collapsed -> switcher celebration triggers too.
        st_idle.extra.showing_jpeg_companion = true;
        let mut out_pair = Output::default();
        let mut full_pair = ctx_idle.run_ui(
            egui::RawInput { screen_rect: Some(screen), time: Some(3.6), ..Default::default() },
            |ui| {
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let _ = viewer_area(ui, ui.max_rect(), &mut st_idle, &f_rated, &mut out_pair);
                });
            },
        );
        full_pair.textures_delta.clear();
        assert!(
            crate::status_strip::has_active_animation(&ctx_idle, pane_id),
            "toggling JPG/RAW must trigger active switcher celebration & sparkle burst"
        );
        // After animation lifetime elapses, zero active animations remain (0% idle CPU).
        let mut out_done = Output::default();
        let mut full_done = ctx_idle.run_ui(
            egui::RawInput { screen_rect: Some(screen), time: Some(6.0), ..Default::default() },
            |ui| {
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let _ = viewer_area(ui, ui.max_rect(), &mut st_idle, &f_rated, &mut out_done);
                });
            },
        );
        full_done.textures_delta.clear();
        assert!(
            !crate::status_strip::has_active_animation(&ctx_idle, pane_id),
            "animations must expire cleanly for 0% idle CPU"
        );

        // 3. Video LOG | 709 switcher wakes & animates on LOG change in Focus Mode when sidebar is collapsed.
        let ctx_vid = egui::Context::default();
        let mut st_vid = WindowUi { sidebar: false, inspector: false, focus_mode: true, ..WindowUi::default() };
        st_vid.viewer_chrome_last_active = Some(Instant::now() - Duration::from_secs(5));
        st_vid.viewer_last_pointer = Some(Pos2::new(640.0, 400.0));
        let vid_pane_id = st_vid.extra.workspace_tree.focused_pane_id;
        let vid_items = vec![sample_item(9, "CLIP0001.MOV")];
        let mut f_vid = test_frame(&tr, &palette, &sidebar_data, &scope, &filter, &tabs, &vid_items, &thumbs);
        f_vid.video_playing = Some(true);
        f_vid.log_label = None;
        for t in [1.0, 2.0] {
            let mut out = Output::default();
            let mut full = ctx_vid.run_ui(
                egui::RawInput { screen_rect: Some(screen), time: Some(t), ..Default::default() },
                |ui| {
                    egui::CentralPanel::no_frame().show(ui, |ui| {
                        let _ = viewer_area(ui, ui.max_rect(), &mut st_vid, &f_vid, &mut out);
                    });
                },
            );
            full.textures_delta.clear();
        }
        f_vid.log_label = Some("V-Log");
        let mut out_vid = Output::default();
        let mut full_vid = ctx_vid.run_ui(
            egui::RawInput { screen_rect: Some(screen), time: Some(2.1), ..Default::default() },
            |ui| {
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let _ = viewer_area(ui, ui.max_rect(), &mut st_vid, &f_vid, &mut out_vid);
                });
            },
        );
        full_vid.textures_delta.clear();
        let vid_texts = collect_texts(&full_vid.shapes);
        assert!(
            vid_texts.iter().any(|(t, p)| t == "LOG" && p.y < 40.0)
                && vid_texts.iter().any(|(t, p)| t == "709" && p.y < 40.0),
            "Focus Mode top pill must wake with LOG|709 switcher when LOG changes, got {vid_texts:?}"
        );
        assert!(
            crate::status_strip::has_active_animation(&ctx_vid, vid_pane_id),
            "LOG -> 709 change must trigger switcher celebration animation"
        );

        // 4. Unpaired still (no JPG/RAW pair) still shows its current format badge in the status strip.
        let ctx_unpaired = egui::Context::default();
        let mut st_unpaired = WindowUi { sidebar: false, inspector: true, ..WindowUi::default() };
        st_unpaired.extra.reduce_motion = true;
        let mut jpg_item = sample_item(55, "IMG_5555.jpeg");
        jpg_item.kind = MediaKind::Image;
        let jpg_items = vec![jpg_item];
        let mut f_unpaired = test_frame(&tr, &palette, &sidebar_data, &scope, &filter, &tabs, &jpg_items, &thumbs);
        f_unpaired.video_playing = None;
        let mut full_unpaired = ctx_unpaired.run_ui(
            egui::RawInput { screen_rect: Some(screen), time: Some(0.1), ..Default::default() },
            |ui| {
                let _ = crate::chrome::show(ui, &mut st_unpaired, f_unpaired);
            },
        );
        full_unpaired.textures_delta.clear();
        let unpaired_texts = collect_texts(&full_unpaired.shapes);
        assert!(
            unpaired_texts.iter().any(|(t, p)| t == "JPG" && p.x > 950.0 && p.y < 34.0),
            "unpaired JPEG still should show JPG format badge in right sidebar header, got {unpaired_texts:?}"
        );
        assert!(
            !unpaired_texts.iter().any(|(t, p)| t == "RAW" && p.y < 34.0),
            "unpaired JPEG still must not show RAW switcher option, got {unpaired_texts:?}"
        );
    }

    #[test]
    fn space_drag_and_middle_drag_pan_when_zoomed_in_even_during_mask_and_layer_editing() {
        let tr = Tr::new(Language::English);
        let palette = Palette::new(SystemLook { dark: true, accent: None });
        let sidebar_data = SidebarData::default();
        let scope = SidebarScope::default();
        let filter = GridFilter::default();
        let tabs = vec![TabHeader { id: 1, title: "Viewer".into(), kind: TabKind::Viewer, active: true, filtered: false }];
        let items = vec![sample_item(1, "IMG_0001.jpg"), sample_item(2, "IMG_0002.jpg")];
        let thumbs = HashMap::new();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));

        // 1) Zoomed in with MaskBrush active: Space + left-click drag pans without painting or advancing photo!
        let ctx = egui::Context::default();
        let mut st = WindowUi {
            sidebar: false,
            inspector: false,
            overlay_tool: OverlayTool::MaskBrush,
            active_layer_idx: Some(0),
            ..WindowUi::default()
        };
        st.extra.viewer_image_rect = Some(Rect::from_min_size(Pos2::new(-300.0, -200.0), Vec2::new(2000.0, 1400.0)));
        let mut f = test_frame(&tr, &palette, &sidebar_data, &scope, &filter, &tabs, &items, &thumbs);
        f.video_playing = None;
        f.viewer_zoom_pct = Some(200);
        f.viewer_visible_rect = [0.2, 0.2, 0.5, 0.5];

        // Warm-up layout pass.
        let mut w = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), time: Some(0.1), ..Default::default() }, |ui| {
            let mut o = Output::default();
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut o);
            });
        });
        w.textures_delta.clear();

        // Press Space + Primary at (640, 400) and drag to (700, 435).
        let mut raw_press = egui::RawInput { screen_rect: Some(screen), time: Some(0.2), ..Default::default() };
        raw_press.events.push(egui::Event::Key {
            key: Key::Space,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        raw_press.events.push(egui::Event::PointerMoved(Pos2::new(640.0, 400.0)));
        raw_press.events.push(egui::Event::PointerButton {
            pos: Pos2::new(640.0, 400.0),
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        let mut out_press = Output::default();
        let mut fp = ctx.run_ui(raw_press, |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut out_press);
            });
        });
        fp.textures_delta.clear();
        assert!(
            !out_press.actions.iter().any(|a| matches!(a, Action::BrushDab { .. } | Action::Command(catalog::SELECT_NEXT, _))),
            "Space + Primary press in MaskBrush must not paint or step photo, got {:?}",
            out_press.actions
        );

        let mut raw_move = egui::RawInput { screen_rect: Some(screen), time: Some(0.25), ..Default::default() };
        raw_move.events.push(egui::Event::PointerMoved(Pos2::new(700.0, 435.0)));
        let mut out_move = Output::default();
        let mut fm = ctx.run_ui(raw_move, |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut out_move);
            });
        });
        fm.textures_delta.clear();
        assert!(
            out_move.actions.contains(&Action::ViewerPan { delta: [60.0, 35.0] }),
            "Space + Primary drag in MaskBrush must emit ViewerPan, got {:?}",
            out_move.actions
        );
        assert!(
            !out_move.actions.iter().any(|a| matches!(a, Action::BrushDab { .. })),
            "Space + Primary drag in MaskBrush must not paint brush dabs, got {:?}",
            out_move.actions
        );

        // Release Space while STILL holding Primary and moving -> must keep panning without painting!
        let mut raw_cont = egui::RawInput { screen_rect: Some(screen), time: Some(0.30), ..Default::default() };
        raw_cont.events.push(egui::Event::Key {
            key: Key::Space,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        raw_cont.events.push(egui::Event::PointerMoved(Pos2::new(720.0, 445.0)));
        let mut out_cont = Output::default();
        let mut fc = ctx.run_ui(raw_cont, |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut out_cont);
            });
        });
        fc.textures_delta.clear();
        assert!(
            out_cont.actions.contains(&Action::ViewerPan { delta: [20.0, 10.0] }),
            "releasing Space mid-drag must continue panning until Primary release, got {:?}",
            out_cont.actions
        );
        assert!(
            !out_cont.actions.iter().any(|a| matches!(a, Action::BrushDab { .. })),
            "releasing Space mid-drag must not paint brush dabs, got {:?}",
            out_cont.actions
        );

        // Release Primary.
        let mut raw_rel = egui::RawInput { screen_rect: Some(screen), time: Some(0.35), ..Default::default() };
        raw_rel.events.push(egui::Event::PointerButton {
            pos: Pos2::new(720.0, 445.0),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        });
        let mut fr = ctx.run_ui(raw_rel, |ui| {
            let mut o = Output::default();
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut o);
            });
        });
        fr.textures_delta.clear();

        // 2) Middle-click drag in Crop and MaskLinear (WITHOUT Space) pans without editing!
        for tool in [OverlayTool::Crop, OverlayTool::MaskLinear, OverlayTool::MaskBrush] {
            st.overlay_tool = tool;
            let mut raw_mp = egui::RawInput { screen_rect: Some(screen), time: Some(0.5), ..Default::default() };
            raw_mp.events.push(egui::Event::PointerMoved(Pos2::new(600.0, 400.0)));
            raw_mp.events.push(egui::Event::PointerButton {
                pos: Pos2::new(600.0, 400.0),
                button: egui::PointerButton::Middle,
                pressed: true,
                modifiers: Modifiers::NONE,
            });
            let mut out_mp = Output::default();
            let mut fmp = ctx.run_ui(raw_mp, |ui| {
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut out_mp);
                });
            });
            fmp.textures_delta.clear();

            let mut raw_mm = egui::RawInput { screen_rect: Some(screen), time: Some(0.55), ..Default::default() };
            raw_mm.events.push(egui::Event::PointerMoved(Pos2::new(645.0, 380.0)));
            let mut out_mm = Output::default();
            let mut fmm = ctx.run_ui(raw_mm, |ui| {
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut out_mm);
                });
            });
            fmm.textures_delta.clear();
            assert!(
                out_mm.actions.contains(&Action::ViewerPan { delta: [45.0, -20.0] }),
                "Middle-click drag in {tool:?} must emit ViewerPan, got {:?}",
                out_mm.actions
            );
            assert!(
                !out_mm.actions.iter().any(|a| matches!(
                    a,
                    Action::BrushDab { .. } | Action::DevelopPreview { .. } | Action::DevelopCommit(_)
                )),
                "Middle-click drag in {tool:?} must not edit tool/mask, got {:?}",
                out_mm.actions
            );

            let mut raw_mr = egui::RawInput { screen_rect: Some(screen), time: Some(0.60), ..Default::default() };
            raw_mr.events.push(egui::Event::PointerButton {
                pos: Pos2::new(645.0, 380.0),
                button: egui::PointerButton::Middle,
                pressed: false,
                modifiers: Modifiers::NONE,
            });
            let mut fmr = ctx.run_ui(raw_mr, |ui| {
                let mut o = Output::default();
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut o);
                });
            });
            fmr.textures_delta.clear();
        }

        // 3) Zoomed in with OverlayTool::None: pressing Space must NOT advance to next photo;
        //    Cmd+- zooms out and Cmd+0 resets to Fit.
        st.overlay_tool = OverlayTool::None;
        let mut raw_sp = egui::RawInput { screen_rect: Some(screen), time: Some(0.70), ..Default::default() };
        raw_sp.events.push(egui::Event::Key {
            key: Key::Space,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        raw_sp.events.push(egui::Event::Key {
            key: Key::Minus,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers { command: true, ..Default::default() },
        });
        let mut out_sp = Output::default();
        let mut fsp = ctx.run_ui(raw_sp, |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut out_sp);
            });
        });
        fsp.textures_delta.clear();
        assert!(
            !out_sp.actions.contains(&Action::Command(catalog::SELECT_NEXT, Vec::new())),
            "Space while zoomed in must not advance to next photo, got {:?}",
            out_sp.actions
        );
        assert!(
            out_sp.actions.iter().any(|a| matches!(a, Action::ViewerZoomStep { factor, .. } if *factor < 1.0)),
            "Cmd+- must emit zoom-out ViewerZoomStep action, got {:?}",
            out_sp.actions
        );
    }
}
