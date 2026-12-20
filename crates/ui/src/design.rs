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

use std::time::{Duration, Instant};

use egui::{
    Align, Align2, Color32, CornerRadius, FontFamily, FontId, Key, Layout, Margin, Modifiers, Order, Pos2, Rect,
    Response, RichText, Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder, Vec2,
};

use crate::icons::{self, Icon};
use crate::state::{Output, SurroundBg, ToastMessage};
use crate::theme::{self, Palette, SurroundScheme, semibold};

pub use crate::theme::lerp_color;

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
/// Delegates to [`crate::theme::lerp_color`].
#[inline]
pub fn mix_color(a: Color32, b: Color32, t: f32) -> Color32 {
    lerp_color(a, b, t)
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

/// Accent-filled primary macOS button (`ButtonVariant::Primary`, `ButtonSize::Regular`).
pub fn button_primary(ui: &mut Ui, p: &Palette, label: &str) -> Response {
    button(ui, p, label, ButtonVariant::Primary, ButtonSize::Regular)
}

/// Accent-filled primary macOS button with explicit enabled flag.
pub fn button_primary_enabled(ui: &mut Ui, p: &Palette, label: &str, enabled: bool) -> Response {
    button_with_icon(ui, p, None, label, ButtonVariant::Primary, ButtonSize::Regular, enabled)
}

/// Standard neutral secondary macOS button (`ButtonVariant::Secondary`, `ButtonSize::Regular`).
pub fn button_secondary(ui: &mut Ui, p: &Palette, label: &str) -> Response {
    button(ui, p, label, ButtonVariant::Secondary, ButtonSize::Regular)
}

/// Standard neutral secondary macOS button with explicit enabled flag.
pub fn button_secondary_enabled(ui: &mut Ui, p: &Palette, label: &str, enabled: bool) -> Response {
    button_with_icon(ui, p, None, label, ButtonVariant::Secondary, ButtonSize::Regular, enabled)
}

/// Crimson destructive macOS button (`ButtonVariant::Destructive`, `ButtonSize::Regular`).
pub fn button_destructive(ui: &mut Ui, p: &Palette, label: &str) -> Response {
    button(ui, p, label, ButtonVariant::Destructive, ButtonSize::Regular)
}

/// Crimson destructive macOS button with explicit enabled flag.
pub fn button_destructive_enabled(ui: &mut Ui, p: &Palette, label: &str, enabled: bool) -> Response {
    button_with_icon(ui, p, None, label, ButtonVariant::Destructive, ButtonSize::Regular, enabled)
}

/// Borderless subtle macOS button (`ButtonVariant::Subtle`, `ButtonSize::Regular`).
pub fn button_subtle(ui: &mut Ui, p: &Palette, label: &str) -> Response {
    button(ui, p, label, ButtonVariant::Subtle, ButtonSize::Regular)
}

/// Compact 22 pt macOS button (`ButtonSize::Small`).
pub fn button_small(ui: &mut Ui, p: &Palette, label: &str, variant: ButtonVariant) -> Response {
    button(ui, p, label, variant, ButtonSize::Small)
}

/// Compact 22 pt macOS button (`ButtonSize::Small`) with explicit enabled flag.
pub fn button_small_enabled(ui: &mut Ui, p: &Palette, label: &str, variant: ButtonVariant, enabled: bool) -> Response {
    button_with_icon(ui, p, None, label, variant, ButtonSize::Small, enabled)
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
        let reduce_motion = theme::is_reduce_motion(ui.ctx());
        let hov_t = theme::anim_bool(ui.ctx(), resp.id.with("btn_hov"), hovered, 0.09, reduce_motion);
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
        let reduce_motion = theme::is_reduce_motion(ui.ctx());
        let t = theme::anim_bool(ui.ctx(), resp.id.with("sw"), *on, 0.14, reduce_motion);
        let hov = theme::anim_bool(ui.ctx(), resp.id.with("sw_hov"), resp.hovered(), 0.09, reduce_motion);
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
    let reduce_motion = theme::is_reduce_motion(ui.ctx());
    let slide = if reduce_motion {
        sel_idx as f32
    } else {
        ui.ctx().animate_value_with_time(base_id.with("slide"), sel_idx as f32, 0.14)
    };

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
            let reduce_motion = theme::is_reduce_motion(ui.ctx());
            let hov_t = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered() && !selected, 0.10, reduce_motion);
            let sel_t = theme::anim_bool(ui.ctx(), resp.id.with("s"), selected, 0.12, reduce_motion);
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

// ============================================================================
// 9. ModalSheetFrame & HIG-Safe ConfirmDestructiveSheet
// ============================================================================

/// Duration of the sheet fade/slide-in, in seconds.
const SHEET_ANIM_SECS: f64 = 0.18;
/// Distance below the top edge of the window where a modal sheet attaches.
const SHEET_TOP_INSET: f32 = 40.0;
/// Vertical slide distance during the entrance animation.
const SHEET_SLIDE: f32 = 14.0;

/// Configuration for [`modal_sheet_frame`].
#[derive(Clone, Copy, Debug)]
pub struct ModalSheetConfig<'a> {
    pub key: &'static str,
    /// Heading drawn inside the sheet body when `Some` (15 pt semibold).
    pub title: Option<&'a str>,
    pub width: f32,
    pub default_height: Option<f32>,
    pub resizable: bool,
    pub allow_escape: bool,
    pub fill: Option<Color32>,
    pub inner_margin: Option<Margin>,
}

impl<'a> ModalSheetConfig<'a> {
    /// Fixed-width non-resizable sheet attached top-center.
    pub const fn fixed(key: &'static str, title: Option<&'a str>, width: f32) -> Self {
        Self {
            key,
            title,
            width,
            default_height: None,
            resizable: false,
            allow_escape: true,
            fill: None,
            inner_margin: None,
        }
    }

    /// Fixed-width and fixed-height sheet (e.g. Settings sheet or Shortcuts sheet).
    pub const fn fixed_size(key: &'static str, title: Option<&'a str>, width: f32, height: f32) -> Self {
        Self {
            key,
            title,
            width,
            default_height: Some(height),
            resizable: false,
            allow_escape: true,
            fill: None,
            inner_margin: None,
        }
    }

    /// Resizable sheet with a default width and height.
    pub const fn resizable(key: &'static str, title: Option<&'a str>, width: f32, height: f32) -> Self {
        Self {
            key,
            title,
            width,
            default_height: Some(height),
            resizable: true,
            allow_escape: true,
            fill: None,
            inner_margin: None,
        }
    }

    pub const fn with_allow_escape(mut self, allow: bool) -> Self {
        self.allow_escape = allow;
        self
    }

    pub const fn with_fill(mut self, fill: Color32) -> Self {
        self.fill = Some(fill);
        self
    }

    pub const fn with_inner_margin(mut self, margin: Margin) -> Self {
        self.inner_margin = Some(margin);
        self
    }
}

/// Per-frame handle passed into a [`modal_sheet_frame`] body closure.
#[derive(Clone, Copy, Debug)]
pub struct ModalSheetHandle {
    /// Eased entrance progress (`0.0..=1.0`, always `1.0` when `reduce_motion` is active).
    pub opacity: f32,
    /// `true` on the first frame the sheet opens (use with [`Self::focus_first`]).
    pub first_frame: bool,
}

impl ModalSheetHandle {
    /// Requests keyboard focus for `id` on the first frame the sheet appears.
    pub fn focus_first(self, ui: &Ui, id: egui::Id) {
        if self.first_frame {
            ui.memory_mut(|m| m.request_focus(id));
        }
    }
}

/// Outcome returned by [`modal_sheet_frame`].
#[derive(Debug)]
pub struct ModalSheetOutcome<R> {
    pub inner: Option<R>,
    /// `true` when `Escape` dismissed the sheet (no popup open and `allow_escape == true`).
    pub dismissed: bool,
}

/// Renders a macOS-style modal sheet with animated dimming scrim, modal focus
/// trap (`set_modal_layer`), `Escape` dismissal, opaque elevated card styling,
/// and full `reduce_motion` / `reduce_transparency` awareness.
pub fn modal_sheet_frame<R>(
    ctx: &egui::Context,
    p: &Palette,
    cfg: ModalSheetConfig<'_>,
    body: impl FnOnce(&mut Ui, ModalSheetHandle) -> R,
) -> ModalSheetOutcome<R> {
    let fx_id = egui::Id::unique(("mirume-sheet-fx", cfg.key));
    let now = ctx.input(|i| i.time);
    let pass = ctx.cumulative_pass_nr();
    let (start, last) = ctx.data(|d| d.get_temp::<(f64, u64)>(fx_id)).unwrap_or((now, 0));
    let first_frame = last == 0 || last.saturating_add(1) < pass;
    let start = if first_frame { now } else { start };
    ctx.data_mut(|d| d.insert_temp(fx_id, (start, pass)));

    let reduce_motion = theme::is_reduce_motion(ctx);
    let reduce_transparency = theme::is_reduce_transparency(ctx);
    let raw = if reduce_motion {
        1.0
    } else {
        ((now - start) / SHEET_ANIM_SECS).clamp(0.0, 1.0) as f32
    };
    if raw < 1.0 {
        ctx.request_repaint();
    }
    let t = egui::emath::easing::cubic_out(raw);
    // Start visible immediately on frame 1 (15% -> 100%) so opening feels crisp
    // with zero blank flash frame and egui never culls first-frame shapes.
    let vis_t = if reduce_motion { 1.0 } else { 0.15 + 0.85 * t };

    // Dimming scrim over the owning window (higher contrast when Reduce Transparency is active).
    let base_scrim = if reduce_transparency {
        if p.dark { 155.0 } else { 96.0 }
    } else if p.dark {
        120.0
    } else {
        70.0
    };
    let scrim_alpha = (base_scrim * vis_t).round().clamp(0.0, 255.0) as u8;
    let screen = ctx.content_rect();
    egui::Area::new(egui::Id::unique((cfg.key, "scrim")))
        .order(Order::Middle)
        .fixed_pos(screen.min)
        .interactable(false)
        .show(ctx, |ui| {
            ui.painter()
                .rect_filled(screen, 0.0, Color32::from_black_alpha(scrim_alpha));
        });

    if first_frame {
        // Any focused field behind the sheet (e.g. search bar) surrenders focus immediately.
        ctx.memory_mut(|m| {
            if let Some(focused) = m.focused() {
                m.surrender_focus(focused);
            }
        });
    }

    let dismissed = cfg.allow_escape
        && !egui::Popup::is_any_open(ctx)
        && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));

    let win_id = egui::Id::unique(("mirume-sheet", cfg.key));
    ctx.memory_mut(|m| m.set_modal_layer(egui::LayerId::new(Order::Foreground, win_id)));

    let style = ctx.global_style();
    let frame = egui::Frame::window(&style)
        .fill(cfg.fill.unwrap_or(p.surface_elevated))
        .stroke(Stroke::new(
            1.0,
            if reduce_transparency { card_stroke(p) } else { p.pill_stroke },
        ))
        .corner_radius(CornerRadius::same(Radius::SHEET + 2))
        .inner_margin(cfg.inner_margin.unwrap_or_else(|| Margin::same(20)))
        .multiply_with_opacity(vis_t);

    let slide_y = if reduce_motion { 0.0 } else { (1.0 - t) * SHEET_SLIDE };
    let mut win = egui::Window::new(cfg.title.unwrap_or(cfg.key).to_owned())
        .id(win_id)
        .order(Order::Foreground)
        .title_bar(false)
        .collapsible(false)
        .resizable(cfg.resizable)
        .anchor(Align2::CENTER_TOP, [0.0, SHEET_TOP_INSET - slide_y])
        .frame(frame);

    win = match (cfg.resizable, cfg.default_height) {
        (true, Some(h)) => win.default_size([cfg.width, h]),
        (true, None) => win.default_width(cfg.width),
        (false, Some(h)) => win.fixed_size([cfg.width, h]),
        (false, None) => win.fixed_size([cfg.width, 0.0]),
    };

    let handle = ModalSheetHandle { opacity: vis_t, first_frame };
    let resp = win.show(ctx, |ui| {
        ui.set_opacity(vis_t);
        if let Some(title) = cfg.title {
            ui.label(RichText::new(title).font(FontId::new(15.0, semibold())).color(p.text));
            ui.add_space(12.0);
        }
        body(ui, handle)
    });

    ModalSheetOutcome {
        inner: resp.and_then(|r| r.inner),
        dismissed,
    }
}

/// Outcome of [`confirm_destructive_sheet`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfirmOutcome {
    Pending,
    Confirmed,
    Cancelled,
}

/// Minimum time (seconds) a destructive confirmation sheet must remain open
/// before `⌘⌫` is armed, preventing key-hold / double-tap auto-confirmation.
const CONFIRM_CMD_BACKSPACE_ARM_SECS: f64 = 0.25;

/// True iff ONLY the primary Command modifier is pressed (no Shift, Alt, or
/// macOS Control), accepting both synthetic `Modifiers::COMMAND` and platform
/// `mac_cmd` / `ctrl` event flags.
fn is_exact_command_only(m: Modifiers) -> bool {
    let has_cmd = m.command || m.mac_cmd;
    let extra_ctrl = if cfg!(target_os = "macos") { m.ctrl } else { false };
    has_cmd && !m.shift && !m.alt && !extra_ctrl
}

/// Apple HIG–safe destructive confirmation modal sheet.
///
/// Enforces macOS destructive confirmation invariants everywhere:
/// - **Destructive button** (`ButtonVariant::Destructive`) is placed on the **LEFT**,
///   physically separated from the safe default button.
/// - **Cancel button** (`ButtonVariant::Primary`, accent-filled default) is placed in
///   the **RIGHTMOST** slot and **FIRST** in keyboard Tab focus order — the red
///   destructive action is NEVER in the rightmost, first-Tab, or Return/Enter slot.
/// - `Escape` cancels immediately.
/// - `Return` (`Enter`) cancels when no other widget has Tab focus (never destroys data).
/// - Non-repeat exact `⌘⌫` confirms only after the sheet has been open for ≥ 250 ms.
#[allow(clippy::too_many_arguments)]
pub fn confirm_destructive_sheet(
    ctx: &egui::Context,
    p: &Palette,
    key: &'static str,
    title: &str,
    body: &str,
    destructive_label: &str,
    cancel_label: &str,
) -> ConfirmOutcome {
    let now = ctx.input(|i| i.time);
    let frame_nr = ctx.cumulative_frame_nr();
    let arm_key = egui::Id::unique(("mirume-confirm-sheet-arm", key));
    let opened_at = ctx.data_mut(|d| {
        let prev = d.get_temp::<(f64, u64)>(arm_key);
        let opened = match prev {
            Some((t0, last_frame)) if frame_nr <= last_frame.saturating_add(1) && now >= t0 => t0,
            _ => now,
        };
        d.insert_temp(arm_key, (opened, frame_nr));
        opened
    });
    let cmd_backspace_armed = (now - opened_at) >= CONFIRM_CMD_BACKSPACE_ARM_SECS;

    let popup_open = egui::Popup::is_any_open(ctx);
    let enter_cancels = !popup_open
        && ctx.memory(|m| m.focused().is_none())
        && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
    let cmd_backspace_confirms = !popup_open
        && !enter_cancels
        && cmd_backspace_armed
        && ctx.input_mut(|i| {
            if let Some(pos) = i.events.iter().position(|e| {
                matches!(
                    e,
                    egui::Event::Key {
                        key: Key::Backspace,
                        pressed: true,
                        repeat: false,
                        modifiers,
                        ..
                    } if is_exact_command_only(*modifiers)
                )
            }) {
                i.events.remove(pos);
                true
            } else {
                false
            }
        });

    let mut clicked_confirm = false;
    let mut clicked_cancel = false;

    let outcome = modal_sheet_frame(
        ctx,
        p,
        ModalSheetConfig::fixed(key, None, 344.0),
        |ui, _handle| {
            ui.label(RichText::new(title).font(FontId::new(14.0, semibold())).color(p.text));
            if !body.is_empty() {
                ui.add_space(6.0);
                ui.label(RichText::new(body).font(Type::body()).color(p.secondary));
            }
            ui.add_space(16.0);
            let row_w = ui.available_width();
            ui.allocate_ui_with_layout(
                Vec2::new(row_w, 26.0),
                Layout::right_to_left(Align::Center),
                |ui| {
                    // Safe Cancel button FIRST in Tab focus order and in the RIGHTMOST default HIG slot.
                    if button_primary(ui, p, cancel_label).clicked() {
                        clicked_cancel = true;
                    }
                    // Destructive action SECOND in Tab focus order and pushed to the LEFT edge per Apple HIG.
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        if button_destructive(ui, p, destructive_label).clicked() {
                            clicked_confirm = true;
                        }
                    });
                },
            );
        },
    );

    let result = if outcome.dismissed || enter_cancels || clicked_cancel {
        ConfirmOutcome::Cancelled
    } else if clicked_confirm || cmd_backspace_confirms {
        ConfirmOutcome::Confirmed
    } else {
        ConfirmOutcome::Pending
    };
    if result != ConfirmOutcome::Pending {
        ctx.data_mut(|d| d.remove_temp::<(f64, u64)>(arm_key));
    }
    result
}

// ============================================================================
// 10. Reusable TextField, SearchField & InlineTextSubmitRow
// ============================================================================

/// Configuration for [`text_field_with_config`].
#[derive(Clone, Copy, Debug)]
pub struct TextFieldConfig<'a> {
    pub hint: &'a str,
    pub width: f32,
    pub password: bool,
    pub clearable: bool,
    pub enabled: bool,
    pub explicit_id: Option<egui::Id>,
}

impl<'a> TextFieldConfig<'a> {
    pub const fn new(hint: &'a str, width: f32) -> Self {
        Self {
            hint,
            width,
            password: false,
            clearable: false,
            enabled: true,
            explicit_id: None,
        }
    }

    pub const fn password(mut self, password: bool) -> Self {
        self.password = password;
        self
    }

    pub const fn clearable(mut self, clearable: bool) -> Self {
        self.clearable = clearable;
        self
    }

    pub const fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub const fn id(mut self, id: egui::Id) -> Self {
        self.explicit_id = Some(id);
        self
    }
}

/// Output of [`text_field`] / [`text_field_with_config`].
#[derive(Debug)]
pub struct TextFieldOut {
    pub response: Response,
    pub changed: bool,
    pub submitted: bool,
    pub cleared: bool,
    pub escaped: bool,
}

/// Uniform macOS single-line text field with subtle rounded well and animated focus ring.
pub fn text_field(
    ui: &mut Ui,
    p: &Palette,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    text: &mut String,
    hint: &str,
    width: f32,
) -> TextFieldOut {
    text_field_with_config(ui, p, id_salt, text, TextFieldConfig::new(hint, width))
}

/// Uniform macOS single-line text field with full configuration (password,
/// clearable `×` button, `Esc`-to-clear, `Enter`-to-submit, disabled state,
/// and explicit focus ID).
pub fn text_field_with_config(
    ui: &mut Ui,
    p: &Palette,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    text: &mut String,
    cfg: TextFieldConfig<'_>,
) -> TextFieldOut {
    let base_id = ui.make_persistent_id(id_salt);
    let edit_id = cfg.explicit_id.unwrap_or_else(|| base_id.with("edit"));
    let height = 24.0;
    let width = cfg.width.max(48.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());

    let show_clear = cfg.clearable && cfg.enabled && !text.is_empty();
    let right_pad = if show_clear { 22.0 } else { 7.0 };
    let input_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 7.0, rect.top() + 2.0),
        Pos2::new((rect.right() - right_pad).max(rect.left() + 18.0), rect.bottom() - 2.0),
    );

    let outer_ring_idx = ui.painter().add(Shape::Noop);
    let bg_idx = ui.painter().add(Shape::Noop);
    let stroke_idx = ui.painter().add(Shape::Noop);

    let edit_resp = ui
        .scope_builder(
            UiBuilder::new()
                .max_rect(input_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.add_enabled(
                    cfg.enabled,
                    egui::TextEdit::singleline(text)
                        .id(edit_id)
                        .password(cfg.password)
                        .frame(egui::Frame::NONE)
                        .font(Type::control())
                        .hint_text(RichText::new(cfg.hint).font(Type::control()).color(p.tertiary))
                        .desired_width(input_rect.width()),
                )
            },
        )
        .inner;

    let mut changed = edit_resp.changed();
    let mut cleared = false;
    let mut escaped = false;
    let mut clear_clicked = false;

    if show_clear {
        let clear_rect = Rect::from_center_size(Pos2::new(rect.right() - 11.0, rect.center().y), Vec2::splat(16.0));
        let clear_resp = ui.interact(clear_rect, base_id.with("clear"), Sense::click());
        let reduce_motion = theme::is_reduce_motion(ui.ctx());
        let hov = theme::anim_bool(ui.ctx(), clear_resp.id.with("hov"), clear_resp.hovered(), 0.10, reduce_motion);
        if hov > 0.01 {
            ui.painter()
                .circle_filled(clear_rect.center(), 7.0, p.hover.gamma_multiply(hov));
        }
        let fg = if clear_resp.hovered() { p.text } else { p.secondary };
        icons::paint(
            ui.painter(),
            Rect::from_center_size(clear_rect.center(), Vec2::splat(9.0)),
            Icon::Close,
            fg,
        );
        if clear_resp.clicked() {
            text.clear();
            changed = true;
            cleared = true;
            clear_clicked = true;
            edit_resp.request_focus();
        }
    }

    // Clicking padding inside the well focuses the text input.
    if cfg.enabled
        && !clear_clicked
        && ui.ctx().input(|i| {
            i.pointer.primary_pressed() && i.pointer.press_origin().is_some_and(|pos| rect.contains(pos))
        })
    {
        edit_resp.request_focus();
    }

    let had_focus = edit_resp.has_focus() || edit_resp.lost_focus();
    let submitted = cfg.enabled && had_focus && ui.ctx().input(|i| i.key_pressed(Key::Enter));
    if cfg.enabled && cfg.clearable && had_focus && ui.ctx().input(|i| i.key_pressed(Key::Escape)) {
        ui.ctx().input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        if text.is_empty() {
            edit_resp.surrender_focus();
            escaped = true;
        } else {
            text.clear();
            changed = true;
            cleared = true;
            edit_resp.request_focus();
        }
    }

    let focused = cfg.enabled && edit_resp.has_focus();
    let reduce_motion = theme::is_reduce_motion(ui.ctx());
    let focus_t = theme::anim_bool(ui.ctx(), base_id.with("focus"), focused, 0.11, reduce_motion);

    if ui.is_rect_visible(rect) {
        let radius = CornerRadius::same(Radius::CONTROL);
        let fill = if !cfg.enabled {
            blend_over_opaque(
                card_fill(p),
                if p.dark { Color32::from_rgb(0x1b, 0x1b, 0x1e) } else { Color32::from_rgb(0xf4, 0xf4, 0xf7) },
                0.55,
            )
        } else if p.dark {
            Color32::from_rgb(0x1b, 0x1b, 0x1e)
        } else {
            Color32::WHITE
        };
        let rest_border = if p.dark {
            Color32::from_rgb(0x3a, 0x3a, 0x42)
        } else {
            Color32::from_rgb(0xd4, 0xd4, 0xdc)
        };
        let border_col = lerp_color(rest_border, p.accent.gamma_multiply(0.90), focus_t);
        if focus_t > 0.01 {
            ui.painter().set(
                outer_ring_idx,
                Shape::rect_stroke(
                    rect.expand(1.5),
                    CornerRadius::same(Radius::CONTROL + 1),
                    Stroke::new(2.0, p.accent.gamma_multiply(0.24 * focus_t)),
                    StrokeKind::Inside,
                ),
            );
        }
        ui.painter().set(bg_idx, Shape::rect_filled(rect, radius, fill));
        ui.painter().set(
            stroke_idx,
            Shape::rect_stroke(
                rect,
                radius,
                Stroke::new(if focus_t > 0.5 { 1.25 } else { 1.0 }, border_col),
                StrokeKind::Inside,
            ),
        );
    }

    TextFieldOut {
        response: edit_resp,
        changed,
        submitted,
        cleared,
        escaped,
    }
}

/// Output of [`search_field`].
#[derive(Debug)]
pub struct SearchFieldOut {
    pub response: Response,
    pub rect: Rect,
    pub changed: bool,
    pub cleared: bool,
    pub submitted: bool,
    /// `true` when `↓`, `Enter`, or a second `Esc` (on an already-empty field)
    /// requests handing keyboard focus to the associated list or grid.
    pub handoff_focus: bool,
}

/// Reusable macOS rounded search field with leading magnifying glass, uniform
/// focus ring, clear `×` button when non-empty, `Esc`-to-clear (first `Esc`
/// clears text while keeping focus; second `Esc` blurs and sets `handoff_focus`),
/// `Enter`-to-submit, and `↓`-to-list focus handoff.
pub fn search_field(
    ui: &mut Ui,
    p: &Palette,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    text: &mut String,
    hint: &str,
    width: f32,
    request_focus: bool,
) -> SearchFieldOut {
    let base_id = ui.make_persistent_id(id_salt);
    let edit_id = base_id.with("edit");
    let h = 25.0;
    let w = width.max(60.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());

    let has_text = !text.is_empty();
    let right_pad = if has_text { 22.0 } else { 8.0 };
    let input_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 24.0, rect.top() + 2.0),
        Pos2::new((rect.right() - right_pad).max(rect.left() + 30.0), rect.bottom() - 2.0),
    );

    let outer_ring_idx = ui.painter().add(Shape::Noop);
    let bg_idx = ui.painter().add(Shape::Noop);
    let stroke_idx = ui.painter().add(Shape::Noop);

    let edit_resp = ui
        .scope_builder(
            UiBuilder::new()
                .max_rect(input_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.add(
                    egui::TextEdit::singleline(text)
                        .id(edit_id)
                        .frame(egui::Frame::NONE)
                        .font(Type::control())
                        .hint_text(RichText::new(hint).font(Type::control()).color(p.tertiary))
                        .desired_width(input_rect.width()),
                )
            },
        )
        .inner;

    let mut changed = edit_resp.changed();
    let mut cleared = false;
    let mut submitted = false;
    let mut handoff_focus = false;
    let mut clear_clicked = false;

    if has_text {
        let clear_rect = Rect::from_center_size(Pos2::new(rect.right() - 11.0, rect.center().y), Vec2::splat(16.0));
        let clear_resp = ui.interact(clear_rect, base_id.with("clear"), Sense::click());
        let reduce_motion = theme::is_reduce_motion(ui.ctx());
        let clear_hov = theme::anim_bool(ui.ctx(), clear_resp.id.with("hov"), clear_resp.hovered(), 0.10, reduce_motion);
        if clear_hov > 0.01 {
            ui.painter()
                .circle_filled(clear_rect.center(), 7.0, p.hover.gamma_multiply(clear_hov));
        }
        let fg = if clear_resp.hovered() { p.text } else { p.secondary };
        icons::paint(
            ui.painter(),
            Rect::from_center_size(clear_rect.center(), Vec2::splat(9.0)),
            Icon::Close,
            fg,
        );
        if clear_resp.clicked() {
            text.clear();
            changed = true;
            cleared = true;
            clear_clicked = true;
            edit_resp.request_focus();
        }
    }

    if request_focus
        || (!clear_clicked
            && ui.ctx().input(|i| {
                i.pointer.primary_pressed() && i.pointer.press_origin().is_some_and(|pos| rect.contains(pos))
            }))
    {
        edit_resp.request_focus();
    }

    // macOS search-field keyboard rules:
    // - First Esc clears non-empty text and keeps focus.
    // - Second Esc (on empty text) blurs and hands focus to the list.
    // - ↓ or Enter blurs and hands focus to the list.
    let had_focus = edit_resp.has_focus() || edit_resp.lost_focus();
    let (esc, down, enter) = ui.ctx().input(|i| {
        (
            i.key_pressed(Key::Escape),
            i.key_pressed(Key::ArrowDown),
            i.key_pressed(Key::Enter),
        )
    });
    if had_focus && esc {
        ui.ctx().input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        if text.is_empty() {
            edit_resp.surrender_focus();
            handoff_focus = true;
        } else {
            text.clear();
            changed = true;
            cleared = true;
            edit_resp.request_focus();
        }
    } else if had_focus && down {
        edit_resp.surrender_focus();
        handoff_focus = true;
    } else if had_focus && enter {
        edit_resp.surrender_focus();
        submitted = true;
        handoff_focus = true;
    }

    let focused = edit_resp.has_focus();
    let reduce_motion = theme::is_reduce_motion(ui.ctx());
    let focus_t = theme::anim_bool(ui.ctx(), base_id.with("focus"), focused, 0.12, reduce_motion);

    if ui.is_rect_visible(rect) {
        let radius = CornerRadius::same(11);
        let fill = if p.dark {
            Color32::from_white_alpha(15)
        } else {
            Color32::from_black_alpha(11)
        };
        let rest_border = if p.dark {
            Color32::from_white_alpha(18)
        } else {
            Color32::from_black_alpha(18)
        };
        let border = lerp_color(rest_border, p.accent.gamma_multiply(0.88), focus_t);
        if focus_t > 0.01 {
            ui.painter().set(
                outer_ring_idx,
                Shape::rect_stroke(
                    rect.expand(1.5),
                    CornerRadius::same(12),
                    Stroke::new(2.0, p.accent.gamma_multiply(0.24 * focus_t)),
                    StrokeKind::Inside,
                ),
            );
        }
        ui.painter().set(bg_idx, Shape::rect_filled(rect, radius, fill));
        ui.painter().set(
            stroke_idx,
            Shape::rect_stroke(
                rect,
                radius,
                Stroke::new(if focus_t > 0.5 { 1.25 } else { 1.0 }, border),
                StrokeKind::Inside,
            ),
        );

        let icon_rect = Rect::from_center_size(Pos2::new(rect.left() + 13.0, rect.center().y), Vec2::splat(12.0));
        let icon_color = lerp_color(p.secondary.gamma_multiply(0.90), p.accent, focus_t);
        icons::paint(ui.painter(), icon_rect, Icon::Search, icon_color);
    }

    SearchFieldOut {
        response: edit_resp,
        rect,
        changed,
        cleared,
        submitted,
        handoff_focus,
    }
}

/// Outcome of [`inline_text_submit_row`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InlineSubmitOutcome {
    Pending,
    Submitted,
    Cancelled,
}

/// Compact 26 pt inline text entry row with uniform macOS focus ring,
/// trailing `Icon::Check` confirm button, `Enter`-to-submit, and `Esc`-to-cancel.
#[allow(clippy::too_many_arguments)]
pub fn inline_text_submit_row(
    ui: &mut Ui,
    p: &Palette,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    draft: &mut String,
    hint: &str,
    indent: f32,
    request_focus: bool,
) -> InlineSubmitOutcome {
    let base_id = ui.make_persistent_id(id_salt);
    let w = ui.available_width().max(80.0);
    let h = 26.0;
    let (full_rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    let rect = Rect::from_min_max(
        Pos2::new((full_rect.left() + indent).min(full_rect.right() - 40.0), full_rect.top()),
        full_rect.max,
    );
    let radius = CornerRadius::same(Radius::CONTROL);
    let fill = if p.dark { Color32::from_rgb(0x1b, 0x1b, 0x1e) } else { Color32::WHITE };

    ui.painter().rect_filled(rect, radius, fill);
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(1.2, p.accent.gamma_multiply(0.80)),
        StrokeKind::Inside,
    );

    let confirm_rect = Rect::from_min_size(Pos2::new(rect.right() - 24.0, rect.top() + 2.0), Vec2::new(22.0, 22.0));
    let input_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 8.0, rect.top() + 2.0),
        Pos2::new((confirm_rect.left() - 2.0).max(rect.left() + 24.0), rect.bottom() - 2.0),
    );

    let edit_resp = ui
        .scope_builder(
            UiBuilder::new()
                .max_rect(input_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.add(
                    egui::TextEdit::singleline(draft)
                        .id(base_id.with("input"))
                        .frame(egui::Frame::NONE)
                        .font(Type::control())
                        .hint_text(RichText::new(hint).font(Type::control()).color(p.tertiary))
                        .desired_width(input_rect.width()),
                )
            },
        )
        .inner;

    if request_focus {
        edit_resp.request_focus();
    }

    let can_submit = !draft.trim().is_empty();
    let confirm_resp = ui.interact(confirm_rect, base_id.with("ok"), Sense::click());
    if confirm_resp.hovered() && can_submit {
        ui.painter()
            .rect_filled(confirm_rect, CornerRadius::same(Radius::MICRO), p.accent.gamma_multiply(0.22));
    }
    let check_color = if can_submit { p.accent } else { p.tertiary };
    icons::paint(
        ui.painter(),
        Rect::from_center_size(confirm_rect.center(), Vec2::splat(11.0)),
        Icon::Check,
        check_color,
    );

    let had_focus = edit_resp.has_focus() || edit_resp.lost_focus();
    let enter_pressed = had_focus && ui.ctx().input(|i| i.key_pressed(Key::Enter));
    let escape_pressed = had_focus && ui.ctx().input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));

    if (enter_pressed || confirm_resp.clicked()) && can_submit {
        InlineSubmitOutcome::Submitted
    } else if escape_pressed {
        InlineSubmitOutcome::Cancelled
    } else {
        InlineSubmitOutcome::Pending
    }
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

    #[test]
    fn confirm_destructive_sheet_blocks_repeat_and_premature_cmd_backspace_and_focuses_cancel_first() {
        let p = Palette::new(SystemLook { dark: true, accent: None });
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        let ctx = egui::Context::default();
        theme::apply(&ctx, &p);
        theme::set_reduce_motion(&ctx, true);

        let run_step = |time: f64, events: Vec<egui::Event>| -> ConfirmOutcome {
            let mut outcome = ConfirmOutcome::Pending;
            let raw = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut full = ctx.run_ui(raw, |ui| {
                outcome = confirm_destructive_sheet(
                    ui.ctx(),
                    &p,
                    "test-arm-repeat-sheet",
                    "Move to Bin?",
                    "Original files are not deleted.",
                    "Move to Bin",
                    "Cancel",
                );
            });
            full.textures_delta.clear();
            outcome
        };

        // Frame 0 (t=0.00): sheet opens; immediate ⌘⌫ on same frame must NOT confirm.
        assert_eq!(
            run_step(
                0.0,
                vec![egui::Event::Key {
                    key: Key::Backspace,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::COMMAND,
                }]
            ),
            ConfirmOutcome::Pending,
            "same-frame ⌘⌫ must not confirm immediately upon opening"
        );

        // Frame 1 (t=0.15 < 0.25): premature ⌘⌫ must NOT confirm.
        assert_eq!(
            run_step(
                0.15,
                vec![egui::Event::Key {
                    key: Key::Backspace,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::COMMAND,
                }]
            ),
            ConfirmOutcome::Pending,
            "<250 ms ⌘⌫ must not confirm"
        );

        // Frame 2 (t=0.40 >= 0.25): auto-repeat `repeat: true` ⌘⌫ must NOT confirm.
        assert_eq!(
            run_step(
                0.40,
                vec![egui::Event::Key {
                    key: Key::Backspace,
                    physical_key: None,
                    pressed: true,
                    repeat: true,
                    modifiers: Modifiers::COMMAND,
                }]
            ),
            ConfirmOutcome::Pending,
            "auto-repeat ⌘⌫ must never confirm destructive sheet"
        );

        // Frame 3 (t=0.45): extra modifier (⌘⇧⌫) must NOT confirm.
        assert_eq!(
            run_step(
                0.45,
                vec![egui::Event::Key {
                    key: Key::Backspace,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::COMMAND | Modifiers::SHIFT,
                }]
            ),
            ConfirmOutcome::Pending,
            "⌘⇧⌫ must not confirm destructive sheet"
        );

        // Release Backspace before sending a fresh non-repeat ⌘⌫ press.
        assert_eq!(
            run_step(
                0.48,
                vec![egui::Event::Key {
                    key: Key::Backspace,
                    physical_key: None,
                    pressed: false,
                    repeat: false,
                    modifiers: Modifiers::COMMAND,
                }]
            ),
            ConfirmOutcome::Pending
        );

        // Frame 4 (t=0.50 >= 0.25): fresh non-repeat exact ⌘⌫ confirms!
        assert_eq!(
            run_step(
                0.50,
                vec![egui::Event::Key {
                    key: Key::Backspace,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::COMMAND,
                }]
            ),
            ConfirmOutcome::Confirmed,
            "armed non-repeat exact ⌘⌫ must confirm"
        );

        // Focus order: Tab once focuses safe Cancel first, then Enter activates Cancel (never Destructive!).
        let ctx_tab = egui::Context::default();
        theme::apply(&ctx_tab, &p);
        theme::set_reduce_motion(&ctx_tab, true);
        let run_tab = |time: f64, events: Vec<egui::Event>| -> ConfirmOutcome {
            let mut outcome = ConfirmOutcome::Pending;
            let raw = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut full = ctx_tab.run_ui(raw, |ui| {
                outcome = confirm_destructive_sheet(
                    ui.ctx(),
                    &p,
                    "test-tab-order-sheet",
                    "Empty Bin?",
                    "Cannot be undone.",
                    "Empty Bin",
                    "Cancel",
                );
            });
            full.textures_delta.clear();
            outcome
        };
        assert_eq!(run_tab(0.0, vec![]), ConfirmOutcome::Pending);
        assert_eq!(
            run_tab(
                0.10,
                vec![egui::Event::Key {
                    key: Key::Tab,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }]
            ),
            ConfirmOutcome::Pending
        );
        assert!(ctx_tab.memory(|m| m.focused().is_some()), "Tab must focus first button");
        assert_eq!(
            run_tab(
                0.20,
                vec![egui::Event::Key {
                    key: Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }]
            ),
            ConfirmOutcome::Cancelled,
            "First Tab stop must be safe Cancel, never Destructive"
        );
    }

    #[test]
    fn inline_text_submit_row_unfocused_does_not_swallow_escape() {
        let p = Palette::new(SystemLook { dark: true, accent: None });
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 200.0));
        let ctx = egui::Context::default();
        theme::apply(&ctx, &p);

        let mut draft = String::new();
        let mut outcome = InlineSubmitOutcome::Pending;
        let mut esc_still_available = false;
        let mut raw = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
        raw.events.push(egui::Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        let mut full = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                outcome = inline_text_submit_row(ui, &p, "unfocused-inline-row", &mut draft, "Name", 0.0, false);
                esc_still_available = ui.ctx().input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
            });
        });
        full.textures_delta.clear();
        assert_eq!(outcome, InlineSubmitOutcome::Pending, "unfocused inline row must not cancel on Esc");
        assert!(esc_still_available, "unfocused inline row must not swallow global Esc");
    }
}
