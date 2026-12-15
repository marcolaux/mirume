//! Mirume UI Design Language — tokens and cohesive native macOS components.
//!
//! See `docs/DESIGN-LANGUAGE.md` for principles, spacing grid, surface
//! hierarchy, and component guidelines.
//!
//! Key invariant (Color-Grading & Opaque Surface Guardrail):
//! Every bar, banner, card, and preferences surface composited over the
//! transparent macOS vibrancy window MUST use strictly opaque (`alpha = 255`)
//! colours produced via [`blend_over_opaque`] so desktop wallpaper or behind-
//! window OS content never bleeds through.

use egui::{
    Align, Color32, CornerRadius, FontFamily, FontId, Layout, Margin, Pos2, Rect, Response, RichText, Sense, Stroke,
    StrokeKind, Ui, UiBuilder, Vec2,
};

use crate::icons::{self, Icon};
use crate::state::SurroundBg;
use crate::theme::{Palette, semibold};

// ============================================================================
// 1. Design Tokens
// ============================================================================

/// 4 pt spacing scale used across Settings, dialogs, banners, and cards.
pub struct Space;

impl Space {
    pub const XS: f32 = 4.0;
    pub const SM: f32 = 8.0;
    pub const MD: f32 = 12.0;
    pub const LG: f32 = 16.0;
    pub const XL: f32 = 20.0;
    pub const XXL: f32 = 24.0;
}

/// Consistent corner-radius tokens.
pub struct Radius;

impl Radius {
    pub const MICRO: u8 = 4;
    pub const CONTROL: u8 = 6;
    pub const BANNER: u8 = 8;
    pub const CARD: u8 = 10;
    pub const SHEET: u8 = 12;
}

/// Standardized typography helpers.
pub struct Type;

impl Type {
    pub fn title() -> FontId {
        FontId::new(15.5, semibold())
    }

    pub fn section() -> FontId {
        FontId::new(12.0, semibold())
    }

    pub fn body() -> FontId {
        FontId::new(12.5, FontFamily::Proportional)
    }

    pub fn body_semibold() -> FontId {
        FontId::new(12.5, semibold())
    }

    pub fn control() -> FontId {
        FontId::new(12.0, FontFamily::Proportional)
    }

    pub fn control_semibold() -> FontId {
        FontId::new(12.0, semibold())
    }

    pub fn caption() -> FontId {
        FontId::new(11.0, FontFamily::Proportional)
    }

    pub fn micro() -> FontId {
        FontId::new(10.5, FontFamily::Proportional)
    }

    pub fn mono() -> FontId {
        FontId::new(11.5, FontFamily::Monospace)
    }
}

// ============================================================================
// 2. Opaque Surface Compositing (Anti-Bleed Guardrail)
// ============================================================================

/// Semantic colour tone for notices, callouts, and status badges.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SemanticTone {
    Neutral,
    Accent,
    Success,
    Warning,
    Danger,
}

impl SemanticTone {
    pub fn color(self, p: &Palette) -> Color32 {
        match self {
            Self::Neutral => p.secondary,
            Self::Accent => p.accent,
            Self::Success => p.success,
            Self::Warning => p.warning,
            Self::Danger => p.danger,
        }
    }
}

/// Alpha-blends `tint` (at `alpha` in `0..=1`) over a strictly opaque `base`
/// colour and returns an opaque (`a == 255`) `Color32`.
///
/// Always use this instead of painting `tint.gamma_multiply(a)` directly onto
/// a window whose backing surface is transparent (macOS behind-window vibrancy),
/// so desktop wallpaper / OS chrome never bleeds through notice bars or cards.
#[inline]
pub fn blend_over_opaque(base: Color32, tint: Color32, alpha: f32) -> Color32 {
    let a = alpha.clamp(0.0, 1.0);
    let inv = 1.0 - a;
    let mix = |b: u8, t: u8| -> u8 { (f32::from(b) * inv + f32::from(t) * a).round().clamp(0.0, 255.0) as u8 };
    Color32::from_rgb(mix(base.r(), tint.r()), mix(base.g(), tint.g()), mix(base.b(), tint.b()))
}

/// Linearly interpolates two colours (opaque or transparent) for smooth hover/active animation.
#[inline]
pub fn mix_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |u: u8, v: u8| -> u8 { (f32::from(u) + (f32::from(v) - f32::from(u)) * t).round().clamp(0.0, 255.0) as u8 };
    Color32::from_rgba_premultiplied(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()), mix(a.a(), b.a()))
}

// ============================================================================
// 2b. macOS menu / popup list style
// ============================================================================

/// Style modifier giving an egui popup (`Popup::menu`, `ComboBox::popup_style`,
/// `context_menu`) the metrics of a native `NSMenu`: 22 pt rows, a rounded
/// accent-coloured selection pill (radius 4) with white text, no hover border,
/// and dimmed disabled items. The panel itself (10 pt radius, hairline,
/// shadow, 5 pt padding) comes from the global visuals set in
/// [`crate::theme::apply`].
///
/// Opt in per call site: `.popup_style(design::macos_menu_style(p))` /
/// `.style(design::macos_menu_style(p))`.
pub fn macos_menu_style(p: &Palette) -> egui::style::StyleModifier {
    let accent = p.accent;
    let on_accent = p.on_accent;
    egui::style::StyleModifier::from(move |style: &mut egui::Style| {
        style.spacing.button_padding = Vec2::new(8.0, 0.0);
        style.spacing.interact_size.y = 22.0;
        style.spacing.item_spacing.y = 0.0;
        let v = &mut style.visuals;
        v.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
        v.widgets.inactive.bg_stroke = Stroke::NONE;
        for w in [&mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
            w.weak_bg_fill = accent;
            w.bg_fill = accent;
            w.bg_stroke = Stroke::NONE;
            w.fg_stroke = Stroke::new(1.0, on_accent);
            w.corner_radius = CornerRadius::same(Radius::MICRO);
            w.expansion = 0.0;
        }
        v.selection.bg_fill = accent;
        v.selection.stroke = Stroke::new(1.0, on_accent);
    })
}

/// Hairline separator inset 5 pt from either side, as in `NSMenu`.
pub fn menu_separator(ui: &mut Ui, p: &Palette) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 9.0), Sense::hover());
    let y = rect.center().y.round() + 0.5;
    ui.painter().line_segment(
        [Pos2::new(rect.left() + 5.0, y), Pos2::new(rect.right() - 5.0, y)],
        Stroke::new(1.0, p.hairline),
    );
}

/// Opaque preferences-window background canvas.
#[inline]
pub fn preferences_canvas(p: &Palette) -> Color32 {
    if p.dark {
        Color32::from_rgb(0x1c, 0x1c, 0x1f)
    } else {
        Color32::from_rgb(0xf2, 0xf2, 0xf5)
    }
}

/// Opaque card surface inside Settings / dialogs.
#[inline]
pub fn card_fill(p: &Palette) -> Color32 {
    if p.dark {
        Color32::from_rgb(0x26, 0x26, 0x2a)
    } else {
        Color32::WHITE
    }
}

/// Crisp 1 px card border colour.
#[inline]
pub fn card_stroke(p: &Palette) -> Color32 {
    if p.dark {
        Color32::from_rgb(0x36, 0x36, 0x3c)
    } else {
        Color32::from_rgb(0xdf, 0xdf, 0xe4)
    }
}

/// Strictly opaque tinted bar fill (blended over `p.bar`).
#[inline]
pub fn notice_bar_fill(p: &Palette, tone: SemanticTone) -> Color32 {
    match tone {
        SemanticTone::Neutral => blend_over_opaque(p.bar, p.surface_elevated, if p.dark { 0.45 } else { 0.50 }),
        SemanticTone::Accent => blend_over_opaque(p.bar, p.accent, if p.dark { 0.16 } else { 0.11 }),
        SemanticTone::Success => blend_over_opaque(p.bar, p.success, if p.dark { 0.15 } else { 0.10 }),
        SemanticTone::Warning => blend_over_opaque(p.bar, p.warning, if p.dark { 0.16 } else { 0.11 }),
        SemanticTone::Danger => blend_over_opaque(p.bar, p.danger, if p.dark { 0.16 } else { 0.10 }),
    }
}

/// Subtle opaque border for a semantic notice bar or callout.
#[inline]
pub fn notice_border_color(p: &Palette, tone: SemanticTone) -> Color32 {
    match tone {
        SemanticTone::Neutral => card_stroke(p),
        _ => blend_over_opaque(p.bar, tone.color(p), if p.dark { 0.34 } else { 0.28 }),
    }
}

// ============================================================================
// 3. Buttons
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonVariant {
    Primary,
    Secondary,
    Destructive,
    Subtle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonSize {
    Regular,
    Small,
}

/// Tactile macOS-styled button with animated hover/press states and optional icon.
pub fn button(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    variant: ButtonVariant,
    size: ButtonSize,
) -> Response {
    button_with_icon(ui, p, None, label, variant, size, true)
}

/// Tactile macOS-styled button with explicit enabled flag and optional leading icon.
pub fn button_with_icon(
    ui: &mut Ui,
    p: &Palette,
    icon: Option<Icon>,
    label: &str,
    variant: ButtonVariant,
    size: ButtonSize,
    enabled: bool,
) -> Response {
    let font = match (variant, size) {
        (ButtonVariant::Primary | ButtonVariant::Destructive, ButtonSize::Regular) => Type::control_semibold(),
        (ButtonVariant::Primary | ButtonVariant::Destructive, ButtonSize::Small) => FontId::new(11.5, semibold()),
        (_, ButtonSize::Regular) => Type::control(),
        (_, ButtonSize::Small) => FontId::new(11.5, FontFamily::Proportional),
    };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, Color32::PLACEHOLDER);
    let (height, h_pad, icon_sz, icon_gap) = match size {
        ButtonSize::Regular => (26.0, 12.0, 13.0, 5.0),
        ButtonSize::Small => (22.0, 9.0, 12.0, 4.0),
    };
    let icon_w = if icon.is_some() { icon_sz + if label.is_empty() { 0.0 } else { icon_gap } } else { 0.0 };
    let width = (h_pad * 2.0 + icon_w + galley.size().x).max(height);

    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), sense);

    if ui.is_rect_visible(rect) {
        let hovered = enabled && resp.hovered();
        let pressed = enabled && resp.is_pointer_button_down_on();
        let hov_t = ui.ctx().animate_bool_with_time(resp.id.with("btn_hov"), hovered, 0.09);
        let radius = CornerRadius::same(Radius::CONTROL);

        let (rest_bg, hover_bg, press_bg, stroke_col, fg) = match variant {
            ButtonVariant::Primary => {
                let base = p.accent;
                let hov = blend_over_opaque(base, Color32::WHITE, if p.dark { 0.10 } else { 0.08 });
                let prs = blend_over_opaque(base, Color32::BLACK, 0.14);
                let rim = blend_over_opaque(base, Color32::WHITE, 0.18);
                (base, hov, prs, rim, p.on_accent)
            }
            ButtonVariant::Destructive => {
                let base = p.danger;
                let hov = blend_over_opaque(base, Color32::WHITE, 0.10);
                let prs = blend_over_opaque(base, Color32::BLACK, 0.14);
                let rim = blend_over_opaque(base, Color32::WHITE, 0.16);
                (base, hov, prs, rim, Color32::WHITE)
            }
            ButtonVariant::Secondary => {
                let base = if p.dark { Color32::from_rgb(0x36, 0x36, 0x3b) } else { Color32::WHITE };
                let hov = if p.dark { Color32::from_rgb(0x41, 0x41, 0x47) } else { Color32::from_rgb(0xf4, 0xf4, 0xf7) };
                let prs = if p.dark { Color32::from_rgb(0x2e, 0x2e, 0x33) } else { Color32::from_rgb(0xe8, 0xe8, 0xec) };
                let rim = if p.dark { Color32::from_rgb(0x4a, 0x4a, 0x52) } else { Color32::from_rgb(0xd0, 0xd0, 0xd6) };
                (base, hov, prs, rim, p.text)
            }
            ButtonVariant::Subtle => {
                let base = Color32::TRANSPARENT;
                let hov = p.hover;
                let prs = if p.dark { Color32::from_white_alpha(26) } else { Color32::from_black_alpha(18) };
                (base, hov, prs, Color32::TRANSPARENT, p.secondary)
            }
        };

        let mut fill = if pressed { press_bg } else { mix_color(rest_bg, hover_bg, hov_t) };
        let mut stroke = stroke_col;
        let mut text_col = if variant == ButtonVariant::Subtle { mix_color(fg, p.text, hov_t) } else { fg };

        if !enabled {
            fill = match variant {
                ButtonVariant::Primary | ButtonVariant::Destructive => {
                    blend_over_opaque(card_fill(p), fill, 0.42)
                }
                ButtonVariant::Secondary => blend_over_opaque(card_fill(p), fill, 0.55),
                ButtonVariant::Subtle => Color32::TRANSPARENT,
            };
            stroke = stroke.gamma_multiply(0.45);
            text_col = text_col.gamma_multiply(0.48);
        }

        if fill.a() > 0 {
            ui.painter().rect_filled(rect, radius, fill);
        }
        if stroke.a() > 0 {
            ui.painter().rect_stroke(rect, radius, Stroke::new(1.0, stroke), StrokeKind::Inside);
        }

        let content_w = icon_w + galley.size().x;
        let mut x = rect.center().x - content_w * 0.5;
        if let Some(ic) = icon {
            let ic_rect = Rect::from_center_size(Pos2::new(x + icon_sz * 0.5, rect.center().y), Vec2::splat(icon_sz));
            icons::paint(ui.painter(), ic_rect, ic, text_col);
            x += icon_sz + icon_gap;
        }
        if !label.is_empty() {
            let pos = Pos2::new(x, rect.center().y - galley.size().y * 0.5);
            ui.painter().galley(pos, galley, text_col);
        }
    }

    resp
}

// ============================================================================
// 4. Native macOS Toggle Switch & Segmented Control
// ============================================================================

/// Native macOS-style 34 × 19 pt animated pill toggle switch.
/// Returns `true` when `*on` changed.
pub fn toggle_switch(ui: &mut Ui, p: &Palette, on: &mut bool) -> Response {
    let size = Vec2::new(34.0, 19.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    if ui.is_rect_visible(rect) {
        let t = ui.ctx().animate_bool_with_time(resp.id.with("sw"), *on, 0.14);
        let hov = ui.ctx().animate_bool_with_time(resp.id.with("sw_hov"), resp.hovered(), 0.09);
        let radius = CornerRadius::same((size.y * 0.5).round() as u8);

        let off_track = if p.dark {
            Color32::from_rgb(0x42, 0x42, 0x48)
        } else {
            Color32::from_rgb(0xd0, 0xd0, 0xd6)
        };
        let off_hover = if p.dark {
            Color32::from_rgb(0x4d, 0x4d, 0x54)
        } else {
            Color32::from_rgb(0xc3, 0xc3, 0xca)
        };
        let on_hover = blend_over_opaque(p.accent, Color32::WHITE, 0.08);
        let track_col = mix_color(mix_color(off_track, off_hover, hov), mix_color(p.accent, on_hover, hov), t);

        ui.painter().rect_filled(rect, radius, track_col);
        let rim = if p.dark {
            Color32::from_white_alpha(20)
        } else {
            Color32::from_black_alpha(18)
        };
        ui.painter().rect_stroke(rect, radius, Stroke::new(0.75, rim), StrokeKind::Inside);

        // Crisp circular white thumb with subtle drop shadow.
        let pad = 2.0;
        let thumb_r = (size.y * 0.5) - pad;
        let x_off = rect.left() + pad + thumb_r;
        let x_on = rect.right() - pad - thumb_r;
        let cx = x_off + (x_on - x_off) * t;
        let center = Pos2::new(cx, rect.center().y);

        ui.painter()
            .circle_filled(center + Vec2::new(0.0, 0.75), thumb_r, Color32::from_black_alpha(52));
        ui.painter().circle_filled(center, thumb_r, Color32::WHITE);
    }
    resp
}

/// Native macOS-style sliding segmented control. Returns `true` when `*current` changed.
pub fn segmented_control<T: Copy + PartialEq>(
    ui: &mut Ui,
    p: &Palette,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    current: &mut T,
    items: &[(T, &str)],
) -> bool {
    if items.is_empty() {
        return false;
    }
    let outer_pad = 2.5;
    let seg_h = 21.0;
    let total_h = seg_h + outer_pad * 2.0;
    let seg_gap = 2.0;

    let mut widths = Vec::with_capacity(items.len());
    let mut galleys = Vec::with_capacity(items.len());
    for &(val, label) in items {
        let selected = *current == val;
        let measure = ui
            .painter()
            .layout_no_wrap(label.to_owned(), Type::control_semibold(), Color32::PLACEHOLDER)
            .size()
            .x;
        let font = if selected { Type::control_semibold() } else { Type::control() };
        let g = ui.painter().layout_no_wrap(label.to_owned(), font, Color32::PLACEHOLDER);
        widths.push((measure + 20.0).max(52.0));
        galleys.push(g);
    }

    let total_w = outer_pad * 2.0 + widths.iter().sum::<f32>() + seg_gap * (items.len().saturating_sub(1) as f32);
    let (outer_rect, _) = ui.allocate_exact_size(Vec2::new(total_w, total_h), Sense::hover());
    let base_id = ui.make_persistent_id(id_salt);
    let outer_r = CornerRadius::same(7);
    let seg_r = CornerRadius::same(5);

    let mut seg_rects = Vec::with_capacity(items.len());
    let mut hovered = Vec::with_capacity(items.len());
    let mut changed = false;
    let mut x = outer_rect.left() + outer_pad;
    for (idx, (&(val, _), &w)) in items.iter().zip(widths.iter()).enumerate() {
        let r = Rect::from_min_size(Pos2::new(x, outer_rect.top() + outer_pad), Vec2::new(w, seg_h));
        let resp = ui.interact(r, base_id.with(("seg", idx)), Sense::click());
        if resp.clicked() && *current != val {
            *current = val;
            changed = true;
        }
        seg_rects.push(r);
        hovered.push(resp.hovered());
        x += w + seg_gap;
    }

    let sel_idx = items.iter().position(|&(v, _)| *current == v).unwrap_or(0);
    let slide = ui.ctx().animate_value_with_time(base_id.with("slide"), sel_idx as f32, 0.14);

    if ui.is_rect_visible(outer_rect) {
        let track = if p.dark {
            Color32::from_rgb(0x1b, 0x1b, 0x1e)
        } else {
            Color32::from_rgb(0xe6, 0xe6, 0xeb)
        };
        let track_rim = if p.dark {
            Color32::from_rgb(0x32, 0x32, 0x38)
        } else {
            Color32::from_rgb(0xd4, 0xd4, 0xdc)
        };
        ui.painter().rect_filled(outer_rect, outer_r, track);
        ui.painter().rect_stroke(outer_rect, outer_r, Stroke::new(1.0, track_rim), StrokeKind::Inside);

        let max_idx = seg_rects.len().saturating_sub(1);
        let c = slide.clamp(0.0, max_idx as f32);
        let lo = (c.floor() as usize).min(max_idx);
        let hi = (lo + 1).min(max_idx);
        let frac = c - lo as f32;
        let thumb_rect = Rect::from_min_max(
            Pos2::new(
                seg_rects[lo].min.x + (seg_rects[hi].min.x - seg_rects[lo].min.x) * frac,
                outer_rect.top() + outer_pad,
            ),
            Pos2::new(
                seg_rects[lo].max.x + (seg_rects[hi].max.x - seg_rects[lo].max.x) * frac,
                outer_rect.top() + outer_pad + seg_h,
            ),
        );
        let thumb_fill = if p.dark { Color32::from_rgb(0x46, 0x46, 0x4d) } else { Color32::WHITE };
        let thumb_rim = if p.dark {
            Color32::from_white_alpha(26)
        } else {
            Color32::from_black_alpha(18)
        };
        ui.painter().rect_filled(thumb_rect, seg_r, thumb_fill);
        ui.painter().rect_stroke(thumb_rect, seg_r, Stroke::new(1.0, thumb_rim), StrokeKind::Inside);

        for (idx, (g, &sr)) in galleys.into_iter().zip(seg_rects.iter()).enumerate() {
            let sel_t = (1.0 - (slide - idx as f32).abs()).clamp(0.0, 1.0);
            let fg = mix_color(if hovered[idx] { p.text } else { p.secondary }, p.text, sel_t);
            let pos = Pos2::new(sr.center().x - g.size().x * 0.5, sr.center().y - g.size().y * 0.5);
            ui.painter().galley(pos, g, fg);
        }
    }

    changed
}

// ============================================================================
// 5. Preferences Toolbar Tabs (macOS Icon-over-Label Tabs)
// ============================================================================

/// Native macOS Preferences window toolbar tabs (centered icon over label with
/// rounded selection pill). Returns `true` when `*current` changed.
pub fn preferences_tab_bar<T: Copy + PartialEq>(
    ui: &mut Ui,
    p: &Palette,
    current: &mut T,
    tabs: &[(T, Icon, &str)],
) -> bool {
    let mut changed = false;
    let tab_w = 78.0;
    let tab_h = 46.0;
    let gap = 6.0;
    let total_w = tabs.len() as f32 * tab_w + tabs.len().saturating_sub(1) as f32 * gap;
    let avail_w = ui.available_width().max(total_w);
    let (bar_rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, tab_h + 14.0), Sense::hover());

    if ui.is_rect_visible(bar_rect) {
        ui.painter().rect_filled(bar_rect, CornerRadius::ZERO, p.bar);
        ui.painter()
            .hline(bar_rect.x_range(), bar_rect.max.y - 0.5, Stroke::new(1.0, card_stroke(p)));
    }

    let start_x = bar_rect.center().x - total_w * 0.5;
    let top_y = bar_rect.center().y - tab_h * 0.5;

    for (idx, &(val, icon, label)) in tabs.iter().enumerate() {
        let r = Rect::from_min_size(Pos2::new(start_x + idx as f32 * (tab_w + gap), top_y), Vec2::new(tab_w, tab_h));
        let resp = ui.interact(r, ui.make_persistent_id(("prefs-tab", idx)), Sense::click());
        if resp.clicked() && *current != val {
            *current = val;
            changed = true;
        }
        if ui.is_rect_visible(r) {
            let selected = *current == val;
            let hov_t = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered() && !selected, 0.10);
            let sel_t = ui.ctx().animate_bool_with_time(resp.id.with("s"), selected, 0.12);
            let rad = CornerRadius::same(8);

            let sel_bg = if p.dark {
                Color32::from_rgb(0x37, 0x37, 0x3d)
            } else {
                Color32::from_rgb(0xe3, 0xe3, 0xe8)
            };
            let hov_bg = if p.dark {
                Color32::from_rgb(0x2e, 0x2e, 0x33)
            } else {
                Color32::from_rgb(0xeb, 0xeb, 0xf0)
            };
            let bg = mix_color(mix_color(Color32::TRANSPARENT, hov_bg, hov_t), sel_bg, sel_t);
            if bg.a() > 0 {
                ui.painter().rect_filled(r, rad, bg);
            }
            if sel_t > 0.02 {
                let rim = if p.dark {
                    Color32::from_white_alpha((22.0 * sel_t) as u8)
                } else {
                    Color32::from_black_alpha((16.0 * sel_t) as u8)
                };
                ui.painter().rect_stroke(r, rad, Stroke::new(1.0, rim), StrokeKind::Inside);
            }

            let icon_col = mix_color(mix_color(p.secondary, p.text, hov_t), p.accent, sel_t);
            let text_col = mix_color(mix_color(p.secondary, p.text, hov_t), p.text, sel_t);

            let ic_rect = Rect::from_center_size(Pos2::new(r.center().x, r.top() + 17.0), Vec2::splat(17.0));
            icons::paint(ui.painter(), ic_rect, icon, icon_col);

            let font = if selected {
                FontId::new(11.0, semibold())
            } else {
                FontId::new(11.0, FontFamily::Proportional)
            };
            let g = ui.painter().layout_no_wrap(label.to_owned(), font, text_col);
            ui.painter()
                .galley(Pos2::new(r.center().x - g.size().x * 0.5, r.bottom() - g.size().y - 5.0), g, text_col);
        }
    }

    changed
}

// ============================================================================
// 6. Grouped Settings Cards & Rows (macOS System Settings Grammar)
// ============================================================================

/// Renders a macOS System Settings grouped inset card with an optional section
/// title above it and a subtle opaque surface + 1 px hairline border.
pub fn settings_card(
    ui: &mut Ui,
    p: &Palette,
    title: Option<&str>,
    trailing_header: Option<&mut dyn FnMut(&mut Ui)>,
    body: impl FnOnce(&mut Ui),
) {
    if title.is_some() || trailing_header.is_some() {
        ui.horizontal(|ui| {
            if let Some(t) = title {
                ui.label(RichText::new(t).font(Type::section()).color(p.secondary));
            }
            if let Some(render_right) = trailing_header {
                ui.with_layout(Layout::right_to_left(Align::Center), render_right);
            }
        });
        ui.add_space(5.0);
    }

    egui::Frame::new()
        .fill(card_fill(p))
        .stroke(Stroke::new(1.0, card_stroke(p)))
        .corner_radius(CornerRadius::same(Radius::CARD))
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            body(ui);
        });
}

/// Renders a single row inside a [`settings_card`]: primary label + optional
/// muted description on the left, right-aligned control on the right.
pub fn settings_row(
    ui: &mut Ui,
    p: &Palette,
    title: &str,
    description: Option<&str>,
    control: impl FnOnce(&mut Ui),
) {
    let full_w = ui.available_width().max(120.0);
    ui.horizontal(|ui| {
        ui.set_width(full_w);
        // Reserve comfortable space for the label column while letting the control hug the right edge.
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = Space::SM;
            control(ui);
            ui.with_layout(Layout::top_down(Align::LEFT), |ui| {
                ui.set_width(ui.available_width().max(80.0));
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(RichText::new(title).font(Type::body()).color(p.text));
                if let Some(desc) = description
                    && !desc.is_empty()
                {
                    ui.label(RichText::new(desc).font(Type::caption()).color(p.secondary));
                }
            });
        });
    });
}

/// Renders an inset hairline divider separating rows inside a [`settings_card`].
pub fn settings_row_divider(ui: &mut Ui, p: &Palette) {
    ui.add_space(7.0);
    let w = ui.available_width().max(1.0);
    let (r, _) = ui.allocate_exact_size(Vec2::new(w, 1.0), Sense::hover());
    if ui.is_rect_visible(r) {
        let col = if p.dark {
            Color32::from_rgb(0x32, 0x32, 0x38)
        } else {
            Color32::from_rgb(0xe8, 0xe8, 0xed)
        };
        ui.painter().hline(r.x_range(), r.center().y, Stroke::new(1.0, col));
    }
    ui.add_space(7.0);
}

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
// 8. Viewer Surround Swatch Picker
// ============================================================================

/// Refined 5-grey viewer surround swatch selector with active name caption.
pub fn surround_swatch_picker(
    ui: &mut Ui,
    p: &Palette,
    selection: &mut SurroundBg,
    label_for: impl Fn(SurroundBg) -> String,
) {
    ui.vertical(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for bg in SurroundBg::ALL.iter().rev().copied() {
                let v = bg.srgb_u8();
                let swatch = Color32::from_rgb(v, v, v);
                let selected = *selection == bg;
                let (outer, resp) = ui.allocate_exact_size(Vec2::new(34.0, 24.0), Sense::click());
                if resp.clicked() {
                    *selection = bg;
                }
                if ui.is_rect_visible(outer) {
                    if selected {
                        ui.painter().rect_stroke(
                            outer,
                            CornerRadius::same(6),
                            Stroke::new(2.0, p.accent),
                            StrokeKind::Inside,
                        );
                    }
                    let tile = outer.shrink(3.0);
                    let r = CornerRadius::same(4);
                    ui.painter().rect_filled(tile, r, swatch);
                    let rim = if resp.hovered() && !selected {
                        p.text.gamma_multiply(0.55)
                    } else if p.dark {
                        Color32::from_white_alpha(36)
                    } else {
                        Color32::from_black_alpha(36)
                    };
                    ui.painter().rect_stroke(tile, r, Stroke::new(1.0, rim), StrokeKind::Inside);
                }
                let _ = resp.on_hover_text(label_for(bg));
            }
        });
        ui.add_space(2.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(label_for(*selection)).font(Type::caption()).color(p.secondary));
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::SystemLook;

    #[test]
    fn blend_over_opaque_always_returns_full_alpha() {
        let dark = Palette::new(SystemLook { dark: true, accent: None });
        let light = Palette::new(SystemLook { dark: false, accent: None });
        for p in [&dark, &light] {
            for tone in [
                SemanticTone::Neutral,
                SemanticTone::Accent,
                SemanticTone::Success,
                SemanticTone::Warning,
                SemanticTone::Danger,
            ] {
                let c = notice_bar_fill(p, tone);
                assert_eq!(c.a(), 255, "notice_bar_fill must be strictly opaque");
                let b = notice_border_color(p, tone);
                assert_eq!(b.a(), 255, "notice_border_color must be strictly opaque");
            }
            assert_eq!(card_fill(p).a(), 255);
            assert_eq!(preferences_canvas(p).a(), 255);
        }
    }
}
