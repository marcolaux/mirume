//! Colours and fonts that follow the system: Dark or Light appearance, the
//! accent colour, and on macOS the system font (SF Pro, loaded at run time
//! from the system, never bundled).

use std::sync::Arc;

use egui::epaint::Shadow;
use egui::epaint::text::VariationCoords;
use egui::{Color32, CornerRadius, FontData, FontFamily, FontId, Stroke, StrokeKind, TextStyle};
use mirume_gpu::liquid_glass::GlassPrimitive;

use crate::state::{Output, Settings, SurroundBg};

/// Swift `ViewerView.swift` chrome timing tokens (in seconds).
pub struct ChromeTiming;

impl ChromeTiming {
    pub const QUICK_FADE: f32 = 0.15;
    pub const PANEL_SLIDE: f32 = 0.22;
    pub const REVEAL_HOLD: f32 = 2.0;
    pub const CURSOR_HOLD: f32 = 2.0;
    pub const TOOL_HINT_HOLD: f32 = 3.0;
    pub const PEEK_DWELL: f32 = 0.18;
    pub const PEEK_GRACE: f32 = 0.18;
}

/// Smoothly animates a boolean in `[0.0, 1.0]`, snapping immediately when
/// macOS *Reduce Motion* is enabled or `duration <= 0.0`.
pub fn anim_bool(ctx: &egui::Context, id: egui::Id, value: bool, duration: f32, reduce_motion: bool) -> f32 {
    if reduce_motion || duration <= 0.0 {
        if value { 1.0 } else { 0.0 }
    } else {
        ctx.animate_bool_with_time(id, value, duration)
    }
}

/// Linearly blends two premultiplied egui colours with `t` clamped to `0.0..=1.0`.
///
/// Single canonical colour-interpolation helper shared across `theme`, `design`,
/// `widgets`, `dialogs`, `sidebar`, `chrome`, and other UI modules.
#[inline]
pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |u: u8, v: u8| -> u8 {
        (f32::from(u) + (f32::from(v) - f32::from(u)) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color32::from_rgba_premultiplied(
        mix(a.r(), b.r()),
        mix(a.g(), b.g()),
        mix(a.b(), b.b()),
        mix(a.a(), b.a()),
    )
}

/// Returns `true` on `MidGrey`, `LightGrey`, and `White` viewer surrounds so
/// floating Liquid Glass pills switch to dark-on-light frost and ink.
#[inline]
pub const fn surround_is_light(bg: SurroundBg) -> bool {
    bg.is_light()
}

/// Foreground ink and hairline rim tokens derived from a viewer surround tone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SurroundScheme {
    pub is_light: bool,
}

impl SurroundScheme {
    pub const fn from_surround(bg: SurroundBg) -> Self {
        Self { is_light: surround_is_light(bg) }
    }

    pub const fn ink_primary(self) -> Color32 {
        if self.is_light {
            Color32::from_rgb(0x16, 0x16, 0x18)
        } else {
            Color32::from_rgb(0xf4, 0xf4, 0xf7)
        }
    }

    pub const fn ink_secondary(self) -> Color32 {
        if self.is_light {
            Color32::from_rgb(0x4a, 0x4a, 0x52)
        } else {
            Color32::from_rgb(0xc2, 0xc2, 0xca)
        }
    }

    pub fn rim_color(self, hover: f32, opacity: f32) -> Color32 {
        let h = hover.clamp(0.0, 1.0);
        let op = opacity.clamp(0.0, 1.0);
        if self.is_light {
            let a = ((30.0 + 24.0 * h) * op).round().clamp(0.0, 255.0) as u8;
            Color32::from_black_alpha(a)
        } else {
            let a = ((34.0 + 28.0 * h) * op).round().clamp(0.0, 255.0) as u8;
            Color32::from_white_alpha(a)
        }
    }
}

/// Records whether GPU `LiquidGlassPass` transparency is active for the current
/// frame (`f.settings.liquid_glass_transparency && !st.extra.reduce_transparency`).
pub fn set_liquid_glass_active(ctx: &egui::Context, active: bool) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("mirume-liquid-glass-active"), active));
}

/// Returns `true` when GPU `LiquidGlassPass` frosted backdrop rendering is active
/// for the current frame (defaults to `true` when unset in standalone tests).
pub fn is_liquid_glass_active(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(egui::Id::unique("mirume-liquid-glass-active")))
        .unwrap_or(true)
}

/// Records whether macOS *Reduce Motion* is active for the current frame.
pub fn set_reduce_motion(ctx: &egui::Context, reduce: bool) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("mirume-reduce-motion"), reduce));
}

/// Returns `true` when *Reduce Motion* is active for the current frame
/// (defaults to `false` when unset in standalone tests).
pub fn is_reduce_motion(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(egui::Id::unique("mirume-reduce-motion")))
        .unwrap_or(false)
}

/// Records whether *Reduce Transparency* is active for the current frame.
pub fn set_reduce_transparency(ctx: &egui::Context, reduce: bool) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("mirume-reduce-transparency"), reduce));
}

/// Returns `true` when *Reduce Transparency* is active for the current frame
/// (defaults to `false` when unset in standalone tests).
pub fn is_reduce_transparency(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(egui::Id::unique("mirume-reduce-transparency")))
        .unwrap_or(false)
}

/// Records the active UI locale for the current frame so cached label-width
/// metrics (e.g. `SliderLabelColumn`) reset cleanly on language switch.
pub fn set_ui_language(ctx: &egui::Context, lang: crate::i18n::Language) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("mirume-ui-language"), lang));
}

/// Returns the active UI locale recorded for the current frame (defaults to English).
pub fn ui_language(ctx: &egui::Context) -> crate::i18n::Language {
    ctx.data(|d| d.get_temp::<crate::i18n::Language>(egui::Id::unique("mirume-ui-language")))
        .unwrap_or(crate::i18n::Language::English)
}

/// Solid high-contrast fallback fill + 1 px hairline rim used ONLY when
/// `!settings.liquid_glass_transparency || reduce_transparency`.
pub fn solid_glass_fallback_colors(is_light_surround: bool, hover: f32, opacity: f32) -> (Color32, Color32) {
    let h = hover.clamp(0.0, 1.0);
    let op = opacity.clamp(0.0, 1.0);
    if is_light_surround {
        let v = (242.0 - 10.0 * h).round().clamp(0.0, 252.0) as u8;
        let fill = Color32::from_rgba_unmultiplied(v, v, v.saturating_add(3), (255.0 * op).round() as u8);
        let rim = Color32::from_black_alpha(((40.0 + 20.0 * h) * op).round() as u8);
        (fill, rim)
    } else {
        let v = (30.0 + 10.0 * h).round().clamp(0.0, 251.0) as u8;
        let fill = Color32::from_rgba_unmultiplied(v, v, v.saturating_add(4), (255.0 * op).round() as u8);
        let rim = Color32::from_white_alpha(((36.0 + 22.0 * h) * op).round() as u8);
        (fill, rim)
    }
}

/// Pushes a raw [`GlassPrimitive`] capsule (`GlassShape::Capsule`) into
/// `out.glass_primitives`. Canonical single source of truth used by
/// [`emit_glass_pill`] and [`crate::widgets::emit_glass_pill`].
///
/// `interactive_press` MUST be non-zero ONLY for single-button pills.
#[allow(clippy::too_many_arguments)]
pub fn push_glass_pill_primitive(
    out: &mut Output,
    rect: egui::Rect,
    scale_factor: f32,
    is_light_surround: bool,
    interactive_press: f32,
    hover: f32,
    opacity: f32,
) {
    let op = opacity.clamp(0.0, 1.0);
    if !rect.is_positive() || rect.width() <= 1.0 || rect.height() <= 1.0 || op < 0.005 {
        return;
    }
    let mut prim = GlassPrimitive::pill_pts(
        [rect.min.x, rect.min.y, rect.width(), rect.height()],
        scale_factor,
        is_light_surround,
    );
    prim.interactive_press = interactive_press.clamp(0.0, 1.0);
    prim.hover = hover.clamp(0.0, 1.0);
    prim.opacity = op;
    out.glass_primitives.push(prim);
}

/// Pushes a raw [`GlassPrimitive`] squircle card (`12.0 pt` default radius)
/// into `out.glass_primitives`. Canonical single source of truth used by
/// [`emit_glass_card`] and [`crate::widgets::emit_glass_card`].
#[allow(clippy::too_many_arguments)]
pub fn push_glass_card_primitive(
    out: &mut Output,
    rect: egui::Rect,
    radius_pt: f32,
    scale_factor: f32,
    is_light_surround: bool,
    hover: f32,
    opacity: f32,
) {
    let op = opacity.clamp(0.0, 1.0);
    if !rect.is_positive() || rect.width() <= 1.0 || rect.height() <= 1.0 || op < 0.005 {
        return;
    }
    let mut prim = GlassPrimitive::card_pts(
        [rect.min.x, rect.min.y, rect.width(), rect.height()],
        radius_pt,
        scale_factor,
        is_light_surround,
    );
    prim.hover = hover.clamp(0.0, 1.0);
    prim.opacity = op;
    out.glass_primitives.push(prim);
}

/// Paints the solid high-contrast fallback fill + 1 px hairline rim used when
/// Liquid Glass transparency is disabled or *Reduce Transparency* is active.
pub fn paint_solid_glass_fallback(
    painter: &egui::Painter,
    rect: egui::Rect,
    radius_pt: f32,
    is_light_surround: bool,
    hover: f32,
    opacity: f32,
) {
    let op = opacity.clamp(0.0, 1.0);
    if !rect.is_positive() || op < 0.005 {
        return;
    }
    let radius = CornerRadius::same(radius_pt.round().clamp(0.0, 255.0) as u8);
    let (fill, rim) = solid_glass_fallback_colors(is_light_surround, hover, op);
    painter.rect_filled(rect, radius, fill);
    painter.rect_stroke(rect, radius, Stroke::new(1.0, rim), StrokeKind::Inside);
}

/// Emits a floating Liquid Glass capsule (`GlassPill`) for `LiquidGlassPass`.
/// When Liquid Glass is active, egui paints `Color32::TRANSPARENT` fill and
/// `Stroke::NONE` so the GPU superellipse shader is never double-painted;
/// when disabled or *Reduce Transparency* is active, emits zero GPU primitives
/// and paints a solid fallback fill + subtle 1 px hairline instead.
pub fn emit_glass_pill(
    ui: &egui::Ui,
    out: &mut Output,
    rect: egui::Rect,
    is_light_surround: bool,
    interactive_press: f32,
    hover: f32,
    opacity: f32,
) {
    let op = opacity.clamp(0.0, 1.0);
    if !rect.is_positive() || rect.width() <= 1.0 || rect.height() <= 1.0 || op < 0.005 {
        return;
    }
    if is_liquid_glass_active(ui.ctx()) {
        push_glass_pill_primitive(
            out,
            rect,
            ui.ctx().pixels_per_point(),
            is_light_surround,
            interactive_press,
            hover,
            op,
        );
    } else if ui.is_rect_visible(rect) {
        let radius_pt = (rect.width().min(rect.height()) * 0.5).max(1.0);
        paint_solid_glass_fallback(ui.painter(), rect, radius_pt, is_light_surround, hover, op);
    }
}

/// Emits a floating Liquid Glass squircle card (`GlassCard`: `12.0 pt` default)
/// for `LiquidGlassPass`. Uses `Color32::TRANSPARENT` fill and `Stroke::NONE` in
/// egui while Liquid Glass is active so the GPU superellipse shader provides the
/// single clean frosted backdrop; when disabled or *Reduce Transparency* is
/// active, emits zero GPU primitives and paints the solid fallback instead.
pub fn emit_glass_card(
    ui: &egui::Ui,
    out: &mut Output,
    rect: egui::Rect,
    radius_pt: f32,
    is_light_surround: bool,
    hover: f32,
    opacity: f32,
) {
    let op = opacity.clamp(0.0, 1.0);
    if !rect.is_positive() || rect.width() <= 1.0 || rect.height() <= 1.0 || op < 0.005 {
        return;
    }
    if is_liquid_glass_active(ui.ctx()) {
        push_glass_card_primitive(
            out,
            rect,
            radius_pt,
            ui.ctx().pixels_per_point(),
            is_light_surround,
            hover,
            op,
        );
    } else if ui.is_rect_visible(rect) {
        paint_solid_glass_fallback(ui.painter(), rect, radius_pt, is_light_surround, hover, op);
    }
}

/// Strict Color-Grading Guardrail surface fill for the Sidebar & empty titlebar band ONLY.
///
/// When `settings.liquid_glass_transparency && !reduce_transparency`, returns a translucent
/// tint (`alpha = 186` dark / `198` light) so native macOS behind-window vibrancy softly
/// tints navigation chrome. When disabled or *Reduce Transparency* is active, returns
/// strictly opaque `p.panel` (`alpha = 255`).
///
/// `p.panel` (Develop/Edit Inspector) and `p.content` remain strictly `alpha = 255` opaque
/// so desktop wallpaper hues never bleed into photo grading surfaces.
pub fn sidebar_surface_fill(p: &Palette, settings: &Settings, reduce_transparency: bool) -> Color32 {
    if settings.liquid_glass_transparency && !reduce_transparency {
        if p.dark {
            Color32::from_rgba_unmultiplied(0x22, 0x22, 0x25, 186)
        } else {
            Color32::from_rgba_unmultiplied(0xef, 0xef, 0xf2, 198)
        }
    } else {
        p.panel
    }
}

/// The system's look, read by the app's platform layer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SystemLook {
    pub dark: bool,
    /// The accent colour in sRGB, if the platform has one.
    pub accent: Option<[u8; 3]>,
}

impl Default for SystemLook {
    fn default() -> Self {
        Self { dark: true, accent: None }
    }
}

/// Font files from the system, if the platform has them.
#[derive(Default)]
pub struct SystemFonts {
    pub proportional: Option<Vec<u8>>,
    pub monospace: Option<Vec<u8>>,
}

/// The family for semibold labels and headings.
pub fn semibold() -> FontFamily {
    FontFamily::Name("semibold".into())
}

/// The palette every part of the chrome draws with.
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub dark: bool,
    pub window: Color32,
    /// Flat native `.bar` strip fill (`GridHeaderBar`, `ScopeChipRow`, `ScanStatusBar`, `LeafTabBar`).
    pub bar: Color32,
    pub toolbar: Color32,
    /// Strictly opaque (`alpha = 255`) neutral surface for Develop/Edit Inspector
    /// and solid sidebar fallback (color-grading guardrail).
    pub panel: Color32,
    pub sidebar: Color32,
    /// Subtle neutral macOS source-list selection capsule in the sidebar.
    pub sidebar_selected: Color32,
    pub content: Color32,
    pub separator: Color32,
    pub text: Color32,
    pub secondary: Color32,
    pub muted: Color32,
    pub tertiary: Color32,
    pub accent: Color32,
    pub on_accent: Color32,
    pub row_alt: Color32,
    pub hover: Color32,
    pub hud: Color32,
    /// Elevated translucent pill surface for floating `ModePill` and chrome buttons.
    pub pill_bg: Color32,
    /// Active segment fill inside floating pills.
    pub pill_active: Color32,
    /// Subtle 1 px rim stroke on floating pills and elevated panels.
    pub pill_stroke: Color32,
    /// Card, section, and popover surface fill.
    pub surface_elevated: Color32,
    /// Delicate macOS hairline divider.
    pub hairline: Color32,
    /// Semi-transparent dark pill behind tile badges.
    pub badge_bg: Color32,
    /// Warm amber-gold for star ratings.
    pub star_gold: Color32,
    /// Crimson accent for Reject, Delete, and Bin.
    pub danger: Color32,
    /// Amber accent for Missing files and Conflict warnings.
    pub warning: Color32,
    /// Adaptive green for positive status badges ("Online", "Connected", "Keep", "Synced").
    pub success: Color32,
    /// Thin 3 px macOS slider groove colour.
    pub slider_track: Color32,
}

impl Palette {
    pub fn new(look: SystemLook) -> Self {
        // macOS's default blue when the platform reports nothing.
        let [r, g, b] = look.accent.unwrap_or(if look.dark { [0x0a, 0x84, 0xff] } else { [0x00, 0x7a, 0xff] });
        let accent = Color32::from_rgb(r, g, b);
        if look.dark {
            Self {
                dark: true,
                window: Color32::from_rgb(0x1e, 0x1e, 0x1e),
                bar: Color32::from_rgb(0x25, 0x25, 0x28),
                toolbar: Color32::from_rgb(0x28, 0x28, 0x2a),
                panel: Color32::from_rgb(0x24, 0x24, 0x26),
                sidebar: Color32::from_rgb(0x24, 0x24, 0x26),
                sidebar_selected: Color32::from_rgb(0x36, 0x36, 0x3a),
                content: Color32::from_rgb(0x16, 0x16, 0x18),
                separator: Color32::from_rgb(0x0e, 0x0e, 0x10),
                text: Color32::from_rgb(0xe8, 0xe8, 0xea),
                secondary: Color32::from_rgb(0x98, 0x98, 0x9f),
                muted: Color32::from_rgb(0x7c, 0x7c, 0x84),
                tertiary: Color32::from_rgb(0x63, 0x63, 0x68),
                accent,
                on_accent: Color32::WHITE,
                row_alt: Color32::from_white_alpha(6),
                hover: Color32::from_white_alpha(15),
                hud: Color32::from_black_alpha(180),
                pill_bg: Color32::from_rgba_unmultiplied(0x36, 0x36, 0x3a, 224),
                pill_active: Color32::from_rgb(0x4c, 0x4c, 0x52),
                pill_stroke: Color32::from_white_alpha(26),
                surface_elevated: Color32::from_rgb(0x2c, 0x2c, 0x30),
                hairline: Color32::from_white_alpha(18),
                badge_bg: Color32::from_black_alpha(185),
                star_gold: Color32::from_rgb(0xf5, 0xb8, 0x2e),
                danger: Color32::from_rgb(0xff, 0x45, 0x3a),
                warning: Color32::from_rgb(0xff, 0x9f, 0x0a),
                success: Color32::from_rgb(0x30, 0xd1, 0x58),
                slider_track: Color32::from_white_alpha(38),
            }
        } else {
            Self {
                dark: false,
                window: Color32::from_rgb(0xf5, 0xf5, 0xf7),
                bar: Color32::from_rgb(0xf3, 0xf3, 0xf5),
                toolbar: Color32::from_rgb(0xf5, 0xf5, 0xf7),
                panel: Color32::from_rgb(0xee, 0xee, 0xf0),
                sidebar: Color32::from_rgb(0xee, 0xee, 0xf0),
                sidebar_selected: Color32::from_rgb(0xe0, 0xe0, 0xe5),
                content: Color32::from_rgb(0xfa, 0xfa, 0xfb),
                separator: Color32::from_rgb(0xd8, 0xd8, 0xdc),
                text: Color32::from_rgb(0x1d, 0x1d, 0x1f),
                secondary: Color32::from_rgb(0x6e, 0x6e, 0x73),
                muted: Color32::from_rgb(0x8c, 0x8c, 0x92),
                tertiary: Color32::from_rgb(0xae, 0xae, 0xb4),
                accent,
                on_accent: Color32::WHITE,
                row_alt: Color32::from_black_alpha(7),
                hover: Color32::from_black_alpha(12),
                hud: Color32::from_black_alpha(155),
                pill_bg: Color32::from_rgba_unmultiplied(0xeb, 0xeb, 0xee, 236),
                pill_active: Color32::from_rgb(0xff, 0xff, 0xff),
                pill_stroke: Color32::from_black_alpha(24),
                surface_elevated: Color32::from_rgb(0xff, 0xff, 0xff),
                hairline: Color32::from_black_alpha(20),
                badge_bg: Color32::from_black_alpha(168),
                star_gold: Color32::from_rgb(0xe0, 0x9b, 0x0f),
                danger: Color32::from_rgb(0xd7, 0x00, 0x15),
                warning: Color32::from_rgb(0xc9, 0x69, 0x00),
                success: Color32::from_rgb(0x1c, 0x8a, 0x3b),
                slider_track: Color32::from_black_alpha(32),
            }
        }
    }
}

/// Apple macOS Finder / Mirume 7-colour-label palette (`red`, `orange`, `yellow`,
/// `green`, `blue`, `purple`, `pink`).
pub fn color_label_rgb(name: &str) -> Option<Color32> {
    match name.to_ascii_lowercase().as_str() {
        "red" => Some(Color32::from_rgb(0xeb, 0x42, 0x3d)),
        "orange" => Some(Color32::from_rgb(0xf5, 0x8f, 0x29)),
        "yellow" => Some(Color32::from_rgb(0xf0, 0xc7, 0x2e)),
        "green" => Some(Color32::from_rgb(0x3d, 0xc2, 0x61)),
        "blue" => Some(Color32::from_rgb(0x3d, 0x8f, 0xf5)),
        "purple" => Some(Color32::from_rgb(0xad, 0x5c, 0xe0)),
        "pink" => Some(Color32::from_rgb(244, 114, 182)),
        _ => None,
    }
}

/// Installs the system fonts and a semibold family. Without system fonts the
/// semibold family falls back to egui's default font.
pub fn install_fonts(ctx: &egui::Context, fonts: SystemFonts) {
    let mut defs = egui::FontDefinitions::default();
    let default_proportional = defs.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    if let Some(bytes) = fonts.proportional {
        defs.font_data.insert("system".into(), Arc::new(FontData::from_owned(bytes.clone())));
        let tweak = egui::epaint::text::FontTweak {
            coords: VariationCoords::new([("wght", 590.0)]),
            ..Default::default()
        };
        defs.font_data.insert("system-semibold".into(), Arc::new(FontData::from_owned(bytes).tweak(tweak)));
        if let Some(list) = defs.families.get_mut(&FontFamily::Proportional) {
            list.insert(0, "system".into());
        }
        let mut semi = vec!["system-semibold".to_owned()];
        semi.extend(default_proportional);
        defs.families.insert(semibold(), semi);
    } else {
        defs.families.insert(semibold(), default_proportional);
    }
    if let Some(bytes) = fonts.monospace {
        defs.font_data.insert("system-mono".into(), Arc::new(FontData::from_owned(bytes)));
        if let Some(list) = defs.families.get_mut(&FontFamily::Monospace) {
            list.insert(0, "system-mono".into());
        }
    }
    ctx.set_fonts(defs);
}

/// Applies the palette and macOS-like metrics to every egui style.
pub fn apply(ctx: &egui::Context, p: &Palette) {
    ctx.set_theme(if p.dark { egui::Theme::Dark } else { egui::Theme::Light });
    ctx.all_styles_mut(|style| {
        use egui::FontFamily::{Monospace, Proportional};
        style.text_styles = [
            (TextStyle::Small, FontId::new(11.0, Proportional)),
            (TextStyle::Body, FontId::new(13.0, Proportional)),
            (TextStyle::Button, FontId::new(13.0, Proportional)),
            (TextStyle::Heading, FontId::new(17.0, semibold())),
            (TextStyle::Monospace, FontId::new(12.0, Monospace)),
        ]
        .into();
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(10.0, 4.0);
        // macOS menu metrics: 22 pt rows (via `interact_size.y`), ~5 pt padding
        // inside a 10 pt-radius hairline-bordered panel with a soft shadow.
        style.spacing.menu_margin = egui::Margin::same(5);
        style.spacing.window_margin = egui::Margin::same(12);
        style.spacing.interact_size.y = 22.0;
        style.spacing.slider_width = 110.0;
        style.spacing.combo_width = 120.0;
        // Overlay scroll bars, as on macOS. They take no layout space, so a
        // bar appearing cannot reflow the content (and set off a repaint loop).
        style.spacing.scroll = egui::style::ScrollStyle::floating();

        let v = &mut style.visuals;
        *v = if p.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
        v.override_text_color = None;
        v.panel_fill = p.window;
        v.faint_bg_color = p.row_alt;
        v.window_fill = p.surface_elevated;
        v.window_stroke = Stroke::new(1.0, p.pill_stroke);
        v.window_corner_radius = CornerRadius::same(12);
        v.menu_corner_radius = CornerRadius::same(10);
        v.window_shadow = Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: Color32::from_black_alpha(if p.dark { 135 } else { 48 }),
        };
        v.popup_shadow = Shadow {
            offset: [0, 6],
            blur: 20,
            spread: 0,
            color: Color32::from_black_alpha(if p.dark { 130 } else { 44 }),
        };
        v.extreme_bg_color = if p.dark { Color32::from_rgb(0x18, 0x18, 0x1a) } else { Color32::WHITE };
        v.selection.bg_fill = p.accent.gamma_multiply(if p.dark { 0.55 } else { 0.32 });
        v.selection.stroke = Stroke::new(1.0, p.accent);
        v.hyperlink_color = p.accent;
        v.slider_trailing_fill = true;
        v.handle_shape = egui::style::HandleShape::Circle;
        v.text_cursor.stroke = Stroke::new(1.5, p.accent);
        let radius = CornerRadius::same(6);
        let control = if p.dark { Color32::from_rgb(0x3c, 0x3c, 0x40) } else { Color32::WHITE };
        let control_hover = if p.dark { Color32::from_rgb(0x4a, 0x4a, 0x50) } else { Color32::from_rgb(0xf2, 0xf2, 0xf5) };
        let border = if p.dark { Color32::from_white_alpha(22) } else { Color32::from_black_alpha(30) };
        let border_hover = if p.dark { Color32::from_white_alpha(34) } else { Color32::from_black_alpha(44) };
        for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
            w.corner_radius = radius;
            w.expansion = 0.0;
        }
        v.widgets.noninteractive.corner_radius = radius;
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.hairline);
        v.widgets.inactive.weak_bg_fill = control;
        v.widgets.inactive.bg_fill = control;
        v.widgets.inactive.bg_stroke = Stroke::new(1.0, border);
        v.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text);
        v.widgets.hovered.weak_bg_fill = control_hover;
        v.widgets.hovered.bg_fill = control_hover;
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, border_hover);
        v.widgets.hovered.fg_stroke = Stroke::new(1.0, p.text);
        v.widgets.active.weak_bg_fill = p.accent;
        v.widgets.active.bg_fill = p.accent;
        v.widgets.active.bg_stroke = Stroke::NONE;
        v.widgets.active.fg_stroke = Stroke::new(1.0, p.on_accent);
        v.widgets.open.weak_bg_fill = control_hover;
        v.widgets.open.bg_fill = control_hover;
        v.widgets.open.bg_stroke = Stroke::new(1.0, border_hover);
        v.widgets.open.fg_stroke = Stroke::new(1.0, p.text);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_labels_cover_seven_macos_tags() {
        for name in ["red", "orange", "yellow", "green", "blue", "purple", "pink"] {
            assert!(color_label_rgb(name).is_some(), "missing colour label {name}");
            assert_eq!(color_label_rgb(name), color_label_rgb(&name.to_uppercase()));
        }
        assert_eq!(color_label_rgb("pink"), Some(Color32::from_rgb(244, 114, 182)));
        assert!(color_label_rgb("unknown").is_none());
    }

    #[test]
    fn palettes_build_for_dark_and_light() {
        let dark = Palette::new(SystemLook { dark: true, accent: None });
        let light = Palette::new(SystemLook { dark: false, accent: Some([0x10, 0x20, 0x30]) });
        assert!(dark.dark);
        assert!(!light.dark);
        assert_eq!(light.accent, Color32::from_rgb(0x10, 0x20, 0x30));
        assert_ne!(dark.pill_bg, light.pill_bg);
        assert_ne!(dark.sidebar_selected, light.sidebar_selected);
        assert_ne!(dark.surface_elevated, light.surface_elevated);
    }

    #[test]
    fn light_mode_surface_elevated_is_brighter_than_window() {
        let light = Palette::new(SystemLook { dark: false, accent: None });
        assert_eq!(light.window, Color32::from_rgb(0xf5, 0xf5, 0xf7));
        assert_eq!(light.surface_elevated, Color32::from_rgb(0xff, 0xff, 0xff));
        let luma = |c: Color32| u32::from(c.r()) + u32::from(c.g()) + u32::from(c.b());
        assert!(
            luma(light.surface_elevated) > luma(light.window),
            "Light-mode elevated cards must sit brighter than window canvas"
        );
        let dark = Palette::new(SystemLook { dark: true, accent: None });
        assert!(
            luma(dark.surface_elevated) > luma(dark.window),
            "Dark-mode elevated cards must sit brighter than window canvas"
        );
    }
}
