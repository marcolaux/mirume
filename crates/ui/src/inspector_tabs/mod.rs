//! 7-Tab Advanced Develop Inspector (`Base`, `Crop & Optics`, `Tone`, `Color`,
//! `Looks`, `Portrait`, `Detail`), 6-Section Easy Mode (*Customize Controls* +
//! `"In use"` auto-reveal + *"In Advanced"* banner), and
//! `MultiSelectionInspectorView` (fanned 3-thumbnail stack, tri-state color
//! labels, shared/partial batch tag chips, EXIF min-max ranges, Sync & Paste).

mod base_optics;
mod color_looks;
mod color_wheels;
mod looks;
mod multi_info;
mod portrait_detail;
mod tone;

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    Align, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Layout, Margin, Pos2, Rect, Response, RichText,
    Sense, Stroke, StrokeKind, Ui, Vec2,
};
use mirume_develop::{ColorBand, ColorFilter, EditRecipe, GrainKind, LutDomain, MonochromeStyle, ToningPreset};

use crate::design;
use crate::icons::{self, Icon};
use crate::state::{Action, AdvancedEditTab, EasySection, Frame, Output, OverlayTool, WindowUi};
use crate::theme::{Palette, lerp_color, semibold};
use crate::widgets::{PrecisionSliderOut, SliderGradient};

pub use base_optics::{
    advanced_only_tools_in_use, apply_aspect_preset_for_item, compute_aspect_crop_rect, easy_section_in_use,
    oriented_pixel_dimensions,
};
pub(crate) use base_optics::show_easy_mode_6;
pub use color_wheels::{color_balance_wheel, last_color_wheel_rect};
pub use multi_info::show_multi_selection_inspector;
pub use tone::{auto_levels_channel_from_bins, show_levels_editor};
#[cfg(test)]
pub(crate) use tone::show_5ch_curve_editor;

const COLOR_LABELS: [&str; 7] = ["red", "orange", "yellow", "green", "blue", "purple", "pink"];

/// Shared edit delta accumulator passed through Develop tabs and Easy sections.
#[derive(Default)]
pub struct EditDelta {
    pub preview: bool,
    pub commit: bool,
    pub wb_dragging: bool,
}

impl EditDelta {
    pub fn record(&mut self, out: PrecisionSliderOut, _is_wb: bool) {
        if out.changed {
            self.preview = true;
        }
        if out.dragging {
            self.wb_dragging = true;
        }
        if out.stopped {
            self.commit = true;
        }
    }
}

#[inline]
fn opaque_tint(p: &Palette, tint: Color32, alpha: f32) -> Color32 {
    let base = Color32::from_rgb(p.sidebar.r(), p.sidebar.g(), p.sidebar.b());
    design::blend_over_opaque(base, tint, alpha)
}

fn compact_pill(ui: &mut Ui, p: &Palette, icon: Option<Icon>, label: &str, active: bool) -> Response {
    let font = if active { FontId::new(11.0, semibold()) } else { FontId::new(11.0, FontFamily::Proportional) };
    let fg = if active { p.accent } else { p.text };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, fg);
    let icon_w = if icon.is_some() { 12.0 } else { 0.0 };
    let icon_gap = if icon.is_some() && !label.is_empty() { 4.0 } else { 0.0 };
    let w = (14.0 + icon_w + icon_gap + galley.size().x).max(24.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 22.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let radius = CornerRadius::same(6);
        let bg = if active {
            opaque_tint(p, p.accent, if p.dark { 0.24 } else { 0.14 })
        } else if resp.hovered() {
            p.hover
        } else {
            p.surface_elevated
        };
        let stroke = if active {
            Stroke::new(1.0, opaque_tint(p, p.accent, 0.55))
        } else {
            Stroke::new(1.0, p.hairline)
        };
        ui.painter().rect_filled(rect, radius, bg);
        ui.painter().rect_stroke(rect, radius, stroke, StrokeKind::Inside);
        let mut x = rect.left() + 7.0;
        if let Some(ic) = icon {
            icons::paint(
                ui.painter(),
                Rect::from_center_size(Pos2::new(x + 6.0, rect.center().y), Vec2::splat(11.5)),
                ic,
                fg,
            );
            x += icon_w + icon_gap;
        }
        if !label.is_empty() {
            ui.painter()
                .galley(Pos2::new(x, rect.center().y - galley.size().y * 0.5), galley, fg);
        }
    }
    resp
}

fn color_band_rgb(band: ColorBand) -> Color32 {
    oklch_to_srgb(0.68, 0.15, band.hue() as f32)
}

/// Converts perceptual OKLCh (`lightness` in `0..=1`, `chroma`, `hue_deg` in math degrees `0..360`)
/// into clamped gamma-encoded display sRGB (`Color32`), matching Swift `OKLCh.color` (`ColorControls.swift`).
pub fn oklch_to_srgb_alpha(lightness: f32, chroma: f32, hue_deg: f32, alpha: u8) -> Color32 {
    let rad = hue_deg.to_radians();
    let a = chroma * rad.cos();
    let b = chroma * rad.sin();
    let l_ = lightness + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = lightness - 0.105_561_35 * a - 0.063_854_17 * b;
    let s_ = lightness - 0.089_484_18 * a - 1.291_485_5 * b;
    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;
    let r_lin = 4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_93 * s;
    let g_lin = -1.268_438 * l + 2.609_757_4 * m - 0.341_319_4 * s;
    let b_lin = -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s;
    let encode = |v: f32| -> u8 {
        let c = v.clamp(0.0, 1.0);
        let srgb = if c <= 0.003_130_8 {
            12.92 * c
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        };
        (srgb * 255.0).round().clamp(0.0, 255.0) as u8
    };
    Color32::from_rgba_unmultiplied(encode(r_lin), encode(g_lin), encode(b_lin), alpha)
}

/// Converts perceptual OKLCh to opaque display sRGB (`Color32`).
pub fn oklch_to_srgb(lightness: f32, chroma: f32, hue_deg: f32) -> Color32 {
    oklch_to_srgb_alpha(lightness, chroma, hue_deg, 255)
}

/// Math-standard `+Y = UP` polar-to-screen mapping (`0°` right `+a`, `+90°` top `+b` yellow-green,
/// `180°` left `-a` cyan, `270° / -90°` bottom `-b` blue).
#[inline]
pub fn polar_point(center: Pos2, radius: f32, degrees: f32) -> Pos2 {
    let rad = degrees.to_radians();
    Pos2::new(center.x + radius * rad.cos(), center.y - radius * rad.sin())
}

/// Math-standard `+Y = UP` screen-to-polar mapping (`dy = center.y - pos.y`), returning `(radius, degrees_0_360)`.
#[inline]
pub fn polar_of(pos: Pos2, center: Pos2) -> (f32, f32) {
    let dx = pos.x - center.x;
    let dy = center.y - pos.y;
    let r = dx.hypot(dy);
    let mut deg = dy.atan2(dx).to_degrees().rem_euclid(360.0);
    if deg >= 360.0 {
        deg = 0.0;
    }
    (r, deg)
}

/// Shortest signed angular difference `a - b` in `-180.0..=180.0`.
#[inline]
pub fn polar_difference(a_deg: f32, b_deg: f32) -> f32 {
    let mut d = (a_deg - b_deg) % 360.0;
    if d > 180.0 {
        d -= 360.0;
    }
    if d < -180.0 {
        d += 360.0;
    }
    d
}

/// Negates `hdr.highlights` for UI sliders so dragging LEFT (`-100`) recovers/darkens highlights
/// (`hdr.highlights = +100`) and dragging RIGHT (`+100`) brightens highlights (`hdr.highlights = -100`).
#[inline]
pub fn ui_highlights_from_recipe(hdr_highlights: f64) -> f32 {
    let v = (-hdr_highlights) as f32;
    if v.abs() < 1e-6 { 0.0 } else { v }
}

/// Converts UI `Highlights` slider value back into `EditRecipe::HighDynamicRange::highlights`.
#[inline]
pub fn recipe_highlights_from_ui(ui_val: f32) -> f64 {
    let v = -f64::from(ui_val);
    if v.abs() < 1e-6 { 0.0 } else { v }
}

/// Equal-width macOS capsule segmented control (`CompactSegments` in `EditControls.swift:500`)
/// that always fits `ui.available_width()` on one row by shrinking slightly and truncating cleanly.
fn compact_segmented_row<T: Copy + PartialEq>(
    ui: &mut Ui,
    p: &Palette,
    id_salt: &str,
    current: &mut T,
    options: &[(T, &str, &str)],
) -> bool {
    let marked: Vec<(T, &str, &str, bool)> = options.iter().map(|&(v, l, t)| (v, l, t, false)).collect();
    compact_segmented_row_marked(ui, p, id_salt, current, &marked)
}

/// Equal-width macOS capsule segmented control with an optional active-modification dot per segment.
fn compact_segmented_row_marked<T: Copy + PartialEq>(
    ui: &mut Ui,
    p: &Palette,
    id_salt: &str,
    current: &mut T,
    options: &[(T, &str, &str, bool)],
) -> bool {
    if options.is_empty() {
        return false;
    }
    let avail_w = ui.available_width().max(100.0);
    let h = 24.0;
    let (outer, _) = ui.allocate_exact_size(Vec2::new(avail_w, h), Sense::hover());
    let id = ui.make_persistent_id(id_salt);
    let pad = 2.0;
    let inner_w = (outer.width() - pad * 2.0).max(10.0);
    let cell_w = inner_w / options.len() as f32;
    let mut changed = false;

    if ui.is_rect_visible(outer) {
        let track_bg = if p.dark {
            Color32::from_white_alpha(15)
        } else {
            Color32::from_black_alpha(13)
        };
        ui.painter().rect_filled(outer, CornerRadius::same(12), track_bg);
        ui.painter()
            .rect_stroke(outer, CornerRadius::same(12), Stroke::new(1.0, p.hairline), StrokeKind::Inside);
    }

    for (idx, &(val, lbl, tip, is_modified)) in options.iter().enumerate() {
        let cell = Rect::from_min_size(
            Pos2::new(outer.left() + pad + (idx as f32) * cell_w, outer.top() + pad),
            Vec2::new(cell_w, h - pad * 2.0),
        );
        let mut resp = ui.interact(cell, id.with(idx), Sense::click());
        let hover_tip = if tip.is_empty() { lbl } else { tip };
        if !hover_tip.is_empty() {
            resp = resp.on_hover_text(hover_tip);
        }
        if resp.clicked() && *current != val {
            *current = val;
            changed = true;
        }
        if ui.is_rect_visible(cell) {
            let active = *current == val;
            if active {
                ui.painter().rect_filled(cell, CornerRadius::same(10), p.accent);
            } else if resp.hovered() {
                ui.painter().rect_filled(cell, CornerRadius::same(10), p.hover);
            }
            let fg = if active {
                Color32::WHITE
            } else if resp.hovered() {
                p.text
            } else {
                p.text.gamma_multiply(0.80)
            };
            let family = if active { semibold() } else { FontFamily::Proportional };
            let max_lbl_w = (cell_w - 6.0).max(8.0);

            // Shrink font size smoothly down to 8.8 pt (`minimumScaleFactor(0.7)` parity) before eliding.
            let mut chosen_size = 11.0_f32;
            for candidate in [11.0_f32, 10.2, 9.4, 8.8] {
                chosen_size = candidate;
                let probe = ui
                    .painter()
                    .layout_no_wrap(lbl.to_owned(), FontId::new(candidate, family.clone()), fg);
                if probe.size().x <= max_lbl_w {
                    break;
                }
            }
            let mut job = LayoutJob::single_section(
                lbl.to_owned(),
                TextFormat {
                    font_id: FontId::new(chosen_size, family),
                    color: fg,
                    ..Default::default()
                },
            );
            job.wrap = TextWrapping {
                max_width: max_lbl_w,
                max_rows: 1,
                break_anywhere: true,
                overflow_character: Some('…'),
            };
            let galley = ui.painter().layout_job(job);
            let text_pos = Pos2::new(
                cell.center().x - galley.size().x * 0.5,
                cell.center().y - galley.size().y * 0.5,
            );
            ui.painter().galley(text_pos, galley, fg);

            if is_modified && !active {
                ui.painter().circle_filled(
                    Pos2::new(cell.center().x, cell.bottom() - 2.0),
                    1.6,
                    p.accent,
                );
            }
        }
    }
    changed
}

fn color_band_label(band: ColorBand) -> &'static str {
    match band {
        ColorBand::Red => "Red",
        ColorBand::Orange => "Orange",
        ColorBand::Yellow => "Yellow",
        ColorBand::Green => "Green",
        ColorBand::Cyan => "Cyan",
        ColorBand::Blue => "Blue",
        ColorBand::Purple => "Purple",
        ColorBand::Magenta => "Magenta",
    }
}

fn lut_domain_label(d: LutDomain) -> &'static str {
    match d {
        LutDomain::DisplaySrgb => "Display sRGB",
        LutDomain::AppleLog => "Apple Log",
        LutDomain::SonySLog3 => "Sony S-Log3",
        LutDomain::SonySLog2 => "Sony S-Log2",
        LutDomain::PanasonicVLog => "Panasonic V-Log",
        LutDomain::CanonCLog3 => "Canon C-Log3",
        LutDomain::NikonNLog => "Nikon N-Log",
        LutDomain::FujiFLog2 => "Fuji F-Log2",
        LutDomain::DjiDLogM => "DJI D-Log M",
    }
}

const ALL_LUT_DOMAINS: [LutDomain; 9] = [
    LutDomain::DisplaySrgb,
    LutDomain::AppleLog,
    LutDomain::SonySLog3,
    LutDomain::SonySLog2,
    LutDomain::PanasonicVLog,
    LutDomain::CanonCLog3,
    LutDomain::NikonNLog,
    LutDomain::FujiFLog2,
    LutDomain::DjiDLogM,
];

fn monochrome_style_label(s: MonochromeStyle) -> &'static str {
    s.display_name()
}

fn color_filter_tooltip(f: ColorFilter) -> &'static str {
    match f {
        ColorFilter::Neutral => "Neutral monochrome luminance without optical colour filtration",
        ColorFilter::Red => "Red filter (#25): darkens blue skies dramatically, cuts haze, brightens reds & skin",
        ColorFilter::Orange => "Orange filter (#21): flattering warm portrait skin, rich cloud separation",
        ColorFilter::Yellow => "Yellow filter (#8): classic natural sky & foliage contrast for street & landscapes",
        ColorFilter::Green => "Green filter (#11): separates lush foliage & deepens skies while smoothing warm tones",
        ColorFilter::Blue => "Blue filter (#47): atmospheric haze, deep reds & lips, vintage orthochromatic feel",
    }
}

fn bw_channel_gradient(tint: Color32, dark: bool) -> SliderGradient {
    let mid = if dark { Color32::from_rgb(0x4e, 0x4e, 0x56) } else { Color32::from_rgb(0xb8, 0xb8, 0xc0) };
    let lo = lerp_color(Color32::from_rgb(0x1e, 0x1e, 0x22), tint, 0.28);
    let hi = lerp_color(Color32::from_rgb(0xf4, 0xf4, 0xf6), tint, 0.42);
    SliderGradient::Stops([lo, mid, hi])
}

/// Renders one live-preview thumbnail card in a 3-column Develop browser (Monochrome Styles,
/// B&W Film Stocks, or 3D LUT Library). Returns `(card_rect, click_response, pin_clicked)`.
#[allow(clippy::too_many_arguments)]
fn show_preview_thumb_card(
    ui: &mut Ui,
    p: &Palette,
    width: f32,
    aspect: f32,
    label: &str,
    tooltip: Option<&str>,
    tex_id: Option<egui::TextureId>,
    active: bool,
    pin_state: Option<bool>,
    is_none_tile: bool,
) -> (Rect, Response, bool) {
    let thumb_h = (width / aspect.clamp(0.75, 2.0)).clamp(38.0, 68.0);
    let label_h = 15.0;
    let total_h = thumb_h + label_h + 2.0;
    let (card_rect, resp) = ui.allocate_exact_size(Vec2::new(width, total_h), Sense::click());
    let thumb_rect = Rect::from_min_size(card_rect.min, Vec2::new(width, thumb_h));
    let label_rect = Rect::from_min_size(
        Pos2::new(card_rect.left(), thumb_rect.bottom() + 2.0),
        Vec2::new(width, label_h),
    );

    let mut pin_clicked = false;
    let mut pin_hovered = false;
    if let Some(pinned) = pin_state {
        let pin_rect = Rect::from_min_size(
            Pos2::new(thumb_rect.right() - 18.0, thumb_rect.top() + 2.0),
            Vec2::splat(16.0),
        );
        let pin_resp = ui.interact(pin_rect, ui.make_persistent_id(("lut-pin", label, card_rect.min.x as i32, card_rect.min.y as i32)), Sense::click());
        pin_hovered = pin_resp.hovered();
        if pin_resp.clicked() {
            pin_clicked = true;
        }
        if ui.is_rect_visible(thumb_rect) {
            let show_pin = pinned || resp.hovered() || pin_hovered;
            if show_pin {
                let bg = Color32::from_black_alpha(if pinned { 145 } else { 110 });
                ui.painter().circle_filled(pin_rect.center(), 7.5, bg);
                let icon_col = if pinned { Color32::from_rgb(0xff, 0xc8, 0x3d) } else { Color32::from_white_alpha(220) };
                icons::paint(
                    ui.painter(),
                    pin_rect.shrink(3.2),
                    if pinned { Icon::StarFilled } else { Icon::StarOutline },
                    icon_col,
                );
            }
        }
    }

    if ui.is_rect_visible(card_rect) {
        let painter = ui.painter();
        let radius = CornerRadius::same(5);
        let bg = if is_none_tile {
            p.surface_elevated
        } else if p.dark {
            Color32::from_rgb(0x1f, 0x1f, 0x24)
        } else {
            Color32::from_rgb(0xe4, 0xe4, 0xe8)
        };
        painter.rect_filled(thumb_rect, radius, bg);

        if let Some(tid) = tex_id {
            painter.image(
                tid,
                thumb_rect.shrink(1.0),
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        } else if is_none_tile {
            icons::paint(painter, Rect::from_center_size(thumb_rect.center(), Vec2::splat(16.0)), Icon::Close, p.tertiary);
        } else {
            // Subtle shimmer placeholder while lazy worker decodes the single shared proxy.
            let shimmer = if p.dark { Color32::from_white_alpha(14) } else { Color32::from_black_alpha(12) };
            painter.rect_filled(thumb_rect.shrink(1.0), radius, shimmer);
        }

        // Re-paint pin overlay above image if visible.
        if let Some(pinned) = pin_state
            && (pinned || resp.hovered() || pin_hovered)
        {
            let pin_rect = Rect::from_min_size(
                Pos2::new(thumb_rect.right() - 18.0, thumb_rect.top() + 2.0),
                Vec2::splat(16.0),
            );
            let bg_pin = Color32::from_black_alpha(if pinned { 155 } else { 115 });
            painter.circle_filled(pin_rect.center(), 7.5, bg_pin);
            let icon_col = if pinned { Color32::from_rgb(0xff, 0xc8, 0x3d) } else { Color32::from_white_alpha(230) };
            icons::paint(
                painter,
                pin_rect.shrink(3.2),
                if pinned { Icon::StarFilled } else { Icon::StarOutline },
                icon_col,
            );
        }

        let stroke = if active {
            Stroke::new(2.0, p.accent)
        } else if resp.hovered() {
            Stroke::new(1.2, opaque_tint(p, p.accent, 0.65))
        } else {
            Stroke::new(1.0, p.hairline)
        };
        painter.rect_stroke(thumb_rect, radius, stroke, StrokeKind::Inside);

        let fg = if active { p.accent } else if resp.hovered() { p.text } else { p.secondary };
        let mut job = LayoutJob::single_section(
            label.to_owned(),
            TextFormat {
                font_id: FontId::new(10.0, if active { semibold() } else { FontFamily::Proportional }),
                color: fg,
                ..Default::default()
            },
        );
        job.wrap = TextWrapping {
            max_width: width,
            max_rows: 1,
            break_anywhere: true,
            overflow_character: Some('…'),
        };
        let galley = painter.layout_job(job);
        painter.galley(
            Pos2::new(
                label_rect.center().x - galley.size().x * 0.5,
                label_rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            fg,
        );
    }

    if resp.hovered() && !pin_hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if let Some(tip) = tooltip {
        let _ = resp.clone().on_hover_text(tip);
    }
    (card_rect, resp, pin_clicked)
}

fn toning_preset_label(t: ToningPreset) -> &'static str {
    match t {
        ToningPreset::Neutral => "Neutral",
        ToningPreset::Selenium => "Selenium",
        ToningPreset::Sepia => "Sepia",
        ToningPreset::Gold => "Gold",
        ToningPreset::Cyanotype => "Cyanotype",
        ToningPreset::Platinum => "Platinum",
        ToningPreset::Coffee => "Coffee",
        ToningPreset::Copper => "Copper",
    }
}

fn grain_kind_label(k: GrainKind) -> &'static str {
    match k {
        GrainKind::Fine => "Fine",
        GrainKind::Soft => "Soft",
        GrainKind::Harsh => "Harsh",
        GrainKind::Film => "Film",
    }
}

fn easy_section_label(s: EasySection) -> &'static str {
    match s {
        EasySection::Light => "Light",
        EasySection::Color => "Color",
        EasySection::Portrait => "Portrait",
        EasySection::Effects => "Effects",
        EasySection::Crop => "Crop",
        EasySection::Presets => "Presets",
    }
}

// ============================================================================
// 1. 7-Tab Advanced Tab Bar
// ============================================================================

/// Renders the compact 7-icon Advanced Inspector tab bar (`Base`, `Crop & Optics`,
/// `Tone`, `Color`, `Looks`, `Portrait`, `Detail`) with smooth sliding active highlight.
pub fn show_advanced_tab_bar_7(ui: &mut Ui, p: &Palette, tab: &mut AdvancedEditTab) {
    let tabs = [
        (AdvancedEditTab::Base, Icon::Camera, "Base"),
        (AdvancedEditTab::CropOptics, Icon::Crop, "Crop & Optics"),
        (AdvancedEditTab::Tone, Icon::Sun, "Tone"),
        (AdvancedEditTab::Color, Icon::Palette, "Color"),
        (AdvancedEditTab::Looks, Icon::Film, "Looks"),
        (AdvancedEditTab::Portrait, Icon::Person, "Portrait"),
        (AdvancedEditTab::Detail, Icon::Sliders, "Detail"),
    ];

    let w = ui.available_width().max(140.0);
    let h = 26.0;
    let (bar_rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    let bar_id = ui.make_persistent_id("adv-7tab-bar");
    let cell_w = bar_rect.width() / (tabs.len() as f32);

    let mut hovered_idx = None;
    for (idx, (t, _icon, tip)) in tabs.iter().enumerate() {
        let cell = Rect::from_min_size(
            Pos2::new(bar_rect.left() + (idx as f32) * cell_w, bar_rect.top()),
            Vec2::new(cell_w, h),
        );
        let resp = ui.interact(cell, bar_id.with(idx), Sense::click()).on_hover_text(*tip);
        if resp.clicked() {
            *tab = *t;
        }
        if resp.hovered() {
            hovered_idx = Some(idx);
        }
    }

    let active_idx = tabs.iter().position(|(t, _, _)| *t == *tab).unwrap_or(0);
    let anim_idx = ui.ctx().animate_value_with_time(bar_id.with("slide"), active_idx as f32, 0.16);

    if ui.is_rect_visible(bar_rect) {
        let painter = ui.painter();
        if let Some(h_idx) = hovered_idx
            && h_idx != active_idx
        {
            let h_cell = Rect::from_min_size(
                Pos2::new(bar_rect.left() + (h_idx as f32) * cell_w, bar_rect.top()),
                Vec2::new(cell_w, h),
            );
            painter.rect_filled(h_cell.shrink(1.5), CornerRadius::same(5), p.hover);
        }

        let active_cell = Rect::from_min_size(
            Pos2::new(bar_rect.left() + anim_idx * cell_w, bar_rect.top()),
            Vec2::new(cell_w, h),
        );
        painter.rect_filled(
            active_cell.shrink(1.5),
            CornerRadius::same(5),
            opaque_tint(p, p.accent, if p.dark { 0.22 } else { 0.14 }),
        );

        for (idx, (_t, icon, _tip)) in tabs.iter().enumerate() {
            let cell = Rect::from_min_size(
                Pos2::new(bar_rect.left() + (idx as f32) * cell_w, bar_rect.top()),
                Vec2::new(cell_w, h),
            );
            let weight = (1.0 - (anim_idx - idx as f32).abs()).clamp(0.0, 1.0);
            let fg = if hovered_idx == Some(idx) && idx != active_idx {
                p.text
            } else {
                lerp_color(p.secondary, p.accent, weight)
            };
            icons::paint(painter, Rect::from_center_size(cell.center(), Vec2::splat(13.5)), *icon, fg);
        }
    }
}

// ============================================================================
// 2. 7-Tab Advanced Develop Body (Global OR Layer-Scoped via Tool::LAYER_TOOLS)
// ============================================================================

/// Renders the active tab of the 7-Tab Advanced Inspector.
/// When `scoped_layer_name` is `Some(name)`, `recipe` is the active layer's
/// `adjustments` recipe and global-only tabs show a calm scoped hint.
#[allow(clippy::too_many_arguments)]
pub(crate) fn show_advanced_tabs(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    scoped_layer_name: Option<&str>,
    delta: &mut EditDelta,
    out: &mut Output,
) {
    let is_layer = scoped_layer_name.is_some();
    if let Some(layer_name) = scoped_layer_name {
        show_editing_layer_banner(ui, p, layer_name, st, out);
        ui.add_space(4.0);
    }

    match st.advanced_tab {
        AdvancedEditTab::Base => {
            if is_layer {
                show_layer_global_only_notice(ui, p, "Base Characteristics apply to the Image Layer.");
            } else {
                base_optics::show_tab_base(ui, p, f, recipe, delta);
            }
        }
        AdvancedEditTab::CropOptics => {
            if is_layer {
                show_layer_global_only_notice(ui, p, "Crop, Keystone, and Lens Correction apply to the Image Layer.");
            } else {
                base_optics::show_tab_crop_optics(ui, p, st, f, recipe, delta, out);
            }
        }
        AdvancedEditTab::Tone => {
            tone::show_tab_tone(ui, p, st, f, recipe, is_layer, delta, out);
        }
        AdvancedEditTab::Color => {
            color_looks::show_tab_color(ui, p, st, f, recipe, is_layer, delta, out);
        }
        AdvancedEditTab::Looks => {
            if is_layer {
                show_layer_global_only_notice(ui, p, "LUTs, Look Match, and Styles apply to the Image Layer.");
            } else {
                looks::show_tab_looks(ui, p, st, f, recipe, delta, out);
            }
        }
        AdvancedEditTab::Portrait => {
            portrait_detail::show_tab_portrait(ui, p, st, f, recipe, is_layer, delta, out);
        }
        AdvancedEditTab::Detail => {
            portrait_detail::show_tab_detail(ui, p, st, recipe, is_layer, delta);
        }
    }
}

fn show_editing_layer_banner(ui: &mut Ui, p: &Palette, layer_name: &str, st: &mut WindowUi, out: &mut Output) {
    egui::Frame::NONE
        .fill(opaque_tint(p, p.accent, if p.dark { 0.18 } else { 0.11 }))
        .stroke(Stroke::new(1.0, opaque_tint(p, p.accent, 0.45)))
        .corner_radius(CornerRadius::same(7))
        .inner_margin(Margin::symmetric(8, 5))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let (ir, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
                icons::paint(ui.painter(), ir, Icon::Layers, p.accent);
                ui.label(
                    RichText::new(format!("Editing Layer: {layer_name}"))
                        .font(FontId::new(11.0, semibold()))
                        .color(p.text),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if compact_pill(ui, p, None, "Master", false).clicked() {
                        st.active_layer_idx = None;
                        st.brush_erase = false;
                        st.overlay_tool = OverlayTool::None;
                        out.actions.push(Action::SetOverlayTool(OverlayTool::None));
                    }
                });
            });
        });
}

fn show_layer_global_only_notice(ui: &mut Ui, p: &Palette, msg: &str) {
    egui::Frame::NONE
        .fill(p.surface_elevated)
        .stroke(Stroke::new(1.0, p.hairline))
        .corner_radius(CornerRadius::same(7))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(msg).size(11.5).color(p.secondary)).wrap());
        });
}

