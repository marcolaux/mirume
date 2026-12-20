use std::time::{Duration, Instant};

use egui::{
    Align, CornerRadius, FontFamily, FontId, Layout, Margin, Order, Pos2, Rect, RichText, Sense, Stroke, StrokeKind,
    Ui, UiBuilder, Vec2,
};

use super::tokens::{
    Radius, SemanticTone, Type, blend_over_opaque, card_fill, card_stroke, notice_bar_fill, notice_border_color,
    preferences_canvas,
};
use crate::icons::{self, Icon};
use crate::state::{Output, ToastMessage};
use crate::theme::{self, Palette, SurroundScheme, semibold};

// ============================================================================
// 7. Status Badges, Callouts & Strictly-Opaque Notice Bars
// ============================================================================

/// Compact semantic pill badge (strictly opaque blended fill).
pub fn status_badge(ui: &mut Ui, p: &Palette, text: &str, tone: SemanticTone, with_dot: bool) {
    let fg = match tone {
        SemanticTone::Neutral => p.secondary,
        _ => tone.color(p),
    };
    let bg = match tone {
        SemanticTone::Neutral => blend_over_opaque(card_fill(p), p.secondary, if p.dark { 0.14 } else { 0.10 }),
        _ => blend_over_opaque(card_fill(p), tone.color(p), if p.dark { 0.18 } else { 0.12 }),
    };
    let rim = match tone {
        SemanticTone::Neutral => card_stroke(p),
        _ => blend_over_opaque(card_fill(p), tone.color(p), if p.dark { 0.36 } else { 0.28 }),
    };
    let g = ui
        .painter()
        .layout_no_wrap(text.to_owned(), FontId::new(10.5, semibold()), fg);
    let dot_w = if with_dot { 11.0 } else { 0.0 };
    let size = Vec2::new(16.0 + dot_w + g.size().x, 20.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    if ui.is_rect_visible(rect) {
        let radius = CornerRadius::same(10);
        ui.painter().rect_filled(rect, radius, bg);
        ui.painter().rect_stroke(rect, radius, Stroke::new(1.0, rim), StrokeKind::Inside);
        let mut x = rect.left() + 8.0;
        if with_dot {
            ui.painter().circle_filled(Pos2::new(x + 3.0, rect.center().y), 3.0, fg);
            x += dot_w;
        }
        ui.painter()
            .galley(Pos2::new(x, rect.center().y - g.size().y * 0.5), g, fg);
    }
}

/// Strictly-opaque rounded callout banner inside Settings or modal sheets.
pub fn callout_banner(
    ui: &mut Ui,
    p: &Palette,
    tone: SemanticTone,
    icon: Icon,
    title: &str,
    detail: Option<&str>,
) {
    let base = preferences_canvas(p);
    let fill = match tone {
        SemanticTone::Neutral => card_fill(p),
        _ => blend_over_opaque(base, tone.color(p), if p.dark { 0.14 } else { 0.10 }),
    };
    let stroke = notice_border_color(p, tone);
    let icon_col = tone.color(p);

    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, stroke))
        .corner_radius(CornerRadius::same(Radius::BANNER))
        .inner_margin(Margin::symmetric(12, 9))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let (ic_r, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                icons::paint(ui.painter(), ic_r, icon, icon_col);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(RichText::new(title).font(Type::control_semibold()).color(p.text));
                    if let Some(d) = detail
                        && !d.is_empty()
                    {
                        ui.label(RichText::new(d).font(Type::caption()).color(p.secondary));
                    }
                });
            });
        });
}

/// Strictly-opaque full-width flat bar notice (for Foreign XMP detection,
/// Team Claim bar, Empty Bin confirmation).
///
/// Composites `tone` over `p.bar` using [`blend_over_opaque`] so the alpha is
/// always 255 and the OS background never bleeds through.
#[allow(clippy::too_many_arguments)]
pub fn notice_bar(
    ui: &mut Ui,
    p: &Palette,
    height: f32,
    tone: SemanticTone,
    icon: Icon,
    title: &str,
    detail: Option<&str>,
    actions: impl FnOnce(&mut Ui),
) {
    let width = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());

    if ui.is_rect_visible(rect) {
        let fill = notice_bar_fill(p, tone);
        let divider = notice_border_color(p, tone);
        ui.painter().rect_filled(rect, CornerRadius::ZERO, fill);
        // Subtle 2.5 pt semantic accent bar on the leading edge for instant scannability.
        if tone != SemanticTone::Neutral {
            let rail = Rect::from_min_max(rect.min, Pos2::new(rect.min.x + 3.0, rect.max.y));
            ui.painter().rect_filled(rail, CornerRadius::ZERO, tone.color(p));
        }
        ui.painter().hline(rect.x_range(), rect.max.y - 0.5, Stroke::new(1.0, divider));
    }

    let inner = rect.shrink2(Vec2::new(12.0, 0.0));
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 7.0;
            let (ic_r, _) = ui.allocate_exact_size(Vec2::splat(13.0), Sense::hover());
            icons::paint(ui.painter(), ic_r, icon, tone.color(p));
            ui.label(RichText::new(title).font(FontId::new(11.5, semibold())).color(p.text));
            if let Some(sub) = detail
                && !sub.is_empty()
            {
                ui.label(RichText::new(sub).font(FontId::new(11.0, FontFamily::Proportional)).color(p.secondary));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                actions(ui);
            });
        },
    );
}


// ============================================================================
// 11. Global Non-Blocking ToastHud
// ============================================================================

/// Computes the fade opacity (`0.0..=1.0`) for a [`ToastMessage`] at `elapsed`
/// out of `duration`. Snaps immediately (`1.0` while live, `0.0` once expired)
/// when `reduce_motion` is active.
pub fn toast_opacity(elapsed: Duration, duration: Duration, reduce_motion: bool) -> f32 {
    if duration.is_zero() || elapsed >= duration {
        return 0.0;
    }
    if reduce_motion {
        return 1.0;
    }
    let e = elapsed.as_secs_f32();
    let d = duration.as_secs_f32();
    let fade_in = 0.14_f32.min(d * 0.25);
    let fade_out = 0.28_f32.min(d * 0.35);
    if e < fade_in && fade_in > 0.0 {
        egui::emath::easing::cubic_out((e / fade_in).clamp(0.0, 1.0))
    } else if e > d - fade_out && fade_out > 0.0 {
        ((d - e) / fade_out).clamp(0.0, 1.0)
    } else {
        1.0
    }
}

/// Renders the global non-blocking, click-through (`interactable(false)`)
/// `ToastHud` stack at bottom-center of `anchor_rect`, shifted upward by
/// `bottom_offset` so it clears the filmstrip, viewer HUD, and scan bar.
///
/// - Uses Liquid Glass pills (`theme::emit_glass_pill`) when Liquid Glass
///   transparency is active.
/// - Uses strictly opaque elevated pills (and emits zero GPU glass primitives)
///   when `reduce_transparency` is enabled or Liquid Glass is disabled.
/// - Snaps immediately with zero animation frames when `reduce_motion` is enabled.
#[allow(clippy::too_many_arguments)]
pub fn toast_hud(
    ctx: &egui::Context,
    p: &Palette,
    anchor_rect: Rect,
    bottom_offset: f32,
    is_light_surround: bool,
    toasts: &mut Vec<ToastMessage>,
    out: &mut Output,
) {
    let now = Instant::now();
    toasts.retain(|t| !t.is_expired_at(now));
    if toasts.is_empty() {
        return;
    }

    let reduce_motion = theme::is_reduce_motion(ctx);
    let glass_active = theme::is_liquid_glass_active(ctx);
    let scheme = SurroundScheme { is_light: is_light_surround };

    // Schedule next repaint precisely (0% idle CPU during steady hold or Reduce Motion).
    let mut needs_immediate_repaint = false;
    let mut min_wait: Option<Duration> = None;
    for toast in toasts.iter() {
        let elapsed = now.saturating_duration_since(toast.created_at);
        let remaining = toast.duration.saturating_sub(elapsed);
        if reduce_motion {
            min_wait = Some(min_wait.map_or(remaining, |w| w.min(remaining)));
        } else {
            let d = toast.duration.as_secs_f32();
            let e = elapsed.as_secs_f32();
            let fade_in = 0.14_f32.min(d * 0.25);
            let fade_out = 0.28_f32.min(d * 0.35);
            if e < fade_in || e >= (d - fade_out) {
                needs_immediate_repaint = true;
            } else {
                let until_fade = Duration::from_secs_f32(((d - fade_out) - e).max(0.016));
                min_wait = Some(min_wait.map_or(until_fade, |w| w.min(until_fade)));
            }
        }
    }
    if needs_immediate_repaint {
        ctx.request_repaint();
    } else if let Some(wait) = min_wait {
        ctx.request_repaint_after(wait.max(Duration::from_millis(16)));
    }

    let bottom_y = (anchor_rect.max.y - bottom_offset.max(16.0)).max(anchor_rect.min.y + 44.0);
    let max_toast_w = (anchor_rect.width() - 48.0).clamp(180.0, 440.0);

    // Direct `Order::Tooltip` layer painter: strictly click-through (zero input
    // capture) and paints pixel-perfectly on Frame 1 with zero Area sizing-pass delay.
    let painter = ctx
        .layer_painter(egui::LayerId::new(Order::Tooltip, egui::Id::unique("mirume-toast-hud")))
        .with_clip_rect(anchor_rect);
    let scale = ctx.pixels_per_point();

    let mut cursor_bottom = bottom_y;
    for toast in toasts.iter().rev() {
        let elapsed = now.saturating_duration_since(toast.created_at);
        let opacity = toast_opacity(elapsed, toast.duration, reduce_motion);
        if opacity <= 0.005 {
            continue;
        }

        let font = Type::control_semibold();
        let text_col = if glass_active {
            scheme.ink_primary().gamma_multiply(opacity)
        } else {
            p.text.gamma_multiply(opacity)
        };
        let icon_col = if toast.is_error {
            p.danger.gamma_multiply(opacity)
        } else {
            p.accent.gamma_multiply(opacity)
        };
        let icon = if toast.is_error { Icon::Warning } else { Icon::Check };

        let galley = painter.layout(
            toast.text.clone(),
            font,
            text_col,
            (max_toast_w - 44.0).max(80.0),
        );
        let pill_h = (galley.size().y + 12.0).max(28.0);
        let pill_w = (galley.size().x + 40.0).clamp(96.0, max_toast_w);
        let rect = Rect::from_min_size(
            Pos2::new(anchor_rect.center().x - pill_w * 0.5, cursor_bottom - pill_h),
            Vec2::new(pill_w, pill_h),
        );
        cursor_bottom = rect.min.y - 6.0;

        if glass_active {
            theme::push_glass_pill_primitive(out, rect, scale, is_light_surround, 0.0, 0.0, opacity);
            if toast.is_error {
                let radius = CornerRadius::same((pill_h * 0.5).round().clamp(4.0, 255.0) as u8);
                painter.rect_stroke(
                    rect,
                    radius,
                    Stroke::new(1.0, p.danger.gamma_multiply(0.55 * opacity)),
                    StrokeKind::Inside,
                );
            }
        } else {
            let radius = CornerRadius::same((pill_h * 0.5).round().clamp(4.0, 255.0) as u8);
            let base_fill = if toast.is_error {
                blend_over_opaque(p.surface_elevated, p.danger, if p.dark { 0.16 } else { 0.10 })
            } else {
                p.surface_elevated
            };
            let rim_col = if toast.is_error {
                notice_border_color(p, SemanticTone::Danger)
            } else {
                card_stroke(p)
            };
            let fill = if opacity >= 0.999 { base_fill } else { base_fill.gamma_multiply(opacity) };
            let rim = if opacity >= 0.999 { rim_col } else { rim_col.gamma_multiply(opacity) };
            painter.rect_filled(rect, radius, fill);
            painter.rect_stroke(rect, radius, Stroke::new(1.0, rim), StrokeKind::Inside);
        }

        let icon_rect = Rect::from_center_size(
            Pos2::new(rect.left() + 16.0, rect.center().y),
            Vec2::splat(13.0),
        );
        icons::paint(&painter, icon_rect, icon, icon_col);
        let text_pos = Pos2::new(rect.left() + 28.0, rect.center().y - galley.size().y * 0.5);
        painter.galley(text_pos, galley, text_col);
    }
}

