use egui::{
    Align, Color32, CornerRadius, FontFamily, FontId, Layout, Margin, Pos2, RichText, Sense, Stroke, Ui, Vec2,
};

use crate::theme::{Palette, lerp_color, semibold};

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

