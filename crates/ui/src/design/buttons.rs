use egui::{Color32, CornerRadius, FontFamily, FontId, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, Vec2};

use super::tokens::{Radius, Type, blend_over_opaque, card_fill, card_stroke, mix_color};
use crate::icons::{self, Icon};
use crate::theme::{self, Palette, semibold};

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

/// Compact 22 pt macOS button (`ButtonSize::Small`) with a leading vector icon.
pub fn button_small_icon(ui: &mut Ui, p: &Palette, icon: Icon, label: &str, variant: ButtonVariant) -> Response {
    button_with_icon(ui, p, Some(icon), label, variant, ButtonSize::Small, true)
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

