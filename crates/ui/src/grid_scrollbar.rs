//! macOS-style overlay scrollbar for the grid.
//!
//! A thin rounded thumb on the right edge: it shows while the grid scrolls,
//! fades out about a second after, widens under the pointer, can be dragged,
//! and a click in the track pages. Geometry and hit-testing are pure so they
//! are unit-tested; the egui glue is [`show`].

use std::time::Duration;

use egui::{Color32, CornerRadius, Pos2, Rect, Sense, Ui, Vec2};

use crate::state::{Action, Output};
use crate::theme::{self, Palette};

/// Width of the interactive strip (kept inside the grid's 12 pt side margin so
/// it never steals a tile click).
pub const TRACK_W: f32 = 12.0;
const THUMB_MIN_H: f32 = 28.0;
const THUMB_W_IDLE: f32 = 5.0;
const THUMB_W_HOVER: f32 = 9.0;
const THUMB_INSET: f32 = 2.0;
/// Seconds the bar stays after the last scroll before it fades.
const LINGER: f64 = 1.0;
const FADE: f32 = 0.25;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geometry {
    pub track: Rect,
    pub thumb: Rect,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Press {
    /// On the thumb; carries the grab offset from its top edge.
    Thumb { grab: f32 },
    PageUp,
    PageDown,
}

/// Track strip on the right edge of `area`.
pub fn track_rect(area: Rect) -> Rect {
    Rect::from_min_max(Pos2::new((area.max.x - TRACK_W).max(area.min.x), area.min.y), area.max)
}

/// Thumb placement for `scroll` (`0..=1`) and `visible` (viewport / document,
/// `0..=1`). `None` when everything fits.
pub fn geometry(track: Rect, scroll: f32, visible: f32) -> Option<Geometry> {
    if !(visible.is_finite() && scroll.is_finite()) || visible >= 0.999 || track.height() < THUMB_MIN_H + 2.0 {
        return None;
    }
    let h = track.height();
    let thumb_h = (visible.clamp(0.0, 1.0) * h).clamp(THUMB_MIN_H, h);
    let travel = (h - thumb_h).max(0.0);
    let top = track.top() + travel * scroll.clamp(0.0, 1.0);
    Some(Geometry { track, thumb: Rect::from_min_size(Pos2::new(track.left(), top), Vec2::new(track.width(), thumb_h)) })
}

/// What a press at `y` (inside the track) lands on.
pub fn press_at(g: &Geometry, y: f32) -> Press {
    if y < g.thumb.top() {
        Press::PageUp
    } else if y > g.thumb.bottom() {
        Press::PageDown
    } else {
        Press::Thumb { grab: y - g.thumb.top() }
    }
}

/// Scroll fraction for dragging the thumb with the pointer at `y`, grabbed `grab` below its top.
pub fn drag_fraction(g: &Geometry, y: f32, grab: f32) -> f32 {
    let travel = (g.track.height() - g.thumb.height()).max(0.0);
    if travel <= 0.0 {
        return 0.0;
    }
    ((y - grab - g.track.top()) / travel).clamp(0.0, 1.0)
}

/// Target scroll fraction for a single track-click page jump (`dir = -1.0` for
/// PageUp, `+1.0` for PageDown).
pub fn page_fraction(scroll: f32, visible: f32, dir: f32) -> f32 {
    if !(scroll.is_finite() && visible.is_finite()) || visible >= 0.999 {
        return scroll.clamp(0.0, 1.0);
    }
    let vis = visible.clamp(0.0, 0.999);
    let page = 0.9 * vis / (1.0 - vis);
    (scroll + dir * page).clamp(0.0, 1.0)
}

/// Draws and drives the scrollbar over `area` (the tile viewport).
pub fn show(ui: &mut Ui, area: Rect, p: &Palette, scroll: f32, visible: f32, reduce_motion: bool, out: &mut Output) {
    let id = ui.make_persistent_id("grid-overlay-scrollbar");
    let track = track_rect(area);
    let ctx = ui.ctx().clone();
    let now = ctx.input(|i| i.time);

    // Remember when the document last moved (scroll or size change).
    let last_key = id.with("last");
    let (prev_scroll, prev_visible, last_move): (f32, f32, f64) =
        ctx.data(|d| d.get_temp(last_key)).unwrap_or((scroll, visible, f64::NEG_INFINITY));
    let moved = (prev_scroll - scroll).abs() > 1e-5 || (prev_visible - visible).abs() > 1e-5;
    let last_move = if moved { now } else { last_move };
    ctx.data_mut(|d| d.insert_temp(last_key, (scroll, visible, last_move)));

    let Some(g) = geometry(track, scroll, visible) else { return };

    let resp = ui.interact(track, id, Sense::click_and_drag());
    let drag_key = id.with("grab");
    let hovered = resp.hovered() || resp.dragged();
    let pointer_y = resp.interact_pointer_pos().or_else(|| ctx.input(|i| i.pointer.latest_pos())).map(|pt| pt.y);

    if resp.hovered()
        && ctx.input(|i| i.pointer.primary_pressed())
        && let Some(y) = pointer_y
    {
        match press_at(&g, y) {
            Press::Thumb { grab } => {
                ctx.data_mut(|d| d.insert_temp(drag_key, grab));
            }
            Press::PageUp => out.actions.push(Action::GridScrollFractionEased(page_fraction(scroll, visible, -1.0))),
            Press::PageDown => out.actions.push(Action::GridScrollFractionEased(page_fraction(scroll, visible, 1.0))),
        }
    }
    if resp.dragged_by(egui::PointerButton::Primary)
        && let (Some(y), Some(grab)) = (pointer_y, ctx.data(|d| d.get_temp::<f32>(drag_key)))
    {
        out.actions.push(Action::GridScrollFraction(drag_fraction(&g, y, grab)));
    }
    if !resp.is_pointer_button_down_on() && !resp.dragged() {
        ctx.data_mut(|d| d.remove_temp::<f32>(drag_key));
    }

    // Visible while scrolling, lingering, hovered or dragged; then fades.
    let since = now - last_move;
    let lingering = since < LINGER;
    let want = hovered || lingering;
    if lingering && !hovered {
        ctx.request_repaint_after(Duration::from_secs_f64((LINGER - since).max(0.0) + 0.01));
    }
    let alpha = theme::anim_bool(&ctx, id.with("alpha"), want, if reduce_motion { 0.0 } else { FADE }, reduce_motion);
    if alpha <= 0.01 {
        return;
    }
    let wide = theme::anim_bool(&ctx, id.with("wide"), hovered, 0.12, reduce_motion);
    let w = THUMB_W_IDLE + (THUMB_W_HOVER - THUMB_W_IDLE) * wide;
    let painter = ui.painter();
    if wide > 0.01 {
        // A faint track appears under the widened thumb, like AppKit's legacy-on-hover bar.
        let track_col = if p.dark { Color32::from_white_alpha(12) } else { Color32::from_black_alpha(10) };
        let tr = Rect::from_min_max(Pos2::new(track.right() - THUMB_INSET * 2.0 - w - 1.0, track.top()), track.max);
        painter.rect_filled(tr, CornerRadius::ZERO, track_col.gamma_multiply(wide * alpha));
    }
    let base = if p.dark { Color32::from_white_alpha(120) } else { Color32::from_black_alpha(110) };
    let active = if p.dark { Color32::from_white_alpha(185) } else { Color32::from_black_alpha(170) };
    let col = lerp_color(base, active, if resp.dragged() { 1.0 } else { wide });
    let r = Rect::from_min_max(
        Pos2::new(g.track.right() - THUMB_INSET - w, g.thumb.top() + 1.0),
        Pos2::new(g.track.right() - THUMB_INSET, g.thumb.bottom() - 1.0),
    );
    painter.rect_filled(r, CornerRadius::same((w * 0.5).round() as u8), col.gamma_multiply(alpha));
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Color32::from_rgba_unmultiplied(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()), l(a.a(), b.a()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area() -> Rect {
        Rect::from_min_size(Pos2::new(100.0, 50.0), Vec2::new(800.0, 600.0))
    }

    #[test]
    fn thumb_geometry_follows_scroll_and_hides_when_everything_fits() {
        let track = track_rect(area());
        assert_eq!(track.right(), 900.0);
        assert_eq!(track.width(), TRACK_W);
        assert!(geometry(track, 0.0, 1.0).is_none());
        let top = geometry(track, 0.0, 0.25).unwrap();
        assert_eq!((top.thumb.top(), top.thumb.height()), (50.0, 150.0));
        let bottom = geometry(track, 1.0, 0.25).unwrap();
        assert!((bottom.thumb.bottom() - track.bottom()).abs() < 1e-4);
        // A huge document keeps a grabbable thumb.
        assert_eq!(geometry(track, 0.5, 0.001).unwrap().thumb.height(), THUMB_MIN_H);
    }

    #[test]
    fn press_pages_outside_the_thumb_and_grabs_inside() {
        let g = geometry(track_rect(area()), 0.5, 0.25).unwrap();
        assert_eq!(press_at(&g, g.thumb.top() - 5.0), Press::PageUp);
        assert_eq!(press_at(&g, g.thumb.bottom() + 5.0), Press::PageDown);
        assert_eq!(press_at(&g, g.thumb.top() + 20.0), Press::Thumb { grab: 20.0 });
    }

    #[test]
    fn dragging_maps_the_pointer_to_the_scroll_fraction_without_a_jump() {
        let g = geometry(track_rect(area()), 0.3, 0.25).unwrap();
        // Grabbing and not moving keeps the current fraction.
        let y = g.thumb.top() + 40.0;
        assert!((drag_fraction(&g, y, 40.0) - 0.3).abs() < 1e-4);
        // Dragging to the extremes clamps.
        assert_eq!(drag_fraction(&g, -1000.0, 40.0), 0.0);
        assert_eq!(drag_fraction(&g, 5000.0, 40.0), 1.0);
        // Half the travel is half the fraction.
        let mid = g.track.top() + (g.track.height() - g.thumb.height()) * 0.5 + 40.0;
        assert!((drag_fraction(&g, mid, 40.0) - 0.5).abs() < 1e-4);
    }

    #[test]
    fn page_fraction_steps_by_ninety_percent_viewport_and_clamps() {
        // When visible = 0.25, max_scroll = 3 * viewport, so 0.9 * viewport = 0.3 of max_scroll.
        assert!((page_fraction(0.5, 0.25, 1.0) - 0.8).abs() < 1e-4);
        assert!((page_fraction(0.5, 0.25, -1.0) - 0.2).abs() < 1e-4);
        assert_eq!(page_fraction(0.1, 0.25, -1.0), 0.0);
        assert_eq!(page_fraction(0.9, 0.25, 1.0), 1.0);
    }
}
