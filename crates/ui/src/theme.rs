//! Colours and fonts that follow the system: Dark or Light appearance, the
//! accent colour, and on macOS the system font (SF Pro, loaded at run time
//! from the system, never bundled).

use std::sync::Arc;

use egui::epaint::text::VariationCoords;
use egui::{Color32, CornerRadius, FontData, FontFamily, FontId, Stroke, TextStyle};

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
    pub toolbar: Color32,
    pub sidebar: Color32,
    pub content: Color32,
    pub separator: Color32,
    pub text: Color32,
    pub secondary: Color32,
    pub tertiary: Color32,
    pub accent: Color32,
    pub on_accent: Color32,
    pub row_alt: Color32,
    pub hover: Color32,
    pub hud: Color32,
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
                toolbar: Color32::from_rgb(0x2c, 0x2c, 0x2e),
                sidebar: Color32::from_rgb(0x26, 0x26, 0x28),
                content: Color32::from_rgb(0x16, 0x16, 0x17),
                separator: Color32::from_rgb(0x0f, 0x0f, 0x10),
                text: Color32::from_rgb(0xe5, 0xe5, 0xe7),
                secondary: Color32::from_rgb(0x98, 0x98, 0x9d),
                tertiary: Color32::from_rgb(0x63, 0x63, 0x66),
                accent,
                on_accent: Color32::WHITE,
                row_alt: Color32::from_white_alpha(6),
                hover: Color32::from_white_alpha(14),
                hud: Color32::from_black_alpha(170),
            }
        } else {
            Self {
                dark: false,
                window: Color32::from_rgb(0xff, 0xff, 0xff),
                toolbar: Color32::from_rgb(0xf6, 0xf6, 0xf6),
                sidebar: Color32::from_rgb(0xee, 0xee, 0xef),
                content: Color32::from_rgb(0xfb, 0xfb, 0xfb),
                separator: Color32::from_rgb(0xd8, 0xd8, 0xda),
                text: Color32::from_rgb(0x1d, 0x1d, 0x1f),
                secondary: Color32::from_rgb(0x6e, 0x6e, 0x73),
                tertiary: Color32::from_rgb(0xae, 0xae, 0xb2),
                accent,
                on_accent: Color32::WHITE,
                row_alt: Color32::from_black_alpha(8),
                hover: Color32::from_black_alpha(12),
                hud: Color32::from_black_alpha(150),
            }
        }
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
        style.spacing.button_padding = egui::vec2(10.0, 3.0);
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
        v.window_fill = if p.dark { Color32::from_rgb(0x2a, 0x2a, 0x2c) } else { Color32::from_rgb(0xf7, 0xf7, 0xf7) };
        v.window_stroke = Stroke::new(1.0, if p.dark { Color32::from_white_alpha(28) } else { Color32::from_black_alpha(30) });
        v.window_corner_radius = CornerRadius::same(12);
        v.menu_corner_radius = CornerRadius::same(8);
        v.extreme_bg_color = if p.dark { Color32::from_rgb(0x1c, 0x1c, 0x1e) } else { Color32::WHITE };
        v.selection.bg_fill = p.accent.gamma_multiply(if p.dark { 0.55 } else { 0.35 });
        v.selection.stroke = Stroke::new(1.0, p.text);
        v.hyperlink_color = p.accent;
        v.slider_trailing_fill = true;
        v.handle_shape = egui::style::HandleShape::Circle;
        v.text_cursor.stroke = Stroke::new(1.5, p.accent);
        let radius = CornerRadius::same(5);
        let control = if p.dark { Color32::from_rgb(0x48, 0x48, 0x4a) } else { Color32::WHITE };
        let control_hover = if p.dark { Color32::from_rgb(0x55, 0x55, 0x58) } else { Color32::from_rgb(0xf2, 0xf2, 0xf2) };
        let border = if p.dark { Color32::from_white_alpha(20) } else { Color32::from_black_alpha(36) };
        for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
            w.corner_radius = radius;
            w.expansion = 0.0;
        }
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.separator);
        v.widgets.inactive.weak_bg_fill = control;
        v.widgets.inactive.bg_fill = control;
        v.widgets.inactive.bg_stroke = Stroke::new(1.0, border);
        v.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text);
        v.widgets.hovered.weak_bg_fill = control_hover;
        v.widgets.hovered.bg_fill = control_hover;
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, border);
        v.widgets.hovered.fg_stroke = Stroke::new(1.0, p.text);
        v.widgets.active.weak_bg_fill = p.accent;
        v.widgets.active.bg_fill = p.accent;
        v.widgets.active.bg_stroke = Stroke::NONE;
        v.widgets.active.fg_stroke = Stroke::new(1.0, p.on_accent);
        v.widgets.open.weak_bg_fill = control_hover;
    });
}
