use egui::{
    Color32, CornerRadius, FontFamily, FontId, Margin, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, Vec2,
};

use crate::icons::{self, Icon};
use crate::state::Output;
use crate::theme::{Palette, lerp_color, semibold};

/// A 28×22 subtle rounded macOS corner chrome button with vector iconography.
pub fn chrome_icon_button(ui: &mut Ui, p: &Palette, icon: Icon, active: bool, tooltip: &str) -> Response {
    let size = Vec2::new(28.0, 22.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let pressed = resp.is_pointer_button_down_on();
        let reduce_motion = crate::theme::is_reduce_motion(ui.ctx());
        let hov_t = crate::theme::anim_bool(ui.ctx(), resp.id.with("hov"), hovered, 0.10, reduce_motion);
        let act_t = crate::theme::anim_bool(ui.ctx(), resp.id.with("act"), active, 0.14, reduce_motion);

        let inactive_bg = if pressed {
            if p.dark { Color32::from_white_alpha(24) } else { Color32::from_black_alpha(20) }
        } else {
            lerp_color(Color32::TRANSPARENT, p.hover, hov_t)
        };
        let active_rest = p.accent.gamma_multiply(if p.dark { 0.20 } else { 0.13 });
        let active_hov = p.accent.gamma_multiply(if p.dark { 0.26 } else { 0.18 });
        let active_bg = if pressed {
            p.accent.gamma_multiply(if p.dark { 0.32 } else { 0.22 })
        } else {
            lerp_color(active_rest, active_hov, hov_t)
        };
        let bg = lerp_color(inactive_bg, active_bg, act_t);

        let radius = CornerRadius::same(6);
        if bg.a() > 0 {
            ui.painter().rect_filled(rect, radius, bg);
        }
        if act_t > 0.01 {
            let stroke_color = lerp_color(
                Color32::TRANSPARENT,
                p.accent.gamma_multiply(if p.dark { 0.36 } else { 0.28 }),
                act_t,
            );
            ui.painter().rect_stroke(rect, radius, Stroke::new(1.0, stroke_color), StrokeKind::Inside);
        }
        let fg = lerp_color(lerp_color(p.secondary, p.text, hov_t), p.accent, act_t);
        let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(14.0));
        icons::paint(ui.painter(), icon_rect, icon, fg);
    }
    if !tooltip.is_empty() {
        resp = resp.on_hover_text(tooltip);
    }
    resp
}

/// Sleek 24 pt tall pill button for the grid header bar (Rating, Type, Tags, Sort).
pub fn toolbar_pill_button(ui: &mut Ui, p: &Palette, icon: Option<Icon>, label: &str, active: bool) -> Response {
    let font = if active { FontId::new(12.0, semibold()) } else { FontId::new(12.0, FontFamily::Proportional) };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, Color32::PLACEHOLDER);

    let icon_size = 13.0;
    let icon_gap = if icon.is_some() && !label.is_empty() { 5.0 } else { 0.0 };
    let icon_w = if icon.is_some() { icon_size } else { 0.0 };
    let h_pad = 10.0;
    let width = (h_pad * 2.0 + icon_w + icon_gap + galley.size().x).max(28.0);
    let height = 24.0;

    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let pressed = resp.is_pointer_button_down_on();
        let reduce_motion = crate::theme::is_reduce_motion(ui.ctx());
        let hov_t = crate::theme::anim_bool(ui.ctx(), resp.id.with("hov"), hovered, 0.10, reduce_motion);
        let act_t = crate::theme::anim_bool(ui.ctx(), resp.id.with("act"), active, 0.14, reduce_motion);
        let radius = CornerRadius::same(12);

        let rest_fill = if p.dark { Color32::from_white_alpha(14) } else { Color32::from_black_alpha(10) };
        let hover_fill = if p.dark { Color32::from_white_alpha(26) } else { Color32::from_black_alpha(18) };
        let inactive_bg = if pressed { p.pill_active } else { lerp_color(rest_fill, hover_fill, hov_t) };

        let active_rest = p.accent.gamma_multiply(if p.dark { 0.18 } else { 0.12 });
        let active_hov = p.accent.gamma_multiply(if p.dark { 0.25 } else { 0.17 });
        let active_bg = if pressed {
            p.accent.gamma_multiply(if p.dark { 0.30 } else { 0.21 })
        } else {
            lerp_color(active_rest, active_hov, hov_t)
        };
        let bg = lerp_color(inactive_bg, active_bg, act_t);

        let inactive_stroke = lerp_color(
            Color32::TRANSPARENT,
            p.pill_stroke.gamma_multiply(0.70),
            hov_t,
        );
        let active_stroke = p.accent.gamma_multiply(if p.dark { 0.40 } else { 0.30 });
        let stroke_color = lerp_color(inactive_stroke, active_stroke, act_t);

        ui.painter().rect_filled(rect, radius, bg);
        if stroke_color.a() > 0 {
            ui.painter().rect_stroke(rect, radius, Stroke::new(1.0, stroke_color), StrokeKind::Inside);
        }

        let mut x = rect.left() + h_pad;
        if let Some(ic) = icon {
            let fg = lerp_color(lerp_color(p.secondary, p.text, hov_t), p.accent, act_t);
            let icon_rect = Rect::from_center_size(Pos2::new(x + icon_size * 0.5, rect.center().y), Vec2::splat(icon_size));
            icons::paint(ui.painter(), icon_rect, ic, fg);
            x += icon_size + icon_gap;
        }
        if !label.is_empty() {
            let text_color = lerp_color(lerp_color(p.text.gamma_multiply(0.90), p.text, hov_t), p.accent, act_t);
            let text_pos = Pos2::new(x, rect.center().y - galley.size().y * 0.5);
            ui.painter().galley(text_pos, galley, text_color);
        }
    }
    resp
}

/// Floating macOS capsule segmented pill matching Swift Mirume's `ModePill`.
///
/// Renders a translucent capsule with a 1 px rim stroke and a smoothly sliding
/// active segment indicator. Returns `true` when `*current` changes.
pub fn mode_pill<T: Copy + PartialEq>(
    ui: &mut Ui,
    p: &Palette,
    current: &mut T,
    items: &[(T, Icon, &str)],
) -> bool {
    if items.is_empty() {
        return false;
    }

    let outer_pad = 3.0;
    let seg_gap = 2.0;
    let seg_height = 22.0;
    let total_height = seg_height + outer_pad * 2.0;
    let icon_size = 13.0;

    // Measure using semibold width so segment bounds never jitter when switching.
    let mut seg_widths = Vec::with_capacity(items.len());
    let mut galleys = Vec::with_capacity(items.len());
    for &(val, _icon, label) in items {
        if label.is_empty() {
            seg_widths.push(34.0);
            galleys.push(None);
        } else {
            let is_selected = *current == val;
            let measure_w = ui
                .painter()
                .layout_no_wrap(label.to_owned(), FontId::new(12.0, semibold()), Color32::PLACEHOLDER)
                .size()
                .x;
            let font = if is_selected {
                FontId::new(12.0, semibold())
            } else {
                FontId::new(12.0, FontFamily::Proportional)
            };
            let galley = ui.painter().layout_no_wrap(label.to_owned(), font, Color32::PLACEHOLDER);
            let w = 9.0 + icon_size + 5.0 + measure_w + 10.0;
            seg_widths.push(w);
            galleys.push(Some(galley));
        }
    }

    let total_width = outer_pad * 2.0
        + seg_widths.iter().sum::<f32>()
        + seg_gap * (items.len().saturating_sub(1) as f32);

    let (outer_rect, outer_resp) = ui.allocate_exact_size(Vec2::new(total_width, total_height), Sense::hover());
    let pill_id = outer_resp.id;
    let outer_radius = CornerRadius::same((total_height * 0.5).round() as u8);
    let seg_radius = CornerRadius::same((seg_height * 0.5).round() as u8);

    // Precompute segment rects & collect interactions first so clicks update `selected_idx` immediately.
    let mut seg_rects = Vec::with_capacity(items.len());
    let mut hovered_flags = Vec::with_capacity(items.len());
    let mut changed = false;
    let mut x = outer_rect.left() + outer_pad;

    for (idx, (&(val, _icon, _label), &w)) in items.iter().zip(seg_widths.iter()).enumerate() {
        let seg_rect = Rect::from_min_size(Pos2::new(x, outer_rect.top() + outer_pad), Vec2::new(w, seg_height));
        let seg_id = pill_id.with(("mode_pill_seg", idx));
        let resp = ui.interact(seg_rect, seg_id, Sense::click());
        if resp.clicked() && *current != val {
            *current = val;
            changed = true;
        }
        seg_rects.push(seg_rect);
        hovered_flags.push(resp.hovered());
        x += w + seg_gap;
    }

    let selected_idx = items.iter().position(|&(val, _, _)| *current == val).unwrap_or(0);
    let reduce_motion = crate::theme::is_reduce_motion(ui.ctx());
    let slide_pos = if reduce_motion {
        selected_idx as f32
    } else {
        ui.ctx().animate_value_with_time(pill_id.with("slide"), selected_idx as f32, 0.16)
    };

    if ui.is_rect_visible(outer_rect) {
        // 1. Translucent outer capsule
        ui.painter().rect_filled(outer_rect, outer_radius, p.pill_bg);
        ui.painter()
            .rect_stroke(outer_rect, outer_radius, Stroke::new(1.0, p.pill_stroke), StrokeKind::Inside);

        // 2. Smooth hover highlights behind inactive segments
        for (idx, &seg_rect) in seg_rects.iter().enumerate() {
            let is_selected = idx == selected_idx;
            let hov_t = crate::theme::anim_bool(
                ui.ctx(),
                pill_id.with(("mode_pill_hov", idx)),
                hovered_flags[idx] && !is_selected,
                0.10,
                reduce_motion,
            );
            if hov_t > 0.01 {
                let hov_bg = lerp_color(Color32::TRANSPARENT, p.hover, hov_t);
                ui.painter().rect_filled(seg_rect, seg_radius, hov_bg);
            }
        }

        // 3. Sliding active segment capsule at interpolated bounds
        let max_idx = seg_rects.len().saturating_sub(1);
        let clamped = slide_pos.clamp(0.0, max_idx as f32);
        let lo = (clamped.floor() as usize).min(max_idx);
        let hi = (lo + 1).min(max_idx);
        let frac = clamped - lo as f32;
        let r_lo = seg_rects[lo];
        let r_hi = seg_rects[hi];
        let capsule_min_x = r_lo.min.x + (r_hi.min.x - r_lo.min.x) * frac;
        let capsule_max_x = r_lo.max.x + (r_hi.max.x - r_lo.max.x) * frac;
        let capsule_rect = Rect::from_min_max(
            Pos2::new(capsule_min_x, outer_rect.top() + outer_pad),
            Pos2::new(capsule_max_x, outer_rect.top() + outer_pad + seg_height),
        );
        ui.painter().rect_filled(capsule_rect, seg_radius, p.pill_active);
        let rim = if p.dark { Color32::from_white_alpha(22) } else { Color32::from_black_alpha(14) };
        ui.painter()
            .rect_stroke(capsule_rect, seg_radius, Stroke::new(1.0, rim), StrokeKind::Inside);

        // 4. Foreground icons & labels painted cleanly over the sliding capsule
        for (idx, (&(_val, icon, _label), &seg_rect)) in items.iter().zip(seg_rects.iter()).enumerate() {
            let sel_t = (1.0 - (slide_pos - idx as f32).abs()).clamp(0.0, 1.0);
            let hov_t = if hovered_flags[idx] { 1.0 } else { 0.0 };
            let fg = lerp_color(p.secondary, p.text, sel_t.max(hov_t * 0.75));
            if let Some(galley) = galleys[idx].take() {
                let ix = seg_rect.left() + 9.0 + icon_size * 0.5;
                let icon_rect = Rect::from_center_size(Pos2::new(ix, seg_rect.center().y), Vec2::splat(icon_size));
                icons::paint(ui.painter(), icon_rect, icon, fg);
                let tx = seg_rect.left() + 9.0 + icon_size + 5.0;
                let ty = seg_rect.center().y - galley.size().y * 0.5;
                ui.painter().galley(Pos2::new(tx, ty), galley, fg);
            } else {
                let icon_rect = Rect::from_center_size(seg_rect.center(), Vec2::splat(icon_size));
                icons::paint(ui.painter(), icon_rect, icon, fg);
            }
        }
    }

    changed
}


// ============================================================================
// Liquid Glass Widget Helpers (GlassPill / GlassCard + Surround-Adaptive Ink)
// ============================================================================

/// Returns a foreground/control [`Palette`] adapted to `is_light_surround`
/// (`SurroundBg::is_light()`): crisp dark ink on `MidGrey`/`LightGrey`/`White`
/// surrounds, luminous light ink on `Black`/`Dark` surrounds.
pub fn glass_ink_palette(p: &Palette, is_light_surround: bool) -> Palette {
    if is_light_surround {
        Palette {
            dark: false,
            text: Color32::from_rgb(0x18, 0x18, 0x1c),
            secondary: Color32::from_rgb(0x4a, 0x4a, 0x52),
            muted: Color32::from_rgb(0x5c, 0x5c, 0x66),
            tertiary: Color32::from_rgb(0x6e, 0x6e, 0x76),
            hover: Color32::from_black_alpha(20),
            hairline: Color32::from_black_alpha(28),
            pill_bg: Color32::from_black_alpha(14),
            pill_active: Color32::from_black_alpha(26),
            pill_stroke: Color32::from_black_alpha(36),
            slider_track: Color32::from_black_alpha(44),
            ..*p
        }
    } else {
        Palette {
            dark: true,
            text: Color32::from_rgb(0xf2, 0xf2, 0xf6),
            secondary: Color32::from_rgb(0xb4, 0xb4, 0xbc),
            muted: Color32::from_rgb(0x96, 0x96, 0xa0),
            tertiary: Color32::from_rgb(0x78, 0x78, 0x82),
            hover: Color32::from_white_alpha(26),
            hairline: Color32::from_white_alpha(28),
            pill_bg: Color32::from_white_alpha(16),
            pill_active: Color32::from_white_alpha(38),
            pill_stroke: Color32::from_white_alpha(36),
            slider_track: Color32::from_white_alpha(48),
            ..*p
        }
    }
}

/// Emits a [`mirume_gpu::liquid_glass::GlassPrimitive`] capsule (`GlassShape::Capsule`)
/// into `out.glass_primitives`. Delegates to [`crate::theme::push_glass_pill_primitive`].
/// `interactive_press` MUST be non-zero ONLY for single-button pills.
#[allow(clippy::too_many_arguments)]
pub fn emit_glass_pill(
    out: &mut Output,
    rect: Rect,
    scale_factor: f32,
    is_light_surround: bool,
    interactive_press: f32,
    hover: f32,
    opacity: f32,
) {
    crate::theme::push_glass_pill_primitive(
        out,
        rect,
        scale_factor,
        is_light_surround,
        interactive_press,
        hover,
        opacity,
    );
}

/// Emits a [`mirume_gpu::liquid_glass::GlassPrimitive`] squircle card (`12.0 pt` default radius)
/// into `out.glass_primitives`. Delegates to [`crate::theme::push_glass_card_primitive`].
#[allow(clippy::too_many_arguments)]
pub fn emit_glass_card(
    out: &mut Output,
    rect: Rect,
    radius_pt: f32,
    scale_factor: f32,
    is_light_surround: bool,
    hover: f32,
    opacity: f32,
) {
    crate::theme::push_glass_card_primitive(
        out,
        rect,
        radius_pt,
        scale_factor,
        is_light_surround,
        hover,
        opacity,
    );
}

/// Emits a [`mirume_gpu::liquid_glass::GlassPrimitive::pill_pts`] onto `out.glass_primitives`.
/// When Liquid Glass is active (`theme::is_liquid_glass_active`), leaves egui's
/// background completely transparent (`Color32::TRANSPARENT`, `Stroke::NONE`) so
/// `LiquidGlassPass` renders the single clean frosted capsule without
/// double-painting; paints a solid opaque fallback + 1 px hairline ONLY when
/// Liquid Glass is disabled or *Reduce Transparency* is active.
#[allow(clippy::too_many_arguments)]
pub fn paint_glass_pill_shell(
    painter: &egui::Painter,
    out: &mut Output,
    rect: Rect,
    scale_factor: f32,
    is_light_surround: bool,
    interactive_press: f32,
    hover: f32,
    opacity: f32,
) {
    let alpha = opacity.clamp(0.0, 1.0);
    if alpha < 0.005 {
        return;
    }
    if crate::theme::is_liquid_glass_active(painter.ctx()) {
        crate::theme::push_glass_pill_primitive(
            out,
            rect,
            scale_factor,
            is_light_surround,
            interactive_press,
            hover,
            alpha,
        );
    } else {
        let radius_pt = (rect.height() * 0.5).max(4.0);
        crate::theme::paint_solid_glass_fallback(painter, rect, radius_pt, is_light_surround, hover, alpha);
    }
}

/// Convenience container that wraps contents inside a floating Liquid Glass capsule
/// (`GlassPill`) and records its [`GlassPrimitive::pill_pts`] in `out.glass_primitives`
/// when Liquid Glass is active (or paints a single solid fallback frame when disabled).
pub fn glass_pill_frame<R>(
    ui: &mut Ui,
    out: &mut Output,
    is_light_surround: bool,
    interactive_single_button: bool,
    opacity: f32,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<R> {
    let alpha = opacity.clamp(0.0, 1.0);
    let glass_active = crate::theme::is_liquid_glass_active(ui.ctx());
    let frame = if glass_active {
        egui::Frame::NONE
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::NONE)
            .inner_margin(Margin::symmetric(8, 4))
    } else {
        let (fill, rim) = crate::theme::solid_glass_fallback_colors(is_light_surround, 0.0, alpha);
        egui::Frame::NONE
            .fill(fill)
            .stroke(Stroke::new(1.0, rim))
            .corner_radius(CornerRadius::same(16))
            .inner_margin(Margin::symmetric(8, 4))
    };
    let inner = frame.show(ui, |ui| {
        ui.multiply_opacity(alpha);
        add_contents(ui)
    });
    if glass_active {
        let rect = inner.response.rect;
        let hovered = ui.rect_contains_pointer(rect);
        let pressed = interactive_single_button && hovered && ui.input(|i| i.pointer.primary_down());
        emit_glass_pill(
            out,
            rect,
            ui.ctx().pixels_per_point(),
            is_light_surround,
            if pressed { 1.0 } else { 0.0 },
            if hovered { 1.0 } else { 0.0 },
            alpha,
        );
    }
    inner
}

/// Convenience container that wraps contents inside a floating Liquid Glass squircle card
/// (`GlassCard`, `12.0 pt` radius) and records its [`GlassPrimitive::card_pts`] in `out.glass_primitives`
/// when Liquid Glass is active (or paints a single solid fallback frame when disabled).
pub fn glass_card_frame<R>(
    ui: &mut Ui,
    out: &mut Output,
    is_light_surround: bool,
    opacity: f32,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<R> {
    let alpha = opacity.clamp(0.0, 1.0);
    let glass_active = crate::theme::is_liquid_glass_active(ui.ctx());
    let frame = if glass_active {
        egui::Frame::NONE
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::NONE)
            .inner_margin(Margin::same(10))
    } else {
        let (fill, rim) = crate::theme::solid_glass_fallback_colors(is_light_surround, 0.0, alpha);
        egui::Frame::NONE
            .fill(fill)
            .stroke(Stroke::new(1.0, rim))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(10))
    };
    let inner = frame.show(ui, |ui| {
        ui.multiply_opacity(alpha);
        add_contents(ui)
    });
    if glass_active {
        let rect = inner.response.rect;
        let hovered = ui.rect_contains_pointer(rect);
        emit_glass_card(
            out,
            rect,
            12.0,
            ui.ctx().pixels_per_point(),
            is_light_surround,
            if hovered { 1.0 } else { 0.0 },
            alpha,
        );
    }
    inner
}


/// Compact removable filter pill chip (`label ×`). Returns `true` when dismissed.
pub fn filter_chip(ui: &mut Ui, p: &Palette, label: &str) -> bool {
    let font = FontId::new(11.5, FontFamily::Proportional);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, p.accent);
    let close_size = 9.0;
    let h_pad = 8.0;
    let gap = 5.0;
    let width = h_pad + galley.size().x + gap + close_size + h_pad;
    let height = 21.0;

    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let radius = CornerRadius::same(11);
        let bg = p.accent.gamma_multiply(if hovered {
            if p.dark { 0.30 } else { 0.22 }
        } else if p.dark {
            0.20
        } else {
            0.13
        });
        let stroke = Stroke::new(1.0, p.accent.gamma_multiply(if p.dark { 0.48 } else { 0.38 }));
        ui.painter().rect_filled(rect, radius, bg);
        ui.painter().rect_stroke(rect, radius, stroke, StrokeKind::Inside);

        let text_pos = Pos2::new(rect.left() + h_pad, rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(text_pos, galley, p.accent);

        let close_center = Pos2::new(rect.right() - h_pad - close_size * 0.5, rect.center().y);
        let close_rect = Rect::from_center_size(close_center, Vec2::splat(close_size));
        icons::paint(ui.painter(), close_rect, Icon::Close, if hovered { p.text } else { p.accent });
    }
    resp.clicked()
}
