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
/// Clearance height for the floating viewer bottom pill (used by bottom-left
/// progress pill positioning in `chrome.rs`).
pub const VIEWER_HUD_HEIGHT: f32 = 36.0;

const FILMSTRIP_LEFT_MIN: f32 = 70.0;
const FILMSTRIP_LEFT_MAX: f32 = 336.0;
const FILMSTRIP_BOTTOM_MIN: f32 = 64.0;
const FILMSTRIP_BOTTOM_MAX: f32 = 260.0;
const EDGE_PEEK_ZONE: f32 = 16.0;
const PEEK_DWELL_SECS: f64 = 0.18;
const PEEK_GRACE_SECS: f64 = 0.18;

const FLOATING_PILL_HEIGHT: f32 = 34.0;
const FLOATING_PILL_BOTTOM_MARGIN: f32 = 14.0;
const FOCUS_PILL_HEIGHT: f32 = 30.0;
const CHROME_IDLE_SECS: f64 = 2.0;

#[derive(Clone, Copy, Debug, Default)]
struct FilmstripPeekTimer {
    entered_at: Option<f64>,
    left_at: Option<f64>,
}

fn cmd(id: CommandId) -> Action {
    Action::Command(id, Vec::new())
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |u: u8, v: u8| -> u8 {
        (f32::from(u) + (f32::from(v) - f32::from(u)) * t).round().clamp(0.0, 255.0) as u8
    };
    Color32::from_rgba_unmultiplied(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()), mix(a.a(), b.a()))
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
    let p = f.palette;
    let now = Instant::now();
    // Filmstrip is eligible in single-pane Viewer AND in Focus Mode (as an Edge-Peek overlay).
    let eligible = !f.split_active && !f.items.is_empty();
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
    let peek_timer_id = egui::Id::unique("filmstrip-edge-peek-timer");
    let mut peek_timer = ui.ctx().data(|d| d.get_temp::<FilmstripPeekTimer>(peek_timer_id)).unwrap_or_default();

    // Edge-peek hover detection with 180 ms dwell (`PEEK_DWELL_SECS`) & 180 ms grace (`PEEK_GRACE_SECS`).
    if !eligible {
        st.filmstrip_peeked = false;
        st.filmstrip_resizing = false;
        peek_timer = FilmstripPeekTimer::default();
    } else if effective_pinned {
        st.filmstrip_peeked = false;
        peek_timer = FilmstripPeekTimer::default();
    } else if st.filmstrip_resizing {
        st.filmstrip_peeked = true;
        peek_timer.left_at = None;
    } else if st.filmstrip_peeked {
        let keep_open = popup_open || pointer_pos.is_some_and(|pos| full_fs_rect.expand(12.0).contains(pos));
        if keep_open {
            peek_timer.left_at = None;
        } else {
            let left_since = *peek_timer.left_at.get_or_insert(now_s);
            let elapsed = (now_s - left_since).max(0.0);
            if elapsed >= PEEK_GRACE_SECS {
                st.filmstrip_peeked = false;
                peek_timer = FilmstripPeekTimer::default();
            } else {
                let rem_ms = ((PEEK_GRACE_SECS - elapsed) * 1000.0).ceil() as u64 + 16;
                ui.ctx().request_repaint_after(Duration::from_millis(rem_ms));
            }
        }
    } else {
        let peek_zone = match st.filmstrip_edge {
            FilmstripEdge::Left => Rect::from_min_max(
                rect.min,
                Pos2::new((rect.min.x + EDGE_PEEK_ZONE).min(rect.max.x), rect.max.y),
            ),
            FilmstripEdge::Bottom => Rect::from_min_max(
                Pos2::new(rect.min.x, (rect.max.y - EDGE_PEEK_ZONE).max(rect.min.y)),
                rect.max,
            ),
        };
        if pointer_pos.is_some_and(|pos| peek_zone.contains(pos)) {
            if st.viewer_last_pointer.is_none() {
                // Immediate activation if pointer spawned inside the peek zone on frame 0.
                st.filmstrip_peeked = true;
                peek_timer = FilmstripPeekTimer::default();
            } else {
                let entered = *peek_timer.entered_at.get_or_insert(now_s);
                let elapsed = (now_s - entered).max(0.0);
                if elapsed >= PEEK_DWELL_SECS {
                    st.filmstrip_peeked = true;
                    peek_timer.entered_at = None;
                    peek_timer.left_at = None;
                } else {
                    let rem_ms = ((PEEK_DWELL_SECS - elapsed) * 1000.0).ceil() as u64 + 16;
                    ui.ctx().request_repaint_after(Duration::from_millis(rem_ms));
                }
            }
        } else {
            peek_timer.entered_at = None;
        }
    }
    ui.ctx().data_mut(|d| d.insert_temp(peek_timer_id, peek_timer));

    let show_target = eligible && (effective_pinned || st.filmstrip_peeked);
    let slide_t = ui.ctx().animate_bool_with_time(egui::Id::unique("filmstrip-slide"), show_target, 0.18);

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

    // Calm auto-hide idle fade for viewer chrome (Swift `ViewerView` parity).
    let moved = match (pointer_pos, st.viewer_last_pointer) {
        (Some(cur), Some(prev)) => cur.distance(prev) > 1.5 && rect.contains(cur),
        (Some(cur), None) => rect.contains(cur),
        _ => false,
    };
    if let Some(cur) = pointer_pos {
        st.viewer_last_pointer = Some(cur);
    }

    let in_chrome_band = pointer_pos.is_some_and(|pos| {
        photo_rect.contains(pos) && (pos.y <= photo_rect.min.y + 56.0 || pos.y >= photo_rect.max.y - 56.0)
    });
    let video_paused = f.video_playing == Some(false);
    let compare_drag_id = ui.make_persistent_id("viewer-split-divider");
    let compare_dragging = ui.ctx().is_being_dragged(compare_drag_id);
    let keep_awake = in_chrome_band || video_paused || popup_open || compare_dragging || st.filmstrip_resizing;

    if moved || keep_awake || st.viewer_chrome_last_active.is_none() {
        st.viewer_chrome_last_active = Some(now);
    }
    let elapsed = st.viewer_chrome_last_active.map_or(0.0, |t| now.saturating_duration_since(t).as_secs_f64());
    let chrome_wanted = keep_awake || elapsed < CHROME_IDLE_SECS;
    let chrome_alpha = ui.ctx().animate_bool_with_time(egui::Id::unique("viewer-chrome-fade"), chrome_wanted, 0.24);

    // Schedule a single wake-up when resting over the middle of the photo so the
    // HUD fades out smoothly after 2.4 s without polling.
    if chrome_wanted && !keep_awake {
        let remaining_ms = ((CHROME_IDLE_SECS - elapsed).max(0.05) * 1000.0).ceil() as u64 + 60;
        ui.ctx().request_repaint_after(Duration::from_millis(remaining_ms.min(2500)));
    }

    // 1. Photo canvas interaction sits BELOW floating pills and overlay filmstrip.
    let canvas_resp = if photo_rect.width() > 2.0 && photo_rect.height() > 2.0 {
        Some(ui.interact(photo_rect, ui.make_persistent_id("viewer-canvas"), Sense::click_and_drag()))
    } else {
        None
    };

    let mut overlay_blocked = false;

    // 2. Compare split divider & Before/After badges.
    if photo_rect.width() > 2.0 && photo_rect.height() > 2.0 {
        overlay_blocked |= paint_compare_overlay(ui, photo_rect, st, p, f, out);
    }

    // 2b. 120 Hz On-Canvas Tools & Overlays (`overlays.rs`).
    if photo_rect.width() > 2.0 && photo_rect.height() > 2.0 {
        overlay_blocked |= crate::overlays::show_canvas_overlays(ui, photo_rect, st, f, out);
    }

    // 3. Auto-hiding floating Top StatusStrip & Back-to-Grid button.
    let left_fs_docked =
        eligible && effective_pinned && st.filmstrip_edge == FilmstripEdge::Left && slide_t > 0.5;
    if !st.focus_mode && chrome_alpha > 0.01 && photo_rect.width() > 2.0 && photo_rect.height() > 2.0 {
        overlay_blocked |=
            paint_floating_top_chrome(ui, photo_rect, st, left_fs_docked, chrome_alpha, p, f, out);
    }

    // 4. Auto-hiding serene floating Bottom Pill (or minimal Focus pill).
    let bottom_overlay_lift =
        if is_overlay && eligible && st.filmstrip_edge == FilmstripEdge::Bottom && slide_t > 0.01 {
            bottom_h * slide_t
        } else {
            0.0
        };
    if chrome_alpha > 0.01 && photo_rect.width() > 2.0 && photo_rect.height() > 2.0 {
        if st.focus_mode {
            overlay_blocked |= paint_floating_focus_pill(ui, photo_rect, st, chrome_alpha, p, f, out);
        } else {
            overlay_blocked |=
                paint_floating_bottom_pill(ui, photo_rect, bottom_overlay_lift, st, chrome_alpha, p, f, out);
        }
    }

    // 5. Filmstrip (docked beside/below photo, or translucent edge-peek overlay ON TOP).
    if let Some(fs_rect) = filmstrip_rect {
        overlay_blocked |= paint_filmstrip(ui, fs_rect, rect, is_overlay, slide_t, st, f, out);
    }

    // 6. Photo zoom / pan / double-click gestures ONLY when not hitting HUD or filmstrip.
    if let Some(resp) = canvas_resp {
        handle_photo_gestures(ui, photo_rect, &resp, overlay_blocked, out);
    }

    handle_viewer_shortcuts(ui, st, f, out);

    photo_rect
}

// ---- Edge-Peek & Pinned Filmstrip ------------------------------------------

#[allow(clippy::too_many_arguments)]
fn paint_filmstrip(
    ui: &mut Ui,
    fs_rect: Rect,
    clip_rect: Rect,
    is_overlay: bool,
    slide_t: f32,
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
            let bg_resp = ui.interact(visible_rect, ui.make_persistent_id("filmstrip-bg-blocker"), Sense::click());
            if bg_resp.hovered() || bg_resp.is_pointer_button_down_on() {
                blocked = true;
            }
        }

        let surface = if is_overlay {
            if p.dark {
                Color32::from_rgba_unmultiplied(0x1c, 0x1c, 0x20, (228.0 * slide_t.clamp(0.2, 1.0)) as u8)
            } else {
                Color32::from_rgba_unmultiplied(0xf0, 0xf0, 0xf4, (232.0 * slide_t.clamp(0.2, 1.0)) as u8)
            }
        } else {
            p.sidebar
        };
        ui.painter().rect_filled(fs_rect, CornerRadius::ZERO, surface);

        // Leave top clearance when Left filmstrip touches the window's top-left corner
        // (sidebar closed, single tab) so floating chrome buttons never cover card #1.
        let top_inset = if edge == FilmstripEdge::Left && !st.sidebar && f.tabs.len() <= 1 && !f.split_active {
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

        // Virtualized 4:3 filmstrip cards.
        match edge {
            FilmstripEdge::Left => paint_filmstrip_vertical(ui, scroll_rect, p, f, selection_changed, out),
            FilmstripEdge::Bottom => paint_filmstrip_horizontal(ui, scroll_rect, p, f, selection_changed, out),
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
                                st.filmstrip_peeked = false;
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
                                st.filmstrip_peeked = false;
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
        let handle_resp = ui.interact(handle_rect, ui.make_persistent_id("filmstrip-resize"), Sense::drag());
        let resize_cursor = match edge {
            FilmstripEdge::Left => CursorIcon::ResizeHorizontal,
            FilmstripEdge::Bottom => CursorIcon::ResizeVertical,
        };
        if handle_resp.hovered() || handle_resp.dragged() {
            ui.ctx().set_cursor_icon(resize_cursor);
            blocked = true;
        }
        st.filmstrip_resizing = handle_resp.dragged();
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
            egui::Id::unique("filmstrip-sep-hover"),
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

fn paint_filmstrip_vertical(
    ui: &mut Ui,
    rect: Rect,
    p: &Palette,
    f: &Frame<'_>,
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

    // Full filmstrip card context menu.
    resp.context_menu(|ui| {
        if ui.button(f.tr.t("sidebar-open-new-tab")).clicked() {
            if !active {
                out.actions.push(Action::SelectFilmstripIndex(idx));
            }
            out.actions.push(Action::OpenInNewTab(f.scope.clone()));
            ui.close();
        }
        if ui.button(f.tr.t("sidebar-open-split")).clicked() {
            if !active {
                out.actions.push(Action::SelectFilmstripIndex(idx));
            }
            out.actions.push(Action::OpenInSplit(f.scope.clone()));
            ui.close();
        }
        ui.separator();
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
    let name = f
        .selected_item
        .and_then(|it| it.path.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let counter_str = f.selected_index.map(|idx| format!("{} / {}", idx + 1, f.total_items));
    let exit_label = format!("{}  ⇧F", f.tr.t("viewer-exit-focus"));
    let is_video = f.video_playing.is_some();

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
    let video_w = if is_video { 5.0 + 6.0 + 28.0 + 6.0 + 28.0 } else { 0.0 };
    let right_fixed = 5.0 + 6.0 + 28.0 + 6.0 + exit_w;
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
    add_item(28.0);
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

        let bg_resp = ui.interact(pill_rect, ui.make_persistent_id("viewer-focus-pill-bg"), Sense::click());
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

            if let Some(playing) = f.video_playing {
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

            if widgets::chrome_icon_button(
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
    bottom_overlay_lift: f32,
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
    let is_video = f.video_playing.is_some();
    let has_edit = f.selected_item.is_some_and(|it| it.has_edit)
        || f.recipe.is_some_and(|r| !r.is_visually_neutral());
    let show_filmstrip_pin = !f.split_active && !f.items.is_empty();

    let zoom_text = match f.viewer_zoom_pct {
        Some(100) => f.tr.t("viewer-zoom-actual"),
        Some(pct) => format!("{pct}%"),
        None => f.tr.t("viewer-fit"),
    };
    let zoom_w = (ui
        .painter()
        .layout_no_wrap(zoom_text.clone(), FontId::new(11.0, FontFamily::Monospace), glass_p.secondary)
        .size()
        .x
        + 14.0)
        .max(40.0);

    let show_video_step_shuttle = is_video && max_pill_w >= 460.0;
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
    let show_volume_slider = is_video && max_pill_w >= 680.0;
    let log_text = match f.log_label {
        Some(lbl) => format!("LOG · {lbl}"),
        None => "LOG".to_owned(),
    };
    let log_w = if is_video {
        ui.painter()
            .layout_no_wrap(log_text.clone(), FontId::new(10.5, semibold()), glass_p.text)
            .size()
            .x
            + 12.0
    } else {
        0.0
    };

    let show_compare = (has_edit || f.compare != CompareChoice::Off) && max_pill_w >= 420.0;
    let compare_w = if show_compare { measure_compare_pill_width(ui, &glass_p, f) } else { 0.0 };
    let show_diag = !is_video && max_pill_w >= 360.0;
    let diag_w = if show_diag { 24.0 + 4.0 + 24.0 + 4.0 + 44.0 } else { 0.0 };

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
        add_item(log_w);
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
    add_item(26.0); // surround bg swatch
    if show_filmstrip_pin {
        add_item(28.0); // filmstrip pin toggle
    }
    add_item(28.0); // focus mode
    add_item(5.0); // hairline
    add_item(zoom_w);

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

        let bg_resp = ui.interact(pill_rect, ui.make_persistent_id("viewer-bottom-pill-bg"), Sense::click());
        if bg_resp.hovered() || bg_resp.is_pointer_button_down_on() {
            blocked = true;
        }

        paint_floating_capsule_shell(ui, pill_rect, is_light, chrome_alpha, 0.0, out);

        let inner = pill_rect.shrink2(Vec2::new(11.0, 2.0));
        ui.scope_builder(UiBuilder::new().max_rect(inner).layout(Layout::left_to_right(Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = gap;

            // Video transport (ONLY when video): `<`, Play/Pause, `>`, J/K/L Shuttle, Scrub, Volume, LOG.
            if let Some(playing) = f.video_playing {
                if show_video_step_shuttle
                    && paint_glass_micro_pill(ui, &glass_p, "<", false)
                        .on_hover_text("Previous frame (,)")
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
                        .on_hover_text("Next frame (.)")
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

                if paint_glass_micro_pill(ui, &glass_p, &log_text, f.log_label.is_some())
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

            // Surround Background micro-swatch (`Dark -> Black -> MidGrey -> White`).
            let next_bg = next_surround_bg(f.surround_bg);
            let bg_tip = format!("{}: {}", f.tr.t("viewer-bg"), surround_bg_label(f, f.surround_bg));
            if paint_surround_bg_button(ui, &glass_p, f.surround_bg, &bg_tip).clicked() {
                out.actions.push(Action::SetSurroundBg(next_bg));
            }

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
                        st.filmstrip_peeked = false;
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

fn next_shuttle_reverse(cur: f32) -> f32 {
    if cur >= 0.0 {
        -1.0
    } else if cur > -2.0 {
        -2.0
    } else if cur > -4.0 {
        -4.0
    } else {
        -8.0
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
        SurroundBg::LightGrey => "Light Grey".to_owned(),
        SurroundBg::White => f.tr.t("viewer-bg-white"),
    }
}

// ---- Compare Split Overlay, Photo Gestures & Floating Top StatusStrip ------

fn paint_compare_overlay(
    ui: &mut Ui,
    photo: Rect,
    st: &WindowUi,
    p: &Palette,
    f: &Frame<'_>,
    out: &mut Output,
) -> bool {
    let mut blocked = false;
    let compare_pill_y = if st.focus_mode { photo.min.y + 12.0 } else { photo.min.y + 44.0 };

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
            blocked = true;
        }
        if handle_resp.dragged()
            && let Some(ptr) = handle_resp.interact_pointer_pos()
        {
            let next_pos = ((ptr.x - photo.min.x) / photo.width().max(1.0)).clamp(0.05, 0.95);
            out.actions.push(Action::SetCompare(CompareChoice::Split(next_pos)));
        }

        let painter = ui.painter().with_clip_rect(photo);
        painter.vline(div_x - 1.5, photo.y_range(), Stroke::new(1.0, Color32::from_black_alpha(120)));
        painter.vline(div_x + 1.5, photo.y_range(), Stroke::new(1.0, Color32::from_black_alpha(120)));
        painter.vline(div_x, photo.y_range(), Stroke::new(2.0, Color32::from_white_alpha(235)));

        let center = Pos2::new(div_x, photo.center().y);
        let hot = ui.ctx().animate_bool_with_time(
            handle_resp.id.with("split-hot"),
            handle_resp.hovered() || handle_resp.dragged(),
            0.10,
        );
        let radius = 13.0 + 1.6 * hot;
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

        paint_compare_glass_badge(ui, &painter, Pos2::new(photo.min.x + 12.0, compare_pill_y), Align2::LEFT_TOP, &f.tr.t("viewer-before"), f.surround_bg, out);
        paint_compare_glass_badge(ui, &painter, Pos2::new(photo.max.x - 12.0, compare_pill_y), Align2::RIGHT_TOP, &f.tr.t("viewer-after"), f.surround_bg, out);
    } else if f.compare == CompareChoice::SideBySide {
        let painter = ui.painter().with_clip_rect(photo);
        let mid_x = photo.center().x;
        painter.vline(mid_x, photo.y_range(), Stroke::new(1.0, Color32::from_white_alpha(120)));
        paint_compare_glass_badge(ui, &painter, Pos2::new(photo.min.x + 12.0, compare_pill_y), Align2::LEFT_TOP, &f.tr.t("viewer-before"), f.surround_bg, out);
        paint_compare_glass_badge(ui, &painter, Pos2::new(photo.max.x - 12.0, compare_pill_y), Align2::RIGHT_TOP, &f.tr.t("viewer-after"), f.surround_bg, out);
    } else if f.compare == CompareChoice::Before {
        let painter = ui.painter().with_clip_rect(photo);
        paint_compare_glass_badge(ui, &painter, Pos2::new(photo.min.x + 12.0, compare_pill_y), Align2::LEFT_TOP, &f.tr.t("viewer-before"), f.surround_bg, out);
    }

    blocked
}

fn handle_photo_gestures(
    ui: &Ui,
    photo: Rect,
    resp: &Response,
    overlay_blocked: bool,
    out: &mut Output,
) {
    if overlay_blocked {
        return;
    }
    let to_local = |pos: Pos2| [pos.x - photo.min.x, pos.y - photo.min.y];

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

    if resp.hovered() {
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
/// floating translucent `StatusStrip` capsule (`filename · 5-star quick bar ·
/// video LOG badge · i / N`) over the top of `photo`, smoothly faded by
/// `chrome_alpha`. Returns `true` if the pointer is interacting with either
/// floating control.
#[allow(clippy::too_many_arguments)]
fn paint_floating_top_chrome(
    ui: &mut Ui,
    photo: Rect,
    st: &WindowUi,
    left_fs_docked: bool,
    chrome_alpha: f32,
    p: &Palette,
    f: &Frame<'_>,
    out: &mut Output,
) -> bool {
    let mut blocked = false;
    let is_light = f.surround_bg.is_light();
    let glass_p = hud_glass_palette(p, f.surround_bg);
    let center_y = photo.min.y + 18.0;
    let touches_top = f.tabs.len() <= 1 && !f.split_active;

    // Back-to-grid button (`←`) on top-left (single-button GlassPill with `interactive_press`!).
    let back_left = if touches_top && !st.sidebar && !left_fs_docked {
        photo.min.x + f.leading_inset.max(10.0) + 68.0
    } else {
        photo.min.x + 12.0
    };
    let back_rect = Rect::from_min_size(Pos2::new(back_left, center_y - 12.0), Vec2::new(28.0, 24.0));
    if !f.split_active && back_rect.max.x < photo.max.x - 16.0 {
        let pointer_in_back = ui.ctx().input(|i| i.pointer.hover_pos()).is_some_and(|pos| back_rect.contains(pos));
        if pointer_in_back {
            blocked = true;
        }
        ui.scope_builder(UiBuilder::new().max_rect(back_rect), |ui| {
            ui.multiply_opacity(chrome_alpha);
            ui.set_clip_rect(photo);

            let back_resp = ui
                .interact(back_rect, ui.make_persistent_id("viewer-back-to-grid"), Sense::click())
                .on_hover_text(f.tr.t("viewer-back-to-grid"));
            if back_resp.hovered() || back_resp.is_pointer_button_down_on() {
                blocked = true;
            }
            if back_resp.clicked() {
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

    // Centered floating StatusStrip capsule (`filename · color dot · 5-star quick bar · RAW+JPG ↓ · LOG · i / N`).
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
    let label_rgb = item.label.as_deref().and_then(color_label_rgb);
    let is_raw_jpg_pair = st.extra.raw_jpg_paired_keys.contains(&item.key);
    let counter_str = f.selected_index.map(|i| format!("{} / {}", i + 1, f.total_items));

    let show_name = avail_w >= 250.0 && !name.is_empty();
    let show_stars = avail_w >= 180.0;
    let name_max_w = if show_name {
        (avail_w - 220.0).clamp(64.0, 200.0)
    } else {
        0.0
    };
    let name_w = if show_name {
        let g = ui.painter().layout_no_wrap(name.clone(), FontId::new(12.0, semibold()), glass_p.text);
        g.size().x.min(name_max_w) + 6.0
    } else {
        0.0
    };
    let dot_w = if label_rgb.is_some() { 14.0 } else { 0.0 };
    let stars_w = if show_stars { 5.0 * 14.0 + 4.0 * 2.0 + 6.0 } else { 0.0 };
    let raw_jpg_label = if st.extra.showing_jpeg_companion { "JPG ↓" } else { "RAW+JPG ↓" };
    let raw_jpg_w = if is_raw_jpg_pair {
        ui.painter().layout_no_wrap(raw_jpg_label.to_owned(), FontId::new(10.5, semibold()), glass_p.text).size().x + 18.0
    } else {
        0.0
    };
    let log_w = if is_video {
        let txt = match f.log_label {
            Some(l) => format!("LOG · {l}"),
            None => "LOG".to_owned(),
        };
        ui.painter().layout_no_wrap(txt, FontId::new(10.5, semibold()), glass_p.text).size().x + 18.0
    } else {
        0.0
    };
    let counter_w = counter_str.as_deref().map_or(0.0, |c| {
        ui.painter().layout_no_wrap(c.to_owned(), FontId::new(11.0, FontFamily::Monospace), glass_p.secondary).size().x + 8.0
    });

    let pill_w = (22.0 + name_w + dot_w + stars_w + raw_jpg_w + log_w + counter_w).min(avail_w);
    let pill_h = 26.0;
    let ideal_left = (photo.center().x - pill_w * 0.5).clamp(left_bound, (right_bound - pill_w).max(left_bound));
    let pill_rect = Rect::from_min_size(Pos2::new(ideal_left, center_y - pill_h * 0.5), Vec2::new(pill_w, pill_h));

    let pointer_in_pill = ui.ctx().input(|i| i.pointer.hover_pos()).is_some_and(|pos| pill_rect.contains(pos));
    if pointer_in_pill {
        blocked = true;
    }

    ui.scope_builder(UiBuilder::new().max_rect(pill_rect), |ui| {
        ui.multiply_opacity(chrome_alpha);
        ui.set_clip_rect(photo);

        let pill_bg_resp = ui.interact(pill_rect, ui.make_persistent_id("viewer-status-strip-bg"), Sense::click());
        if pill_bg_resp.hovered() || pill_bg_resp.is_pointer_button_down_on() {
            blocked = true;
        }

        paint_floating_capsule_shell(ui, pill_rect, is_light, chrome_alpha, 0.0, out);

        let inner = pill_rect.shrink2(Vec2::new(10.0, 2.0));
        ui.scope_builder(UiBuilder::new().max_rect(inner).layout(Layout::left_to_right(Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;

            if show_name {
                paint_truncated_inline_label(
                    ui,
                    &name,
                    name_max_w,
                    FontId::new(12.0, semibold()),
                    glass_p.text,
                );
            }

            if let Some(rgb) = label_rgb {
                let (dr, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                ui.painter().circle_filled(dr.center(), 4.2, rgb);
                ui.painter().circle_stroke(dr.center(), 4.2, Stroke::new(0.8, glass_p.pill_stroke));
            }

            if show_stars {
                let cur_rating = item.rating.unwrap_or(0);
                if let Some(next_rating) = widgets::star_rating_bar(ui, &glass_p, cur_rating, 12.5) {
                    out.actions.push(Action::SetRating(next_rating));
                }
            }

            if is_raw_jpg_pair
                && paint_glass_micro_pill(ui, &glass_p, raw_jpg_label, st.extra.showing_jpeg_companion)
                    .on_hover_text("Toggle RAW / paired JPEG companion")
                    .clicked()
            {
                out.actions.push(Action::ToggleRawJpegCompanion);
            }

            if is_video {
                let (log_text, log_active) = match f.log_label {
                    Some(lbl) => (format!("LOG · {lbl}"), true),
                    None => ("LOG".to_owned(), false),
                };
                if paint_glass_micro_pill(ui, &glass_p, &log_text, log_active)
                    .on_hover_text(f.tr.t("cmd-view-cycle-log"))
                    .clicked()
                {
                    out.actions.push(Action::CycleLogProfile);
                }
            }

            if let Some(counter) = counter_str {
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
    let radius = CornerRadius::same(11);
    widgets::emit_glass_pill(out, rect, ui.ctx().pixels_per_point(), is_light, 0.0, 0.0, 1.0);
    let fill = if is_light {
        Color32::from_rgba_unmultiplied(0xf4, 0xf4, 0xf7, 200)
    } else {
        Color32::from_rgba_unmultiplied(0x14, 0x14, 0x17, 188)
    };
    let stroke = if is_light {
        Stroke::new(1.0, Color32::from_black_alpha(32))
    } else {
        Stroke::new(1.0, Color32::from_white_alpha(44))
    };
    painter.rect_filled(rect, radius, fill);
    painter.rect_stroke(rect, radius, stroke, StrokeKind::Inside);
    let pos = Pos2::new(rect.center().x - galley.size().x * 0.5, rect.center().y - galley.size().y * 0.5);
    painter.galley(pos, galley, fg);
}

// ---- Viewer Keyboard Shortcuts ----------------------------------------------

fn handle_viewer_shortcuts(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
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

        // Esc -> exit active canvas tool first, or close viewer.
        if input.consume_key(Modifiers::NONE, Key::Escape) {
            if st.overlay_tool != crate::state::OverlayTool::None {
                st.overlay_tool = crate::state::OverlayTool::None;
                out.actions.push(Action::SetOverlayTool(crate::state::OverlayTool::None));
            } else {
                out.actions.push(Action::ViewerClose);
            }
        }

        // Diagnostics shortcuts: `P` Focus Peaking, `W` Clipping Warnings.
        if input.consume_key(Modifiers::NONE, Key::P) {
            st.diagnostics.focus_peaking = !st.diagnostics.focus_peaking;
            out.actions.push(Action::SetDiagnostics(st.diagnostics));
        }
        if input.consume_key(Modifiers::NONE, Key::W) {
            st.diagnostics.clipping_warnings = !st.diagnostics.clipping_warnings;
            out.actions.push(Action::SetDiagnostics(st.diagnostics));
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

        // Video J/K/L shuttle (`-8×..+8×`) & `,`/`.` single-frame step; M mute on video / Red Mask on stills.
        if is_video {
            if input.consume_key(Modifiers::NONE, Key::J) {
                let next = next_shuttle_reverse(st.extra.video_shuttle_rate);
                st.extra.video_shuttle_rate = next;
                out.actions.push(Action::VideoShuttle(next));
            }
            if input.consume_key(Modifiers::NONE, Key::K) {
                st.extra.video_shuttle_rate = 0.0;
                out.actions.push(Action::VideoShuttle(0.0));
                out.actions.push(Action::VideoTogglePlay);
            }
            if input.consume_key(Modifiers::NONE, Key::L) {
                let next = next_shuttle_forward(st.extra.video_shuttle_rate);
                st.extra.video_shuttle_rate = next;
                out.actions.push(Action::VideoShuttle(next));
            }
            if input.consume_key(Modifiers::NONE, Key::M) {
                out.actions.push(Action::VideoToggleMute);
            }
            if input.consume_key(Modifiers::NONE, Key::Comma) {
                out.actions.push(Action::VideoStepFrames(-1));
            }
            if input.consume_key(Modifiers::NONE, Key::Period) {
                out.actions.push(Action::VideoStepFrames(1));
            }
        } else {
            if input.consume_key(Modifiers::NONE, Key::M) {
                st.show_mask_overlay = !st.show_mask_overlay;
            }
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
                CompareChoice::Before | CompareChoice::Split(_) | CompareChoice::SideBySide => CompareChoice::Off,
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
