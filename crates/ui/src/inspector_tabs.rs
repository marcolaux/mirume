//! 7-Tab Advanced Develop Inspector (`Base`, `Crop & Optics`, `Tone`, `Color`,
//! `Looks`, `Portrait`, `Detail`), 6-Section Easy Mode (*Customize Controls* +
//! `"In use"` auto-reveal + *"In Advanced"* banner), and
//! `MultiSelectionInspectorView` (fanned 3-thumbnail stack, tri-state color
//! labels, shared/partial batch tag chips, EXIF min-max ranges, Sync & Paste).

use std::collections::{BTreeMap, BTreeSet};
use std::f32::consts::{FRAC_PI_2, TAU};

use egui::epaint::{Mesh, PathShape, Vertex};
use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Layout, Margin, Popup, PopupCloseBehavior,
    Pos2, Rect, Response, RichText, Sense, Shape, Stroke, StrokeKind, Ui, Vec2,
};
use mirume_core::{FileMetadata, MediaKind};
use mirume_develop::look_match::LookMatchTake;
use mirume_develop::params::bake_curve_lut;
use mirume_develop::portrait::PortraitSliders;
use mirume_develop::{
    AdaptiveTone, BaseToneCurve, BlackAndWhite, BurnEdges, BwFilmStock, Clarity, ClarityMethod,
    ColorAdjustment, ColorBalanceZone, ColorBand, ColorEditor, ColorEditorRange, ColorFilter,
    CurvePoint, Dehaze, EditRecipe, Exposure, GrainKind, HighDynamicRange, Histogram, Keystone, LensCorrection,
    LevelsChannel, LogInterpretation, LutDomain, LutEntry, Moire, Monochrome, MonochromeStyle, NoiseReduction,
    NormalizedRect, PurpleFringe, Sharpening, SkinTone, Smoothing, TonalityProtection, ToneCurve, Toning,
    ToningPreset, WhiteBalance,
};
use mirume_session::Item as SessionItem;

use crate::design;
use crate::icons::{self, Icon};
use crate::state::{
    Action, AdvancedEditTab, BurnEdgesTab, ColorBalanceTab, ColorEditorTab, CurveChannel, EasySection, EditMode,
    FilmLutUi, Frame, LevelsChannelChoice, Output, OverlayTool, WindowUi,
};
use crate::theme::{Palette, color_label_rgb, lerp_color, semibold};
use crate::widgets::{self, PrecisionSliderOut, SliderGradient, SliderScale};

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
                show_tab_base(ui, p, f, recipe, delta);
            }
        }
        AdvancedEditTab::CropOptics => {
            if is_layer {
                show_layer_global_only_notice(ui, p, "Crop, Keystone, and Lens Correction apply to the Image Layer.");
            } else {
                show_tab_crop_optics(ui, p, st, f, recipe, delta, out);
            }
        }
        AdvancedEditTab::Tone => {
            show_tab_tone(ui, p, st, f, recipe, is_layer, delta, out);
        }
        AdvancedEditTab::Color => {
            show_tab_color(ui, p, st, f, recipe, is_layer, delta, out);
        }
        AdvancedEditTab::Looks => {
            if is_layer {
                show_layer_global_only_notice(ui, p, "LUTs, Look Match, and Styles apply to the Image Layer.");
            } else {
                show_tab_looks(ui, p, st, f, recipe, delta, out);
            }
        }
        AdvancedEditTab::Portrait => {
            show_tab_portrait(ui, p, st, f, recipe, is_layer, delta, out);
        }
        AdvancedEditTab::Detail => {
            show_tab_detail(ui, p, st, recipe, is_layer, delta);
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

// ---- Tab 1: Base ------------------------------------------------------------------

fn show_tab_base(ui: &mut Ui, p: &Palette, f: &Frame<'_>, recipe: &mut EditRecipe, delta: &mut EditDelta) {
    let base_mod = recipe.base.is_some_and(|b| !b.is_default());
    if widgets::collapsible_section_reset(ui, p, "adv-tab-base", "Base Characteristics", true, base_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        let mut base = recipe.base.unwrap_or_default();
        let mut changed = false;

        ui.horizontal(|ui| {
            ui.label(RichText::new("Tone Curve").size(11.5).color(p.secondary));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if compact_pill(ui, p, None, "Linear", base.tone_curve == BaseToneCurve::Linear).clicked() {
                    base.tone_curve = BaseToneCurve::Linear;
                    changed = true;
                }
                if compact_pill(ui, p, None, "Auto", base.tone_curve == BaseToneCurve::Auto).clicked() {
                    base.tone_curve = BaseToneCurve::Auto;
                    changed = true;
                }
            });
        });

        if ui.checkbox(&mut base.highlight_recovery, "Highlight Recovery").changed() {
            changed = true;
        }
        if ui.checkbox(&mut base.vendor_lens_correction, "Vendor Lens Correction").changed() {
            changed = true;
        }
        if ui.checkbox(&mut base.high_dynamic_range, "HDR Headroom").changed() {
            changed = true;
        }

        ui.horizontal(|ui| {
            ui.label(RichText::new("Log Profile").size(11.5).color(p.secondary));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let current_lbl = match base.log_interpretation {
                    LogInterpretation::Automatic => "Automatic",
                    LogInterpretation::Corrected => "Corrected",
                    LogInterpretation::AsRecorded => "As Recorded",
                };
                egui::ComboBox::from_id_salt("adv-base-log-interp")
                    .selected_text(current_lbl)
                    .width(120.0)
                    .popup_style(design::macos_menu_style(p))
                    .show_ui(ui, |ui| {
                        for (val, lbl) in [
                            (LogInterpretation::Automatic, "Automatic"),
                            (LogInterpretation::Corrected, "Corrected"),
                            (LogInterpretation::AsRecorded, "As Recorded"),
                        ] {
                            if ui.selectable_value(&mut base.log_interpretation, val, lbl).changed() {
                                changed = true;
                            }
                        }
                    });
            });
        });

        if changed {
            recipe.base = if base.is_default() { None } else { Some(base) };
            delta.commit = true;
        }
    }) {
        recipe.base = None;
        delta.commit = true;
    }

    // Camera Info Summary
    widgets::collapsible_section(ui, p, "adv-tab-camera-info", "Camera Info", true, None, |ui| {
        egui::Grid::new("adv-base-cam-grid").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
            if let Some(item) = f.selected_item {
                let make = f
                    .selected_exif
                    .and_then(|e| e.camera_make.as_deref())
                    .or(item.camera_make.as_deref())
                    .unwrap_or("");
                let model = f
                    .selected_exif
                    .and_then(|e| e.camera_model.as_deref())
                    .or(item.camera_model.as_deref())
                    .unwrap_or("");
                let cam = format!("{make} {model}").trim().to_owned();
                if !cam.is_empty() {
                    ui.label(RichText::new("Camera").size(11.0).color(p.secondary));
                    ui.label(RichText::new(cam).size(11.0).color(p.text));
                    ui.end_row();
                }
                if let Some(lens) = f.selected_exif.and_then(|e| e.lens_model.as_deref()) {
                    ui.label(RichText::new("Lens").size(11.0).color(p.secondary));
                    ui.label(RichText::new(lens).size(11.0).color(p.text));
                    ui.end_row();
                }
                if let Some((w, h)) = item.pixel_size {
                    ui.label(RichText::new("Dimensions").size(11.0).color(p.secondary));
                    ui.label(
                        RichText::new(format!("{w} × {h}"))
                            .font(FontId::new(11.0, FontFamily::Monospace))
                            .color(p.text),
                    );
                    ui.end_row();
                }
                if let Some(log) = f.log_label {
                    ui.label(RichText::new("LOG").size(11.0).color(p.secondary));
                    ui.label(RichText::new(log).size(11.0).color(p.accent));
                    ui.end_row();
                }
            } else {
                ui.label(RichText::new("No active media").size(11.0).color(p.tertiary));
                ui.end_row();
            }
        });
    });
}

// ---- Tab 2: Crop & Optics ---------------------------------------------------------

/// Computes the post-EXIF, post-`quarter_turns` oriented pixel dimensions `(oriented_w, oriented_h)`.
pub fn oriented_pixel_dimensions(
    item: Option<&SessionItem>,
    exif: Option<&FileMetadata>,
    quarter_turns: i32,
) -> (u32, u32) {
    let (raw_w, raw_h) = item
        .and_then(|it| it.pixel_size)
        .or_else(|| exif.and_then(|e| e.pixel_width.zip(e.pixel_height)))
        .filter(|&(w, h)| w > 0 && h > 0)
        .unwrap_or((3000, 2000));
    let ori = item
        .and_then(|it| it.orientation)
        .or_else(|| exif.and_then(|e| e.orientation))
        .unwrap_or(1);
    let (exif_w, exif_h) = if matches!(ori, 5..=8) { (raw_h, raw_w) } else { (raw_w, raw_h) };
    if quarter_turns.rem_euclid(2) == 1 {
        (exif_h, exif_w)
    } else {
        (exif_w, exif_h)
    }
}

/// Computes the maximal normalized `[0, 1]²` crop rect centered around `current_crop` (or `(0.5, 0.5)`)
/// such that `(nw * oriented_w) / (nh * oriented_h) == target_aspect`.
pub fn compute_aspect_crop_rect(
    current_crop: Option<NormalizedRect>,
    target_aspect: f64,
    oriented_size: (u32, u32),
) -> NormalizedRect {
    let ow = f64::from(oriented_size.0.max(1));
    let oh = f64::from(oriented_size.1.max(1));
    let target = target_aspect.max(1e-4);

    let mut px_w = ow;
    let mut px_h = ow / target;
    if px_h > oh {
        px_h = oh;
        px_w = oh * target;
    }
    let nw = (px_w / ow).clamp(0.02, 1.0);
    let nh = (px_h / oh).clamp(0.02, 1.0);

    let (cx, cy) = match current_crop {
        Some(c) => (c.x + c.width * 0.5, c.y + c.height * 0.5),
        None => (0.5, 0.5),
    };
    let x = (cx - nw * 0.5).clamp(0.0, (1.0 - nw).max(0.0));
    let y = (cy - nh * 0.5).clamp(0.0, (1.0 - nh).max(0.0));
    NormalizedRect::new(x, y, nw, nh)
}

/// Applies a visual target aspect preset (`None` = Free/Original full frame, `Some(aw/ah)` = locked visual ratio)
/// accounting for the oriented photo's pixel dimensions and `quarter_turns`.
pub fn apply_aspect_preset_for_item(
    recipe: &mut EditRecipe,
    aspect: Option<f64>,
    item: Option<&SessionItem>,
    exif: Option<&FileMetadata>,
) {
    let g = recipe.geometry.get_or_insert_with(Default::default);
    match aspect {
        None => g.crop = None,
        Some(target_aspect) => {
            let oriented = oriented_pixel_dimensions(item, exif, g.quarter_turns);
            let rect = compute_aspect_crop_rect(g.crop, target_aspect, oriented);
            if (rect.width - 1.0).abs() < 1e-6 && (rect.height - 1.0).abs() < 1e-6 {
                g.crop = None;
            } else {
                g.crop = Some(rect);
            }
        }
    }
    if g.is_default() {
        recipe.geometry = None;
    }
}

#[allow(clippy::too_many_arguments)]
fn show_tab_crop_optics(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    out: &mut Output,
) {
    // 1. Crop & Straighten
    let geom_mod = recipe.geometry.is_some_and(|g| !g.is_default());
    if widgets::collapsible_section_reset(ui, p, "adv-crop-sec", "Crop & Straighten", true, geom_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;

        // On-canvas launchers + Auto Straighten
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
            let crop_on = st.overlay_tool == OverlayTool::Crop;
            if compact_pill(ui, p, Some(Icon::Crop), "Crop (C)", crop_on).clicked() {
                let next = if crop_on { OverlayTool::None } else { OverlayTool::Crop };
                st.overlay_tool = next;
                out.actions.push(Action::SetOverlayTool(next));
                out.actions.push(Action::SetCropEditing(next == OverlayTool::Crop));
            }
            if compact_pill(ui, p, Some(Icon::Sparkles), "Auto Straighten", false).clicked() {
                out.actions.push(Action::AutoStraighten);
            }
        });

        let mut angle = recipe.geometry.map_or(0.0, |g| g.angle) as f32;
        let r = widgets::edit_slider_v2(
            ui,
            p,
            "adv-crop-angle",
            "Angle",
            &mut angle,
            -45.0..=45.0,
            0.0,
            1,
            "°",
            SliderGradient::None,
            SliderScale::Linear,
        );
        if r.changed {
            recipe.geometry.get_or_insert_with(Default::default).angle = f64::from(angle);
        }
        if r.dragging {
            st.straighten_dragging = true;
        }
        delta.record(r, false);

        // Rotate 90° & Flip H / V
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
            if compact_pill(ui, p, None, "↺ 90°", false).clicked() {
                let g = recipe.geometry.get_or_insert_with(Default::default);
                g.quarter_turns = (g.quarter_turns + 3).rem_euclid(4);
                delta.commit = true;
            }
            if compact_pill(ui, p, None, "↻ 90°", false).clicked() {
                let g = recipe.geometry.get_or_insert_with(Default::default);
                g.quarter_turns = (g.quarter_turns + 1).rem_euclid(4);
                delta.commit = true;
            }
            let flip_h = recipe.geometry.is_some_and(|g| g.flip_horizontal);
            if compact_pill(ui, p, None, "Flip H", flip_h).clicked() {
                let g = recipe.geometry.get_or_insert_with(Default::default);
                g.flip_horizontal = !g.flip_horizontal;
                delta.commit = true;
            }
            let flip_v = recipe.geometry.is_some_and(|g| g.flip_vertical);
            if compact_pill(ui, p, None, "Flip V", flip_v).clicked() {
                let g = recipe.geometry.get_or_insert_with(Default::default);
                g.flip_vertical = !g.flip_vertical;
                delta.commit = true;
            }
        });

        // Aspect Ratio header + Lock Aspect + Portrait <-> Landscape swap
        let qt = recipe.geometry.map_or(0, |g| g.quarter_turns);
        let (ow, oh) = oriented_pixel_dimensions(f.selected_item, f.selected_exif, qt);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Aspect Ratio").size(11.0).color(p.secondary));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let can_swap = st.crop_aspect_preset.is_some_and(|(aw, ah)| aw != ah)
                    || recipe.geometry.and_then(|g| g.crop).is_some();
                if can_swap
                    && compact_pill(ui, p, None, "Portrait ↔ Landscape", false)
                        .on_hover_text("Swap crop aspect between Portrait and Landscape")
                        .clicked()
                {
                    if let Some((aw, ah)) = st.crop_aspect_preset
                        && aw != ah
                        && ah > 0
                    {
                        st.crop_aspect_preset = Some((ah, aw));
                        let target = f64::from(ah) / f64::from(aw);
                        apply_aspect_preset_for_item(recipe, Some(target), f.selected_item, f.selected_exif);
                        delta.commit = true;
                    } else if let Some(c) = recipe.geometry.and_then(|g| g.crop) {
                        let cur_vis = (c.width * f64::from(ow)) / (c.height * f64::from(oh)).max(1e-6);
                        if cur_vis > 1e-4 {
                            apply_aspect_preset_for_item(recipe, Some(1.0 / cur_vis), f.selected_item, f.selected_exif);
                            delta.commit = true;
                        }
                    }
                }
                if compact_pill(ui, p, Some(Icon::Link), "Lock", st.crop_aspect_locked)
                    .on_hover_text("Lock aspect ratio while dragging crop handles")
                    .clicked()
                {
                    st.crop_aspect_locked = !st.crop_aspect_locked;
                    if !st.crop_aspect_locked {
                        st.crop_aspect_preset = None;
                    }
                }
            });
        });

        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
            if compact_pill(ui, p, None, "Free", !st.crop_aspect_locked && st.crop_aspect_preset.is_none()).clicked() {
                st.crop_aspect_locked = false;
                st.crop_aspect_preset = None;
                apply_aspect_preset_for_item(recipe, None, f.selected_item, f.selected_exif);
                delta.commit = true;
            }
            let orig_active = st.crop_aspect_locked && st.crop_aspect_preset == Some((ow, oh));
            if compact_pill(ui, p, None, "Original", orig_active).clicked() {
                st.crop_aspect_locked = true;
                st.crop_aspect_preset = Some((ow, oh));
                let orig_aspect = f64::from(ow) / f64::from(oh.max(1));
                apply_aspect_preset_for_item(recipe, Some(orig_aspect), f.selected_item, f.selected_exif);
                delta.commit = true;
            }
            let ratio_presets: [(&str, u32, u32); 9] = [
                ("1:1", 1, 1),
                ("4:5", 4, 5),
                ("5:4", 5, 4),
                ("3:4", 3, 4),
                ("4:3", 4, 3),
                ("3:2", 3, 2),
                ("2:3", 2, 3),
                ("16:9", 16, 9),
                ("9:16", 9, 16),
            ];
            for (lbl, aw, ah) in ratio_presets {
                let is_act = st.crop_aspect_locked && st.crop_aspect_preset == Some((aw, ah));
                if compact_pill(ui, p, None, lbl, is_act).clicked() {
                    if is_act {
                        st.crop_aspect_locked = false;
                        st.crop_aspect_preset = None;
                    } else {
                        st.crop_aspect_locked = true;
                        st.crop_aspect_preset = Some((aw, ah));
                        let target = f64::from(aw) / f64::from(ah);
                        apply_aspect_preset_for_item(recipe, Some(target), f.selected_item, f.selected_exif);
                        delta.commit = true;
                    }
                }
            }
        });
    }) {
        st.crop_aspect_locked = false;
        st.crop_aspect_preset = None;
        recipe.geometry = None;
        delta.commit = true;
    }

    // 2. Keystone
    let ks_mod = recipe.keystone.is_some_and(|k| !k.is_default());
    if widgets::collapsible_section_reset(ui, p, "adv-keystone-sec", "Keystone", true, ks_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        let ks_on = st.overlay_tool == OverlayTool::Keystone;
        if compact_pill(ui, p, Some(Icon::Keystone), "Perspective Guides", ks_on).clicked() {
            let was_crop = st.overlay_tool == OverlayTool::Crop;
            let next = if ks_on { OverlayTool::None } else { OverlayTool::Keystone };
            st.overlay_tool = next;
            out.actions.push(Action::SetOverlayTool(next));
            if was_crop {
                out.actions.push(Action::SetCropEditing(false));
            }
        }

        let mut vert = recipe.keystone.map_or(0.0, |k| k.vertical) as f32;
        let r = widgets::precision_slider(ui, p, "adv-ks-vert", "Vertical", &mut vert, -100.0..=100.0, 0.0, 0, "");
        if r.changed {
            recipe.keystone.get_or_insert_with(Keystone::default).vertical = f64::from(vert);
        }
        delta.record(r, false);

        let mut horiz = recipe.keystone.map_or(0.0, |k| k.horizontal) as f32;
        let r = widgets::precision_slider(ui, p, "adv-ks-horiz", "Horizontal", &mut horiz, -100.0..=100.0, 0.0, 0, "");
        if r.changed {
            recipe.keystone.get_or_insert_with(Keystone::default).horizontal = f64::from(horiz);
        }
        delta.record(r, false);

        let mut aspect = recipe.keystone.map_or(100.0, |k| k.aspect) as f32;
        let r = widgets::precision_slider(ui, p, "adv-ks-aspect", "Aspect", &mut aspect, 0.0..=100.0, 100.0, 0, "%");
        if r.changed {
            recipe.keystone.get_or_insert_with(Keystone::default).aspect = f64::from(aspect);
        }
        delta.record(r, false);
    }) {
        recipe.keystone = None;
        delta.commit = true;
    }

    // 3. Lens Correction
    let lens_mod = recipe.lens.is_some_and(|l| !l.is_default());
    if widgets::collapsible_section_reset(ui, p, "adv-lens-sec", "Lens Correction", true, lens_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        let mut dist = recipe.lens.map_or(0.0, |l| l.distortion) as f32;
        let r = widgets::precision_slider(ui, p, "adv-lens-dist", "Distortion", &mut dist, -100.0..=100.0, 0.0, 0, "");
        if r.changed {
            recipe.lens.get_or_insert_with(LensCorrection::default).distortion = f64::from(dist);
        }
        delta.record(r, false);

        let mut rc = recipe.lens.map_or(0.0, |l| l.red_cyan) as f32;
        let r = widgets::precision_slider(ui, p, "adv-lens-rc", "CA Red / Cyan", &mut rc, -100.0..=100.0, 0.0, 0, "");
        if r.changed {
            recipe.lens.get_or_insert_with(LensCorrection::default).red_cyan = f64::from(rc);
        }
        delta.record(r, false);

        let mut by = recipe.lens.map_or(0.0, |l| l.blue_yellow) as f32;
        let r = widgets::precision_slider(ui, p, "adv-lens-by", "CA Blue / Yellow", &mut by, -100.0..=100.0, 0.0, 0, "");
        if r.changed {
            recipe.lens.get_or_insert_with(LensCorrection::default).blue_yellow = f64::from(by);
        }
        delta.record(r, false);

        let mut falloff = recipe.lens.map_or(0.0, |l| l.light_falloff) as f32;
        let r = widgets::precision_slider(
            ui,
            p,
            "adv-lens-falloff",
            "Light Falloff",
            &mut falloff,
            -100.0..=100.0,
            0.0,
            0,
            "",
        );
        if r.changed {
            recipe.lens.get_or_insert_with(LensCorrection::default).light_falloff = f64::from(falloff);
        }
        delta.record(r, false);
    }) {
        recipe.lens = None;
        delta.commit = true;
    }
}

// ---- Tab 3: Tone ------------------------------------------------------------------

fn show_white_balance_section(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    recipe: &mut EditRecipe,
    is_layer: bool,
    delta: &mut EditDelta,
    out: &mut Output,
) {
    let wb_mod = recipe.white_balance.is_some_and(|w| !w.is_identity());
    if widgets::collapsible_section_reset(ui, p, "adv-color-wb", "White Balance", true, wb_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 5.0;
        let (base_k, base_tint) = if is_layer {
            (WhiteBalance::NEUTRAL_TEMP, 0.0)
        } else {
            st.extra.as_shot_wb.unwrap_or((WhiteBalance::NEUTRAL_TEMP, 0.0))
        };
        let def_k = (base_k as f32).clamp(2000.0, 15000.0);
        let def_tint = (base_tint as f32).clamp(-150.0, 150.0);
        let baseline_label = if is_layer { "Neutral" } else { "As Shot" };

        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
            ui.label(
                RichText::new(if wb_mod {
                    "Mode: Custom"
                } else if is_layer {
                    "Mode: Neutral"
                } else {
                    "Mode: As Shot"
                })
                .size(11.0)
                .color(p.secondary),
            );
            if wb_mod && compact_pill(ui, p, Some(Icon::Reset), baseline_label, false).clicked() {
                recipe.white_balance = None;
                delta.commit = true;
            }
            if !is_layer {
                if compact_pill(ui, p, Some(Icon::Sparkles), "Auto WB", false).clicked() {
                    out.actions.push(Action::AutoWhiteBalance);
                }
                let eye_on = st.overlay_tool == OverlayTool::EyedropperWb;
                if compact_pill(ui, p, Some(Icon::Eyedropper), "Pick WB", eye_on).clicked() {
                    let was_crop = st.overlay_tool == OverlayTool::Crop;
                    let next = if eye_on { OverlayTool::None } else { OverlayTool::EyedropperWb };
                    st.overlay_tool = next;
                    out.actions.push(Action::SetOverlayTool(next));
                    if was_crop {
                        out.actions.push(Action::SetCropEditing(false));
                    }
                }
            }
        });

        let cur_temp = recipe
            .white_balance
            .and_then(|w| w.temperature)
            .map_or(def_k, |k| (k as f32).clamp(2000.0, 15000.0));
        let mut temp = cur_temp;
        let r_temp = widgets::edit_slider_v2(
            ui,
            p,
            "adv-wb-temp-mired",
            "Kelvin",
            &mut temp,
            2000.0..=15000.0,
            def_k,
            0,
            " K",
            SliderGradient::Kelvin,
            SliderScale::Mired,
        );
        if r_temp.changed {
            let wb = recipe.white_balance.get_or_insert_with(WhiteBalance::default);
            wb.temperature = Some(f64::from(temp));
            if !is_layer && wb.tint.is_none() && st.extra.as_shot_wb.is_some() {
                wb.tint = Some(base_tint);
            }
            if is_layer && (f64::from(temp) - WhiteBalance::NEUTRAL_TEMP).abs() < 1.0 && wb.tint.is_none() {
                recipe.white_balance = None;
            }
        }
        delta.record(r_temp, true);

        let cur_tint = recipe
            .white_balance
            .and_then(|w| w.tint)
            .map_or(def_tint, |t| (t as f32).clamp(-150.0, 150.0));
        let mut tint = cur_tint;
        let r_tint = widgets::edit_slider_v2(
            ui,
            p,
            "adv-wb-tint",
            "Tint",
            &mut tint,
            -150.0..=150.0,
            def_tint,
            1,
            "",
            SliderGradient::Tint,
            SliderScale::Linear,
        );
        if r_tint.changed {
            let wb = recipe.white_balance.get_or_insert_with(WhiteBalance::default);
            wb.tint = Some(f64::from(tint));
            if !is_layer && wb.temperature.is_none() && st.extra.as_shot_wb.is_some() {
                wb.temperature = Some(base_k.clamp(2000.0, 15000.0));
            }
            if is_layer && f64::from(tint).abs() < 0.05 && wb.temperature.is_none() {
                recipe.white_balance = None;
            }
        }
        delta.record(r_tint, true);

        // Double-click reset back to as-shot baseline clears custom WhiteBalance back to None ("As Shot").
        if (r_temp.stopped || r_tint.stopped)
            && (temp - def_k).abs() < 1.0
            && (tint - def_tint).abs() < 0.05
            && !r_temp.dragging
            && !r_tint.dragging
        {
            recipe.white_balance = None;
        }
    }) {
        recipe.white_balance = None;
        delta.commit = true;
    }
}

/// Computes `0.1%` black and `99.9%` white input clip points from a 256-bin histogram channel.
pub fn auto_levels_channel_from_bins(bins: &[u32; 256]) -> LevelsChannel {
    let total: u64 = bins.iter().map(|&v| u64::from(v)).sum();
    if total == 0 {
        return LevelsChannel::default();
    }
    let clip = ((total as f64) * 0.001) as u64;

    let mut acc_lo = 0u64;
    let mut lo_bin = 0usize;
    for (i, &c) in bins.iter().enumerate() {
        acc_lo += u64::from(c);
        if acc_lo > clip {
            lo_bin = i;
            break;
        }
    }

    let mut acc_hi = 0u64;
    let mut hi_bin = 255usize;
    for (i, &c) in bins.iter().enumerate().rev() {
        acc_hi += u64::from(c);
        if acc_hi > clip {
            hi_bin = i;
            break;
        }
    }

    let ib = ((lo_bin as f64) / 255.0).clamp(0.0, 0.94);
    let iw = ((hi_bin as f64) / 255.0).clamp(ib + 0.02, 1.0);
    LevelsChannel {
        input_black: ib,
        input_white: iw,
        midtone: 1.0,
        output_black: 0.0,
        output_white: 1.0,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum LevelsHandle {
    #[default]
    InputBlack,
    Midtone,
    InputWhite,
    OutputBlack,
    OutputWhite,
}

#[derive(Clone, Copy, Debug, Default)]
struct LevelsDragState {
    handle: LevelsHandle,
    last_x: f32,
}

/// Interactive graphical `LevelsEditor` matching Swift `LevelsEditor.swift`:
/// - `RGB | R | G | B` channel pills + `"Auto"` (0.1% / 99.9% clip from `f.histogram`)
/// - `96 pt`-tall channel histogram plot box (`sqrt` normalized excluding extreme clipping bins `0` & `255`)
/// - 2 draggable **Output** triangles along the top gradient bar (`output_black`, `output_white`)
/// - 3 draggable **Input** triangles along the bottom rail (`input_black`, `midtone` gamma, `input_white`)
/// - Double-click handle reset, `⌥` (`alt`) `0.1×` fine drag, and compact numeric readout row.
pub fn show_levels_editor(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    hist: Option<&Histogram>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
) {
    let mut lv = recipe.levels.unwrap_or_default().normalized();
    let mut ch_val: LevelsChannel = match st.levels_channel {
        LevelsChannelChoice::Rgb => lv.effective_rgb(),
        LevelsChannelChoice::Red => lv.red,
        LevelsChannelChoice::Green => lv.green,
        LevelsChannelChoice::Blue => lv.blue,
    };
    let mut changed = false;
    let mut committed = false;

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for (ch, lbl) in [
            (LevelsChannelChoice::Rgb, "RGB"),
            (LevelsChannelChoice::Red, "R"),
            (LevelsChannelChoice::Green, "G"),
            (LevelsChannelChoice::Blue, "B"),
        ] {
            if compact_pill(ui, p, None, lbl, st.levels_channel == ch).clicked() {
                st.levels_channel = ch;
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let has_hist = hist.is_some();
            ui.add_enabled_ui(has_hist, |ui| {
                if compact_pill(ui, p, Some(Icon::Sparkles), "Auto", false)
                    .on_hover_text("Auto 0.1% / 99.9% black & white clip points")
                    .clicked()
                    && let Some(h) = hist
                {
                    let bins = match st.levels_channel {
                        LevelsChannelChoice::Rgb => &h.luma,
                        LevelsChannelChoice::Red => &h.r,
                        LevelsChannelChoice::Green => &h.g,
                        LevelsChannelChoice::Blue => &h.b,
                    };
                    let auto_ch = auto_levels_channel_from_bins(bins);
                    ch_val.input_black = auto_ch.input_black;
                    ch_val.input_white = auto_ch.input_white;
                    ch_val.midtone = 1.0;
                    changed = true;
                    committed = true;
                }
            });
        });
    });

    ui.add_space(4.0);

    let avail_w = ui.available_width().max(130.0);
    let out_rail_h = 14.0;
    let plot_h = 96.0;
    let in_rail_h = 14.0;
    let total_h = out_rail_h + 2.0 + plot_h + in_rail_h;
    let (full_rect, resp) = ui.allocate_exact_size(Vec2::new(avail_w, total_h), Sense::click_and_drag());
    let editor_id = ui.make_persistent_id(("graphical-levels-editor", st.levels_channel as u8));
    let drag_key = editor_id.with("active_drag");

    let pad_x = 6.0;
    let x_left = full_rect.left() + pad_x;
    let x_right = (full_rect.right() - pad_x).max(x_left + 16.0);
    let span_w = (x_right - x_left).max(1.0);

    let out_bar = Rect::from_min_max(
        Pos2::new(x_left, full_rect.top() + 2.0),
        Pos2::new(x_right, full_rect.top() + 10.0),
    );
    let plot = Rect::from_min_max(
        Pos2::new(x_left, full_rect.top() + out_rail_h + 2.0),
        Pos2::new(x_right, full_rect.top() + out_rail_h + 2.0 + plot_h),
    );
    let in_rail_y = plot.bottom();

    let mid_pos_norm = |c: &LevelsChannel| -> f64 {
        c.input_black + (c.input_white - c.input_black) * 0.5_f64.powf(c.midtone)
    };
    let to_x = |u: f64| -> f32 { x_left + (u.clamp(0.0, 1.0) as f32) * span_w };

    let nearest_handle = |pos: Pos2, c: &LevelsChannel| -> LevelsHandle {
        let is_top = pos.y < plot.top() + 10.0;
        if is_top {
            let d_ob = (pos.x - to_x(c.output_black)).abs();
            let d_ow = (pos.x - to_x(c.output_white)).abs();
            if d_ob <= d_ow { LevelsHandle::OutputBlack } else { LevelsHandle::OutputWhite }
        } else {
            let candidates = [
                (LevelsHandle::InputBlack, (pos.x - to_x(c.input_black)).abs()),
                (LevelsHandle::Midtone, (pos.x - to_x(mid_pos_norm(c))).abs()),
                (LevelsHandle::InputWhite, (pos.x - to_x(c.input_white)).abs()),
            ];
            candidates
                .into_iter()
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map_or(LevelsHandle::Midtone, |(h, _)| h)
        }
    };

    let mut drag_state: Option<LevelsDragState> = ui.ctx().data(|d| d.get_temp(drag_key));

    if resp.double_clicked()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        match nearest_handle(pos, &ch_val) {
            LevelsHandle::InputBlack => ch_val.input_black = 0.0,
            LevelsHandle::Midtone => ch_val.midtone = 1.0,
            LevelsHandle::InputWhite => ch_val.input_white = 1.0,
            LevelsHandle::OutputBlack => ch_val.output_black = 0.0,
            LevelsHandle::OutputWhite => ch_val.output_white = 1.0,
        }
        changed = true;
        committed = true;
        drag_state = None;
        ui.ctx().data_mut(|d| d.remove_temp::<LevelsDragState>(drag_key));
    } else if resp.drag_started()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let h = nearest_handle(pos, &ch_val);
        let st_drag = LevelsDragState { handle: h, last_x: pos.x };
        drag_state = Some(st_drag);
        ui.ctx().data_mut(|d| d.insert_temp(drag_key, st_drag));
    }

    if resp.dragged()
        && let Some(mut ds) = drag_state
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let fine = ui.input(|i| i.modifiers.alt);
        let dx_norm = f64::from((pos.x - ds.last_x) / span_w) * if fine { 0.1 } else { 1.0 };
        let abs_u = f64::from(((pos.x - x_left) / span_w).clamp(0.0, 1.0));

        match ds.handle {
            LevelsHandle::InputBlack => {
                let target = if fine { ch_val.input_black + dx_norm } else { abs_u };
                ch_val.input_black = target.clamp(0.0, (ch_val.input_white - 0.02).max(0.0));
            }
            LevelsHandle::InputWhite => {
                let target = if fine { ch_val.input_white + dx_norm } else { abs_u };
                ch_val.input_white = target.clamp((ch_val.input_black + 0.02).min(1.0), 1.0);
            }
            LevelsHandle::Midtone => {
                let cur_mid = mid_pos_norm(&ch_val);
                let target_x = if fine { cur_mid + dx_norm } else { abs_u };
                let span = (ch_val.input_white - ch_val.input_black).max(1e-6);
                let rel = ((target_x - ch_val.input_black) / span).clamp(0.02, 0.98);
                ch_val.midtone = (rel.ln() / 0.5_f64.ln()).clamp(0.10, 4.0);
            }
            LevelsHandle::OutputBlack => {
                let target = if fine { ch_val.output_black + dx_norm } else { abs_u };
                ch_val.output_black = target.clamp(0.0, 1.0);
            }
            LevelsHandle::OutputWhite => {
                let target = if fine { ch_val.output_white + dx_norm } else { abs_u };
                ch_val.output_white = target.clamp(0.0, 1.0);
            }
        }
        ds.last_x = pos.x;
        drag_state = Some(ds);
        ui.ctx().data_mut(|d| d.insert_temp(drag_key, ds));
        changed = true;
    }

    if resp.drag_stopped() {
        if drag_state.is_some() {
            committed = true;
        }
        drag_state = None;
        ui.ctx().data_mut(|d| d.remove_temp::<LevelsDragState>(drag_key));
    }

    if ui.is_rect_visible(full_rect) {
        let painter = ui.painter();
        let ch_tint = match st.levels_channel {
            LevelsChannelChoice::Rgb => Color32::from_rgb(0xe8, 0xe8, 0xf0),
            LevelsChannelChoice::Red => Color32::from_rgb(0xff, 0x5c, 0x52),
            LevelsChannelChoice::Green => Color32::from_rgb(0x4c, 0xd9, 0x7b),
            LevelsChannelChoice::Blue => Color32::from_rgb(0x52, 0xa2, 0xff),
        };

        // 1. Top Output Gradient Bar + 2 Output Triangles
        let mut grad_mesh = Mesh::default();
        let c_lo = Color32::from_rgb(0x10, 0x10, 0x12);
        grad_mesh.vertices.push(Vertex { pos: out_bar.left_top(), uv: egui::epaint::WHITE_UV, color: c_lo });
        grad_mesh.vertices.push(Vertex { pos: out_bar.left_bottom(), uv: egui::epaint::WHITE_UV, color: c_lo });
        grad_mesh.vertices.push(Vertex { pos: out_bar.right_top(), uv: egui::epaint::WHITE_UV, color: ch_tint });
        grad_mesh.vertices.push(Vertex { pos: out_bar.right_bottom(), uv: egui::epaint::WHITE_UV, color: ch_tint });
        grad_mesh.indices.extend_from_slice(&[0, 1, 2, 1, 3, 2]);
        painter.add(Shape::mesh(grad_mesh));
        painter.rect_stroke(out_bar, CornerRadius::same(2), Stroke::new(1.0, p.pill_stroke), StrokeKind::Inside);

        let paint_down_tri = |x: f32, fill: Color32, active: bool| {
            let y_tip = out_bar.bottom() + 4.5;
            let y_base = out_bar.bottom() - 2.5;
            let pts = vec![Pos2::new(x, y_tip), Pos2::new(x - 4.5, y_base), Pos2::new(x + 4.5, y_base)];
            let rim = if active { p.accent } else { Color32::from_white_alpha(190) };
            painter.add(Shape::convex_polygon(pts, fill, Stroke::new(1.1, rim)));
        };
        let active_h = drag_state.map(|d| d.handle);
        paint_down_tri(to_x(ch_val.output_black), Color32::from_rgb(0x1e, 0x1e, 0x22), active_h == Some(LevelsHandle::OutputBlack));
        paint_down_tri(to_x(ch_val.output_white), Color32::WHITE, active_h == Some(LevelsHandle::OutputWhite));

        // 2. 96 pt Plot Box with Channel Histogram Backdrop
        let plot_bg = if p.dark { Color32::from_rgb(0x13, 0x13, 0x16) } else { Color32::from_rgb(0x1c, 0x1c, 0x20) };
        painter.rect_filled(plot, CornerRadius::same(5), plot_bg);
        for q in [0.25f32, 0.50, 0.75] {
            let gx = plot.left() + plot.width() * q;
            painter.line_segment(
                [Pos2::new(gx, plot.top() + 2.0), Pos2::new(gx, plot.bottom() - 2.0)],
                Stroke::new(1.0, Color32::from_white_alpha(18)),
            );
        }

        if let Some(h) = hist {
            let bins = match st.levels_channel {
                LevelsChannelChoice::Rgb => &h.luma,
                LevelsChannelChoice::Red => &h.r,
                LevelsChannelChoice::Green => &h.g,
                LevelsChannelChoice::Blue => &h.b,
            };
            let interior_max = bins[1..255].iter().copied().max().unwrap_or(0);
            let fallback_max = bins.iter().copied().max().unwrap_or(1).max(1);
            let peak = ((if interior_max > 0 { interior_max } else { fallback_max }) as f32).sqrt().max(1.0);
            let fill = Color32::from_rgba_unmultiplied(ch_tint.r(), ch_tint.g(), ch_tint.b(), 68);
            let crest_col = Color32::from_rgba_unmultiplied(ch_tint.r(), ch_tint.g(), ch_tint.b(), 196);
            let mut mesh = Mesh::default();
            let mut crest = Vec::with_capacity(256);
            for (i, &v) in bins.iter().enumerate() {
                let x = plot.left() + (i as f32 / 255.0) * plot.width();
                let norm = ((v as f32).sqrt() / peak).clamp(0.0, 1.0);
                let y = plot.bottom() - norm * plot.height() * 0.92;
                crest.push(Pos2::new(x, y));
                mesh.vertices.push(Vertex { pos: Pos2::new(x, y), uv: egui::epaint::WHITE_UV, color: fill });
                mesh.vertices.push(Vertex { pos: Pos2::new(x, plot.bottom()), uv: egui::epaint::WHITE_UV, color: fill });
            }
            for i in 0..255u32 {
                let a = i * 2;
                mesh.indices.extend_from_slice(&[a, a + 1, a + 2, a + 1, a + 3, a + 2]);
            }
            painter.add(Shape::mesh(mesh));
            painter.add(Shape::Path(PathShape::line(crest, Stroke::new(1.1, crest_col))));
        }

        // Vertical handle hairlines inside plot
        let x_ib = to_x(ch_val.input_black);
        let x_mid = to_x(mid_pos_norm(&ch_val));
        let x_iw = to_x(ch_val.input_white);
        painter.line_segment([Pos2::new(x_ib, plot.top()), Pos2::new(x_ib, plot.bottom())], Stroke::new(1.2, Color32::from_white_alpha(110)));
        painter.line_segment([Pos2::new(x_mid, plot.top()), Pos2::new(x_mid, plot.bottom())], Stroke::new(1.0, Color32::from_gray(165)));
        painter.line_segment([Pos2::new(x_iw, plot.top()), Pos2::new(x_iw, plot.bottom())], Stroke::new(1.2, Color32::WHITE));
        painter.rect_stroke(plot, CornerRadius::same(5), Stroke::new(1.0, p.pill_stroke), StrokeKind::Inside);

        // 3. Bottom Input Rail + 3 Input Triangles (Black, Midtone, White)
        let paint_up_tri = |x: f32, fill: Color32, rim_default: Color32, active: bool| {
            let y_tip = in_rail_y + 1.0;
            let y_base = in_rail_y + 11.5;
            let pts = vec![Pos2::new(x, y_tip), Pos2::new(x - 5.2, y_base), Pos2::new(x + 5.2, y_base)];
            let rim = if active { p.accent } else { rim_default };
            painter.add(Shape::convex_polygon(pts, fill, Stroke::new(1.2, rim)));
        };
        paint_up_tri(x_ib, Color32::from_rgb(0x18, 0x18, 0x1c), Color32::from_white_alpha(200), active_h == Some(LevelsHandle::InputBlack));
        paint_up_tri(x_mid, Color32::from_gray(142), Color32::from_black_alpha(160), active_h == Some(LevelsHandle::Midtone));
        paint_up_tri(x_iw, Color32::WHITE, Color32::from_black_alpha(180), active_h == Some(LevelsHandle::InputWhite));
    }

    // Compact numeric readout row below plot
    ui.horizontal(|ui| {
        let mono = FontId::new(10.5, FontFamily::Monospace);
        ui.label(RichText::new(format!("{:.2}", ch_val.input_black)).font(mono.clone()).color(p.secondary));
        ui.label(RichText::new(format!("γ {:.2}", ch_val.midtone)).font(mono.clone()).color(p.text));
        ui.label(RichText::new(format!("{:.2}", ch_val.input_white)).font(mono.clone()).color(p.secondary));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(
                RichText::new(format!("Out {:.2}–{:.2}", ch_val.output_black, ch_val.output_white))
                    .font(mono)
                    .color(p.tertiary),
            );
        });
    });

    if changed || committed {
        match st.levels_channel {
            LevelsChannelChoice::Rgb => lv.set_rgb(ch_val),
            LevelsChannelChoice::Red => lv.red = ch_val,
            LevelsChannelChoice::Green => lv.green = ch_val,
            LevelsChannelChoice::Blue => lv.blue = ch_val,
        }
        recipe.levels = if lv.is_identity() { None } else { Some(lv) };
        if committed {
            delta.commit = true;
        } else {
            delta.preview = true;
            delta.wb_dragging = true;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn show_tab_tone(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    is_layer: bool,
    delta: &mut EditDelta,
    out: &mut Output,
) {
    // 0. White Balance (hidden on Monochrome sensors, matching Swift EditPanel.swift:741)
    if !st.extra.is_monochrome_sensor {
        show_white_balance_section(ui, p, st, recipe, is_layer, delta, out);
    }

    // 1. Exposure
    let exp_mod = recipe.exposure.is_some_and(|e| !e.is_identity());
    if widgets::collapsible_section_reset(ui, p, "adv-tone-exp", "Exposure", true, exp_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        if !is_layer && compact_pill(ui, p, Some(Icon::Sparkles), "Auto Light", false).clicked() {
            out.actions.push(Action::AutoLight);
        }
        let mut ev = recipe.exposure.map_or(0.0, |e| e.exposure) as f32;
        let r = widgets::precision_slider(ui, p, "adv-t-exp", "Exposure", &mut ev, -4.0..=4.0, 0.0, 2, " EV");
        if r.changed {
            recipe.exposure.get_or_insert_with(Exposure::default).exposure = f64::from(ev);
        }
        delta.record(r, false);

        let mut con = recipe.exposure.map_or(0.0, |e| e.contrast) as f32;
        let r = widgets::precision_slider(ui, p, "adv-t-con", "Contrast", &mut con, -100.0..=100.0, 0.0, 0, "");
        if r.changed {
            recipe.exposure.get_or_insert_with(Exposure::default).contrast = f64::from(con);
        }
        delta.record(r, false);

        let mut bri = recipe.exposure.map_or(0.0, |e| e.brightness) as f32;
        let r = widgets::precision_slider(ui, p, "adv-t-bri", "Brightness", &mut bri, -100.0..=100.0, 0.0, 0, "");
        if r.changed {
            recipe.exposure.get_or_insert_with(Exposure::default).brightness = f64::from(bri);
        }
        delta.record(r, false);

        let mut sat = recipe.exposure.map_or(0.0, |e| e.saturation) as f32;
        let r = widgets::precision_slider(ui, p, "adv-t-sat", "Saturation", &mut sat, -100.0..=100.0, 0.0, 0, "");
        if r.changed {
            recipe.exposure.get_or_insert_with(Exposure::default).saturation = f64::from(sat);
        }
        delta.record(r, false);
    }) {
        recipe.exposure = None;
        delta.commit = true;
    }

    // 2. High Dynamic Range (Highlights UI negated: left = recover/darken, right = brighten!)
    let hdr_mod = recipe.high_dynamic_range.is_some_and(|h| !h.is_identity());
    if widgets::collapsible_section_reset(ui, p, "adv-tone-hdr", "High Dynamic Range", true, hdr_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        let mut hl_ui = ui_highlights_from_recipe(recipe.high_dynamic_range.map_or(0.0, |h| h.highlights));
        let r = widgets::precision_slider(ui, p, "adv-t-hl", "Highlights", &mut hl_ui, -100.0..=100.0, 0.0, 0, "");
        if r.changed {
            recipe.high_dynamic_range.get_or_insert_with(HighDynamicRange::default).highlights =
                recipe_highlights_from_ui(hl_ui);
        }
        delta.record(r, false);

        let mut sh = recipe.high_dynamic_range.map_or(0.0, |h| h.shadows) as f32;
        let r = widgets::precision_slider(ui, p, "adv-t-sh", "Shadows", &mut sh, -100.0..=100.0, 0.0, 0, "");
        if r.changed {
            recipe.high_dynamic_range.get_or_insert_with(HighDynamicRange::default).shadows = f64::from(sh);
        }
        delta.record(r, false);

        let mut wh = recipe.high_dynamic_range.map_or(0.0, |h| h.whites) as f32;
        let r = widgets::precision_slider(ui, p, "adv-t-wh", "Whites", &mut wh, -100.0..=100.0, 0.0, 0, "");
        if r.changed {
            recipe.high_dynamic_range.get_or_insert_with(HighDynamicRange::default).whites = f64::from(wh);
        }
        delta.record(r, false);

        let mut bl = recipe.high_dynamic_range.map_or(0.0, |h| h.blacks) as f32;
        let r = widgets::precision_slider(ui, p, "adv-t-bl", "Blacks", &mut bl, -100.0..=100.0, 0.0, 0, "");
        if r.changed {
            recipe.high_dynamic_range.get_or_insert_with(HighDynamicRange::default).blacks = f64::from(bl);
        }
        delta.record(r, false);
    }) {
        recipe.high_dynamic_range = None;
        delta.commit = true;
    }

    // 3. Adaptive Tone
    let at_mod = recipe.adaptive_tone.is_some_and(|a| !a.is_identity());
    if widgets::collapsible_section_reset(ui, p, "adv-tone-adaptive", "Adaptive Tone", false, at_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        let mut db = recipe.adaptive_tone.map_or(0.0, |a| a.dynamic_brightness) as f32;
        let r = widgets::precision_slider(ui, p, "adv-at-db", "Dynamic Brightness", &mut db, -100.0..=100.0, 0.0, 0, "");
        if r.changed {
            recipe.adaptive_tone.get_or_insert_with(AdaptiveTone::default).dynamic_brightness = f64::from(db);
        }
        delta.record(r, false);

        let mut aw = recipe.adaptive_tone.map_or(0.0, |a| a.amplify_whites) as f32;
        let r = widgets::precision_slider(ui, p, "adv-at-aw", "Amplify Whites", &mut aw, 0.0..=100.0, 0.0, 0, "");
        if r.changed {
            recipe.adaptive_tone.get_or_insert_with(AdaptiveTone::default).amplify_whites = f64::from(aw);
        }
        delta.record(r, false);

        let mut ab = recipe.adaptive_tone.map_or(0.0, |a| a.amplify_blacks) as f32;
        let r = widgets::precision_slider(ui, p, "adv-at-ab", "Amplify Blacks", &mut ab, 0.0..=100.0, 0.0, 0, "");
        if r.changed {
            recipe.adaptive_tone.get_or_insert_with(AdaptiveTone::default).amplify_blacks = f64::from(ab);
        }
        delta.record(r, false);

        let mut sc = recipe.adaptive_tone.map_or(0.0, |a| a.soft_contrast) as f32;
        let r = widgets::precision_slider(ui, p, "adv-at-sc", "Soft Contrast", &mut sc, -100.0..=100.0, 0.0, 0, "");
        if r.changed {
            recipe.adaptive_tone.get_or_insert_with(AdaptiveTone::default).soft_contrast = f64::from(sc);
        }
        delta.record(r, false);
    }) {
        recipe.adaptive_tone = None;
        delta.commit = true;
    }

    // 4. Tonality Protection (Global only)
    if !is_layer {
        let prot_mod = recipe.protection.is_some_and(|pr| !pr.is_identity());
        if widgets::collapsible_section_reset(ui, p, "adv-tone-prot", "Tonality Protection", false, prot_mod, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            let mut sh = recipe.protection.map_or(0.0, |pr| pr.shadows) as f32;
            let r = widgets::precision_slider(ui, p, "adv-prot-sh", "Shadows", &mut sh, 0.0..=100.0, 0.0, 0, "");
            if r.changed {
                recipe.protection.get_or_insert_with(TonalityProtection::default).shadows = f64::from(sh);
            }
            delta.record(r, false);

            let mut hl = recipe.protection.map_or(0.0, |pr| pr.highlights) as f32;
            let r = widgets::precision_slider(ui, p, "adv-prot-hl", "Highlights", &mut hl, 0.0..=100.0, 0.0, 0, "");
            if r.changed {
                recipe.protection.get_or_insert_with(TonalityProtection::default).highlights = f64::from(hl);
            }
            delta.record(r, false);
        }) {
            recipe.protection = None;
            delta.commit = true;
        }
    }

    // 5. Graphical 4-Channel LevelsEditor (RGB, R, G, B)
    let lvl_mod = recipe.levels.is_some_and(|l| !l.is_identity());
    if widgets::collapsible_section_reset(ui, p, "adv-tone-levels", "Levels", true, lvl_mod, |ui| {
        show_levels_editor(ui, p, st, f.histogram.map(|h| h.as_ref()), recipe, delta);
    }) {
        recipe.levels = None;
        delta.commit = true;
    }

    // 6. 5-Channel Curves (RGB, Luma, R, G, B) with unlocked horizontal endpoints & ZERO layout jump!
    let curve_mod = recipe.curves_all().is_some_and(|c| !c.is_identity());
    if widgets::collapsible_section_reset(ui, p, "adv-tone-curves", "Curves", true, curve_mod, |ui| {
        show_5ch_curve_editor(ui, p, st, f, recipe, delta);
    }) {
        recipe.set_curves(None);
        delta.commit = true;
    }
}

fn curve_channel_color(ch: CurveChannel) -> Color32 {
    match ch {
        CurveChannel::Rgb => Color32::from_rgb(0xf2, 0xf2, 0xf6),
        CurveChannel::Luma => Color32::from_rgb(0xd4, 0xd4, 0xe0),
        CurveChannel::Red => Color32::from_rgb(0xff, 0x5c, 0x52),
        CurveChannel::Green => Color32::from_rgb(0x4c, 0xd9, 0x7b),
        CurveChannel::Blue => Color32::from_rgb(0x52, 0xa2, 0xff),
    }
}

/// Interactive 5-channel (`RGB`, `Luma`, `R`, `G`, `B`) monotone cubic tone curve editor
/// with horizontally + vertically unlocked endpoints, double-click endpoint reset / interior removal,
/// and overlaid coordinate badge so widget height NEVER jumps during point drag.
pub(crate) fn show_5ch_curve_editor(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
) {
    let mut all_curves = recipe.curves_all().unwrap_or_default();
    let ch_is_mod = |pts: &[CurvePoint]| -> bool {
        if pts.len() < 2 {
            return false;
        }
        pts.len() != 2
            || (pts[0].x - 0.0).abs() > 1e-4
            || (pts[0].y - 0.0).abs() > 1e-4
            || (pts[1].x - 1.0).abs() > 1e-4
            || (pts[1].y - 1.0).abs() > 1e-4
    };
    let cur_ch_mod = match st.curve_channel {
        CurveChannel::Rgb => ch_is_mod(&all_curves.rgb),
        CurveChannel::Luma => ch_is_mod(&all_curves.luma),
        CurveChannel::Red => ch_is_mod(&all_curves.red),
        CurveChannel::Green => ch_is_mod(&all_curves.green),
        CurveChannel::Blue => ch_is_mod(&all_curves.blue),
    };
    let mut reset_channel = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        for (ch, lbl, modified) in [
            (CurveChannel::Rgb, "RGB", ch_is_mod(&all_curves.rgb)),
            (CurveChannel::Luma, "Luma", ch_is_mod(&all_curves.luma)),
            (CurveChannel::Red, "R", ch_is_mod(&all_curves.red)),
            (CurveChannel::Green, "G", ch_is_mod(&all_curves.green)),
            (CurveChannel::Blue, "B", ch_is_mod(&all_curves.blue)),
        ] {
            let resp = compact_pill(ui, p, None, lbl, st.curve_channel == ch);
            if modified && ui.is_rect_visible(resp.rect) {
                let dot_col = curve_channel_color(ch);
                ui.painter().circle_filled(Pos2::new(resp.rect.right() - 4.0, resp.rect.top() + 4.0), 2.0, dot_col);
            }
            if resp.clicked() {
                st.curve_channel = ch;
            }
        }
        if cur_ch_mod {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::chrome_icon_button(ui, p, Icon::Reset, false, "Reset active curve channel").clicked() {
                    reset_channel = true;
                }
            });
        }
    });
    ui.add_space(4.0);

    // Full panel width, like the histogram above it; square, so the identity line stays at 45°.
    let side = ui.available_width().max(140.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(side, side), Sense::click_and_drag());
    let plot = rect.shrink(8.0);
    let curve_id = ui.make_persistent_id(("inspector-5ch-curve-canvas", st.curve_channel as u8));
    let drag_key = curve_id.with("drag_idx");
    let sel_key = curve_id.with("sel_idx");

    let pts: &mut Vec<CurvePoint> = match st.curve_channel {
        CurveChannel::Rgb => &mut all_curves.rgb,
        CurveChannel::Luma => &mut all_curves.luma,
        CurveChannel::Red => &mut all_curves.red,
        CurveChannel::Green => &mut all_curves.green,
        CurveChannel::Blue => &mut all_curves.blue,
    };
    if pts.len() < 2 || reset_channel {
        *pts = ToneCurve::default().points;
    }

    let to_screen = |pt: CurvePoint| -> Pos2 {
        Pos2::new(
            plot.left() + (pt.x as f32).clamp(0.0, 1.0) * plot.width(),
            plot.bottom() - (pt.y as f32).clamp(0.0, 1.0) * plot.height(),
        )
    };
    let from_screen = |pos: Pos2| -> CurvePoint {
        CurvePoint {
            x: f64::from(((pos.x - plot.left()) / plot.width().max(1.0)).clamp(0.0, 1.0)),
            y: f64::from(((plot.bottom() - pos.y) / plot.height().max(1.0)).clamp(0.0, 1.0)),
        }
    };

    let mut active_drag: Option<usize> = ui.ctx().data(|d| d.get_temp(drag_key));
    let mut selected_pt: Option<usize> = ui.ctx().data(|d| d.get_temp(sel_key));
    let mut curve_modified = reset_channel;
    let mut curve_committed = reset_channel;

    // Delete/Backspace removes the selected interior curve point when not typing in a text field.
    if !ui.ctx().egui_wants_keyboard_input()
        && let Some(idx) = selected_pt
        && idx > 0
        && idx + 1 < pts.len()
        && ui.input(|i| i.key_pressed(egui::Key::Backspace) || i.key_pressed(egui::Key::Delete))
    {
        pts.remove(idx);
        selected_pt = None;
        ui.ctx().data_mut(|d| d.remove_temp::<usize>(sel_key));
        curve_modified = true;
        curve_committed = true;
    }

    if resp.double_clicked()
        && let Some(pos) = resp.interact_pointer_pos()
        && let Some((idx, _)) = pts
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| to_screen(**a).distance(pos).total_cmp(&to_screen(**b).distance(pos)))
        && to_screen(pts[idx]).distance(pos) <= 12.0
    {
        let last = pts.len() - 1;
        if idx == 0 {
            pts[0] = CurvePoint::new(0.0, 0.0);
        } else if idx == last {
            pts[last] = CurvePoint::new(1.0, 1.0);
        } else {
            pts.remove(idx);
        }
        curve_modified = true;
        curve_committed = true;
        active_drag = None;
        selected_pt = None;
        ui.ctx().data_mut(|d| {
            d.remove_temp::<usize>(drag_key);
            d.remove_temp::<usize>(sel_key);
        });
    } else if resp.drag_started()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let hit = pts
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| to_screen(**a).distance(pos).total_cmp(&to_screen(**b).distance(pos)))
            .filter(|(_, pt)| to_screen(**pt).distance(pos) <= 12.0)
            .map(|(i, _)| i);
        if let Some(i) = hit {
            active_drag = Some(i);
            selected_pt = Some(i);
            ui.ctx().data_mut(|d| {
                d.insert_temp(drag_key, i);
                d.insert_temp(sel_key, i);
            });
        } else if plot.expand(4.0).contains(pos) && pts.len() < 16 {
            // Snap new point cleanly onto the existing spline before dragging (zero jump!).
            let click_p = from_screen(pos);
            let existing_lut = bake_curve_lut(pts);
            let lut_idx = ((click_p.x * 255.0).round() as usize).clamp(0, 255);
            let np = CurvePoint::new(click_p.x, f64::from(existing_lut[lut_idx].clamp(0.0, 1.0)));
            let insert_at = pts.partition_point(|pt| pt.x < np.x).clamp(1, pts.len() - 1);
            pts.insert(insert_at, np);
            active_drag = Some(insert_at);
            selected_pt = Some(insert_at);
            ui.ctx().data_mut(|d| {
                d.insert_temp(drag_key, insert_at);
                d.insert_temp(sel_key, insert_at);
            });
            curve_modified = true;
        }
    } else if resp.clicked()
        && !resp.double_clicked()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let hit = pts
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| to_screen(**a).distance(pos).total_cmp(&to_screen(**b).distance(pos)))
            .filter(|(_, pt)| to_screen(**pt).distance(pos) <= 12.0)
            .map(|(i, _)| i);
        if let Some(i) = hit {
            selected_pt = Some(i);
            ui.ctx().data_mut(|d| d.insert_temp(sel_key, i));
        } else if plot.expand(4.0).contains(pos) && pts.len() < 16 {
            let click_p = from_screen(pos);
            let existing_lut = bake_curve_lut(pts);
            let lut_idx = ((click_p.x * 255.0).round() as usize).clamp(0, 255);
            let spline_y = f64::from(existing_lut[lut_idx].clamp(0.0, 1.0));
            let spline_screen_y = plot.bottom() - (spline_y as f32) * plot.height();
            if (pos.y - spline_screen_y).abs() <= 8.0
                && !pts.iter().any(|pt| (pt.x - click_p.x).abs() < 0.015)
            {
                let np = CurvePoint::new(click_p.x, spline_y);
                let insert_at = pts.partition_point(|pt| pt.x < np.x).clamp(1, pts.len() - 1);
                pts.insert(insert_at, np);
                selected_pt = Some(insert_at);
                ui.ctx().data_mut(|d| d.insert_temp(sel_key, insert_at));
                curve_modified = true;
                curve_committed = true;
            } else {
                selected_pt = None;
                ui.ctx().data_mut(|d| d.remove_temp::<usize>(sel_key));
            }
        }
    }

    if resp.dragged()
        && let Some(idx) = active_drag
        && idx < pts.len()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let alt = ui.input(|i| i.modifiers.alt);
        let delta_px = resp.drag_delta();
        let np = if alt {
            let scale = 0.2;
            CurvePoint {
                x: (pts[idx].x + f64::from(delta_px.x / plot.width().max(1.0)) * scale).clamp(0.0, 1.0),
                y: (pts[idx].y - f64::from(delta_px.y / plot.height().max(1.0)) * scale).clamp(0.0, 1.0),
            }
        } else {
            from_screen(pos)
        };
        let last = pts.len() - 1;
        if idx == 0 {
            let hi = (pts[1].x - 0.01).clamp(0.0, 0.99);
            pts[0].x = np.x.clamp(0.0, hi);
            pts[0].y = np.y;
        } else if idx == last {
            let lo = (pts[last - 1].x + 0.01).clamp(0.01, 1.0);
            pts[last].x = np.x.clamp(lo, 1.0);
            pts[last].y = np.y;
        } else {
            let lo = pts[idx - 1].x + 0.01;
            let hi = pts[idx + 1].x - 0.01;
            pts[idx].x = np.x.clamp(lo, hi.max(lo));
            pts[idx].y = np.y;
        }
        curve_modified = true;
    }

    if resp.drag_stopped() {
        if active_drag.is_some() {
            curve_committed = true;
        }
        active_drag = None;
        ui.ctx().data_mut(|d| d.remove_temp::<usize>(drag_key));
    }

    // Cursor affordance on the Tone Curve canvas: Grabbing while dragging, Grab over points, Crosshair on canvas.
    if active_drag.is_some() {
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    } else if resp.hovered()
        && let Some(pos) = ui.input(|i| i.pointer.hover_pos())
    {
        let over_pt = pts.iter().any(|pt| to_screen(*pt).distance(pos) <= 12.0);
        ui.ctx().set_cursor_icon(if over_pt {
            CursorIcon::Grab
        } else {
            CursorIcon::Crosshair
        });
    }

    // Paint canvas
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let bg = if p.dark { Color32::from_rgb(0x14, 0x14, 0x17) } else { Color32::from_rgb(0x1e, 0x1e, 0x22) };
        painter.rect_filled(rect, CornerRadius::same(6), bg);

        // Per-channel sqrt-normalized backdrop histogram excluding extreme clipping bins 0 and 255
        if let Some(hist) = f.histogram {
            let (bins, fill) = match st.curve_channel {
                CurveChannel::Red => (&hist.r, Color32::from_rgba_unmultiplied(0xff, 0x5c, 0x52, 34)),
                CurveChannel::Green => (&hist.g, Color32::from_rgba_unmultiplied(0x4c, 0xd9, 0x7b, 34)),
                CurveChannel::Blue => (&hist.b, Color32::from_rgba_unmultiplied(0x52, 0xa2, 0xff, 34)),
                CurveChannel::Rgb | CurveChannel::Luma => (&hist.luma, Color32::from_white_alpha(22)),
            };
            let interior_max = bins[1..255].iter().copied().max().unwrap_or(0);
            let fallback_max = bins.iter().copied().max().unwrap_or(1).max(1);
            let peak = ((if interior_max > 0 { interior_max } else { fallback_max }) as f32).sqrt().max(1.0);
            let mut mesh = Mesh::default();
            for (i, &bin) in bins.iter().enumerate() {
                let x = plot.left() + (i as f32 / 255.0) * plot.width();
                let y = plot.bottom() - ((bin as f32).sqrt() / peak).clamp(0.0, 1.0) * plot.height() * 0.85;
                mesh.vertices.push(Vertex { pos: Pos2::new(x, y), uv: egui::epaint::WHITE_UV, color: fill });
                mesh.vertices.push(Vertex { pos: Pos2::new(x, plot.bottom()), uv: egui::epaint::WHITE_UV, color: fill });
            }
            for i in 0..255u32 {
                let a = i * 2;
                mesh.indices.extend_from_slice(&[a, a + 1, a + 2, a + 1, a + 3, a + 2]);
            }
            painter.add(Shape::mesh(mesh));
        }

        // 4×4 grid + diagonal identity line
        let grid_s = Stroke::new(0.75, Color32::from_white_alpha(20));
        for k in 1..4 {
            let frac = k as f32 / 4.0;
            let gx = plot.left() + plot.width() * frac;
            let gy = plot.top() + plot.height() * frac;
            painter.line_segment([Pos2::new(gx, plot.top()), Pos2::new(gx, plot.bottom())], grid_s);
            painter.line_segment([Pos2::new(plot.left(), gy), Pos2::new(plot.right(), gy)], grid_s);
        }
        painter.line_segment(
            [Pos2::new(plot.left(), plot.bottom()), Pos2::new(plot.right(), plot.top())],
            Stroke::new(0.9, Color32::from_white_alpha(38)),
        );

        // Baked monotone cubic curve
        let lut = bake_curve_lut(pts);
        let curve_pts: Vec<Pos2> = (0..=64)
            .map(|i| {
                let idx = (i * 255) / 64;
                let x = plot.left() + (i as f32 / 64.0) * plot.width();
                let y = plot.bottom() - lut[idx].clamp(0.0, 1.0) * plot.height();
                Pos2::new(x, y)
            })
            .collect();
        let ch_col = curve_channel_color(st.curve_channel);
        painter.add(Shape::Path(PathShape::line(curve_pts, Stroke::new(1.75, ch_col))));

        // Control handles
        for (i, pt) in pts.iter().enumerate() {
            let sp = to_screen(*pt);
            let is_active = active_drag == Some(i) || selected_pt == Some(i);
            let r = if active_drag == Some(i) { 4.8 } else if is_active { 4.2 } else { 3.6 };
            painter.circle_filled(sp, r, if is_active { p.accent } else { Color32::WHITE });
            painter.circle_stroke(sp, r, Stroke::new(1.0, Color32::from_black_alpha(160)));
        }

        // Overlaid zero-jump coordinate pill while dragging
        if let Some(idx) = active_drag
            && let Some(pt) = pts.get(idx)
        {
            let txt = format!("In {:.0}%  Out {:.0}%", pt.x * 100.0, pt.y * 100.0);
            let badge = Rect::from_min_size(Pos2::new(rect.left() + 6.0, rect.top() + 6.0), Vec2::new(112.0, 16.0));
            painter.rect_filled(badge, CornerRadius::same(4), Color32::from_black_alpha(175));
            painter.text(
                badge.center(),
                Align2::CENTER_CENTER,
                txt,
                FontId::new(9.5, FontFamily::Monospace),
                Color32::WHITE,
            );
        }

        painter.rect_stroke(rect, CornerRadius::same(6), Stroke::new(1.0, p.pill_stroke), StrokeKind::Inside);
    }

    if curve_modified || curve_committed {
        recipe.set_curves(Some(all_curves));
        if curve_committed {
            delta.commit = true;
        } else {
            delta.preview = true;
            delta.wb_dragging = true;
        }
    }
}

// ---- Tab 4: Color (3-Way OKLCh Color Balance + Perceptual Color Editor + B&W + Monochrome) ----

fn color_filter_label(f: ColorFilter) -> &'static str {
    match f {
        ColorFilter::Neutral => "Neutral",
        ColorFilter::Red => "Red",
        ColorFilter::Orange => "Orange",
        ColorFilter::Yellow => "Yellow",
        ColorFilter::Green => "Green",
        ColorFilter::Blue => "Blue",
    }
}

fn color_filter_swatch(f: ColorFilter) -> Color32 {
    match f {
        ColorFilter::Neutral => Color32::from_gray(152),
        ColorFilter::Red => oklch_to_srgb(0.60, 0.20, 29.0),
        ColorFilter::Orange => oklch_to_srgb(0.72, 0.17, 60.0),
        ColorFilter::Yellow => oklch_to_srgb(0.88, 0.17, 100.0),
        ColorFilter::Green => oklch_to_srgb(0.70, 0.18, 142.0),
        ColorFilter::Blue => oklch_to_srgb(0.55, 0.18, 264.0),
    }
}

/// Sub-pixel anti-aliased perceptual OKLCh annulus (`1.0 / ppp` premultiplied transparent feathering
/// on both inner and outer circular edges so `epaint` renders zero jagged staircases at any DPI).
#[allow(clippy::too_many_arguments)]
fn paint_oklch_ring(
    painter: &egui::Painter,
    center: Pos2,
    r_inner: f32,
    r_outer: f32,
    lightness: f32,
    chroma: f32,
    alpha: u8,
    aa: f32,
) {
    if r_outer <= r_inner + 0.2 {
        return;
    }
    let segs = 120usize;
    let aa = aa.clamp(0.45, 1.5);
    let mid_r = (r_inner + r_outer) * 0.5;
    let r0 = (r_inner - aa * 0.5).max(0.0);
    let r1 = (r_inner + aa * 0.5).min(mid_r);
    let r2 = (r_outer - aa * 0.5).max(r1);
    let r3 = r_outer + aa * 0.5;

    let mut mesh = Mesh::default();
    mesh.vertices.reserve((segs + 1) * 4);
    mesh.indices.reserve(segs * 18);

    for i in 0..=segs {
        let deg = (i as f32 / segs as f32) * 360.0;
        let col = oklch_to_srgb_alpha(lightness, chroma, deg, alpha);
        mesh.vertices.push(Vertex {
            pos: polar_point(center, r0, deg),
            uv: egui::epaint::WHITE_UV,
            color: Color32::TRANSPARENT,
        });
        mesh.vertices.push(Vertex {
            pos: polar_point(center, r1, deg),
            uv: egui::epaint::WHITE_UV,
            color: col,
        });
        mesh.vertices.push(Vertex {
            pos: polar_point(center, r2, deg),
            uv: egui::epaint::WHITE_UV,
            color: col,
        });
        mesh.vertices.push(Vertex {
            pos: polar_point(center, r3, deg),
            uv: egui::epaint::WHITE_UV,
            color: Color32::TRANSPARENT,
        });
    }
    for i in 0..segs as u32 {
        let a = i * 4;
        let b = (i + 1) * 4;
        for k in 0..3u32 {
            mesh.indices
                .extend_from_slice(&[a + k, a + k + 1, b + k, a + k + 1, b + k + 1, b + k]);
        }
    }
    painter.add(Shape::mesh(mesh));
}

/// Sub-pixel anti-aliased round-capped curved gradient arc (`StrokeStyle(lineWidth: 5, lineCap: .round)`
/// parity with Swift `ColorWheel.drawArc` in `ColorControls.swift:271`).
///
/// Builds a seamless curved strip plus two outward-facing orthonormal semicircular endcaps with
/// `1.0 / ppp` premultiplied transparent feathering — zero butt-cap cracks and zero overdraw seams.
#[allow(clippy::too_many_arguments)]
fn paint_aa_value_arc(
    painter: &egui::Painter,
    center: Pos2,
    arc_r: f32,
    from_deg: f32,
    to_deg: f32,
    stroke_w: f32,
    col_from: Color32,
    col_to: Color32,
    aa: f32,
) {
    if (to_deg - from_deg).abs() < 0.1 || arc_r <= 1.0 {
        return;
    }
    let aa = aa.clamp(0.45, 1.5);
    let half_w = (stroke_w * 0.5).max(1.2);
    let r0 = (arc_r - half_w - aa * 0.5).max(0.0);
    let r1 = (arc_r - half_w + aa * 0.5).min(arc_r);
    let r2 = (arc_r + half_w - aa * 0.5).max(r1);
    let r3 = arc_r + half_w + aa * 0.5;

    let steps = 48usize;
    let cap_steps = 14usize;
    let mut mesh = Mesh::default();
    mesh.vertices.reserve((steps + 1) * 4 + 2 * (1 + (cap_steps + 1) * 2));
    mesh.indices.reserve(steps * 18 + 2 * cap_steps * 9);

    for s in 0..=steps {
        let t = s as f32 / steps as f32;
        let deg = from_deg + (to_deg - from_deg) * t;
        let col = lerp_color(col_from, col_to, t);
        mesh.vertices.push(Vertex {
            pos: polar_point(center, r0, deg),
            uv: egui::epaint::WHITE_UV,
            color: Color32::TRANSPARENT,
        });
        mesh.vertices.push(Vertex {
            pos: polar_point(center, r1, deg),
            uv: egui::epaint::WHITE_UV,
            color: col,
        });
        mesh.vertices.push(Vertex {
            pos: polar_point(center, r2, deg),
            uv: egui::epaint::WHITE_UV,
            color: col,
        });
        mesh.vertices.push(Vertex {
            pos: polar_point(center, r3, deg),
            uv: egui::epaint::WHITE_UV,
            color: Color32::TRANSPARENT,
        });
    }
    for s in 0..steps as u32 {
        let a = s * 4;
        let b = (s + 1) * 4;
        for k in 0..3u32 {
            mesh.indices
                .extend_from_slice(&[a + k, a + k + 1, b + k, a + k + 1, b + k + 1, b + k]);
        }
    }

    // Outward-facing semicircular round endcaps at `from_deg` and `to_deg`.
    let s_dir = (to_deg - from_deg).signum();
    let r_solid = (half_w - aa * 0.5).max(0.2);
    let r_feath = half_w + aa * 0.5;
    let add_cap = |mesh: &mut Mesh, deg: f32, outward_sign: f32, col: Color32| {
        let rad = deg.to_radians();
        let u_rad = Vec2::new(rad.cos(), -rad.sin());
        let u_out = Vec2::new(outward_sign * rad.sin(), outward_sign * rad.cos());
        let cap_c = polar_point(center, arc_r, deg);
        let c_idx = mesh.vertices.len() as u32;
        mesh.vertices.push(Vertex {
            pos: cap_c,
            uv: egui::epaint::WHITE_UV,
            color: col,
        });
        for k in 0..=cap_steps {
            let phi = -FRAC_PI_2 + std::f32::consts::PI * (k as f32 / cap_steps as f32);
            let dir = u_rad * phi.sin() + u_out * phi.cos();
            mesh.vertices.push(Vertex {
                pos: cap_c + dir * r_solid,
                uv: egui::epaint::WHITE_UV,
                color: col,
            });
            mesh.vertices.push(Vertex {
                pos: cap_c + dir * r_feath,
                uv: egui::epaint::WHITE_UV,
                color: Color32::TRANSPARENT,
            });
        }
        for k in 0..cap_steps as u32 {
            let s0 = c_idx + 1 + k * 2;
            let f0 = s0 + 1;
            let s1 = s0 + 2;
            let f1 = s0 + 3;
            mesh.indices.extend_from_slice(&[c_idx, s0, s1, s0, f0, s1, f0, f1, s1]);
        }
    };
    add_cap(&mut mesh, from_deg, s_dir, col_from);
    add_cap(&mut mesh, to_deg, -s_dir, col_to);

    painter.add(Shape::mesh(mesh));
}

fn paint_oklch_pie_wedge(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    from_deg: f32,
    to_deg: f32,
    fill_at_deg: impl Fn(f32) -> Color32,
) {
    let span = (to_deg - from_deg).abs();
    if span < 0.05 || radius <= 0.5 {
        return;
    }
    let steps = ((span / 2.0).ceil() as usize).clamp(1, 180);
    let mut mesh = Mesh::default();
    let mid_deg = from_deg + (to_deg - from_deg) * 0.5;
    let center_col = fill_at_deg(mid_deg);
    mesh.vertices.push(Vertex { pos: center, uv: egui::epaint::WHITE_UV, color: center_col });
    for i in 0..=steps {
        let deg = from_deg + (to_deg - from_deg) * (i as f32 / steps as f32);
        mesh.vertices.push(Vertex {
            pos: polar_point(center, radius, deg),
            uv: egui::epaint::WHITE_UV,
            color: fill_at_deg(deg),
        });
    }
    for i in 0..steps as u32 {
        mesh.indices.extend_from_slice(&[0, 1 + i, 2 + i]);
    }
    painter.add(Shape::mesh(mesh));
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum WheelDragZone {
    Puck,
    Saturation,
    Lightness,
    #[default]
    Ignored,
}

#[derive(Clone, Copy, Debug, Default)]
struct WheelDragState {
    zone: WheelDragZone,
    origin_pos: Pos2,
    last_pos: Pos2,
    last_angle: f32,
    puck_vec: [f32; 2],
    puck_offset: [f32; 2],
    use_puck_offset: bool,
    arc_val_offset: f32,
    use_arc_offset: bool,
    was_fine: bool,
    has_moved: bool,
}

const WHEEL_SAT_CENTRE: f32 = 180.0;
const WHEEL_LIT_CENTRE: f32 = 0.0;
const WHEEL_ARC_HALF_SPAN: f32 = 60.0;
const WHEEL_NUDGE_IDLE_SECS: f64 = 0.40;

/// Returns the last painted square `Rect` of a `color_balance_wheel` identified by `id_salt`
/// (stored per-frame in `egui::Context` temp data for exact layout & hit-test verification).
pub fn last_color_wheel_rect(ctx: &egui::Context, id_salt: &str) -> Option<Rect> {
    ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique(("cb_wheel_rect", id_salt))))
}

/// Interactive Capture One / macOS Mirume perceptual OKLCh Color Balance wheel (`ColorControls.swift:150` parity):
/// - Direct self-contained `(diameter, title_h + diameter)` allocation so `3-Way` pyramid centering and
///   single-zone centering align dead-center at every inspector width (`264..=400 pt`).
/// - Math-standard `+Y = UP` polar coordinate mapping (`dy = center.y - pos.y`).
/// - Sub-pixel anti-aliased OKLCh outer hue ring (`L = 0.75, C = 0.15`, `0.70..0.80 * h`) + crisp dark
///   neutral grading disc (`white: 0.11`, `0.67 * h`) with subtle crosshair guides and translucent-at-rest puck.
/// - Sub-pixel anti-aliased round-capped Saturation (left) & Lightness (right) gradient arcs (`±60°` at `0.92 * h`).
/// - Priority handle hit-testing at `press_origin()`, zero-jump puck grab & mid-drag `⌥` (`0.1×` trackball)
///   re-anchoring, `⌥`-scroll wheel fine nudging, and double-click zone reset.
pub fn color_balance_wheel(
    ui: &mut Ui,
    p: &Palette,
    id_salt: &str,
    title: Option<&str>,
    zone: &mut ColorBalanceZone,
    diameter: f32,
) -> (bool, bool) {
    let mut changed = false;
    let mut committed = false;

    let title_h = if title.is_some() { 16.0 } else { 0.0 };
    let (outer_rect, _) = ui.allocate_exact_size(Vec2::new(diameter, title_h + diameter), Sense::hover());
    let rect = Rect::from_min_size(
        Pos2::new(outer_rect.left(), outer_rect.top() + title_h),
        Vec2::splat(diameter),
    );
    let wheel_id = ui.make_persistent_id(id_salt);
    let drag_key = wheel_id.with("wheel_drag");
    let nudge_key = wheel_id.with("wheel_nudge_at");
    let resp = ui.interact(rect, wheel_id, Sense::click_and_drag());

    ui.ctx()
        .data_mut(|d| d.insert_temp(egui::Id::unique(("cb_wheel_rect", id_salt)), rect));

    let center = rect.center();
    let h = diameter * 0.5;
    let ring_outer = h * 0.80;
    let ring_inner = h * 0.70;
    let disc = (h * 0.67).max(12.0);
    let arc_r = h * 0.92;
    let arc_w = (diameter * 0.038).clamp(3.6, 5.0);
    let handle_r = (diameter * 0.034).clamp(3.6, 4.5);
    let puck_r = (diameter * 0.045).clamp(4.8, 6.0);
    let scale = 100.0 / WHEEL_ARC_HALF_SPAN;

    let cur_sat_deg = WHEEL_SAT_CENTRE - ((zone.saturation as f32).clamp(-100.0, 100.0) / 100.0) * WHEEL_ARC_HALF_SPAN;
    let cur_lit_deg = WHEEL_LIT_CENTRE + ((zone.lightness as f32).clamp(-100.0, 100.0) / 100.0) * WHEEL_ARC_HALF_SPAN;
    let sat_handle_pos = polar_point(center, arc_r, cur_sat_deg);
    let lit_handle_pos = polar_point(center, arc_r, cur_lit_deg);
    let cur_puck_px = ((zone.amount as f32) / 100.0).clamp(0.0, 1.0) * disc;
    let cur_puck_pos = polar_point(center, cur_puck_px, zone.hue as f32);

    let classify_zone = |pos: Pos2| -> WheelDragZone {
        // Direct arc-handle hit priority so grabbing the inner edge of a Saturation or Lightness handle
        // on compact 3-Way wheels never misclassifies as a Puck drag.
        let handle_hit = handle_r + 5.0;
        if pos.distance(sat_handle_pos) <= handle_hit {
            return WheelDragZone::Saturation;
        }
        if pos.distance(lit_handle_pos) <= handle_hit {
            return WheelDragZone::Lightness;
        }
        let (r, deg) = polar_of(pos, center);
        let split_r = (ring_outer + (arc_r - arc_w * 0.5)) * 0.5;
        if r <= split_r {
            WheelDragZone::Puck
        } else if r <= h * 1.12 {
            let margin = WHEEL_ARC_HALF_SPAN + 12.0;
            if polar_difference(deg, WHEEL_SAT_CENTRE).abs() <= margin {
                WheelDragZone::Saturation
            } else if polar_difference(deg, WHEEL_LIT_CENTRE).abs() <= margin {
                WheelDragZone::Lightness
            } else {
                WheelDragZone::Ignored
            }
        } else {
            WheelDragZone::Ignored
        }
    };

    let mut active: Option<WheelDragState> = ui.ctx().data(|d| d.get_temp(drag_key));

    // Coalesced `⌥`-scroll wheel nudge commit check (400 ms idle, matching `edit_slider_v2`).
    let now_secs = ui.input(|i| i.time);
    if let Some(last_nudge_t) = ui.ctx().data(|d| d.get_temp::<f64>(nudge_key)) {
        if now_secs - last_nudge_t >= WHEEL_NUDGE_IDLE_SECS {
            committed = true;
            ui.ctx().data_mut(|d| d.remove_temp::<f64>(nudge_key));
        } else {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(120));
        }
    }

    if resp.double_clicked()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        ui.ctx().data_mut(|d| d.remove_temp::<f64>(nudge_key));
        match classify_zone(pos) {
            WheelDragZone::Puck => {
                zone.amount = 0.0;
                changed = true;
                committed = true;
            }
            WheelDragZone::Saturation => {
                zone.saturation = 0.0;
                changed = true;
                committed = true;
            }
            WheelDragZone::Lightness => {
                zone.lightness = 0.0;
                changed = true;
                committed = true;
            }
            WheelDragZone::Ignored => {}
        }
        active = None;
        ui.ctx().data_mut(|d| d.remove_temp::<WheelDragState>(drag_key));
    } else if resp.drag_started()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        ui.ctx().data_mut(|d| d.remove_temp::<f64>(nudge_key));
        // Classify at the true mouse-down `press_origin()` (before egui's drag threshold movement)
        // so dragging inward from a peripheral arc never hijacks the color puck.
        let origin = ui
            .input(|i| i.pointer.press_origin())
            .filter(|o| rect.expand(12.0).contains(*o))
            .unwrap_or(pos);
        let wz = classify_zone(origin);
        let (_, origin_deg) = polar_of(origin, center);
        let rad = (zone.hue as f32).to_radians();
        let mag = ((zone.amount as f32) / 100.0).clamp(0.0, 1.0);
        let puck_vec = [mag * rad.cos(), mag * rad.sin()];
        let origin_unit = [(origin.x - center.x) / disc, (center.y - origin.y) / disc];
        let grabbed_puck = origin.distance(cur_puck_pos) <= puck_r + 2.5;
        let puck_offset = if grabbed_puck {
            [puck_vec[0] - origin_unit[0], puck_vec[1] - origin_unit[1]]
        } else {
            [0.0, 0.0]
        };
        let grabbed_handle = match wz {
            WheelDragZone::Saturation => origin.distance(sat_handle_pos) <= handle_r + 6.0,
            WheelDragZone::Lightness => origin.distance(lit_handle_pos) <= handle_r + 6.0,
            _ => false,
        };
        let raw_arc_val = match wz {
            WheelDragZone::Saturation => -polar_difference(origin_deg, WHEEL_SAT_CENTRE) * scale,
            WheelDragZone::Lightness => polar_difference(origin_deg, WHEEL_LIT_CENTRE) * scale,
            _ => 0.0,
        };
        let cur_arc_val = match wz {
            WheelDragZone::Saturation => zone.saturation as f32,
            WheelDragZone::Lightness => zone.lightness as f32,
            _ => 0.0,
        };
        let fine = ui.input(|i| i.modifiers.alt);
        let st_drag = WheelDragState {
            zone: wz,
            origin_pos: origin,
            last_pos: origin,
            last_angle: origin_deg,
            puck_vec,
            puck_offset,
            use_puck_offset: grabbed_puck,
            arc_val_offset: if grabbed_handle { cur_arc_val - raw_arc_val } else { 0.0 },
            use_arc_offset: grabbed_handle,
            was_fine: fine,
            has_moved: false,
        };
        active = Some(st_drag);
        ui.ctx().data_mut(|d| d.insert_temp(drag_key, st_drag));
    }

    if (resp.dragged() || resp.drag_stopped())
        && let Some(mut st_drag) = active
        && st_drag.zone != WheelDragZone::Ignored
        && let Some(pos) = resp.interact_pointer_pos()
    {
        if !st_drag.has_moved && pos.distance(st_drag.origin_pos) > 1.5 {
            st_drag.has_moved = true;
        }
        if st_drag.has_moved {
            let fine = ui.input(|i| i.modifiers.alt);
            let (_, angle) = polar_of(pos, center);
            let step = polar_difference(angle, st_drag.last_angle);

            // Smooth mid-drag re-anchoring if `⌥` is released before the mouse button, so the puck or arc
            // never snaps violently to the drifted cursor location.
            if st_drag.was_fine && !fine {
                let cursor_unit = [(pos.x - center.x) / disc, (center.y - pos.y) / disc];
                st_drag.puck_offset = [
                    st_drag.puck_vec[0] - cursor_unit[0],
                    st_drag.puck_vec[1] - cursor_unit[1],
                ];
                st_drag.use_puck_offset = true;
                let raw_arc = match st_drag.zone {
                    WheelDragZone::Saturation => -polar_difference(angle, WHEEL_SAT_CENTRE) * scale,
                    WheelDragZone::Lightness => polar_difference(angle, WHEEL_LIT_CENTRE) * scale,
                    _ => 0.0,
                };
                let cur_arc = match st_drag.zone {
                    WheelDragZone::Saturation => zone.saturation as f32,
                    WheelDragZone::Lightness => zone.lightness as f32,
                    _ => 0.0,
                };
                st_drag.arc_val_offset = cur_arc - raw_arc;
                st_drag.use_arc_offset = true;
            }

            match st_drag.zone {
                WheelDragZone::Puck => {
                    if fine {
                        st_drag.puck_vec[0] += ((pos.x - st_drag.last_pos.x) / disc) * 0.1;
                        st_drag.puck_vec[1] += ((st_drag.last_pos.y - pos.y) / disc) * 0.1;
                    } else if st_drag.use_puck_offset {
                        st_drag.puck_vec[0] = (pos.x - center.x) / disc + st_drag.puck_offset[0];
                        st_drag.puck_vec[1] = (center.y - pos.y) / disc + st_drag.puck_offset[1];
                    } else {
                        st_drag.puck_vec[0] = (pos.x - center.x) / disc;
                        st_drag.puck_vec[1] = (center.y - pos.y) / disc;
                    }
                    let len = st_drag.puck_vec[0].hypot(st_drag.puck_vec[1]);
                    if len > 1.0 {
                        st_drag.puck_vec[0] /= len;
                        st_drag.puck_vec[1] /= len;
                    }
                    let clamped = len.min(1.0);
                    // Passing straight through neutral keeps the last hue angle (`ColorControls.swift:340`).
                    if clamped > 1e-4 {
                        let mut deg = st_drag.puck_vec[1].atan2(st_drag.puck_vec[0]).to_degrees().rem_euclid(360.0);
                        if deg >= 360.0 {
                            deg = 0.0;
                        }
                        zone.hue = f64::from(deg);
                    }
                    zone.amount = f64::from(clamped * 100.0);
                    changed = true;
                }
                WheelDragZone::Saturation => {
                    let raw = -polar_difference(angle, WHEEL_SAT_CENTRE) * scale;
                    let next_sat = if fine {
                        (zone.saturation as f32) - step * scale * 0.1
                    } else if st_drag.use_arc_offset {
                        raw + st_drag.arc_val_offset
                    } else {
                        raw
                    };
                    zone.saturation = f64::from(next_sat.clamp(-100.0, 100.0));
                    changed = true;
                }
                WheelDragZone::Lightness => {
                    let raw = polar_difference(angle, WHEEL_LIT_CENTRE) * scale;
                    let next_lit = if fine {
                        (zone.lightness as f32) + step * scale * 0.1
                    } else if st_drag.use_arc_offset {
                        raw + st_drag.arc_val_offset
                    } else {
                        raw
                    };
                    zone.lightness = f64::from(next_lit.clamp(-100.0, 100.0));
                    changed = true;
                }
                WheelDragZone::Ignored => {}
            }
            st_drag.last_pos = pos;
            st_drag.last_angle = angle;
            st_drag.was_fine = fine;
        }
        active = Some(st_drag);
        ui.ctx().data_mut(|d| d.insert_temp(drag_key, st_drag));
    }

    if resp.drag_stopped() {
        if active.is_some_and(|s| s.has_moved && s.zone != WheelDragZone::Ignored) {
            committed = true;
        }
        active = None;
        ui.ctx().data_mut(|d| d.remove_temp::<WheelDragState>(drag_key));
    }

    // `⌥`-scroll wheel fine nudging on whichever wheel zone is hovered (`0.5` per notch).
    let hover_pos = ui.input(|i| i.pointer.hover_pos());
    let hovered_zone = if resp.hovered() {
        hover_pos.map_or(WheelDragZone::Ignored, classify_zone)
    } else {
        WheelDragZone::Ignored
    };

    if active.is_none() && hovered_zone != WheelDragZone::Ignored && ui.input(|i| i.modifiers.alt) {
        let mut scroll_y = 0.0_f32;
        ui.ctx().input_mut(|i| {
            let dy = i.smooth_scroll_delta.y;
            if dy.abs() > 0.01 {
                scroll_y = dy;
                i.smooth_scroll_delta.y = 0.0;
            }
        });
        if scroll_y.abs() > 0.01 {
            let notches = (scroll_y / 12.0).clamp(-4.0, 4.0);
            let step_val = f64::from(if notches.abs() < 0.35 {
                scroll_y.signum() * 0.5
            } else {
                notches * 1.0
            });
            match hovered_zone {
                WheelDragZone::Puck => {
                    zone.amount = (zone.amount + step_val).clamp(0.0, 100.0);
                }
                WheelDragZone::Saturation => {
                    zone.saturation = (zone.saturation + step_val).clamp(-100.0, 100.0);
                }
                WheelDragZone::Lightness => {
                    zone.lightness = (zone.lightness + step_val).clamp(-100.0, 100.0);
                }
                WheelDragZone::Ignored => {}
            }
            changed = true;
            ui.ctx().data_mut(|d| d.insert_temp(nudge_key, now_secs));
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(120));
        }
    }

    if active.is_some_and(|s| s.zone != WheelDragZone::Ignored) {
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    } else if hovered_zone != WheelDragZone::Ignored {
        ui.ctx().set_cursor_icon(CursorIcon::Grab);
    }

    if active.is_none() && hovered_zone != WheelDragZone::Ignored {
        let tip = format!(
            "Hue {:.0}° · Amount {:.0}%\nSaturation {:+.0} · Lightness {:+.0}\nDouble-click to reset · Hold ⌥ for fine control",
            zone.hue, zone.amount, zone.saturation, zone.lightness
        );
        let _ = resp.clone().on_hover_text(tip);
    }

    if ui.is_rect_visible(outer_rect) {
        let painter = ui.painter();
        let aa = 1.0 / ui.ctx().pixels_per_point().max(1.0);

        if let Some(t) = title {
            painter.text(
                Pos2::new(outer_rect.center().x, outer_rect.top() + title_h * 0.5 - 0.5),
                Align2::CENTER_CENTER,
                t,
                FontId::new(11.0, FontFamily::Proportional),
                p.secondary,
            );
        }

        // 1. Sub-pixel anti-aliased OKLCh outer hue ring (`L = 0.75, C = 0.15`, `ColorControls.swift:230-235`)
        paint_oklch_ring(painter, center, ring_inner, ring_outer, 0.75, 0.15, 255, aa);

        // 2. Crisp dark neutral disc (`Color(white: 0.11)` = gray 28) + subtle rim & crosshairs (`ColorControls.swift:237-246`)
        painter.circle_filled(center, disc, Color32::from_gray(28));
        let guide_s = Stroke::new(1.0, Color32::from_white_alpha(18));
        let g_len = (disc - 0.5).max(1.0);
        painter.line_segment(
            [Pos2::new(center.x - g_len, center.y), Pos2::new(center.x + g_len, center.y)],
            guide_s,
        );
        painter.line_segment(
            [Pos2::new(center.x, center.y - g_len), Pos2::new(center.x, center.y + g_len)],
            guide_s,
        );
        painter.circle_stroke(center, disc, Stroke::new(1.0, Color32::from_white_alpha(21)));

        // 3. Sub-pixel anti-aliased round-capped Saturation (left) & Lightness (right) gradient arcs (`ColorControls.swift:259-293`)
        let draw_value_arc = |centre_deg: f32, reversed: bool, val: f64, col_lo: Color32, col_hi: Color32, is_hot: bool| {
            let neg_deg = if reversed {
                centre_deg + WHEEL_ARC_HALF_SPAN
            } else {
                centre_deg - WHEEL_ARC_HALF_SPAN
            };
            let pos_deg = if reversed {
                centre_deg - WHEEL_ARC_HALF_SPAN
            } else {
                centre_deg + WHEEL_ARC_HALF_SPAN
            };
            paint_aa_value_arc(painter, center, arc_r, neg_deg, pos_deg, arc_w, col_lo, col_hi, aa);

            // Zero centre tick (`r - 5.5` to `r + 5.5`): crisp dark ink in Light mode, luminous tick in Dark mode.
            let tick_half = (arc_w * 0.5 + 2.8).min(6.0);
            let zero_tick_color = if p.dark {
                Color32::from_white_alpha(118)
            } else {
                p.secondary
            };
            painter.line_segment(
                [
                    polar_point(center, arc_r - tick_half, centre_deg),
                    polar_point(center, arc_r + tick_half, centre_deg),
                ],
                Stroke::new(1.0, zero_tick_color),
            );

            // Draggable circular arc handle
            let sign = if reversed { -1.0 } else { 1.0 };
            let h_deg = centre_deg + sign * ((val as f32).clamp(-100.0, 100.0) / 100.0) * WHEEL_ARC_HALF_SPAN;
            let hp = polar_point(center, arc_r, h_deg);
            let hr = if is_hot { handle_r + 0.45 } else { handle_r };
            painter.circle_filled(hp, hr, Color32::WHITE);
            painter.circle_stroke(hp, hr, Stroke::new(1.0, Color32::from_black_alpha(158)));
        };

        let sat_active = active.is_some_and(|s| s.zone == WheelDragZone::Saturation)
            || hovered_zone == WheelDragZone::Saturation;
        let lit_active = active.is_some_and(|s| s.zone == WheelDragZone::Lightness)
            || hovered_zone == WheelDragZone::Lightness;
        let sat_hi = if zone.amount > 1.0 {
            oklch_to_srgb(0.68, 0.20, zone.hue as f32)
        } else {
            oklch_to_srgb(0.65, 0.22, 25.0)
        };
        draw_value_arc(
            WHEEL_SAT_CENTRE,
            true,
            zone.saturation,
            Color32::from_gray(128),
            sat_hi,
            sat_active,
        );
        draw_value_arc(
            WHEEL_LIT_CENTRE,
            false,
            zone.lightness,
            Color32::from_gray(31),
            Color32::from_gray(242),
            lit_active,
        );

        // 4. Radial tether + Active OKLCh Puck (`ColorControls.swift:247-258`)
        let r_px = ((zone.amount as f32) / 100.0).clamp(0.0, 1.0) * disc;
        let puck = polar_point(center, r_px, zone.hue as f32);
        if r_px > 1.0 {
            painter.line_segment([center, puck], Stroke::new(1.0, Color32::from_white_alpha(64)));
        }
        let puck_hot = active.is_some_and(|s| s.zone == WheelDragZone::Puck) || hovered_zone == WheelDragZone::Puck;
        let pr = if puck_hot { puck_r + 0.4 } else { puck_r };
        let puck_tint = oklch_to_srgb(0.75, 0.15, zone.hue as f32);
        let puck_fill = if r_px > 1.0 {
            puck_tint
        } else {
            lerp_color(Color32::from_gray(28), puck_tint, 0.40)
        };
        painter.circle_filled(puck, pr, puck_fill);
        painter.circle_stroke(puck, pr + 0.9, Stroke::new(1.0, Color32::from_black_alpha(180)));
        painter.circle_stroke(puck, pr, Stroke::new(1.5, Color32::WHITE));
    }

    (changed, committed)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum HueRangeZone {
    Rotate,
    Width,
    Smoothness,
    #[default]
    Ignored,
}

#[derive(Clone, Copy, Debug, Default)]
struct HueRangeDragState {
    zone: HueRangeZone,
    start_pos: Pos2,
    last_angle: f32,
    last_distance: f32,
    offset: f32,
    has_moved: bool,
}

/// Interactive `HueRangeEditor` pie-wedge OKLCh wheel matching Swift `HueRangeEditor` (`ColorControls.swift:385`):
/// - Visualizes center hue wedge + 10-step feather falloff arcs on the OKLCh ring + sibling range outlines
/// - Drag center dot or wedge interior to rotate `hue`, radial boundary lines to widen/narrow `width` (`4..=180°`),
///   or outer ring feather ticks to adjust `smoothness` (`0..=100`), with `⌥` `0.1×` fine drag and double-click reset.
#[allow(clippy::too_many_arguments)]
fn show_hue_range_wheel(
    ui: &mut Ui,
    _p: &Palette,
    id_salt: &str,
    hue: &mut f64,
    width: &mut f64,
    smoothness: &mut f64,
    default_width: f64,
    default_smoothness: f64,
    others: &[(f64, f64)],
    diameter: f32,
) -> (bool, bool) {
    let mut changed = false;
    let mut committed = false;

    let (rect, _) = ui.allocate_exact_size(Vec2::splat(diameter), Sense::hover());
    let id = ui.make_persistent_id(id_salt);
    let drag_key = id.with("hue_range_drag");
    let resp = ui.interact(rect, id, Sense::click_and_drag());

    let center = rect.center();
    let h = diameter * 0.5;
    let ring_outer = h * 0.96;
    let ring_inner = h * 0.80;
    let inner = (ring_inner - 2.0).max(12.0);
    let handle_inner = ring_outer * 0.35;

    let feather_deg = |w_val: f64, s_val: f64| -> f32 {
        let w = (w_val as f32).clamp(4.0, 180.0);
        let s = (s_val as f32).clamp(0.0, 100.0);
        (w * s / 100.0).min((360.0 - w) * 0.5)
    };

    let classify = |pos: Pos2, cur_h: f64, cur_w: f64, cur_s: f64| -> (HueRangeZone, f32, f32) {
        let (r, a) = polar_of(pos, center);
        let h_f = (cur_h as f32).rem_euclid(360.0);
        let dist = polar_difference(a, h_f).abs();
        let half = (cur_w as f32).clamp(4.0, 180.0) * 0.5;
        let fth = feather_deg(cur_w, cur_s);
        let dot = polar_point(center, inner * 0.82, h_f);
        if pos.distance(dot) < 9.5 {
            return (HueRangeZone::Rotate, a, dist);
        }
        if r >= ring_inner * 0.94 && r <= ring_outer * 1.06 && (dist - (half + fth)).abs() < 6.5 {
            return (HueRangeZone::Smoothness, a, dist);
        }
        if r >= handle_inner && r < ring_inner * 0.96 && (dist - half).abs() < 7.0 {
            return (HueRangeZone::Width, a, dist);
        }
        if r <= ring_outer * 1.03 {
            return (HueRangeZone::Rotate, a, dist);
        }
        (HueRangeZone::Ignored, a, dist)
    };

    let mut active: Option<HueRangeDragState> = ui.ctx().data(|d| d.get_temp(drag_key));

    if resp.double_clicked()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let (z, _, _) = classify(pos, *hue, *width, *smoothness);
        if z != HueRangeZone::Ignored {
            *width = default_width;
            *smoothness = default_smoothness;
            changed = true;
            committed = true;
        }
        active = None;
        ui.ctx().data_mut(|d| d.remove_temp::<HueRangeDragState>(drag_key));
    } else if resp.drag_started()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let origin = ui
            .input(|i| i.pointer.press_origin())
            .filter(|o| rect.expand(12.0).contains(*o))
            .unwrap_or(pos);
        let (z, a, dist) = classify(origin, *hue, *width, *smoothness);
        let half = (*width as f32).clamp(4.0, 180.0) * 0.5;
        let inside = dist <= half;
        let offset = if inside { polar_difference(*hue as f32, a) } else { 0.0 };
        let st_drag = HueRangeDragState {
            zone: z,
            start_pos: origin,
            last_angle: a,
            last_distance: dist,
            offset,
            has_moved: false,
        };
        active = Some(st_drag);
        ui.ctx().data_mut(|d| d.insert_temp(drag_key, st_drag));
    }

    if (resp.dragged() || resp.drag_stopped())
        && let Some(mut st_drag) = active
        && st_drag.zone != HueRangeZone::Ignored
        && let Some(pos) = resp.interact_pointer_pos()
    {
        if !st_drag.has_moved && pos.distance(st_drag.start_pos) > 1.5 {
            st_drag.has_moved = true;
        }
        if st_drag.has_moved {
            let fine = ui.input(|i| i.modifiers.alt);
            let (_, angle) = polar_of(pos, center);
            let dist = polar_difference(angle, *hue as f32).abs();
            match st_drag.zone {
                HueRangeZone::Rotate => {
                    let next_h = if fine {
                        (*hue as f32) + polar_difference(angle, st_drag.last_angle) * 0.1
                    } else {
                        angle + st_drag.offset
                    };
                    *hue = f64::from(next_h.rem_euclid(360.0));
                    changed = true;
                }
                HueRangeZone::Width => {
                    let next_w = if fine {
                        (*width as f32) + (dist - st_drag.last_distance) * 2.0 * 0.1
                    } else {
                        dist * 2.0
                    };
                    *width = f64::from(next_w.clamp(4.0, 180.0));
                    changed = true;
                }
                HueRangeZone::Smoothness => {
                    let w = (*width as f32).clamp(4.0, 180.0);
                    let delta_s = ((dist - st_drag.last_distance) / w) * 100.0;
                    let next_s = if fine {
                        (*smoothness as f32) + delta_s * 0.1
                    } else {
                        ((dist - w * 0.5) / w) * 100.0
                    };
                    *smoothness = f64::from(next_s.clamp(0.0, 100.0));
                    changed = true;
                }
                HueRangeZone::Ignored => {}
            }
            st_drag.last_angle = angle;
            st_drag.last_distance = polar_difference(angle, *hue as f32).abs();
        }
        active = Some(st_drag);
        ui.ctx().data_mut(|d| d.insert_temp(drag_key, st_drag));
    }

    if resp.drag_stopped() {
        if active.is_some_and(|s| s.has_moved && s.zone != HueRangeZone::Ignored) {
            committed = true;
        }
        active = None;
        ui.ctx().data_mut(|d| d.remove_temp::<HueRangeDragState>(drag_key));
    }

    let hovered_zone = if resp.hovered() {
        ui.input(|i| i.pointer.hover_pos())
            .map_or(HueRangeZone::Ignored, |pos| classify(pos, *hue, *width, *smoothness).0)
    } else {
        HueRangeZone::Ignored
    };
    if active.is_some_and(|s| s.zone != HueRangeZone::Ignored) {
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    } else if hovered_zone != HueRangeZone::Ignored {
        ui.ctx().set_cursor_icon(CursorIcon::Grab);
    }

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let aa = 1.0 / ui.ctx().pixels_per_point().max(1.0);
        let centre = (*hue as f32).rem_euclid(360.0);
        let w = (*width as f32).clamp(4.0, 180.0);
        let half = w * 0.5;
        let fth = feather_deg(*width, *smoothness);

        // 1. Sub-pixel anti-aliased outer OKLCh hue ring
        paint_oklch_ring(painter, center, ring_inner, ring_outer, 0.75, 0.15, 255, aa);

        // 2. Dark inner backdrop disc (`Color(white: 0.11)` = gray 28)
        painter.circle_filled(center, inner, Color32::from_gray(28));
        painter.circle_stroke(center, inner, Stroke::new(1.0, Color32::from_white_alpha(21)));

        // 3. Faint outlines for other ranges (radial edges + outer arc, `ColorControls.swift:479-482`)
        let ghost_stroke = Stroke::new(1.0, Color32::from_white_alpha(56));
        for &(oh, ow) in others {
            let oc = (oh as f32).rem_euclid(360.0);
            let ohalf = (ow as f32).clamp(4.0, 180.0) * 0.5;
            let from_deg = oc - ohalf;
            let to_deg = oc + ohalf;
            painter.line_segment(
                [polar_point(center, handle_inner, from_deg), polar_point(center, inner, from_deg)],
                ghost_stroke,
            );
            painter.line_segment(
                [polar_point(center, handle_inner, to_deg), polar_point(center, inner, to_deg)],
                ghost_stroke,
            );
            let arc_steps = (((to_deg - from_deg).abs() / 3.0).ceil() as usize).clamp(2, 120);
            let arc_pts: Vec<Pos2> = (0..=arc_steps)
                .map(|k| polar_point(center, inner, from_deg + (to_deg - from_deg) * (k as f32 / arc_steps as f32)))
                .collect();
            painter.add(Shape::Path(PathShape::line(arc_pts, ghost_stroke)));
        }

        // 4. Feathered falloff wedges (10 slices per side)
        if fth > 0.2 {
            let slices = 10usize;
            let each = fth / slices as f32;
            for i in 0..slices {
                let alpha = ((1.0 - (i as f32 + 0.5) / slices as f32) * 96.0).round().clamp(4.0, 120.0) as u8;
                let near = i as f32 * each;
                paint_oklch_pie_wedge(
                    painter,
                    center,
                    inner,
                    centre + half + near,
                    centre + half + near + each,
                    |deg| oklch_to_srgb_alpha(0.72, 0.14, deg, alpha),
                );
                paint_oklch_pie_wedge(
                    painter,
                    center,
                    inner,
                    centre - half - near - each,
                    centre - half - near,
                    |deg| oklch_to_srgb_alpha(0.72, 0.14, deg, alpha),
                );
            }
        }

        // 5. Core hue pie wedge
        paint_oklch_pie_wedge(painter, center, inner, centre - half, centre + half, |deg| {
            oklch_to_srgb_alpha(0.75, 0.15, deg, 132)
        });

        // 6. Core boundary lines, outer ring feather ticks, and center rotation dot
        for sign in [-1.0f32, 1.0] {
            let edge = centre + sign * half;
            painter.line_segment(
                [polar_point(center, handle_inner, edge), polar_point(center, inner, edge)],
                Stroke::new(1.6, Color32::from_white_alpha(230)),
            );
            let tick = centre + sign * (half + fth);
            painter.line_segment(
                [polar_point(center, ring_inner, tick), polar_point(center, ring_outer, tick)],
                Stroke::new(3.6, Color32::from_black_alpha(180)),
            );
            painter.line_segment(
                [polar_point(center, ring_inner, tick), polar_point(center, ring_outer, tick)],
                Stroke::new(1.8, Color32::WHITE),
            );
        }

        let dot = polar_point(center, inner * 0.82, centre);
        painter.circle_filled(dot, 4.2, Color32::WHITE);
        painter.circle_stroke(dot, 4.2, Stroke::new(1.1, Color32::from_black_alpha(170)));
    }

    (changed, committed)
}

#[allow(clippy::too_many_arguments)]
fn show_tab_color(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    is_layer: bool,
    delta: &mut EditDelta,
    out: &mut Output,
) {
    let is_video = f.selected_item.is_some_and(|it| it.kind == MediaKind::Video);

    // Monochrome sensor guard (matching Swift EditColorTools.swift:14-22):
    // Hide chromatic Color Balance / Color Editor / B&W filter mixer and show Monochrome + sensor notice!
    if st.extra.is_monochrome_sensor {
        if !is_video {
            show_monochrome_section(ui, p, st, recipe, is_layer, delta, out);
            ui.add_space(4.0);
        }
        show_layer_global_only_notice(
            ui,
            p,
            "Monochrome Sensor — This file has no colour filter array, so Color Balance, Color Editor, and B&W channel filters are hidden.",
        );
        return;
    }

    // 1. Color Balance FIRST (`Master | 3-Way | Shadows | Midtones | Highlights` via `st.color_balance_tab`)
    let cb_mod = recipe.color_balance.is_some_and(|c| !c.is_identity());
    if widgets::collapsible_section_reset(ui, p, "adv-color-balance", "Color Balance", true, cb_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        let mut cb = recipe.color_balance.unwrap_or_default();
        let three_way_mod =
            !cb.shadows.is_identity() || !cb.midtones.is_identity() || !cb.highlights.is_identity();
        compact_segmented_row_marked(
            ui,
            p,
            "adv-cb-mode-seg",
            &mut st.color_balance_tab,
            &[
                (ColorBalanceTab::Master, "Master", "Master", !cb.master.is_identity()),
                (ColorBalanceTab::ThreeWay, "3-Way", "3-Way", three_way_mod),
                (ColorBalanceTab::Shadows, "Shadows", "Shadows", !cb.shadows.is_identity()),
                (ColorBalanceTab::Midtones, "Midtones", "Midtones", !cb.midtones.is_identity()),
                (ColorBalanceTab::Highlights, "Highlights", "Highlights", !cb.highlights.is_identity()),
            ],
        );

        let mut changed = false;
        let mut committed = false;

        match st.color_balance_tab {
            ColorBalanceTab::ThreeWay => {
                // Capture One / macOS Mirume 3-Way Grade pyramid (`EditColorTools.swift:88-95`):
                // Midtones centered above, Shadows bottom-left and Highlights bottom-right sharing the column.
                let avail_w = ui.available_width().max(180.0);
                let gap = 8.0;
                let triad_d = ((avail_w - gap) * 0.5).clamp(96.0, 168.0);

                ui.spacing_mut().item_spacing.y = 4.0;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    let pad = ((ui.available_width() - triad_d) * 0.5).max(0.0);
                    if pad > 0.0 {
                        ui.add_space(pad);
                    }
                    let (cm, km) =
                        color_balance_wheel(ui, p, "cb-3w-midtones", Some("Midtones"), &mut cb.midtones, triad_d);
                    changed |= cm;
                    committed |= km;
                });
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    let pair_w = triad_d * 2.0 + gap;
                    let pad = ((ui.available_width() - pair_w) * 0.5).max(0.0);
                    if pad > 0.0 {
                        ui.add_space(pad);
                    }
                    let (cs, ks) =
                        color_balance_wheel(ui, p, "cb-3w-shadows", Some("Shadows"), &mut cb.shadows, triad_d);
                    ui.add_space(gap);
                    let (ch, kh) =
                        color_balance_wheel(ui, p, "cb-3w-highlights", Some("Highlights"), &mut cb.highlights, triad_d);
                    changed |= cs || ch;
                    committed |= ks || kh;
                });
            }
            single_tab => {
                let (zone_id, zone) = match single_tab {
                    ColorBalanceTab::Master => ("cb-single-master", &mut cb.master),
                    ColorBalanceTab::Shadows => ("cb-single-shadows", &mut cb.shadows),
                    ColorBalanceTab::Midtones => ("cb-single-midtones", &mut cb.midtones),
                    ColorBalanceTab::Highlights => ("cb-single-highlights", &mut cb.highlights),
                    ColorBalanceTab::ThreeWay => unreachable!(),
                };
                let avail_w = ui.available_width().max(160.0);
                let large_d = avail_w.clamp(148.0, 220.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    let pad = ((ui.available_width() - large_d) * 0.5).max(0.0);
                    if pad > 0.0 {
                        ui.add_space(pad);
                    }
                    let (cw, kw) = color_balance_wheel(ui, p, zone_id, None, zone, large_d);
                    changed |= cw;
                    committed |= kw;
                });

                let mut z_hue = zone.hue as f32;
                let r_h = widgets::edit_slider_v2(
                    ui,
                    p,
                    (zone_id, "hue"),
                    "Hue",
                    &mut z_hue,
                    0.0..=360.0,
                    0.0,
                    1,
                    "°",
                    SliderGradient::Hue,
                    SliderScale::Linear,
                );
                if r_h.changed {
                    zone.hue = f64::from(z_hue);
                    changed = true;
                }
                delta.record(r_h, false);

                let mut z_amt = zone.amount as f32;
                let r_a = widgets::precision_slider(ui, p, (zone_id, "amt"), "Amount", &mut z_amt, 0.0..=100.0, 0.0, 0, "");
                if r_a.changed {
                    zone.amount = f64::from(z_amt);
                    changed = true;
                }
                delta.record(r_a, false);

                let mut z_sat = zone.saturation as f32;
                let r_s = widgets::precision_slider(ui, p, (zone_id, "sat"), "Saturation", &mut z_sat, -100.0..=100.0, 0.0, 0, "");
                if r_s.changed {
                    zone.saturation = f64::from(z_sat);
                    changed = true;
                }
                delta.record(r_s, false);

                let mut z_lit = zone.lightness as f32;
                let r_l = widgets::precision_slider(ui, p, (zone_id, "lit"), "Lightness", &mut z_lit, -100.0..=100.0, 0.0, 0, "");
                if r_l.changed {
                    zone.lightness = f64::from(z_lit);
                    changed = true;
                }
                delta.record(r_l, false);
            }
        }

        if changed || committed || delta.preview || delta.commit {
            recipe.color_balance = if cb.is_identity() { None } else { Some(cb) };
            if committed {
                delta.commit = true;
            } else if changed {
                delta.preview = true;
                delta.wb_dragging = true;
            }
        }
    }) {
        recipe.color_balance = None;
        delta.commit = true;
    }

    // 2. Color Editor (`Basic | Advanced | Skin Tone` via `st.color_editor_tab`)
    let ce_mod = recipe.color_editor.as_ref().is_some_and(|c| !c.is_identity());
    if widgets::collapsible_section_reset(ui, p, "adv-color-editor", "Color Editor", true, ce_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        compact_segmented_row(
            ui,
            p,
            "adv-ce-mode-seg",
            &mut st.color_editor_tab,
            &[
                (ColorEditorTab::Basic, "Basic", "8 Perceptual Hue Bands"),
                (ColorEditorTab::Advanced, "Advanced", "Custom OKLCh Hue Ranges"),
                (ColorEditorTab::SkinTone, "Skin Tone", "Skin Tone Range & Uniformity"),
            ],
        );

        let editor = recipe.color_editor.get_or_insert_with(ColorEditor::default);

        match st.color_editor_tab {
            ColorEditorTab::Basic => {
                // 8 Perceptual OKLCh Color Band Swatches fitting narrowest inspector cleanly
                let avail_w = ui.available_width().max(160.0);
                let gap = 3.0;
                let cell_w = ((avail_w - gap * 7.0) / 8.0).clamp(18.0, 26.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for (idx, band) in ColorBand::ALL.iter().enumerate() {
                        let selected = st.active_color_band_idx == idx;
                        let band_mod = !editor.band(*band).is_identity();
                        let (cell, resp) = ui.allocate_exact_size(Vec2::new(cell_w, cell_w + 6.0), Sense::click());
                        if resp.clicked() {
                            st.active_color_band_idx = idx;
                        }
                        if ui.is_rect_visible(cell) {
                            let sq_side = (cell_w - 4.0).max(12.0);
                            let sq = Rect::from_center_size(Pos2::new(cell.center().x, cell.top() + cell_w * 0.5), Vec2::splat(sq_side));
                            ui.painter().rect_filled(sq, CornerRadius::same(4), color_band_rgb(*band));
                            ui.painter().rect_stroke(
                                sq,
                                CornerRadius::same(4),
                                Stroke::new(0.75, Color32::from_black_alpha(95)),
                                StrokeKind::Inside,
                            );
                            if selected {
                                ui.painter().rect_stroke(
                                    sq.expand(1.6),
                                    CornerRadius::same(5),
                                    Stroke::new(1.8, p.accent),
                                    StrokeKind::Outside,
                                );
                            }
                            if band_mod {
                                ui.painter()
                                    .circle_filled(Pos2::new(cell.center().x, cell.bottom() - 2.2), 2.0, p.accent);
                            }
                        }
                        let _ = resp.on_hover_text(color_band_label(*band));
                    }
                });

                let active_band = ColorBand::ALL[st.active_color_band_idx.min(7)];
                let mut adj = editor.band(active_band);
                let mut adj_changed = false;

                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(color_band_label(active_band))
                            .font(FontId::new(11.0, semibold()))
                            .color(p.text),
                    );
                    if !adj.is_identity() {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if compact_pill(ui, p, Some(Icon::Reset), "Reset Band", false).clicked() {
                                adj = ColorAdjustment::default();
                                adj_changed = true;
                                delta.commit = true;
                            }
                        });
                    }
                });

                let mut h = adj.hue as f32;
                let r = widgets::precision_slider(
                    ui,
                    p,
                    ("adv-ce-hue", st.active_color_band_idx),
                    "Hue",
                    &mut h,
                    -30.0..=30.0,
                    0.0,
                    1,
                    "°",
                );
                if r.changed {
                    adj.hue = f64::from(h);
                    adj_changed = true;
                }
                delta.record(r, false);

                let mut s = adj.saturation as f32;
                let r = widgets::precision_slider(
                    ui,
                    p,
                    ("adv-ce-sat", st.active_color_band_idx),
                    "Saturation",
                    &mut s,
                    -100.0..=100.0,
                    0.0,
                    0,
                    "",
                );
                if r.changed {
                    adj.saturation = f64::from(s);
                    adj_changed = true;
                }
                delta.record(r, false);

                let mut l = adj.lightness as f32;
                let r = widgets::precision_slider(
                    ui,
                    p,
                    ("adv-ce-lit", st.active_color_band_idx),
                    "Lightness",
                    &mut l,
                    -100.0..=100.0,
                    0.0,
                    0,
                    "",
                );
                if r.changed {
                    adj.lightness = f64::from(l);
                    adj_changed = true;
                }
                delta.record(r, false);

                if adj_changed {
                    editor.set_band(active_band, adj);
                }
            }
            ColorEditorTab::Advanced => {
                let sel_range_key = ui.make_persistent_id("adv-ce-selected-range-idx");
                let mut sel_idx: usize = ui
                    .ctx()
                    .data(|d| d.get_temp::<usize>(sel_range_key))
                    .unwrap_or(0);

                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
                    let eye_cr = st.overlay_tool == OverlayTool::EyedropperColorRange;
                    if compact_pill(ui, p, Some(Icon::Eyedropper), "Pick Color", eye_cr)
                        .on_hover_text("Sample a color range from the photo")
                        .clicked()
                    {
                        let was_crop = st.overlay_tool == OverlayTool::Crop;
                        let next = if eye_cr { OverlayTool::None } else { OverlayTool::EyedropperColorRange };
                        st.overlay_tool = next;
                        out.actions.push(Action::SetOverlayTool(next));
                        if was_crop {
                            out.actions.push(Action::SetCropEditing(false));
                        }
                    }
                    if compact_pill(ui, p, Some(Icon::Plus), "Add Range", false).clicked() {
                        let next_hue = editor
                            .ranges
                            .get(sel_idx)
                            .or_else(|| editor.ranges.last())
                            .map_or(30.0, |r| (r.hue + 60.0).rem_euclid(360.0));
                        editor.ranges.push(ColorEditorRange::new(next_hue, 30.0, 20.0, ColorAdjustment::default()));
                        sel_idx = editor.ranges.len() - 1;
                        ui.ctx().data_mut(|d| d.insert_temp(sel_range_key, sel_idx));
                        delta.commit = true;
                    }
                });

                if editor.ranges.is_empty() {
                    show_layer_global_only_notice(
                        ui,
                        p,
                        "Pick a color on the photo or click + Add Range to adjust a custom hue wedge on the OKLCh wheel.",
                    );
                } else {
                    sel_idx = sel_idx.min(editor.ranges.len() - 1);
                    let others: Vec<(f64, f64)> = editor
                        .ranges
                        .iter()
                        .enumerate()
                        .filter(|&(i, r)| i != sel_idx && r.is_enabled)
                        .map(|(_, r)| (r.hue, r.width))
                        .collect();

                    let wheel_d = ui.available_width().clamp(168.0, 220.0);
                    if let Some(active_rng) = editor.ranges.get_mut(sel_idx) {
                        let mut wc = false;
                        let mut wk = false;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            let pad = ((ui.available_width() - wheel_d) * 0.5).max(0.0);
                            if pad > 0.0 {
                                ui.add_space(pad);
                            }
                            (wc, wk) = show_hue_range_wheel(
                                ui,
                                p,
                                "adv-ce-hue-range-wheel",
                                &mut active_rng.hue,
                                &mut active_rng.width,
                                &mut active_rng.smoothness,
                                30.0,
                                20.0,
                                &others,
                                wheel_d,
                            );
                        });
                        if wk {
                            delta.commit = true;
                        } else if wc {
                            delta.preview = true;
                            delta.wb_dragging = true;
                        }
                    }

                    // Range list
                    let mut remove_range: Option<usize> = None;
                    for (ri, rng) in editor.ranges.iter_mut().enumerate() {
                        let is_sel = ri == sel_idx;
                        let row_fill = if is_sel {
                            opaque_tint(p, p.accent, if p.dark { 0.18 } else { 0.11 })
                        } else {
                            p.surface_elevated
                        };
                        egui::Frame::NONE
                            .fill(row_fill)
                            .stroke(Stroke::new(1.0, if is_sel { opaque_tint(p, p.accent, 0.45) } else { p.hairline }))
                            .corner_radius(CornerRadius::same(5))
                            .inner_margin(Margin::symmetric(6, 3))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    if ui.checkbox(&mut rng.is_enabled, "").changed() {
                                        delta.commit = true;
                                    }
                                    let (sw_rect, sw_resp) = ui.allocate_exact_size(Vec2::splat(13.0), Sense::click());
                                    if ui.is_rect_visible(sw_rect) {
                                        ui.painter().circle_filled(
                                            sw_rect.center(),
                                            6.0,
                                            oklch_to_srgb(0.68, 0.15, rng.hue as f32),
                                        );
                                    }
                                    let summary = format!(
                                        "{:.0}° · ΔH {:+.0} ΔS {:+.0} ΔL {:+.0}",
                                        rng.hue, rng.adjustment.hue, rng.adjustment.saturation, rng.adjustment.lightness
                                    );
                                    let lbl_resp = ui.add(
                                        egui::Label::new(
                                            RichText::new(summary)
                                                .font(FontId::new(10.5, FontFamily::Monospace))
                                                .color(if is_sel { p.text } else { p.secondary }),
                                        )
                                        .sense(Sense::click()),
                                    );
                                    if sw_resp.clicked() || lbl_resp.clicked() {
                                        sel_idx = ri;
                                        ui.ctx().data_mut(|d| d.insert_temp(sel_range_key, sel_idx));
                                    }
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if widgets::chrome_icon_button(ui, p, Icon::Close, false, "Delete Range").clicked() {
                                            remove_range = Some(ri);
                                        }
                                    });
                                });
                            });
                    }
                    if let Some(ri) = remove_range {
                        editor.ranges.remove(ri);
                        sel_idx = sel_idx.min(editor.ranges.len().saturating_sub(1));
                        ui.ctx().data_mut(|d| d.insert_temp(sel_range_key, sel_idx));
                        delta.commit = true;
                    }

                    // View Selected Color Range toggle + Smoothness & HSL sliders
                    if ui.checkbox(&mut st.color_range_preview, "View Selected Color Range").changed() {
                        out.actions.push(Action::SetColorRangePreview(st.color_range_preview));
                    }

                    if let Some(rng) = editor.ranges.get_mut(sel_idx) {
                        let mut sm = rng.smoothness as f32;
                        let r = widgets::precision_slider(ui, p, ("adv-cr-sm", sel_idx), "Smoothness", &mut sm, 0.0..=100.0, 20.0, 0, "");
                        if r.changed {
                            rng.smoothness = f64::from(sm);
                        }
                        delta.record(r, false);

                        let mut hs = rng.adjustment.hue as f32;
                        let r = widgets::precision_slider(ui, p, ("adv-cr-hs", sel_idx), "Hue Shift", &mut hs, -30.0..=30.0, 0.0, 1, "°");
                        if r.changed {
                            rng.adjustment.hue = f64::from(hs);
                        }
                        delta.record(r, false);

                        let mut ss = rng.adjustment.saturation as f32;
                        let r = widgets::precision_slider(ui, p, ("adv-cr-sat", sel_idx), "Saturation", &mut ss, -100.0..=100.0, 0.0, 0, "");
                        if r.changed {
                            rng.adjustment.saturation = f64::from(ss);
                        }
                        delta.record(r, false);

                        let mut ls = rng.adjustment.lightness as f32;
                        let r = widgets::precision_slider(ui, p, ("adv-cr-lit", sel_idx), "Lightness", &mut ls, -100.0..=100.0, 0.0, 0, "");
                        if r.changed {
                            rng.adjustment.lightness = f64::from(ls);
                        }
                        delta.record(r, false);
                    }
                }
            }
            ColorEditorTab::SkinTone => {
                let skin = editor.skin_tone.get_or_insert_with(SkinTone::default);

                ui.horizontal(|ui| {
                    let eye_sk = st.overlay_tool == OverlayTool::EyedropperSkinTone;
                    if compact_pill(ui, p, Some(Icon::Eyedropper), "Pick Skin Tone", eye_sk)
                        .on_hover_text("Sample target skin tone from the photo")
                        .clicked()
                    {
                        let was_crop = st.overlay_tool == OverlayTool::Crop;
                        let next = if eye_sk { OverlayTool::None } else { OverlayTool::EyedropperSkinTone };
                        st.overlay_tool = next;
                        out.actions.push(Action::SetOverlayTool(next));
                        if was_crop {
                            out.actions.push(Action::SetCropEditing(false));
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        ui.label(
                            RichText::new(format!("{:.0}°", skin.range.hue))
                                .font(FontId::new(11.0, FontFamily::Monospace))
                                .color(p.secondary),
                        );
                        let (sw_rect, _) = ui.allocate_exact_size(Vec2::new(22.0, 14.0), Sense::hover());
                        if ui.is_rect_visible(sw_rect) {
                            let sw_col = oklch_to_srgb(
                                (skin.target_lightness as f32).clamp(0.25, 0.92),
                                (skin.target_chroma as f32).clamp(0.02, 0.24),
                                skin.range.hue as f32,
                            );
                            ui.painter().rect_filled(sw_rect, CornerRadius::same(4), sw_col);
                            ui.painter()
                                .rect_stroke(sw_rect, CornerRadius::same(4), Stroke::new(1.0, p.pill_stroke), StrokeKind::Inside);
                        }
                    });
                });

                let wheel_d = ui.available_width().clamp(158.0, 220.0);
                let mut wc = false;
                let mut wk = false;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    let pad = ((ui.available_width() - wheel_d) * 0.5).max(0.0);
                    if pad > 0.0 {
                        ui.add_space(pad);
                    }
                    (wc, wk) = show_hue_range_wheel(
                        ui,
                        p,
                        "adv-ce-skin-tone-wheel",
                        &mut skin.range.hue,
                        &mut skin.range.width,
                        &mut skin.range.smoothness,
                        40.0,
                        25.0,
                        &[],
                        wheel_d,
                    );
                });
                if wk {
                    delta.commit = true;
                } else if wc {
                    delta.preview = true;
                    delta.wb_dragging = true;
                }

                let mut sm = skin.range.smoothness as f32;
                let r = widgets::precision_slider(ui, p, "adv-skin-sm", "Smoothness", &mut sm, 0.0..=100.0, 25.0, 0, "");
                if r.changed {
                    skin.range.smoothness = f64::from(sm);
                }
                delta.record(r, false);

                // Amount (Hue, Saturation, Lightness shifts)
                ui.add_space(2.0);
                ui.label(RichText::new("Amount").font(FontId::new(11.0, semibold())).color(p.secondary));
                let mut ah = skin.range.adjustment.hue as f32;
                let r = widgets::precision_slider(ui, p, "adv-skin-ah", "Hue", &mut ah, -30.0..=30.0, 0.0, 1, "°");
                if r.changed {
                    skin.range.adjustment.hue = f64::from(ah);
                }
                delta.record(r, false);

                let mut asat = skin.range.adjustment.saturation as f32;
                let r = widgets::precision_slider(ui, p, "adv-skin-as", "Saturation", &mut asat, -100.0..=100.0, 0.0, 0, "");
                if r.changed {
                    skin.range.adjustment.saturation = f64::from(asat);
                }
                delta.record(r, false);

                let mut alit = skin.range.adjustment.lightness as f32;
                let r = widgets::precision_slider(ui, p, "adv-skin-al", "Lightness", &mut alit, -100.0..=100.0, 0.0, 0, "");
                if r.changed {
                    skin.range.adjustment.lightness = f64::from(alit);
                }
                delta.record(r, false);

                // Uniformity (Hue, Saturation, Lightness uniformity)
                ui.add_space(2.0);
                ui.label(RichText::new("Uniformity").font(FontId::new(11.0, semibold())).color(p.secondary));
                let mut uh = skin.uniformity_hue as f32;
                let r = widgets::precision_slider(ui, p, "adv-skin-uh", "Hue", &mut uh, 0.0..=100.0, 0.0, 0, "");
                if r.changed {
                    skin.uniformity_hue = f64::from(uh);
                }
                delta.record(r, false);

                let mut us = skin.uniformity_saturation as f32;
                let r = widgets::precision_slider(ui, p, "adv-skin-us", "Saturation", &mut us, 0.0..=100.0, 0.0, 0, "");
                if r.changed {
                    skin.uniformity_saturation = f64::from(us);
                }
                delta.record(r, false);

                let mut ul = skin.uniformity_lightness as f32;
                let r = widgets::precision_slider(ui, p, "adv-skin-ul", "Lightness", &mut ul, 0.0..=100.0, 0.0, 0, "");
                if r.changed {
                    skin.uniformity_lightness = f64::from(ul);
                }
                delta.record(r, false);
            }
        }

        if editor.skin_tone.as_ref().is_some_and(SkinTone::is_default_values) {
            editor.skin_tone = None;
        }
        if editor.bands.is_empty() && editor.ranges.is_empty() && editor.skin_tone.is_none() {
            recipe.color_editor = None;
        }
    }) {
        recipe.color_editor = None;
        delta.commit = true;
    }

    // 3. Black & White (Global only: Enable, 6 Optical Color Filters, Color Sensitivity | Split Tone sub-tabs)
    if !is_layer {
        let bw_mod = recipe.black_and_white.is_some_and(|b| !b.is_default());
        if widgets::collapsible_section_reset(ui, p, "adv-color-bw", "Black & White", false, bw_mod, |ui| {
            ui.spacing_mut().item_spacing.y = 5.0;
            let mut bw = recipe.black_and_white.unwrap_or_default();
            let mut bw_changed = false;

            if ui.checkbox(&mut bw.enabled, "Enable Black & White").changed() {
                bw_changed = true;
                delta.commit = true;
            }

            // 6 Optical Color Filter presets (`Neutral`, `Red`, `Orange`, `Yellow`, `Green`, `Blue`)
            ui.label(RichText::new("Optical Color Filter").size(10.5).color(p.secondary));
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                for filter in ColorFilter::ALL {
                    let active = filter.matches(bw, ColorFilter::DEFAULT_STRENGTH);
                    let lbl = color_filter_label(filter);
                    let font = FontId::new(10.5, if active { semibold() } else { FontFamily::Proportional });
                    let fg = if active { p.accent } else { p.text };
                    let galley = ui.painter().layout_no_wrap(lbl.to_owned(), font, fg);
                    let w = 22.0 + galley.size().x;
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 22.0), Sense::click());
                    if resp.clicked() {
                        bw = filter.applied(bw, ColorFilter::DEFAULT_STRENGTH);
                        bw_changed = true;
                        delta.commit = true;
                    }
                    if ui.is_rect_visible(rect) {
                        let bg = if active {
                            opaque_tint(p, p.accent, if p.dark { 0.22 } else { 0.14 })
                        } else if resp.hovered() {
                            p.hover
                        } else {
                            p.surface_elevated
                        };
                        let stroke = Stroke::new(1.0, if active { opaque_tint(p, p.accent, 0.55) } else { p.hairline });
                        ui.painter().rect_filled(rect, CornerRadius::same(6), bg);
                        ui.painter().rect_stroke(rect, CornerRadius::same(6), stroke, StrokeKind::Inside);
                        ui.painter().circle_filled(
                            Pos2::new(rect.left() + 9.5, rect.center().y),
                            4.5,
                            color_filter_swatch(filter),
                        );
                        ui.painter().galley(
                            Pos2::new(rect.left() + 17.0, rect.center().y - galley.size().y * 0.5),
                            galley,
                            fg,
                        );
                    }
                    let _ = resp.on_hover_text(color_filter_tooltip(filter));
                }
            });

            // Segmented sub-tabs: Color Sensitivity | Split Tone
            let subtab_id = ui.make_persistent_id("adv-bw-subtab");
            let mut subtab: u8 = ui.ctx().data(|d| d.get_temp::<u8>(subtab_id)).unwrap_or(0);
            let sens_mod = bw.red.abs() > 1e-4
                || bw.yellow.abs() > 1e-4
                || bw.green.abs() > 1e-4
                || bw.cyan.abs() > 1e-4
                || bw.blue.abs() > 1e-4
                || bw.magenta.abs() > 1e-4;
            let split_mod = bw.highlight_saturation > 1e-4 || bw.shadow_saturation > 1e-4;
            compact_segmented_row_marked(
                ui,
                p,
                "adv-bw-subtab-seg",
                &mut subtab,
                &[
                    (0u8, "Color Sensitivity", "6-channel spectral sensitivity mixer", sens_mod),
                    (1u8, "Split Toning", "Highlight & shadow split toning", split_mod),
                ],
            );
            ui.ctx().data_mut(|d| d.insert_temp(subtab_id, subtab));

            ui.add_enabled_ui(bw.enabled, |ui| {
                if subtab == 0 {
                    // 6-Channel Sensitivity Mixer with hue-tinted track gradients
                    for (id, lbl, tint, field) in [
                        ("adv-bw-r", "Red", Color32::from_rgb(0xe8, 0x45, 0x3c), &mut bw.red),
                        ("adv-bw-y", "Yellow", Color32::from_rgb(0xe8, 0xc8, 0x38), &mut bw.yellow),
                        ("adv-bw-g", "Green", Color32::from_rgb(0x3e, 0xb8, 0x5c), &mut bw.green),
                        ("adv-bw-c", "Cyan", Color32::from_rgb(0x3a, 0xb8, 0xd4), &mut bw.cyan),
                        ("adv-bw-b", "Blue", Color32::from_rgb(0x42, 0x7c, 0xf0), &mut bw.blue),
                        ("adv-bw-m", "Magenta", Color32::from_rgb(0xd4, 0x4e, 0xb8), &mut bw.magenta),
                    ] {
                        let mut v = *field as f32;
                        let r = widgets::edit_slider_v2(
                            ui,
                            p,
                            id,
                            lbl,
                            &mut v,
                            -100.0..=100.0,
                            0.0,
                            0,
                            "",
                            bw_channel_gradient(tint, p.dark),
                            SliderScale::Linear,
                        );
                        if r.changed {
                            *field = f64::from(v);
                            bw_changed = true;
                        }
                        delta.record(r, false);
                    }
                } else {
                    // Split Toning (Highlight Hue/Sat, Shadow Hue/Sat)
                    let mut hh = bw.highlight_hue as f32;
                    let r = widgets::edit_slider_v2(
                        ui,
                        p,
                        "adv-bw-hh",
                        "Highlight Hue",
                        &mut hh,
                        0.0..=360.0,
                        50.0,
                        0,
                        "°",
                        SliderGradient::Hue,
                        SliderScale::Linear,
                    );
                    if r.changed {
                        bw.highlight_hue = f64::from(hh);
                        bw_changed = true;
                    }
                    delta.record(r, false);

                    let mut hs = bw.highlight_saturation as f32;
                    let r = widgets::precision_slider(ui, p, "adv-bw-hs", "Highlight Sat", &mut hs, 0.0..=100.0, 0.0, 0, "");
                    if r.changed {
                        bw.highlight_saturation = f64::from(hs);
                        bw_changed = true;
                    }
                    delta.record(r, false);

                    let mut sh = bw.shadow_hue as f32;
                    let r = widgets::edit_slider_v2(
                        ui,
                        p,
                        "adv-bw-sh",
                        "Shadow Hue",
                        &mut sh,
                        0.0..=360.0,
                        230.0,
                        0,
                        "°",
                        SliderGradient::Hue,
                        SliderScale::Linear,
                    );
                    if r.changed {
                        bw.shadow_hue = f64::from(sh);
                        bw_changed = true;
                    }
                    delta.record(r, false);

                    let mut ss = bw.shadow_saturation as f32;
                    let r = widgets::precision_slider(ui, p, "adv-bw-ss", "Shadow Sat", &mut ss, 0.0..=100.0, 0.0, 0, "");
                    if r.changed {
                        bw.shadow_saturation = f64::from(ss);
                        bw_changed = true;
                    }
                    delta.record(r, false);
                }
            });

            if bw_changed {
                recipe.black_and_white = if bw.is_default() { None } else { Some(bw) };
            }
        }) {
            recipe.black_and_white = None;
            delta.commit = true;
        }
    }

    // 4. Monochrome (Still photos only: Lazy Live-Preview Styles, 5-Band Structure, Darkroom Toning)
    if !is_video {
        show_monochrome_section(ui, p, st, recipe, is_layer, delta, out);
    }
}

fn paint_toning_swatch(painter: &egui::Painter, rect: Rect, toning: Toning, selected: bool, p: &Palette) {
    let steps = 16usize;
    let mut mesh = Mesh::default();
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let x = rect.left() + t * rect.width();
        let silver_c = oklch_to_srgb(0.24, (toning.silver_strength as f32 / 100.0) * 0.14, toning.silver_hue as f32);
        let paper_c = oklch_to_srgb(0.90, (toning.paper_strength as f32 / 100.0) * 0.11, toning.paper_hue as f32);
        let bias = ((toning.balance as f32) / 200.0).clamp(-0.35, 0.35);
        let mix_t = (t - bias).clamp(0.0, 1.0);
        let col = lerp_color(silver_c, paper_c, mix_t);
        mesh.vertices.push(Vertex { pos: Pos2::new(x, rect.top()), uv: egui::epaint::WHITE_UV, color: col });
        mesh.vertices.push(Vertex { pos: Pos2::new(x, rect.bottom()), uv: egui::epaint::WHITE_UV, color: col });
    }
    for i in 0..steps as u32 {
        let a = i * 2;
        mesh.indices.extend_from_slice(&[a, a + 1, a + 2, a + 1, a + 3, a + 2]);
    }
    painter.add(Shape::mesh(mesh));
    let stroke = if selected {
        Stroke::new(2.0, p.accent)
    } else {
        Stroke::new(1.0, p.pill_stroke)
    };
    painter.rect_stroke(rect, CornerRadius::same(4), stroke, StrokeKind::Inside);
}

fn show_darkroom_toning_swatches(
    ui: &mut Ui,
    p: &Palette,
    st: &WindowUi,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    out: &mut Output,
) {
    // Strictly lazy: only request toning swatch textures while this swatch grid is actually rendered.
    out.preview_demand.toning_swatches = true;

    let cur_toning = recipe.monochrome.map_or_else(Toning::default, |m| m.toning);
    let avail_w = ui.available_width().max(140.0);
    let sw_gap = 5.0;
    let sw_w = ((avail_w - sw_gap * 3.0) / 4.0).max(28.0);
    for row_presets in ToningPreset::ALL.chunks(4) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = sw_gap;
            for &preset in row_presets {
                let p_toning = preset.toning();
                let active = cur_toning == p_toning;
                let (sw_rect, sw_resp) = ui.allocate_exact_size(Vec2::new(sw_w, 20.0), Sense::click());
                if sw_resp.clicked() {
                    recipe.monochrome.get_or_insert_with(Monochrome::default).toning = p_toning;
                    delta.commit = true;
                }
                if sw_resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    let mut preview = recipe.clone();
                    preview.monochrome.get_or_insert_with(Monochrome::default).toning = p_toning;
                    out.actions.push(Action::HoverPreviewRecipe(Some(preview)));
                }
                if ui.is_rect_visible(sw_rect) {
                    if let Some(&tid) = st.extra.toning_swatch_textures.get(&preset) {
                        ui.painter().image(
                            tid,
                            sw_rect.shrink(1.0),
                            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                            Color32::WHITE,
                        );
                        let stroke = if active {
                            Stroke::new(2.0, p.accent)
                        } else if sw_resp.hovered() {
                            Stroke::new(1.2, opaque_tint(p, p.accent, 0.65))
                        } else {
                            Stroke::new(1.0, p.pill_stroke)
                        };
                        ui.painter().rect_stroke(sw_rect, CornerRadius::same(4), stroke, StrokeKind::Inside);
                    } else {
                        paint_toning_swatch(ui.painter(), sw_rect, p_toning, active, p);
                    }
                }
                let _ = sw_resp.on_hover_text(toning_preset_label(preset));
            }
        });
    }
}

fn show_monochrome_styles_grid(
    ui: &mut Ui,
    p: &Palette,
    st: &WindowUi,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    out: &mut Output,
    cols: usize,
) {
    // Strictly lazy: demand B&W style previews ONLY while this grid is open & rendered.
    out.preview_demand.bw_styles = true;
    let aspect = if st.extra.lazy_preview_aspect > 0.2 { st.extra.lazy_preview_aspect } else { 1.5 };
    let gap = 6.0;
    let avail_w = ui.available_width().max(150.0);
    let card_w = ((avail_w - gap * (cols.saturating_sub(1) as f32)) / cols as f32).max(46.0);

    for row in MonochromeStyle::ALL.chunks(cols) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for &style in row {
                let active = style.matches_recipe(recipe, st.extra.is_monochrome_sensor);
                let tex = st.extra.bw_style_previews.get(&style).copied();
                let (_rect, resp, _) = show_preview_thumb_card(
                    ui,
                    p,
                    card_w,
                    aspect,
                    monochrome_style_label(style),
                    Some(style.description()),
                    tex,
                    active,
                    None,
                    false,
                );
                if resp.clicked() {
                    *recipe = style.applied_clean(recipe, st.extra.is_monochrome_sensor);
                    delta.commit = true;
                } else if resp.hovered() {
                    let preview = style.applied_clean(recipe, st.extra.is_monochrome_sensor);
                    out.actions.push(Action::HoverPreviewRecipe(Some(preview)));
                }
            }
        });
    }
}

fn show_monochrome_section(
    ui: &mut Ui,
    p: &Palette,
    st: &WindowUi,
    recipe: &mut EditRecipe,
    is_layer: bool,
    delta: &mut EditDelta,
    out: &mut Output,
) {
    let mono_mod = recipe.monochrome.is_some_and(|m| !m.is_identity());
    let default_open = st.extra.is_monochrome_sensor || mono_mod;
    if widgets::collapsible_section_reset(ui, p, "adv-color-monochrome", "Monochrome", default_open, mono_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;

        let raw_hint = if st.extra.is_monochrome_sensor {
            "Direct monochrome sensor luminance · Pure 5-band structure & darkroom toning"
        } else if st.extra.is_raw_selected {
            "Scene-linear RAW monochrome response · Full highlight headroom"
        } else {
            "Display-referred monochrome structure & split darkroom toning"
        };
        ui.label(RichText::new(raw_hint).size(10.0).color(p.tertiary));

        // 4a. Monochrome Styles (3-column lazy live-preview grid, global only)
        if !is_layer {
            let any_style_active = MonochromeStyle::ALL
                .iter()
                .any(|s| *s != MonochromeStyle::Neutral && s.matches_recipe(recipe, st.extra.is_monochrome_sensor));
            if widgets::collapsible_section_reset(
                ui,
                p,
                "adv-mono-styles",
                "Monochrome Styles",
                true,
                any_style_active,
                |ui| {
                    ui.spacing_mut().item_spacing.y = 5.0;
                    show_monochrome_styles_grid(ui, p, st, recipe, delta, out, 3);
                },
            ) {
                *recipe = MonochromeStyle::Neutral.applied_clean(recipe, st.extra.is_monochrome_sensor);
                delta.commit = true;
            }
        }

        // 4b. 5-Band Tonal Structure (separate collapsible with independent Reset, layer-capable)
        let struct_mod = recipe.monochrome.is_some_and(|m| m.has_structure());
        if widgets::collapsible_section_reset(
            ui,
            p,
            "adv-mono-structure",
            "5-Band Tonal Structure",
            true,
            struct_mod,
            |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                {
                    let mono = recipe.monochrome.get_or_insert_with(Monochrome::default);
                    for (id, lbl, field) in [
                        ("adv-m-str", "Structure", &mut mono.structure),
                        ("adv-m-sh", "Shadows", &mut mono.structure_shadows),
                        ("adv-m-mid", "Midtones", &mut mono.structure_midtones),
                        ("adv-m-hi", "Highlights", &mut mono.structure_highlights),
                        ("adv-m-fine", "Fine Structure", &mut mono.fine_structure),
                    ] {
                        let mut v = *field as f32;
                        let r = widgets::precision_slider(ui, p, id, lbl, &mut v, -100.0..=100.0, 0.0, 0, "");
                        if r.changed {
                            *field = f64::from(v);
                        }
                        delta.record(r, false);
                    }
                }
                if !is_layer {
                    let mut con = recipe.exposure.map_or(0.0, |e| e.contrast) as f32;
                    let r_con = widgets::precision_slider(ui, p, "adv-m-con", "Contrast", &mut con, -100.0..=100.0, 0.0, 0, "");
                    if r_con.changed {
                        recipe.exposure.get_or_insert_with(Exposure::default).contrast = f64::from(con);
                    }
                    delta.record(r_con, false);

                    let mut gr = recipe.grain.map_or(0.0, |g| g.amount) as f32;
                    let r_gr = widgets::precision_slider(ui, p, "adv-m-grain", "Film Grain", &mut gr, 0.0..=100.0, 0.0, 0, "");
                    if r_gr.changed {
                        let mut gf = recipe.grain_full().unwrap_or_default();
                        gf.amount = f64::from(gr);
                        recipe.set_grain_full(Some(gf));
                    }
                    delta.record(r_gr, false);
                }
            },
        ) {
            if let Some(m) = recipe.monochrome.as_mut() {
                m.reset_structure();
            }
            delta.commit = true;
        }

        // 4c. Darkroom Toning (separate collapsible with independent Reset, kernel-rendered swatches)
        if !is_layer {
            let cur_toning = recipe.monochrome.map_or_else(Toning::default, |m| m.toning);
            let toning_mod = !cur_toning.is_identity();
            let active_preset_name = ToningPreset::ALL
                .iter()
                .copied()
                .find(|pr| pr.toning() == cur_toning)
                .map(toning_preset_label);
            let toning_title = match active_preset_name {
                Some(name) if toning_mod => format!("Darkroom Toning · {name}"),
                _ if toning_mod => "Darkroom Toning · Custom".to_owned(),
                _ => "Darkroom Toning".to_owned(),
            };
            if widgets::collapsible_section_reset(
                ui,
                p,
                "adv-mono-toning",
                &toning_title,
                toning_mod,
                toning_mod,
                |ui| {
                    ui.spacing_mut().item_spacing.y = 5.0;
                    show_darkroom_toning_swatches(ui, p, st, recipe, delta, out);

                    let mono = recipe.monochrome.get_or_insert_with(Monochrome::default);
                    let mut sh = mono.toning.silver_hue as f32;
                    let r = widgets::edit_slider_v2(
                        ui,
                        p,
                        "adv-tone-sh",
                        "Silver Hue",
                        &mut sh,
                        0.0..=360.0,
                        60.0,
                        0,
                        "°",
                        SliderGradient::Hue,
                        SliderScale::Linear,
                    );
                    if r.changed {
                        mono.toning.silver_hue = f64::from(sh);
                    }
                    delta.record(r, false);

                    let mut ss = mono.toning.silver_strength as f32;
                    let r = widgets::precision_slider(ui, p, "adv-tone-ss", "Silver Strength", &mut ss, 0.0..=100.0, 0.0, 0, "");
                    if r.changed {
                        mono.toning.silver_strength = f64::from(ss);
                    }
                    delta.record(r, false);

                    let mut ph = mono.toning.paper_hue as f32;
                    let r = widgets::edit_slider_v2(
                        ui,
                        p,
                        "adv-tone-ph",
                        "Paper Hue",
                        &mut ph,
                        0.0..=360.0,
                        85.0,
                        0,
                        "°",
                        SliderGradient::Hue,
                        SliderScale::Linear,
                    );
                    if r.changed {
                        mono.toning.paper_hue = f64::from(ph);
                    }
                    delta.record(r, false);

                    let mut ps = mono.toning.paper_strength as f32;
                    let r = widgets::precision_slider(ui, p, "adv-tone-ps", "Paper Strength", &mut ps, 0.0..=100.0, 0.0, 0, "");
                    if r.changed {
                        mono.toning.paper_strength = f64::from(ps);
                    }
                    delta.record(r, false);

                    let mut bal = mono.toning.balance as f32;
                    let r = widgets::precision_slider(ui, p, "adv-tone-bal", "Balance", &mut bal, -100.0..=100.0, 0.0, 0, "");
                    if r.changed {
                        mono.toning.balance = f64::from(bal);
                    }
                    delta.record(r, false);
                },
            ) {
                if let Some(m) = recipe.monochrome.as_mut() {
                    m.toning = Toning::default();
                }
                delta.commit = true;
            }
        }

        if recipe.monochrome.is_some_and(|m| m.is_identity()) {
            recipe.monochrome = None;
        }
        if recipe.exposure.is_some_and(|e| e.is_identity()) {
            recipe.exposure = None;
        }
    }) {
        recipe.monochrome = None;
        delta.commit = true;
    }
}

// ---- Tab 5: Looks (4-Slot LUT Stack + Film Stock Library + LookMatch + Styles) ----

fn film_lut_matches_category(lut: &FilmLutUi, is_user: bool, category_filter: &str) -> bool {
    let cat = lut.category.trim();
    let lower = cat.to_ascii_lowercase();
    match category_filter {
        "" | "All" => true,
        "Custom" => is_user || lower == "custom" || lower == "user",
        "Color Negative" => {
            !is_user
                && (cat.eq_ignore_ascii_case("Color Negative")
                    || lower.contains("negative")
                    || lower.contains("color neg"))
        }
        "Slide" => {
            !is_user
                && (cat.eq_ignore_ascii_case("Slide")
                    || lower.contains("slide")
                    || lower.contains("reversal")
                    || lower.contains("chrome"))
        }
        "B&W" => {
            !is_user
                && (cat.eq_ignore_ascii_case("B&W")
                    || cat.eq_ignore_ascii_case("BW")
                    || lower.contains("b&w")
                    || lower.contains("mono")
                    || lower.contains("black"))
        }
        other => cat.eq_ignore_ascii_case(other),
    }
}

fn find_lut_notes<'a>(
    st: &'a WindowUi,
    entry: &LutEntry,
) -> Option<&'a crate::state::FilmLutNotesUi> {
    if !entry.digest.is_empty()
        && let Some(notes) = st.extra.film_lut_notes.get(&entry.digest)
    {
        return Some(notes);
    }
    if !entry.name.is_empty()
        && let Some(notes) = st.extra.film_lut_notes.get(&entry.name)
    {
        return Some(notes);
    }
    for lut in st.extra.film_luts.iter().chain(st.extra.user_luts.iter()) {
        if ((!entry.digest.is_empty() && lut.id == entry.digest)
            || (!entry.name.is_empty() && lut.name.eq_ignore_ascii_case(&entry.name)))
            && let Some(notes) = st.extra.film_lut_notes.get(&lut.id)
        {
            return Some(notes);
        }
    }
    None
}

fn show_film_lut_notes_card(ui: &mut Ui, p: &Palette, title: &str, notes: &crate::state::FilmLutNotesUi) {
    if notes.stock_summary.is_empty() && notes.push_pull_ev.is_empty() && notes.best_for.is_empty() {
        return;
    }
    egui::Frame::NONE
        .fill(opaque_tint(p, p.accent, if p.dark { 0.11 } else { 0.07 }))
        .stroke(Stroke::new(1.0, opaque_tint(p, p.accent, 0.32)))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.horizontal(|ui| {
                let (ir, _) = ui.allocate_exact_size(Vec2::splat(11.5), Sense::hover());
                icons::paint(ui.painter(), ir, Icon::Film, p.accent);
                ui.label(
                    RichText::new(format!("{title} · Stock Notes"))
                        .font(FontId::new(10.5, semibold()))
                        .color(p.accent),
                );
            });
            if !notes.stock_summary.is_empty() {
                ui.add(
                    egui::Label::new(RichText::new(&notes.stock_summary).size(10.5).color(p.text)).wrap(),
                );
            }
            if !notes.push_pull_ev.is_empty() {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("Push / Pull: {}", notes.push_pull_ev))
                            .size(10.0)
                            .color(p.secondary),
                    )
                    .wrap(),
                );
            }
            if !notes.best_for.is_empty() {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("Best for: {}", notes.best_for))
                            .size(10.0)
                            .color(p.secondary),
                    )
                    .wrap(),
                );
            }
        });
}

fn show_tab_looks(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    out: &mut Output,
) {
    // 1. 4-Slot .cube LUT Stack + Lazy Live-Preview Film Stock & B&W Browser
    let is_video = f.selected_item.is_some_and(|it| it.kind == MediaKind::Video);
    let luts_mod = recipe.luts.as_ref().is_some_and(|v| !v.is_empty());
    if widgets::collapsible_section_reset(ui, p, "adv-looks-luts", "3D LUT Stack & Film Stocks", true, luts_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        let existing_count = recipe.luts.as_ref().map_or(0, Vec::len);
        let target_slot_id = ui.make_persistent_id("adv-looks-active-slot");
        let max_slot = existing_count.min(LutEntry::MAX_STACK.saturating_sub(1));
        let mut active_slot: usize = ui
            .ctx()
            .data(|d| d.get_temp::<usize>(target_slot_id))
            .unwrap_or(0)
            .min(max_slot);

        // Collect & sort merged catalog (bundled spektrafilm + user LUTs, pinned first)
        let mut catalog: Vec<(FilmLutUi, bool, bool)> = Vec::with_capacity(
            st.extra.film_luts.len() + st.extra.user_luts.len(),
        );
        for film in &st.extra.film_luts {
            let pinned = st.extra.pinned_luts.contains(&film.id);
            catalog.push((film.clone(), false, pinned));
        }
        for user_lut in &st.extra.user_luts {
            if !catalog.iter().any(|(existing, _, _)| existing.id == user_lut.id) {
                let pinned = st.extra.pinned_luts.contains(&user_lut.id);
                catalog.push((user_lut.clone(), true, pinned));
            }
        }
        catalog.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.name.cmp(&b.0.name)));

        // Compact active LUT stack (no empty slot card bloat when stack is empty)
        for slot_idx in 0..existing_count {
            let Some(e) = recipe.luts.as_ref().and_then(|v| v.get(slot_idx)).cloned() else {
                continue;
            };
            let is_target_slot = slot_idx == active_slot;
            egui::Frame::NONE
                .fill(p.surface_elevated)
                .stroke(Stroke::new(
                    1.0,
                    if is_target_slot && existing_count > 1 {
                        opaque_tint(p, p.accent, 0.55)
                    } else {
                        p.hairline
                    },
                ))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::same(6))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.horizontal(|ui| {
                        let mut en = e.is_enabled;
                        if ui.checkbox(&mut en, "").changed()
                            && let Some(list) = recipe.luts.as_mut()
                            && let Some(item) = list.get_mut(slot_idx)
                        {
                            item.is_enabled = en;
                            delta.commit = true;
                        }
                        let slot_title = if e.name.is_empty() {
                            format!("Slot {}", slot_idx + 1)
                        } else {
                            e.name.clone()
                        };
                        if ui
                            .selectable_label(
                                is_target_slot && existing_count > 1,
                                RichText::new(slot_title).font(FontId::new(11.5, semibold())).color(p.text),
                            )
                            .clicked()
                        {
                            active_slot = slot_idx;
                            ui.ctx().data_mut(|d| d.insert_temp(target_slot_id, active_slot));
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if widgets::chrome_icon_button(ui, p, Icon::Close, false, "Remove LUT").clicked()
                                && let Some(list) = recipe.luts.as_mut()
                                && slot_idx < list.len()
                            {
                                list.remove(slot_idx);
                                let new_len = list.len();
                                if new_len == 0 {
                                    recipe.luts = None;
                                }
                                active_slot = active_slot.min(new_len.saturating_sub(1));
                                ui.ctx().data_mut(|d| d.insert_temp(target_slot_id, active_slot));
                                delta.commit = true;
                            }
                        });
                    });

                    // Intensity 0..=100%
                    let mut intensity = e.intensity as f32;
                    let r = widgets::precision_slider(
                        ui,
                        p,
                        ("adv-lut-int", slot_idx),
                        "Intensity",
                        &mut intensity,
                        0.0..=100.0,
                        100.0,
                        0,
                        "%",
                    );
                    if r.changed
                        && let Some(list) = recipe.luts.as_mut()
                        && let Some(item) = list.get_mut(slot_idx)
                    {
                        item.intensity = f64::from(intensity);
                    }
                    delta.record(r, false);

                    // Folded Domain & Notes disclosure to keep active slot cards compact
                    let domain_label = lut_domain_label(e.input_domain);
                    let notes_opt = find_lut_notes(st, &e);
                    let disc_title = if notes_opt.is_some() {
                        format!("Domain: {domain_label} · Notes")
                    } else {
                        format!("Input Domain: {domain_label}")
                    };
                    egui::CollapsingHeader::new(RichText::new(disc_title).size(10.0).color(p.secondary))
                        .id_salt(("adv-lut-meta", slot_idx))
                        .default_open(false)
                        .show(ui, |ui| {
                            let mut domain = e.input_domain;
                            egui::ComboBox::from_id_salt(("adv-lut-domain", slot_idx))
                                .selected_text(lut_domain_label(domain))
                                .width(155.0)
                                .popup_style(design::macos_menu_style(p))
                                .show_ui(ui, |ui| {
                                    for d in ALL_LUT_DOMAINS {
                                        if ui.selectable_value(&mut domain, d, lut_domain_label(d)).changed()
                                            && let Some(list) = recipe.luts.as_mut()
                                            && let Some(item) = list.get_mut(slot_idx)
                                        {
                                            item.input_domain = domain;
                                            delta.commit = true;
                                        }
                                    }
                                });
                            if let Some(notes) = notes_opt {
                                show_film_lut_notes_card(
                                    ui,
                                    p,
                                    if e.name.is_empty() { "Film Stock" } else { &e.name },
                                    notes,
                                );
                            }
                        });
                });
        }

        // Compact stack action row: Load .cube…, + Add Slot (when 1..3 slots active), Export .cube
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
            if compact_pill(ui, p, Some(Icon::Folder), "Load .cube…", false).clicked() {
                out.actions.push(Action::PickLutFile { slot_idx: active_slot });
            }
            if existing_count > 0 && existing_count < LutEntry::MAX_STACK {
                let adding_new = active_slot == existing_count;
                if compact_pill(
                    ui,
                    p,
                    Some(Icon::Plus),
                    &format!("Stack Slot {}", existing_count + 1),
                    adding_new,
                )
                .on_hover_text("Target a new LUT slot to stack on top of existing LUTs")
                .clicked()
                {
                    active_slot = if adding_new { existing_count.saturating_sub(1) } else { existing_count };
                    ui.ctx().data_mut(|d| d.insert_temp(target_slot_id, active_slot));
                }
            }
            if compact_pill(ui, p, Some(Icon::Export), "Export .cube…", false).clicked() {
                out.actions.push(Action::OpenExportLutSheet);
            }
        });

        // Film Stock & Custom LUT Visual Browser (Search + Category Filter + Lazy 3-Column Preview Grid)
        ui.add_space(2.0);
        ui.label(
            RichText::new(if existing_count > 0 {
                format!("Film Stock Library (applies to Slot {})", active_slot + 1)
            } else {
                "Film Stock Library".to_owned()
            })
            .font(FontId::new(10.5, semibold()))
            .color(p.secondary),
        );

        ui.horizontal(|ui| {
            let (ir, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
            icons::paint(ui.painter(), ir, Icon::Search, p.tertiary);
            let clear_w = if st.film_lut_search.is_empty() { 0.0 } else { 22.0 };
            ui.add(
                egui::TextEdit::singleline(&mut st.film_lut_search)
                    .id_salt("adv-film-lut-search")
                    .hint_text("Search film stocks, B&W & LUTs…")
                    .desired_width((ui.available_width() - clear_w - 6.0).max(80.0)),
            );
            if !st.film_lut_search.is_empty()
                && widgets::chrome_icon_button(ui, p, Icon::Close, false, "Clear search").clicked()
            {
                st.film_lut_search.clear();
            }
        });

        let cur_cat = if st.film_lut_category.trim().is_empty() {
            "All".to_owned()
        } else {
            st.film_lut_category.clone()
        };
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
            for cat in ["All", "Color Negative", "Slide", "B&W", "Custom"] {
                let active = cur_cat.eq_ignore_ascii_case(cat);
                if compact_pill(ui, p, None, cat, active).clicked() {
                    st.film_lut_category = cat.to_owned();
                }
            }
        });

        let query = st.film_lut_search.trim().to_ascii_lowercase();
        let is_bw_cat = cur_cat.eq_ignore_ascii_case("B&W");
        let filtered_luts: Vec<&(FilmLutUi, bool, bool)> = catalog
            .iter()
            .filter(|(lut, is_user, _)| {
                film_lut_matches_category(lut, *is_user, &st.film_lut_category)
                    && (query.is_empty()
                        || lut.name.to_ascii_lowercase().contains(&query)
                        || lut.category.to_ascii_lowercase().contains(&query)
                        || lut.id.to_ascii_lowercase().contains(&query))
            })
            .collect();

        let aspect = if st.extra.lazy_preview_aspect > 0.2 { st.extra.lazy_preview_aspect } else { 1.5 };
        let cols = 3usize;
        let gap = 6.0;

        // When `B&W` filter is active (or query matches B&W stocks/styles), show B&W Film Stocks + Monochrome Styles!
        if is_bw_cat && !is_video {
            let matching_stocks: Vec<BwFilmStock> = BwFilmStock::ALL
                .into_iter()
                .filter(|s| {
                    query.is_empty()
                        || s.display_name().to_ascii_lowercase().contains(&query)
                        || s.description().to_ascii_lowercase().contains(&query)
                })
                .collect();
            let matching_styles: Vec<MonochromeStyle> = MonochromeStyle::ALL
                .into_iter()
                .filter(|s| {
                    query.is_empty()
                        || s.display_name().to_ascii_lowercase().contains(&query)
                        || s.description().to_ascii_lowercase().contains(&query)
                })
                .collect();

            if !matching_stocks.is_empty() {
                // Strictly lazy: only demand B&W film stock previews while visible in Looks B&W tab.
                out.preview_demand.bw_film_stocks = true;
                ui.label(RichText::new("B&W Film Stocks").size(10.0).color(p.tertiary));
                let avail_w = ui.available_width().max(150.0);
                let card_w = ((avail_w - gap * (cols - 1) as f32) / cols as f32).max(46.0);
                for row in matching_stocks.chunks(cols) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        for &stock in row {
                            let active = stock.matches_recipe(recipe, st.extra.is_monochrome_sensor);
                            let tex = st.extra.bw_film_previews.get(&stock).copied();
                            let (_rect, resp, _) = show_preview_thumb_card(
                                ui,
                                p,
                                card_w,
                                aspect,
                                stock.display_name(),
                                Some(stock.description()),
                                tex,
                                active,
                                None,
                                false,
                            );
                            if resp.clicked() {
                                *recipe = stock.applied_clean(recipe, st.extra.is_monochrome_sensor);
                                delta.commit = true;
                            } else if resp.hovered() {
                                let preview = stock.applied_clean(recipe, st.extra.is_monochrome_sensor);
                                out.actions.push(Action::HoverPreviewRecipe(Some(preview)));
                            }
                        }
                    });
                }
            }

            if !matching_styles.is_empty() {
                out.preview_demand.bw_styles = true;
                ui.add_space(2.0);
                ui.label(RichText::new("Monochrome Styles").size(10.0).color(p.tertiary));
                let avail_w = ui.available_width().max(150.0);
                let card_w = ((avail_w - gap * (cols - 1) as f32) / cols as f32).max(46.0);
                for row in matching_styles.chunks(cols) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        for &style in row {
                            let active = style.matches_recipe(recipe, st.extra.is_monochrome_sensor);
                            let tex = st.extra.bw_style_previews.get(&style).copied();
                            let (_rect, resp, _) = show_preview_thumb_card(
                                ui,
                                p,
                                card_w,
                                aspect,
                                monochrome_style_label(style),
                                Some(style.description()),
                                tex,
                                active,
                                None,
                                false,
                            );
                            if resp.clicked() {
                                *recipe = style.applied_clean(recipe, st.extra.is_monochrome_sensor);
                                delta.commit = true;
                            } else if resp.hovered() {
                                let preview = style.applied_clean(recipe, st.extra.is_monochrome_sensor);
                                out.actions.push(Action::HoverPreviewRecipe(Some(preview)));
                            }
                        }
                    });
                }
            }
        }

        // 3D LUT visual preview grid (strictly lazy: demands previews ONLY for cards inside visible viewport!)
        if !filtered_luts.is_empty() || (!is_bw_cat && !catalog.is_empty()) {
            if filtered_luts.is_empty() {
                ui.label(RichText::new("No matching film LUTs").size(10.5).color(p.tertiary));
            } else {
                if is_bw_cat {
                    ui.add_space(2.0);
                    ui.label(RichText::new("B&W 3D LUTs").size(10.0).color(p.tertiary));
                }
                out.preview_demand.target_lut_slot = active_slot;
                let has_slot_lut = recipe.luts.as_ref().and_then(|v| v.get(active_slot)).is_some();

                egui::ScrollArea::vertical()
                    .id_salt("adv-film-lut-catalog-scroll")
                    .max_height(248.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 6.0;
                        let avail_w = ui.available_width().max(150.0);
                        let card_w = ((avail_w - gap * (cols - 1) as f32) / cols as f32).max(46.0);

                        // Build visual tiles: optional "None" cell first (clears active slot) + filtered LUTs
                        let total_cells = 1 + filtered_luts.len();
                        let row_count = total_cells.div_ceil(cols);
                        for row_idx in 0..row_count {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = gap;
                                for col_idx in 0..cols {
                                    let cell_idx = row_idx * cols + col_idx;
                                    if cell_idx >= total_cells {
                                        break;
                                    }
                                    if cell_idx == 0 {
                                        let (_rect, resp, _) = show_preview_thumb_card(
                                            ui,
                                            p,
                                            card_w,
                                            aspect,
                                            "None",
                                            Some("Clear LUT from the active slot"),
                                            None,
                                            !has_slot_lut,
                                            None,
                                            true,
                                        );
                                        if resp.clicked()
                                            && has_slot_lut
                                            && let Some(list) = recipe.luts.as_mut()
                                            && active_slot < list.len()
                                        {
                                            list.remove(active_slot);
                                            if list.is_empty() {
                                                recipe.luts = None;
                                            }
                                            delta.commit = true;
                                        }
                                    } else {
                                        let (lut, is_user, pinned) = filtered_luts[cell_idx - 1];
                                        let is_active_in_slot = recipe
                                            .luts
                                            .as_ref()
                                            .and_then(|v| v.get(active_slot))
                                            .is_some_and(|e| {
                                                (!e.digest.is_empty() && e.digest == lut.id)
                                                    || (!e.name.is_empty() && e.name.eq_ignore_ascii_case(&lut.name))
                                            });
                                        let tip = st
                                            .extra
                                            .film_lut_notes
                                            .get(&lut.id)
                                            .filter(|n| !n.stock_summary.is_empty())
                                            .map(|notes| {
                                                if notes.best_for.is_empty() {
                                                    notes.stock_summary.clone()
                                                } else {
                                                    format!("{}\nBest for: {}", notes.stock_summary, notes.best_for)
                                                }
                                            })
                                            .or_else(|| {
                                                let badge = if *is_user && lut.category.is_empty() {
                                                    "Custom"
                                                } else {
                                                    lut.category.as_str()
                                                };
                                                if badge.is_empty() {
                                                    None
                                                } else {
                                                    Some(format!("{} · {badge}", lut.name))
                                                }
                                            });
                                        let tex = st.extra.lut_previews.get(&lut.id).copied();
                                        let (card_rect, resp, pin_clicked) = show_preview_thumb_card(
                                            ui,
                                            p,
                                            card_w,
                                            aspect,
                                            &lut.name,
                                            tip.as_deref(),
                                            tex,
                                            is_active_in_slot,
                                            Some(*pinned),
                                            false,
                                        );
                                        // Strictly lazy: only request preview decode/render for visible cards!
                                        if ui.is_rect_visible(card_rect) {
                                            out.preview_demand.visible_lut_ids.push(lut.id.clone());
                                        }
                                        if pin_clicked {
                                            out.actions.push(Action::TogglePinLut(lut.id.clone()));
                                        } else if resp.clicked() {
                                            out.actions.push(Action::ApplyBundledFilmLut {
                                                slot_idx: active_slot,
                                                lut_id: lut.id.clone(),
                                            });
                                        } else if resp.hovered() {
                                            out.actions.push(Action::HoverPreviewBundledLut {
                                                slot_idx: active_slot,
                                                lut_id: Some(lut.id.clone()),
                                            });
                                        }
                                    }
                                }
                            });
                        }
                    });
            }
        }
    }) {
        recipe.luts = None;
        delta.commit = true;
    }

    // 2. LookMatch AI Transfer
    let lm_mod = recipe.look_match.as_ref().is_some_and(|l| !l.is_identity());
    if widgets::collapsible_section_reset(ui, p, "adv-looks-match", "Match a Look", true, lm_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;

        // Active reference badge
        let active_ref = st
            .extra
            .active_look_reference_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                recipe
                    .look_match
                    .as_ref()
                    .map(|l| l.name.as_str())
                    .filter(|s| !s.trim().is_empty())
            });
        if let Some(ref_name) = active_ref {
            egui::Frame::NONE
                .fill(opaque_tint(p, p.accent, if p.dark { 0.14 } else { 0.09 }))
                .stroke(Stroke::new(1.0, opaque_tint(p, p.accent, 0.38)))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::symmetric(8, 5))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let (ir, _) = ui.allocate_exact_size(Vec2::splat(11.5), Sense::hover());
                        icons::paint(ui.painter(), ir, Icon::Sparkles, p.accent);
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!("Reference: {ref_name}"))
                                    .font(FontId::new(11.0, semibold()))
                                    .color(p.text),
                            )
                            .truncate(),
                        );
                    });
                });
        }

        // Reference source buttons: Choose Image… | Paste | Use Selected
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
            if compact_pill(ui, p, Some(Icon::FolderOpen), "Choose Image…", false).clicked() {
                out.actions.push(Action::PickLookMatchReferenceImage);
            }
            if compact_pill(ui, p, Some(Icon::Paste), "Paste", false)
                .on_hover_text("Match look from clipboard image")
                .clicked()
            {
                out.actions.push(Action::PasteLookMatchReferenceImage);
            }
            if compact_pill(ui, p, Some(Icon::Sparkles), "Use Selected", false)
                .on_hover_text("Use selected library photo as reference")
                .clicked()
            {
                out.actions.push(Action::UseSelectedAsLookMatchReference);
            }
        });

        // 3 Takes: Subtle | Balanced | Bold
        let active_take = recipe.look_match.as_ref().map(|l| l.take.as_str()).unwrap_or("");
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for (take, lbl) in [
                (LookMatchTake::Subtle, "Subtle"),
                (LookMatchTake::Balanced, "Balanced"),
                (LookMatchTake::Bold, "Bold"),
            ] {
                let is_act = active_take == take.wire_name();
                if compact_pill(ui, p, None, lbl, is_act).clicked() {
                    out.actions.push(Action::ApplyLookMatchTake(take));
                }
            }
        });

        if let Some(lm) = recipe.look_match.as_mut() {
            let mut en = lm.is_enabled;
            if ui.checkbox(&mut en, if lm.name.is_empty() { "Look Match Active" } else { &lm.name }).changed() {
                lm.is_enabled = en;
                delta.commit = true;
            }
            let mut strength = lm.strength as f32;
            let r = widgets::precision_slider(
                ui,
                p,
                "adv-lm-strength",
                "Strength",
                &mut strength,
                0.0..=100.0,
                100.0,
                0,
                "%",
            );
            if r.changed {
                lm.strength = f64::from(strength);
            }
            delta.record(r, false);
        }

        // Save Reference Look (uses isolated draft state — never collides with Save Style) + two-step delete confirmation
        let ref_draft_id = ui.make_persistent_id("adv-ref-look-draft");
        let mut ref_draft: String = ui.ctx().data(|d| d.get_temp::<String>(ref_draft_id)).unwrap_or_default();
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut ref_draft)
                    .id_salt("adv-ref-look-name")
                    .hint_text("Save reference look…")
                    .desired_width((ui.available_width() - 56.0).max(60.0)),
            );
            if compact_pill(ui, p, None, "Save", false).clicked() && !ref_draft.trim().is_empty() {
                out.actions.push(Action::SaveReferenceLook(ref_draft.trim().to_owned()));
                ref_draft.clear();
            }
        });
        ui.ctx().data_mut(|d| d.insert_temp(ref_draft_id, ref_draft));

        let ref_del_id = ui.make_persistent_id("adv-ref-look-confirm-del");
        let mut confirm_del_ref: Option<String> = ui.ctx().data(|d| d.get_temp(ref_del_id));
        for look in &st.extra.reference_looks {
            ui.horizontal(|ui| {
                if compact_pill(ui, p, Some(Icon::Sparkles), &look.name, false).clicked() {
                    out.actions.push(Action::ApplySavedReferenceLook {
                        id: look.id.clone(),
                        take: LookMatchTake::Balanced,
                    });
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if confirm_del_ref.as_deref() == Some(look.id.as_str()) {
                        if compact_pill(ui, p, None, "Cancel", false).clicked() {
                            confirm_del_ref = None;
                        }
                        if compact_pill(ui, p, None, "Delete?", true).clicked() {
                            out.actions.push(Action::DeleteSavedReferenceLook(look.id.clone()));
                            confirm_del_ref = None;
                        }
                    } else if widgets::chrome_icon_button(ui, p, Icon::Close, false, "Delete Look").clicked() {
                        confirm_del_ref = Some(look.id.clone());
                    }
                });
            });
        }
        ui.ctx().data_mut(|d| d.insert_temp(ref_del_id, confirm_del_ref));
    }) {
        recipe.look_match = None;
        recipe.look_match_provenance = None;
        delta.commit = true;
    }

    // 3. Styles & .mirumestyle Import/Export (with reachable Save Style… + safe delete confirmation)
    widgets::collapsible_section(ui, p, "adv-looks-styles", "Styles & .mirumestyle", true, None, |ui| {
        ui.spacing_mut().item_spacing.y = 5.0;
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut st.new_style_name)
                    .id_salt("adv-save-style-name")
                    .hint_text("Save current edits as Style…")
                    .desired_width((ui.available_width() - 62.0).max(60.0)),
            );
            let can_save = !st.new_style_name.trim().is_empty();
            if compact_pill(ui, p, None, "Save", can_save).clicked() && can_save {
                out.actions.push(Action::SaveStyle(st.new_style_name.trim().to_owned()));
                st.new_style_name.clear();
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
            if compact_pill(ui, p, Some(Icon::FolderOpen), "Import .mirumestyle…", false).clicked() {
                out.actions.push(Action::ImportStyleFile);
            }
        });
        let style_del_id = ui.make_persistent_id("adv-style-confirm-del");
        let mut confirm_del_style: Option<String> = ui.ctx().data(|d| d.get_temp(style_del_id));
        for style in f.styles {
            ui.horizontal(|ui| {
                if compact_pill(ui, p, None, &style.name, false).clicked() {
                    out.actions.push(Action::ApplyStyle(style.id.clone()));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    if confirm_del_style.as_deref() == Some(style.id.as_str()) {
                        if compact_pill(ui, p, None, "Cancel", false).clicked() {
                            confirm_del_style = None;
                        }
                        if compact_pill(ui, p, None, "Delete?", true).clicked() {
                            out.actions.push(Action::DeleteStyle(style.id.clone()));
                            confirm_del_style = None;
                        }
                    } else {
                        if widgets::chrome_icon_button(ui, p, Icon::Close, false, "Delete Style").clicked() {
                            confirm_del_style = Some(style.id.clone());
                        }
                        if widgets::chrome_icon_button(ui, p, Icon::Export, false, "Export .mirumestyle").clicked() {
                            out.actions.push(Action::ExportStyleFile(style.id.clone()));
                        }
                    }
                });
            });
        }
        ui.ctx().data_mut(|d| d.insert_temp(style_del_id, confirm_del_style));
    });
}

// ---- Tab 6: Portrait --------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn show_tab_portrait(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    is_layer: bool,
    delta: &mut EditDelta,
    out: &mut Output,
) {
    if f.selected_item.is_some_and(|it| it.kind == MediaKind::Video) {
        show_layer_global_only_notice(ui, p, "Portrait AI Face Masks are available for still photographs.");
        return;
    }
    if !is_layer {
        let face_count = if st.extra.detected_face_count > 0 {
            st.extra.detected_face_count
        } else if st.extra.has_faces {
            1
        } else {
            0
        };
        if let Some(sel) = st.selected_face_idx
            && sel >= face_count
        {
            st.selected_face_idx = None;
        }

        // Face detection status card + always-reachable Find/Re-scan Faces action + Multi-Face selector pills
        egui::Frame::NONE
            .fill(p.surface_elevated)
            .stroke(Stroke::new(1.0, p.hairline))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 5.0;
                ui.horizontal(|ui| {
                    if let Some(ref busy) = st.extra.ai_busy_label {
                        ui.add(egui::Spinner::new().size(11.0).color(p.accent));
                        ui.label(RichText::new(busy).size(11.0).color(p.secondary));
                    } else if st.extra.has_faces || face_count > 0 {
                        let (ir, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
                        icons::paint(ui.painter(), ir, Icon::Person, p.accent);
                        let msg = if face_count > 1 {
                            format!("{face_count} faces detected")
                        } else {
                            "1 face detected".to_owned()
                        };
                        ui.label(RichText::new(msg).size(11.0).color(p.text));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if compact_pill(ui, p, Some(Icon::Sparkles), "Re-scan", false)
                                .on_hover_text("Re-run face detection after crop or rotation")
                                .clicked()
                            {
                                out.actions.push(Action::DetectFacesNow);
                            }
                        });
                    } else {
                        let (ir, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
                        icons::paint(ui.painter(), ir, Icon::Person, p.tertiary);
                        ui.label(RichText::new("No faces detected yet").size(11.0).color(p.secondary));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if compact_pill(ui, p, Some(Icon::Sparkles), "Find Faces", true).clicked() {
                                out.actions.push(Action::DetectFacesNow);
                            }
                        });
                    }
                });
                if face_count == 0 && st.extra.ai_busy_label.is_none() {
                    ui.label(
                        RichText::new("Run Find Faces to generate non-destructive skin, eye, teeth, and lip masks.")
                            .size(10.0)
                            .color(p.tertiary),
                    );
                }

                if st.extra.detected_face_count > 1 {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        if compact_pill(ui, p, None, "All Faces", st.selected_face_idx.is_none()).clicked() {
                            st.selected_face_idx = None;
                        }
                        for face_i in 0..st.extra.detected_face_count {
                            let lbl = format!("Face {}", face_i + 1);
                            if compact_pill(ui, p, None, &lbl, st.selected_face_idx == Some(face_i)).clicked() {
                                st.selected_face_idx = Some(face_i);
                            }
                        }
                    });
                }
            });

        ui.add_space(6.0);

        let face_idx = st.selected_face_idx;
        let ps = &mut st.extra.portrait_sliders;
        let ps_mod = *ps != PortraitSliders::default();
        if widgets::collapsible_section_reset(ui, p, "adv-portrait-retouch", "Portrait Retouch", true, ps_mod, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            let mut any_changed = false;
            let mut any_commit = false;

            let mut run = |id: &str, lbl: &str, val: &mut f64, range: std::ops::RangeInclusive<f32>, def: f32| {
                let mut v = *val as f32;
                let r = widgets::precision_slider(ui, p, id, lbl, &mut v, range, def, 0, "");
                if r.changed {
                    *val = f64::from(v);
                    any_changed = true;
                }
                if r.stopped {
                    any_commit = true;
                }
            };

            run("prt-skin-smooth", "Skin Smoothing", &mut ps.skin_smoothing, 0.0..=100.0, 0.0);
            run("prt-skin-tex", "Skin Texture", &mut ps.skin_texture, 0.0..=100.0, 50.0);
            run("prt-skin-even", "Skin Tone Evenness", &mut ps.skin_evenness, 0.0..=100.0, 0.0);
            run("prt-shine", "Shine Reduction", &mut ps.shine, 0.0..=100.0, 0.0);
            run("prt-face-light", "Face Light", &mut ps.face_light, -100.0..=100.0, 0.0);
            run("prt-eye-bril", "Eye Brilliance", &mut ps.eye_brightness, 0.0..=100.0, 0.0);
            run("prt-eye-white", "Eye Whitening", &mut ps.eye_whitening, 0.0..=100.0, 0.0);
            run("prt-iris-pop", "Iris Pop", &mut ps.eye_clarity, 0.0..=100.0, 0.0);
            run("prt-teeth-w", "Teeth Whitening", &mut ps.teeth_whitening, 0.0..=100.0, 0.0);
            run("prt-teeth-b", "Teeth Brightening", &mut ps.teeth_brightening, 0.0..=100.0, 0.0);
            run("prt-lip-vib", "Lip Vibrance", &mut ps.lip_saturation, -100.0..=100.0, 0.0);

            if any_changed || any_commit {
                out.actions.push(Action::SetPortraitSlidersForFace {
                    sliders: *ps,
                    face_idx,
                    commit: any_commit,
                });
            }
        }) {
            *ps = PortraitSliders::default();
            out.actions.push(Action::SetPortraitSlidersForFace {
                sliders: *ps,
                face_idx,
                commit: true,
            });
        }
    }

    // Global / Layer Skin Smoothing (Tool::Smoothing is layer-capable!)
    let sm_mod = recipe.smoothing.is_some_and(|s| !s.is_default());
    if widgets::collapsible_section_reset(ui, p, "adv-portrait-smooth", "Smoothing", true, sm_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        let mut amt = recipe.smoothing.map_or(0.0, |s| s.amount) as f32;
        let r = widgets::precision_slider(ui, p, "adv-sm-amt", "Amount", &mut amt, 0.0..=100.0, 0.0, 0, "");
        if r.changed {
            recipe.smoothing.get_or_insert_with(Smoothing::default).amount = f64::from(amt);
        }
        delta.record(r, false);

        let mut tex = recipe.smoothing.map_or(50.0, |s| s.texture) as f32;
        let r = widgets::precision_slider(ui, p, "adv-sm-tex", "Texture", &mut tex, 0.0..=100.0, 50.0, 0, "");
        if r.changed {
            recipe.smoothing.get_or_insert_with(Smoothing::default).texture = f64::from(tex);
        }
        delta.record(r, false);
    }) {
        recipe.smoothing = None;
        delta.commit = true;
    }
}

// ---- Tab 7: Detail ----------------------------------------------------------------

fn show_tab_detail(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    recipe: &mut EditRecipe,
    is_layer: bool,
    delta: &mut EditDelta,
) {
    // 1. Clarity (Natural / Punch / Neutral + Clarity + Structure)
    let cla_mod = recipe.clarity.is_some_and(|c| !c.is_default());
    if widgets::collapsible_section_reset(ui, p, "adv-det-clarity", "Clarity", true, cla_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        let cur_method = recipe.clarity.map_or(ClarityMethod::Natural, |c| c.method);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for (m, lbl) in [
                (ClarityMethod::Natural, "Natural"),
                (ClarityMethod::Punch, "Punch"),
                (ClarityMethod::Neutral, "Neutral"),
            ] {
                if compact_pill(ui, p, None, lbl, cur_method == m).clicked() {
                    recipe.clarity.get_or_insert_with(Clarity::default).method = m;
                    delta.commit = true;
                }
            }
        });

        let mut amt = recipe.clarity.map_or(0.0, |c| c.amount) as f32;
        let r = widgets::precision_slider(ui, p, "adv-det-cla", "Clarity", &mut amt, -100.0..=100.0, 0.0, 0, "");
        if r.changed {
            recipe.clarity.get_or_insert_with(Clarity::default).amount = f64::from(amt);
        }
        delta.record(r, false);

        let mut strc = recipe.clarity.map_or(0.0, |c| c.structure) as f32;
        let r = widgets::precision_slider(ui, p, "adv-det-str", "Structure", &mut strc, -100.0..=100.0, 0.0, 0, "");
        if r.changed {
            recipe.clarity.get_or_insert_with(Clarity::default).structure = f64::from(strc);
        }
        delta.record(r, false);
    }) {
        recipe.clarity = None;
        delta.commit = true;
    }

    // 2. Dehaze
    let dh_mod = recipe.dehaze.is_some_and(|d| !d.is_identity());
    if widgets::collapsible_section_reset(ui, p, "adv-det-dehaze", "Dehaze", true, dh_mod, |ui| {
        let mut amt = recipe.dehaze.map_or(0.0, |d| d.amount) as f32;
        let r = widgets::precision_slider(ui, p, "adv-det-dh", "Dehaze", &mut amt, -100.0..=100.0, 0.0, 0, "");
        if r.changed {
            recipe.dehaze.get_or_insert_with(Dehaze::default).amount = f64::from(amt);
        }
        delta.record(r, false);
    }) {
        recipe.dehaze = None;
        delta.commit = true;
    }

    if is_layer {
        return;
    }

    // 3. Sharpening
    let sh_mod = recipe.sharpening.is_some_and(|s| !s.is_default());
    if widgets::collapsible_section_reset(ui, p, "adv-det-sharp", "Sharpening", true, sh_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        let mut amt = recipe.sharpening.map_or(0.0, |s| s.amount) as f32;
        let r = widgets::precision_slider(ui, p, "adv-sh-amt", "Amount", &mut amt, 0.0..=1000.0, 0.0, 0, "");
        if r.changed { recipe.sharpening.get_or_insert_with(Sharpening::default).amount = f64::from(amt); }
        delta.record(r, false);

        let mut rad = recipe.sharpening.map_or(1.0, |s| s.radius) as f32;
        let r = widgets::precision_slider(ui, p, "adv-sh-rad", "Radius", &mut rad, 0.2..=2.5, 1.0, 2, " px");
        if r.changed { recipe.sharpening.get_or_insert_with(Sharpening::default).radius = f64::from(rad); }
        delta.record(r, false);

        let mut thr = recipe.sharpening.map_or(1.0, |s| s.threshold) as f32;
        let r = widgets::precision_slider(ui, p, "adv-sh-thr", "Threshold", &mut thr, 0.0..=10.0, 1.0, 1, "");
        if r.changed { recipe.sharpening.get_or_insert_with(Sharpening::default).threshold = f64::from(thr); }
        delta.record(r, false);

        let mut halo = recipe.sharpening.map_or(0.0, |s| s.halo_suppression) as f32;
        let r = widgets::precision_slider(ui, p, "adv-sh-halo", "Halo Suppression", &mut halo, 0.0..=100.0, 0.0, 0, "");
        if r.changed { recipe.sharpening.get_or_insert_with(Sharpening::default).halo_suppression = f64::from(halo); }
        delta.record(r, false);
    }) {
        recipe.sharpening = None;
        delta.commit = true;
    }

    // 4a. Noise Reduction (independent Reset)
    let nr_mod = recipe.noise_reduction.is_some_and(|n| !n.is_default());
    if widgets::collapsible_section_reset(ui, p, "adv-det-nr", "Noise Reduction", false, nr_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        // Unset on a RAW is the engine's default, not zero: show what runs.
        // A monochrome sensor's RAW has no default: nothing runs until it is set.
        let lum_default = if st.extra.is_raw_selected && !st.extra.is_monochrome_sensor {
            mirume_develop::params::RAW_DEFAULT_LUMA_NR as f32
        } else {
            0.0
        };
        let mut lum = recipe.noise_reduction.and_then(|n| n.luminance).map_or(lum_default, |v| v as f32);
        let r = widgets::precision_slider(ui, p, "adv-nr-lum", "Luminance NR", &mut lum, 0.0..=100.0, lum_default, 0, "");
        if r.changed { recipe.noise_reduction.get_or_insert_with(NoiseReduction::default).luminance = Some(f64::from(lum)); }
        delta.record(r, false);

        if !st.extra.is_monochrome_sensor {
            // Unset on a RAW is the engine's default, not zero: show what runs.
            let col_default =
                if st.extra.is_raw_selected { mirume_develop::params::RAW_DEFAULT_COLOR_NR as f32 } else { 0.0 };
            let mut col = recipe.noise_reduction.and_then(|n| n.color).map_or(col_default, |v| v as f32);
            let r = widgets::precision_slider(ui, p, "adv-nr-col", "Color NR", &mut col, 0.0..=100.0, col_default, 0, "");
            if r.changed { recipe.noise_reduction.get_or_insert_with(NoiseReduction::default).color = Some(f64::from(col)); }
            delta.record(r, false);
        }

        let mut det = recipe.noise_reduction.and_then(|n| n.detail).unwrap_or(50.0) as f32;
        let r = widgets::precision_slider(ui, p, "adv-nr-det", "NR Detail", &mut det, 0.0..=100.0, 50.0, 0, "");
        if r.changed { recipe.noise_reduction.get_or_insert_with(NoiseReduction::default).detail = Some(f64::from(det)); }
        delta.record(r, false);
    }) {
        recipe.noise_reduction = None;
        delta.commit = true;
    }

    // 4b. Moiré & Purple Fringe (independent Reset, hidden on monochrome sensors)
    if !st.extra.is_monochrome_sensor {
        let mf_mod = recipe.moire.is_some_and(|m| !m.is_default())
            || recipe.purple_fringe.is_some_and(|pf| !pf.is_identity());
        if widgets::collapsible_section_reset(ui, p, "adv-det-mf", "Moiré & Purple Fringe", false, mf_mod, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            let mut moi = recipe.moire.and_then(|m| m.amount).unwrap_or(0.0) as f32;
            let r = widgets::precision_slider(ui, p, "adv-det-moire", "Moiré", &mut moi, 0.0..=100.0, 0.0, 0, "");
            if r.changed { recipe.moire.get_or_insert_with(Moire::default).amount = Some(f64::from(moi)); }
            delta.record(r, false);

            let mut pf = recipe.purple_fringe.map_or(0.0, |v| v.amount) as f32;
            let r = widgets::precision_slider(ui, p, "adv-det-pf", "Purple Fringe", &mut pf, 0.0..=100.0, 0.0, 0, "");
            if r.changed { recipe.purple_fringe.get_or_insert_with(PurpleFringe::default).amount = f64::from(pf); }
            delta.record(r, false);
        }) {
            recipe.moire = None;
            recipe.purple_fringe = None;
            delta.commit = true;
        }
    }

    // 5. VignetteFull (all 6 fields)
    let vig_mod = recipe.vignette_full().is_some_and(|v| !v.is_default());
    if widgets::collapsible_section_reset(ui, p, "adv-det-vig", "Vignette", false, vig_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        let mut vf = recipe.vignette_full().unwrap_or_default();
        let mut changed = false;

        for (id, lbl, val, range, def) in [
            ("adv-vf-amt", "Amount", &mut vf.amount, -100.0..=100.0, 0.0),
            ("adv-vf-mid", "Midpoint", &mut vf.midpoint, 0.0..=100.0, 50.0),
            ("adv-vf-rnd", "Roundness", &mut vf.roundness, -100.0..=100.0, 0.0),
            ("adv-vf-fth", "Feather", &mut vf.feather, 0.0..=100.0, 50.0),
            ("adv-vf-cx", "Center X", &mut vf.center_x, -100.0..=100.0, 0.0),
            ("adv-vf-cy", "Center Y", &mut vf.center_y, -100.0..=100.0, 0.0),
        ] {
            let mut v = *val as f32;
            let r = widgets::precision_slider(ui, p, id, lbl, &mut v, range, def, 0, "");
            if r.changed {
                *val = f64::from(v);
                changed = true;
            }
            delta.record(r, false);
        }
        if changed {
            recipe.set_vignette_full(Some(vf));
        }
    }) {
        recipe.set_vignette_full(None);
        delta.commit = true;
    }

    // 6. BurnEdges (All Linked | Per Edge: Left, Right, Top, Bottom)
    let burn_mod = recipe.burn_edges.is_some_and(|b| !b.is_identity());
    if widgets::collapsible_section_reset(ui, p, "adv-det-burn", "Burn Edges", false, burn_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 5.0;
        compact_segmented_row(
            ui,
            p,
            "adv-burn-mode-seg",
            &mut st.burn_edges_tab,
            &[
                (BurnEdgesTab::All, "All", "Burn all 4 edges simultaneously"),
                (BurnEdgesTab::PerEdge, "Per Edge", "Adjust Left, Right, Top, and Bottom edges independently"),
            ],
        );

        let cur_be = recipe.burn_edges.unwrap_or_default();
        match st.burn_edges_tab {
            BurnEdgesTab::All => {
                let mut amt = ((cur_be.left.strength + cur_be.right.strength + cur_be.top.strength + cur_be.bottom.strength)
                    * 0.25) as f32;
                let r_amt = widgets::precision_slider(ui, p, "adv-be-all-amt", "Amount", &mut amt, 0.0..=100.0, 0.0, 0, "");
                if r_amt.changed {
                    let be = recipe.burn_edges.get_or_insert_with(BurnEdges::default);
                    let v = f64::from(amt);
                    be.left.strength = v;
                    be.right.strength = v;
                    be.top.strength = v;
                    be.bottom.strength = v;
                }
                delta.record(r_amt, false);

                let mut sz = ((cur_be.left.size + cur_be.right.size + cur_be.top.size + cur_be.bottom.size) * 0.25) as f32;
                let r_sz = widgets::precision_slider(ui, p, "adv-be-all-sz", "Size", &mut sz, 0.0..=100.0, 50.0, 0, "");
                if r_sz.changed {
                    let be = recipe.burn_edges.get_or_insert_with(BurnEdges::default);
                    let v = f64::from(sz);
                    be.left.size = v;
                    be.right.size = v;
                    be.top.size = v;
                    be.bottom.size = v;
                }
                delta.record(r_sz, false);

                let mut fth = ((cur_be.left.transition
                    + cur_be.right.transition
                    + cur_be.top.transition
                    + cur_be.bottom.transition)
                    * 0.25) as f32;
                let r_fth = widgets::precision_slider(ui, p, "adv-be-all-fth", "Feather", &mut fth, 0.0..=100.0, 50.0, 0, "");
                if r_fth.changed {
                    let be = recipe.burn_edges.get_or_insert_with(BurnEdges::default);
                    let v = f64::from(fth);
                    be.left.transition = v;
                    be.right.transition = v;
                    be.top.transition = v;
                    be.bottom.transition = v;
                }
                delta.record(r_fth, false);
            }
            BurnEdgesTab::PerEdge => {
                let edge_id = ui.make_persistent_id("adv-burn-edge-choice");
                let mut edge_idx: usize = ui.ctx().data(|d| d.get_temp(edge_id)).unwrap_or(0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for (i, lbl) in ["Left", "Right", "Top", "Bottom"].iter().enumerate() {
                        if compact_pill(ui, p, None, lbl, edge_idx == i).clicked() {
                            edge_idx = i;
                            ui.ctx().data_mut(|d| d.insert_temp(edge_id, edge_idx));
                        }
                    }
                });
                let cur_edge = match edge_idx {
                    1 => cur_be.right,
                    2 => cur_be.top,
                    3 => cur_be.bottom,
                    _ => cur_be.left,
                };
                let mut st_v = cur_edge.strength as f32;
                let r = widgets::precision_slider(ui, p, ("adv-be-s", edge_idx), "Amount", &mut st_v, 0.0..=100.0, 0.0, 0, "");
                if r.changed {
                    let be = recipe.burn_edges.get_or_insert_with(BurnEdges::default);
                    let edge = match edge_idx {
                        1 => &mut be.right,
                        2 => &mut be.top,
                        3 => &mut be.bottom,
                        _ => &mut be.left,
                    };
                    edge.strength = f64::from(st_v);
                }
                delta.record(r, false);

                let mut sz_v = cur_edge.size as f32;
                let r = widgets::precision_slider(ui, p, ("adv-be-sz", edge_idx), "Size", &mut sz_v, 0.0..=100.0, 50.0, 0, "");
                if r.changed {
                    let be = recipe.burn_edges.get_or_insert_with(BurnEdges::default);
                    let edge = match edge_idx {
                        1 => &mut be.right,
                        2 => &mut be.top,
                        3 => &mut be.bottom,
                        _ => &mut be.left,
                    };
                    edge.size = f64::from(sz_v);
                }
                delta.record(r, false);

                let mut tr_v = cur_edge.transition as f32;
                let r = widgets::precision_slider(ui, p, ("adv-be-tr", edge_idx), "Feather", &mut tr_v, 0.0..=100.0, 50.0, 0, "");
                if r.changed {
                    let be = recipe.burn_edges.get_or_insert_with(BurnEdges::default);
                    let edge = match edge_idx {
                        1 => &mut be.right,
                        2 => &mut be.top,
                        3 => &mut be.bottom,
                        _ => &mut be.left,
                    };
                    edge.transition = f64::from(tr_v);
                }
                delta.record(r, false);
            }
        }

        if recipe.burn_edges.is_some_and(|b| b.is_identity()) {
            recipe.burn_edges = None;
        }
    }) {
        recipe.burn_edges = None;
        delta.commit = true;
    }

    // 7. GrainFull (4 Styles: Fine / Soft / Harsh / Film + Amount, Granularity, Hardness)
    let gr_mod = recipe.grain_full().is_some_and(|g| !g.is_default());
    if widgets::collapsible_section_reset(ui, p, "adv-det-grain", "Film Grain", false, gr_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        let mut gf = recipe.grain_full().unwrap_or_default();
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for k in [GrainKind::Fine, GrainKind::Soft, GrainKind::Harsh, GrainKind::Film] {
                if compact_pill(ui, p, None, grain_kind_label(k), gf.kind == k).clicked() {
                    gf.kind = k;
                    changed = true;
                    delta.commit = true;
                }
            }
        });

        let mut amt = gf.amount as f32;
        let r = widgets::precision_slider(ui, p, "adv-gf-amt", "Amount", &mut amt, 0.0..=100.0, 0.0, 0, "");
        if r.changed { gf.amount = f64::from(amt); changed = true; }
        delta.record(r, false);

        let mut gran = gf.granularity as f32;
        let r = widgets::precision_slider(ui, p, "adv-gf-gran", "Granularity", &mut gran, 0.0..=100.0, 50.0, 0, "");
        if r.changed { gf.granularity = f64::from(gran); changed = true; }
        delta.record(r, false);

        if gf.kind == GrainKind::Film {
            let mut hard = gf.hardness as f32;
            let r = widgets::precision_slider(ui, p, "adv-gf-hard", "Hardness", &mut hard, -100.0..=100.0, 0.0, 0, "");
            if r.changed { gf.hardness = f64::from(hard); changed = true; }
            delta.record(r, false);
        }

        if changed {
            recipe.set_grain_full(Some(gf));
        }
    }) {
        recipe.set_grain_full(None);
        delta.commit = true;
    }
}

// ============================================================================
// 3. 6-Section Easy Mode (Customize Controls + "In use" Auto-Reveal + "In Advanced" Banner)
// ============================================================================

/// Returns true when any control owned by `section` is non-default in `recipe` / `portrait`.
pub fn easy_section_in_use(section: EasySection, recipe: &EditRecipe, portrait: &PortraitSliders) -> bool {
    match section {
        EasySection::Light => {
            recipe.exposure.is_some_and(|e| {
                e.exposure.abs() > 1e-5 || e.contrast.abs() > 1e-5 || e.brightness.abs() > 1e-5
            }) || recipe.high_dynamic_range.is_some_and(|h| !h.is_identity())
        }
        EasySection::Color => {
            recipe.white_balance.is_some_and(|w| !w.is_identity())
                || recipe.exposure.is_some_and(|e| e.saturation.abs() > 1e-5)
                || recipe.black_and_white.is_some_and(|b| b.enabled)
        }
        EasySection::Portrait => {
            *portrait != PortraitSliders::default() || recipe.smoothing.is_some_and(|s| !s.is_identity())
        }
        EasySection::Effects => {
            recipe.clarity.is_some_and(|c| !c.is_identity())
                || recipe.dehaze.is_some_and(|d| !d.is_identity())
                || recipe.vignette.is_some_and(|v| !v.is_identity())
                || recipe.grain.is_some_and(|g| !g.is_identity())
        }
        EasySection::Crop => recipe.geometry.is_some_and(|g| !g.is_default()),
        EasySection::Presets => {
            recipe.luts.as_ref().is_some_and(|l| !l.is_empty())
                || recipe.look_match.as_ref().is_some_and(|m| !m.is_identity())
        }
    }
}

/// Lists human-readable names of active Advanced-only tools not directly exposed in Easy Mode.
pub fn advanced_only_tools_in_use(recipe: &EditRecipe) -> Vec<&'static str> {
    let mut active = Vec::new();
    if recipe.curves_all().is_some_and(|c| !c.is_identity()) {
        active.push("Curves");
    }
    if recipe.levels.is_some_and(|l| !l.is_identity()) {
        active.push("Levels");
    }
    if recipe.color_balance.is_some_and(|c| !c.is_identity()) {
        active.push("Color Balance");
    }
    if recipe.color_editor.as_ref().is_some_and(|c| !c.is_identity()) {
        active.push("Color Editor");
    }
    if recipe.luts.as_ref().is_some_and(|l| l.len() > 1) {
        active.push("Multi-LUT Stack");
    }
    if recipe.keystone.is_some_and(|k| !k.is_default()) {
        active.push("Keystone");
    }
    if recipe.lens.is_some_and(|l| !l.is_default()) {
        active.push("Lens Correction");
    }
    if !recipe.effective_mask_layers().is_empty() {
        active.push("Layers");
    }
    if recipe.adaptive_tone.is_some_and(|a| !a.is_identity()) {
        active.push("Adaptive Tone");
    }
    if recipe.burn_edges.is_some_and(|b| !b.is_identity()) {
        active.push("Burn Edges");
    }
    if recipe.sharpening.is_some_and(|s| !s.is_default()) {
        active.push("Sharpening");
    }
    if recipe.noise_reduction.is_some_and(|n| !n.is_default()) {
        active.push("Noise Reduction");
    }
    active
}

/// Renders the 6-Section Easy Mode (`Light`, `Color`, `Portrait`, `Effects`, `Crop`, `Presets`)
/// with Customize Controls popover, automatic `"In use"` reveal for hidden modified sections,
/// and the *"In Advanced: …"* summary banner with a *"Show in Advanced"* switch button.
#[allow(clippy::too_many_arguments)]
pub(crate) fn show_easy_mode_6(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    out: &mut Output,
) {
    // Top Easy Customize Controls row
    ui.horizontal(|ui| {
        ui.label(RichText::new("Easy Develop").font(FontId::new(11.5, semibold())).color(p.secondary));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if compact_pill(ui, p, Some(Icon::Wrench), "Customize Controls", st.easy_customize_open).clicked() {
                st.easy_customize_open = !st.easy_customize_open;
            }
        });
    });

    if st.easy_customize_open {
        ui.add_space(4.0);
        egui::Frame::NONE
            .fill(p.surface_elevated)
            .stroke(Stroke::new(1.0, p.hairline))
            .corner_radius(CornerRadius::same(7))
            .inner_margin(Margin::same(8))
            .show(ui, |ui| {
                ui.label(RichText::new("Visible Sections (hidden sections still reveal when In use)").size(10.5).color(p.secondary));
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                    for sec in EasySection::ALL {
                        let mut shown = !st.hidden_easy_sections.contains(&sec);
                        if ui.checkbox(&mut shown, easy_section_label(sec)).changed() {
                            if shown {
                                st.hidden_easy_sections.remove(&sec);
                            } else {
                                st.hidden_easy_sections.insert(sec);
                            }
                        }
                    }
                });
            });
    }

    // "In Advanced: ..." summary banner when Advanced-only tools are active
    let adv_tools = advanced_only_tools_in_use(recipe);
    if !adv_tools.is_empty() {
        ui.add_space(6.0);
        egui::Frame::NONE
            .fill(opaque_tint(p, p.accent, if p.dark { 0.14 } else { 0.09 }))
            .stroke(Stroke::new(1.0, opaque_tint(p, p.accent, 0.38)))
            .corner_radius(CornerRadius::same(7))
            .inner_margin(Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("In Advanced: {}", adv_tools.join(", ")))
                            .size(11.0)
                            .color(p.text),
                    )
                    .wrap(),
                );
                ui.add_space(4.0);
                if compact_pill(ui, p, Some(Icon::Sliders), "Show in Advanced", true).clicked() {
                    if let Some(&first_tool) = adv_tools.first() {
                        st.advanced_tab = match first_tool {
                            "Color Balance" | "Color Editor" => AdvancedEditTab::Color,
                            "Multi-LUT Stack" => AdvancedEditTab::Looks,
                            "Keystone" | "Lens Correction" => AdvancedEditTab::CropOptics,
                            "Sharpening" | "Noise Reduction" => AdvancedEditTab::Detail,
                            _ => AdvancedEditTab::Tone,
                        };
                    }
                    if adv_tools.contains(&"Layers") {
                        st.layers_open = true;
                    }
                    st.edit_mode = EditMode::Advanced;
                }
            });
    }

    ui.add_space(4.0);

    for section in EasySection::ALL {
        if section == EasySection::Color && st.extra.is_monochrome_sensor {
            continue;
        }
        let in_use = easy_section_in_use(section, recipe, &st.extra.portrait_sliders);
        let is_hidden = st.hidden_easy_sections.contains(&section);
        if is_hidden && !in_use {
            continue;
        }
        let revealed_in_use = is_hidden && in_use;
        let title = if revealed_in_use {
            format!("{} · In use", easy_section_label(section))
        } else {
            easy_section_label(section).to_owned()
        };

        let reset_clicked = widgets::collapsible_section_reset(
            ui,
            p,
            ("easy6-sec", section as u8),
            &title,
            true,
            in_use,
            |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                if revealed_in_use {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("In use")
                                .font(FontId::new(10.0, semibold()))
                                .color(p.accent),
                        );
                        if compact_pill(ui, p, None, "Keep in Easy", false).clicked() {
                            st.hidden_easy_sections.remove(&section);
                        }
                    });
                }

                match section {
                    EasySection::Light => {
                        if compact_pill(ui, p, Some(Icon::Sparkles), "Auto Light", false).clicked() {
                            out.actions.push(Action::AutoLight);
                        }
                        let mut ev = recipe.exposure.map_or(0.0, |e| e.exposure) as f32;
                        let r = widgets::precision_slider(ui, p, "e6-exp", "Exposure", &mut ev, -4.0..=4.0, 0.0, 2, " EV");
                        if r.changed { recipe.exposure.get_or_insert_with(Exposure::default).exposure = f64::from(ev); }
                        delta.record(r, false);

                        let mut con = recipe.exposure.map_or(0.0, |e| e.contrast) as f32;
                        let r = widgets::precision_slider(ui, p, "e6-con", "Contrast", &mut con, -100.0..=100.0, 0.0, 0, "");
                        if r.changed { recipe.exposure.get_or_insert_with(Exposure::default).contrast = f64::from(con); }
                        delta.record(r, false);

                        // Negated Highlights binding: UI -100 (left) = recover/darken (+100 recipe), UI +100 (right) = brighten (-100 recipe)
                        let mut hl = ui_highlights_from_recipe(
                            recipe.high_dynamic_range.map_or(0.0, |h| h.highlights),
                        );
                        let r = widgets::precision_slider(ui, p, "e6-hl", "Highlights", &mut hl, -100.0..=100.0, 0.0, 0, "");
                        if r.changed {
                            recipe.high_dynamic_range.get_or_insert_with(HighDynamicRange::default).highlights =
                                recipe_highlights_from_ui(hl);
                        }
                        delta.record(r, false);

                        let mut sh = recipe.high_dynamic_range.map_or(0.0, |h| h.shadows) as f32;
                        let r = widgets::precision_slider(ui, p, "e6-sh", "Shadows", &mut sh, -100.0..=100.0, 0.0, 0, "");
                        if r.changed { recipe.high_dynamic_range.get_or_insert_with(HighDynamicRange::default).shadows = f64::from(sh); }
                        delta.record(r, false);
                    }
                    EasySection::Color => {
                        let (as_shot_k, as_shot_tint) = st.extra.as_shot_wb.unwrap_or((6500.0, 0.0));
                        let as_shot_k_f32 = (as_shot_k as f32).clamp(2000.0, 15000.0);
                        let as_shot_tint_f32 = (as_shot_tint as f32).clamp(-150.0, 150.0);
                        let wb_modified = recipe.white_balance.is_some_and(|w| !w.is_identity());

                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                            if compact_pill(ui, p, Some(Icon::Sparkles), "Auto WB", false).clicked() {
                                out.actions.push(Action::AutoWhiteBalance);
                            }
                            if wb_modified && compact_pill(ui, p, None, "As Shot", false).clicked() {
                                recipe.white_balance = None;
                                delta.commit = true;
                            }
                        });

                        let mut temp = recipe
                            .white_balance
                            .and_then(|w| w.temperature)
                            .map_or(as_shot_k_f32, |k| (k as f32).clamp(2000.0, 15000.0));
                        let r_temp = widgets::edit_slider_v2(
                            ui,
                            p,
                            "e6-temp",
                            "Warmth",
                            &mut temp,
                            2000.0..=15000.0,
                            as_shot_k_f32,
                            0,
                            " K",
                            SliderGradient::Kelvin,
                            SliderScale::Mired,
                        );
                        if r_temp.changed {
                            if (temp - as_shot_k_f32).abs() < 0.5
                                && recipe.white_balance.and_then(|w| w.tint).is_none()
                            {
                                recipe.white_balance = None;
                            } else {
                                recipe.white_balance.get_or_insert_with(WhiteBalance::default).temperature =
                                    Some(f64::from(temp));
                            }
                        }
                        delta.record(r_temp, true);

                        let mut tint = recipe
                            .white_balance
                            .and_then(|w| w.tint)
                            .map_or(as_shot_tint_f32, |t| (t as f32).clamp(-150.0, 150.0));
                        let r_tint = widgets::precision_slider_gradient(
                            ui,
                            p,
                            "e6-tint",
                            "Tint",
                            &mut tint,
                            -150.0..=150.0,
                            as_shot_tint_f32,
                            0,
                            "",
                            SliderGradient::Tint,
                        );
                        if r_tint.changed {
                            if (tint - as_shot_tint_f32).abs() < 0.25
                                && recipe.white_balance.and_then(|w| w.temperature).is_none()
                            {
                                recipe.white_balance = None;
                            } else {
                                recipe.white_balance.get_or_insert_with(WhiteBalance::default).tint =
                                    Some(f64::from(tint));
                            }
                        }
                        delta.record(r_tint, true);

                        let mut sat = recipe.exposure.map_or(0.0, |e| e.saturation) as f32;
                        let r = widgets::precision_slider(ui, p, "e6-sat", "Saturation", &mut sat, -100.0..=100.0, 0.0, 0, "");
                        if r.changed { recipe.exposure.get_or_insert_with(Exposure::default).saturation = f64::from(sat); }
                        delta.record(r, false);

                        let mut bw = recipe.black_and_white.is_some_and(|b| b.enabled);
                        if ui.checkbox(&mut bw, "Black & White").changed() {
                            recipe.black_and_white.get_or_insert_with(BlackAndWhite::default).enabled = bw;
                            delta.commit = true;
                        }
                    }
                    EasySection::Portrait => {
                        let face_idx = st.selected_face_idx;
                        let ps = &mut st.extra.portrait_sliders;
                        let mut sm = ps.skin_smoothing as f32;
                        let r = widgets::precision_slider(ui, p, "e6-prt-sm", "Skin Smoothing", &mut sm, 0.0..=100.0, 0.0, 0, "");
                        if r.changed || r.stopped {
                            ps.skin_smoothing = f64::from(sm);
                            out.actions.push(Action::SetPortraitSlidersForFace {
                                sliders: *ps,
                                face_idx,
                                commit: r.stopped,
                            });
                        }
                        let mut ev = ps.skin_evenness as f32;
                        let r = widgets::precision_slider(ui, p, "e6-prt-ev", "Skin Evenness", &mut ev, 0.0..=100.0, 0.0, 0, "");
                        if r.changed || r.stopped {
                            ps.skin_evenness = f64::from(ev);
                            out.actions.push(Action::SetPortraitSlidersForFace {
                                sliders: *ps,
                                face_idx,
                                commit: r.stopped,
                            });
                        }
                        let mut eb = ps.eye_brightness as f32;
                        let r = widgets::precision_slider(ui, p, "e6-prt-eb", "Eye Brilliance", &mut eb, 0.0..=100.0, 0.0, 0, "");
                        if r.changed || r.stopped {
                            ps.eye_brightness = f64::from(eb);
                            out.actions.push(Action::SetPortraitSlidersForFace {
                                sliders: *ps,
                                face_idx,
                                commit: r.stopped,
                            });
                        }
                    }
                    EasySection::Effects => {
                        let mut cla = recipe.clarity.map_or(0.0, |c| c.amount) as f32;
                        let r = widgets::precision_slider(ui, p, "e6-cla", "Clarity", &mut cla, -100.0..=100.0, 0.0, 0, "");
                        if r.changed { recipe.clarity.get_or_insert_with(Clarity::default).amount = f64::from(cla); }
                        delta.record(r, false);

                        let mut dh = recipe.dehaze.map_or(0.0, |d| d.amount) as f32;
                        let r = widgets::precision_slider(ui, p, "e6-dh", "Dehaze", &mut dh, -100.0..=100.0, 0.0, 0, "");
                        if r.changed { recipe.dehaze.get_or_insert_with(Dehaze::default).amount = f64::from(dh); }
                        delta.record(r, false);

                        let mut vig = recipe.vignette.map_or(0.0, |v| v.amount) as f32;
                        let r = widgets::precision_slider(ui, p, "e6-vig", "Vignette", &mut vig, -100.0..=100.0, 0.0, 0, "");
                        if r.changed { recipe.vignette.get_or_insert_with(Default::default).amount = f64::from(vig); }
                        delta.record(r, false);

                        let mut gr = recipe.grain.map_or(0.0, |g| g.amount) as f32;
                        let r = widgets::precision_slider(ui, p, "e6-gr", "Grain", &mut gr, 0.0..=100.0, 0.0, 0, "");
                        if r.changed { recipe.grain.get_or_insert_with(Default::default).amount = f64::from(gr); }
                        delta.record(r, false);
                    }
                    EasySection::Crop => {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                            let crop_on = st.overlay_tool == OverlayTool::Crop;
                            if compact_pill(ui, p, Some(Icon::Crop), "Crop (C)", crop_on).clicked() {
                                let next = if crop_on { OverlayTool::None } else { OverlayTool::Crop };
                                st.overlay_tool = next;
                                out.actions.push(Action::SetOverlayTool(next));
                                out.actions.push(Action::SetCropEditing(next == OverlayTool::Crop));
                            }
                            if compact_pill(ui, p, Some(Icon::Sparkles), "Auto", false).clicked() {
                                out.actions.push(Action::AutoStraighten);
                            }
                            if compact_pill(ui, p, None, "↻ 90°", false).clicked() {
                                let g = recipe.geometry.get_or_insert_with(Default::default);
                                g.quarter_turns = (g.quarter_turns + 1).rem_euclid(4);
                                delta.commit = true;
                            }
                        });
                        let mut ang = recipe.geometry.map_or(0.0, |g| g.angle) as f32;
                        let r = widgets::precision_slider(ui, p, "e6-angle", "Straighten", &mut ang, -45.0..=45.0, 0.0, 1, "°");
                        if r.changed { recipe.geometry.get_or_insert_with(Default::default).angle = f64::from(ang); }
                        if r.dragging { st.straighten_dragging = true; }
                        delta.record(r, false);
                    }
                    EasySection::Presets => {
                        let is_video = f.selected_item.is_some_and(|it| it.kind == MediaKind::Video);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                            if !is_video && compact_pill(ui, p, Some(Icon::Sparkles), "Match Look…", false).clicked() {
                                out.actions.push(Action::PickLookMatchReferenceImage);
                            }
                            if compact_pill(ui, p, Some(Icon::Film), "Load LUT…", false).clicked() {
                                out.actions.push(Action::PickLutFile { slot_idx: 0 });
                            }
                        });
                        if !f.styles.is_empty() {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                                for style in f.styles.iter().take(6) {
                                    if compact_pill(ui, p, None, &style.name, false).clicked() {
                                        out.actions.push(Action::ApplyStyle(style.id.clone()));
                                    }
                                }
                            });
                        }
                        if !is_video {
                            ui.add_space(3.0);
                            ui.label(RichText::new("Black & White Presets").size(10.5).color(p.secondary));
                            show_monochrome_styles_grid(ui, p, st, recipe, delta, out, 3);
                            ui.add_space(3.0);
                            ui.label(RichText::new("Darkroom Toning").size(10.5).color(p.secondary));
                            show_darkroom_toning_swatches(ui, p, st, recipe, delta, out);
                        }
                    }
                }
            },
        );

        if reset_clicked {
            match section {
                EasySection::Light => {
                    if let Some(e) = recipe.exposure.as_mut() {
                        e.exposure = 0.0;
                        e.contrast = 0.0;
                        e.brightness = 0.0;
                        if e.is_identity() { recipe.exposure = None; }
                    }
                    recipe.high_dynamic_range = None;
                }
                EasySection::Color => {
                    recipe.white_balance = None;
                    if let Some(e) = recipe.exposure.as_mut() {
                        e.saturation = 0.0;
                        if e.is_identity() { recipe.exposure = None; }
                    }
                    if let Some(bw) = recipe.black_and_white.as_mut() {
                        bw.enabled = false;
                        if bw.is_default() { recipe.black_and_white = None; }
                    }
                }
                EasySection::Portrait => {
                    st.extra.portrait_sliders = PortraitSliders::default();
                    recipe.smoothing = None;
                    out.actions.push(Action::SetPortraitSlidersForFace {
                        sliders: PortraitSliders::default(),
                        face_idx: st.selected_face_idx,
                        commit: true,
                    });
                }
                EasySection::Effects => {
                    recipe.clarity = None;
                    recipe.dehaze = None;
                    recipe.set_vignette_full(None);
                    recipe.set_grain_full(None);
                }
                EasySection::Crop => {
                    recipe.geometry = None;
                }
                EasySection::Presets => {
                    recipe.luts = None;
                    recipe.look_match = None;
                }
            }
            delta.commit = true;
        }
    }
}

// ============================================================================
// 4. MultiSelectionInspectorView (Fanned 3-Thumb Stack, Tri-State Labels,
//    Shared vs Partial Batch Tags, Min–Max Ranges, Sync & Selective Paste)
// ============================================================================

/// Renders the Finder/Swift-parity Multi-Selection Info Inspector when `f.selected_count > 1`.
pub fn show_multi_selection_inspector(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;
    let items: &[SessionItem] = if !f.selected_items.is_empty() {
        f.selected_items
    } else if let Some(it) = f.selected_item {
        std::slice::from_ref(it)
    } else {
        &[]
    };

    // 1. Fanned 3-Thumbnail Stack (-4°, 0°, +4° with live textures)
    paint_fanned_thumbnail_stack(ui, p, items, f);
    ui.add_space(6.0);

    // Headline + kind breakdown
    ui.label(
        RichText::new(f.tr.count("inspector-multi-selected", f.selected_count))
            .font(FontId::new(14.0, semibold()))
            .color(p.text),
    );
    let mut raw_n = 0usize;
    let mut img_n = 0usize;
    let mut vid_n = 0usize;
    let mut min_stars: Option<u8> = None;
    let mut max_stars: Option<u8> = None;
    let mut first_rating: Option<u8> = None;
    let mut all_same_rating = !items.is_empty();
    let mut first_label: Option<Option<String>> = None;
    let mut all_same_label = !items.is_empty();
    let mut present_labels: BTreeSet<String> = BTreeSet::new();
    let mut cameras: BTreeSet<String> = BTreeSet::new();
    let mut min_date: Option<f64> = None;
    let mut max_date: Option<f64> = None;
    let mut rejected_n = 0usize;
    let mut binned_n = 0usize;

    for (idx, it) in items.iter().enumerate() {
        match it.kind {
            MediaKind::Raw => raw_n += 1,
            MediaKind::Image => img_n += 1,
            MediaKind::Video => vid_n += 1,
            MediaKind::Sidecar => {}
        }
        let s = it.rating.unwrap_or(0);
        min_stars = Some(min_stars.map_or(s, |m| m.min(s)));
        max_stars = Some(max_stars.map_or(s, |m| m.max(s)));
        if idx == 0 {
            first_rating = Some(s);
        } else if first_rating != Some(s) {
            all_same_rating = false;
        }
        let lbl = it.label.as_deref().map(|l| l.trim().to_ascii_lowercase()).filter(|l| !l.is_empty());
        if let Some(ref l) = lbl {
            present_labels.insert(l.clone());
        }
        if idx == 0 {
            first_label = Some(lbl);
        } else if first_label.as_ref() != Some(&lbl) {
            all_same_label = false;
        }
        if it.is_rejected {
            rejected_n += 1;
        }
        if it.is_binned {
            binned_n += 1;
        }
        if let Some(cam) = it.camera_model.as_deref().filter(|c| !c.trim().is_empty()) {
            cameras.insert(cam.trim().to_owned());
        }
        if let Some(ts) = it.modified_secs {
            min_date = Some(min_date.map_or(ts, |m| m.min(ts)));
            max_date = Some(max_date.map_or(ts, |m| m.max(ts)));
        }
    }

    let mut kind_parts = Vec::new();
    if raw_n > 0 { kind_parts.push(format!("{raw_n} RAW")); }
    if img_n > 0 { kind_parts.push(format!("{img_n} Photos")); }
    if vid_n > 0 { kind_parts.push(format!("{vid_n} Videos")); }
    kind_parts.push(crate::chrome::format_size(f.selected_total_bytes));
    ui.label(RichText::new(kind_parts.join(" · ")).size(11.5).color(p.secondary));

    ui.add_space(8.0);

    // 2. Rating (0★ clear button + star bar + mixed indicator) & Tri-State Color Label Picker
    let uniform_stars = if all_same_rating { first_rating.unwrap_or(0) } else { 0 };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let zero_active = all_same_rating && uniform_stars == 0 && !items.is_empty();
        if compact_pill(ui, p, None, "0★", zero_active)
            .on_hover_text("Clear rating on all selected items")
            .clicked()
        {
            out.actions.push(Action::SetRating(0));
        }
        if let Some(new_r) = widgets::star_rating_bar(ui, p, uniform_stars, 15.0) {
            out.actions.push(Action::SetRating(new_r));
        }
    });
    if !all_same_rating && !items.is_empty() {
        let range_label = match (min_stars, max_stars) {
            (Some(lo), Some(hi)) if lo != hi => format!("Mixed ratings ({lo}–{hi}★)"),
            _ => "Mixed ratings".to_owned(),
        };
        ui.label(RichText::new(range_label).size(10.5).color(p.tertiary));
    }

    ui.add_space(6.0);
    let uniform_label = if all_same_label { first_label.as_ref().map(|o| o.as_deref()) } else { None };
    if let Some(next_lbl) = tristate_color_label_picker(ui, p, uniform_label, &present_labels) {
        out.actions.push(Action::SetColorLabel(next_lbl.map(str::to_owned)));
    }

    ui.add_space(8.0);

    // 3. Shared (solid) vs Partial (n/m outlined — click applies to all!) Batch Tag Chips
    //    STRICT INVARIANT: Uses `st.extra.multi_tag_counts` (never `f.sidebar_data.tags`).
    widgets::collapsible_section(ui, p, "multi-tags-sec", "Batch Tags", true, None, |ui| {
        let total = f.selected_count.max(items.len()).max(1);
        let resolved_counts: Vec<(&str, usize)> = if !st.extra.multi_tag_counts.is_empty() {
            st.extra
                .multi_tag_counts
                .iter()
                .filter(|(t, c)| *c > 0 && !t.trim().is_empty())
                .map(|(t, c)| (t.as_str(), *c))
                .collect()
        } else {
            let mut fallback: BTreeMap<&str, usize> = BTreeMap::new();
            for t in f.selected_tags {
                if !t.trim().is_empty() {
                    *fallback.entry(t.as_str()).or_insert(0) += 1;
                }
            }
            fallback.into_iter().collect()
        };

        let shared_tags: Vec<(&str, usize)> = resolved_counts
            .iter()
            .copied()
            .filter(|&(_, cnt)| cnt >= total)
            .collect();
        let partial_tags: Vec<(&str, usize)> = resolved_counts
            .iter()
            .copied()
            .filter(|&(_, cnt)| cnt > 0 && cnt < total)
            .collect();

        if !shared_tags.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
                for (tag, _) in shared_tags {
                    if widgets::filter_chip(ui, p, tag) {
                        out.actions.push(Action::RemoveTag(tag.to_owned()));
                    }
                }
            });
            ui.add_space(4.0);
        }

        if !partial_tags.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                for (tag, cnt) in partial_tags {
                    let lbl = format!("{tag} ({cnt}/{total})");
                    if outlined_partial_tag_chip(ui, p, &lbl).clicked() {
                        out.actions.push(Action::AddTag(tag.to_owned()));
                    }
                }
            });
            ui.add_space(4.0);
        }

        ui.horizontal(|ui| {
            let te = ui.add(
                egui::TextEdit::singleline(&mut st.new_tag_text)
                    .id_salt("multi-add-tag-input")
                    .hint_text("Add tag to all selected…")
                    .desired_width((ui.available_width() - 48.0).max(60.0)),
            );
            let enter = te.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (enter || compact_pill(ui, p, Some(Icon::Plus), "", false).clicked())
                && !st.new_tag_text.trim().is_empty()
            {
                out.actions.push(Action::AddTag(st.new_tag_text.trim().to_owned()));
                st.new_tag_text.clear();
            }
        });
    });

    // 4. Min–Max Capture / EXIF Summary & Camera List (`st.extra.multi_exif_summary` preferred)
    widgets::collapsible_section(ui, p, "multi-exif-range-sec", "Summary & Ranges", true, None, |ui| {
        egui::Grid::new("multi-exif-range-grid").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
            let row = |ui: &mut Ui, key: &str, val: &str, mono: bool| {
                ui.label(RichText::new(key).size(11.0).color(p.secondary));
                let rt = if mono {
                    RichText::new(val).font(FontId::new(11.0, FontFamily::Monospace)).color(p.text)
                } else {
                    RichText::new(val).size(11.0).color(p.text)
                };
                ui.add(egui::Label::new(rt).wrap());
                ui.end_row();
            };

            if let Some(ref summary) = st.extra.multi_exif_summary {
                if let Some(dr) = summary.date_range.as_ref().filter(|s| !s.is_empty()) {
                    row(ui, "Date", dr, true);
                } else if let (Some(lo), Some(hi)) = (min_date, max_date) {
                    let d0 = crate::chrome::format_day((lo / 86_400.0).floor() as i32);
                    let d1 = crate::chrome::format_day((hi / 86_400.0).floor() as i32);
                    let range_s = if d0 == d1 { d0 } else { format!("{d0} – {d1}") };
                    row(ui, "Date", &range_s, true);
                }
                if !summary.cameras.is_empty() {
                    row(ui, "Cameras", &summary.cameras.join(", "), false);
                } else if !cameras.is_empty() {
                    let cam_list: Vec<&str> = cameras.iter().map(String::as_str).collect();
                    row(ui, "Cameras", &cam_list.join(", "), false);
                }
                if !summary.lenses.is_empty() {
                    row(ui, "Lenses", &summary.lenses.join(", "), false);
                }
                if let Some(focal) = summary.focal_range.as_ref().filter(|s| !s.is_empty()) {
                    row(ui, "Focal Length", focal, true);
                }
                if let Some(ap) = summary.aperture_range.as_ref().filter(|s| !s.is_empty()) {
                    row(ui, "Aperture", ap, true);
                }
                if let Some(sh) = summary.shutter_range.as_ref().filter(|s| !s.is_empty()) {
                    row(ui, "Shutter", sh, true);
                }
                if let Some(iso) = summary.iso_range.as_ref().filter(|s| !s.is_empty()) {
                    row(ui, "ISO", iso, true);
                }
            } else {
                if !cameras.is_empty() {
                    let cam_list: Vec<&str> = cameras.iter().map(String::as_str).collect();
                    row(ui, "Cameras", &cam_list.join(", "), false);
                }
                if let (Some(lo), Some(hi)) = (min_date, max_date) {
                    let d0 = crate::chrome::format_day((lo / 86_400.0).floor() as i32);
                    let d1 = crate::chrome::format_day((hi / 86_400.0).floor() as i32);
                    let range_s = if d0 == d1 { d0 } else { format!("{d0} – {d1}") };
                    row(ui, "Date", &range_s, true);
                }
                if let Some(ex) = f.selected_exif {
                    if let Some(iso) = ex.iso {
                        row(ui, "ISO", &format!("ISO {iso}"), true);
                    }
                    if let Some(ap) = ex.f_number {
                        row(ui, "Aperture", &format!("f/{ap:.1}"), true);
                    }
                    if let Some(sh) = ex.exposure_time_seconds
                        && sh > 0.0
                    {
                        let s_txt = if sh < 1.0 {
                            format!("1/{:.0} s", (1.0 / sh).round())
                        } else {
                            format!("{sh:.1} s")
                        };
                        row(ui, "Shutter", &s_txt, true);
                    }
                }
            }
        });
    });

    ui.add_space(6.0);

    // 5. Sync Edits to Selected, Selective Paste, Reject (with Mixed state) / Bin, Add to Album
    let total_items = items.len().max(f.selected_count);
    let reject_mixed = rejected_n > 0 && rejected_n < items.len();
    let all_rejected = !items.is_empty() && rejected_n == items.len();
    let reject_lbl = if reject_mixed {
        format!("Reject ({rejected_n}/{total_items})")
    } else if all_rejected {
        "Rejected".to_owned()
    } else {
        "Reject".to_owned()
    };

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
        if compact_pill(ui, p, Some(Icon::Sliders), "Sync Edits to Selected", true).clicked() {
            out.actions.push(Action::DevelopSyncToSelected);
        }
        if compact_pill(ui, p, Some(Icon::Paste), "Selective Paste…", false).clicked() {
            st.paste_sheet.open = true;
        }
        let rej_btn = compact_pill(ui, p, Some(Icon::Reject), &reject_lbl, all_rejected || reject_mixed);
        let rej_btn = if reject_mixed {
            rej_btn.on_hover_text("Mixed reject state across selection — click to toggle")
        } else {
            rej_btn
        };
        if rej_btn.clicked() {
            out.actions.push(Action::ToggleReject);
        }
        let bin_lbl = if binned_n == items.len() && !items.is_empty() { "Restore" } else { "Bin" };
        if compact_pill(ui, p, Some(Icon::Trash), bin_lbl, binned_n > 0).clicked() {
            out.actions.push(Action::ToggleBin);
        }
    });

    ui.add_space(6.0);
    let add_album_btn = widgets::toolbar_pill_button(ui, p, Some(Icon::Album), &f.tr.t("ctx-add-to-album"), false);
    Popup::menu(&add_album_btn)
        .id(ui.make_persistent_id("multi-add-album-popup"))
        .style(design::macos_menu_style(p))
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_min_width(168.0);
            if f.sidebar_data.albums.is_empty() {
                ui.label(RichText::new(f.tr.t("filter-no-albums")).size(12.0).color(p.tertiary));
            } else {
                for album in &f.sidebar_data.albums {
                    if ui.button(format!("{} ({})", album.name, album.count)).clicked() {
                        out.actions.push(Action::AddSelectedToAlbum(album.key));
                        ui.close();
                    }
                }
            }
        });
}

fn paint_fanned_thumbnail_stack(ui: &mut Ui, p: &Palette, items: &[SessionItem], f: &Frame<'_>) {
    let w = ui.available_width().max(120.0);
    let h = 92.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter();
    let center = rect.center();
    let card_w = 80.0f32;
    let card_h = 60.0f32;

    // Back-to-front staggered cards: -4° (item 2), +4° (item 1), 0° (item 0)
    let cards: [(usize, f32, Vec2); 3] = [
        (2, -4.0f32.to_radians(), Vec2::new(-16.0, 2.5)),
        (1, 4.0f32.to_radians(), Vec2::new(16.0, 2.5)),
        (0, 0.0, Vec2::ZERO),
    ];

    for (item_idx, angle, offset) in cards {
        if item_idx > 0 && items.len() <= item_idx {
            continue;
        }
        let c = center + offset;
        let (sin_a, cos_a) = angle.sin_cos();
        let hw = card_w * 0.5;
        let hh = card_h * 0.5;
        let corners = [(-hw, -hh), (hw, -hh), (hw, hh), (-hw, hh)];
        let rot = |dx: f32, dy: f32, shift_y: f32| -> Pos2 {
            Pos2::new(c.x + dx * cos_a - dy * sin_a, c.y + dx * sin_a + dy * cos_a + shift_y)
        };

        // Soft drop shadow polygon
        let shadow_pts: Vec<Pos2> = corners.iter().map(|&(dx, dy)| rot(dx, dy, 3.0)).collect();
        painter.add(Shape::convex_polygon(
            shadow_pts,
            Color32::from_black_alpha(if p.dark { 95 } else { 42 }),
            Stroke::NONE,
        ));

        let fill = if p.dark { Color32::from_rgb(0x28, 0x28, 0x2d) } else { Color32::from_rgb(0xe8, 0xe8, 0xee) };
        let card_pts: Vec<Pos2> = corners.iter().map(|&(dx, dy)| rot(dx, dy, 0.0)).collect();
        painter.add(Shape::convex_polygon(card_pts.clone(), fill, Stroke::NONE));

        // Render rotated thumbnail texture on ALL fanned cards when available in `f.filmstrip_thumbs`
        if let Some(item) = items.get(item_idx)
            && let Some(&tex) = f.filmstrip_thumbs.get(&item.key)
        {
            let ihw = (card_w - 4.0) * 0.5;
            let ihh = (card_h - 4.0) * 0.5;
            let card_aspect = (card_w - 4.0) / (card_h - 4.0);
            let (u0, v0, u1, v1) = if let Some(&[tw, th]) = f.filmstrip_thumb_sizes.get(&item.key)
                && tw > 0
                && th > 0
            {
                let tex_aspect = tw as f32 / th as f32;
                if tex_aspect > card_aspect {
                    let frac = card_aspect / tex_aspect;
                    let pad = (1.0 - frac) * 0.5;
                    (pad, 0.0, 1.0 - pad, 1.0)
                } else {
                    let frac = tex_aspect / card_aspect;
                    let pad = (1.0 - frac) * 0.5;
                    (0.0, pad, 1.0, 1.0 - pad)
                }
            } else {
                (0.0, 0.0, 1.0, 1.0)
            };

            let mut mesh = Mesh::with_texture(tex);
            let inner = [
                ((-ihw, -ihh), Pos2::new(u0, v0)),
                ((ihw, -ihh), Pos2::new(u1, v0)),
                ((ihw, ihh), Pos2::new(u1, v1)),
                ((-ihw, ihh), Pos2::new(u0, v1)),
            ];
            for &((dx, dy), uv) in &inner {
                mesh.vertices.push(Vertex { pos: rot(dx, dy, 0.0), uv, color: Color32::WHITE });
            }
            mesh.add_triangle(0, 1, 2);
            mesh.add_triangle(0, 2, 3);
            painter.add(Shape::mesh(mesh));
        }

        // Crisp card frame border above thumbnail
        painter.add(Shape::convex_polygon(
            card_pts,
            Color32::TRANSPARENT,
            Stroke::new(1.0, p.pill_stroke),
        ));
    }

    // Count pill badge at bottom-right of front card
    let badge_text = format!("{}", f.selected_count.max(items.len()));
    let badge_w = (18.0 + (badge_text.len().saturating_sub(1) as f32) * 6.0).max(26.0);
    let badge_rect = Rect::from_center_size(
        Pos2::new(center.x + card_w * 0.45, center.y + card_h * 0.42),
        Vec2::new(badge_w, 18.0),
    );
    painter.rect_filled(badge_rect, CornerRadius::same(9), p.accent);
    painter.text(
        badge_rect.center(),
        Align2::CENTER_CENTER,
        badge_text,
        FontId::new(10.5, semibold()),
        p.on_accent,
    );
}

/// Tri-state color label picker: solid ring + check when uniform, dashed ring when mixed!
fn tristate_color_label_picker(
    ui: &mut Ui,
    p: &Palette,
    uniform: Option<Option<&str>>,
    present: &BTreeSet<String>,
) -> Option<Option<&'static str>> {
    let dot_d = 13.0;
    let cell = 20.0;
    let gap = 3.0;
    let total_w = cell * (COLOR_LABELS.len() as f32) + gap * ((COLOR_LABELS.len() - 1) as f32);
    let (outer_rect, outer_resp) = ui.allocate_exact_size(Vec2::new(total_w, cell), Sense::hover());

    let mut result = None;
    for (i, &name) in COLOR_LABELS.iter().enumerate() {
        let x = outer_rect.left() + (i as f32) * (cell + gap);
        let cell_rect = Rect::from_min_size(Pos2::new(x, outer_rect.top()), Vec2::splat(cell));
        let resp = ui.interact(cell_rect, outer_resp.id.with(("tri_color_lbl", i)), Sense::click());
        let is_uniform = uniform.flatten().is_some_and(|c| c.eq_ignore_ascii_case(name));
        let is_mixed = uniform.is_none() && present.contains(name);

        if resp.clicked() {
            result = Some(if is_uniform { None } else { Some(name) });
        }

        if ui.is_rect_visible(cell_rect) {
            let fill = color_label_rgb(name).unwrap_or(p.accent);
            let r = if resp.hovered() { dot_d * 0.5 + 0.6 } else { dot_d * 0.5 };
            let c = cell_rect.center();

            if is_uniform {
                ui.painter().circle_stroke(c, r + 2.4, Stroke::new(1.5, fill));
            } else if is_mixed {
                // Dashed ring when mixed across selection!
                let ring_r = r + 2.4;
                let segs = 8usize;
                for s in 0..segs {
                    let a0 = (s as f32 / segs as f32) * TAU;
                    let a1 = a0 + (TAU / segs as f32) * 0.55;
                    ui.painter().line_segment(
                        [
                            Pos2::new(c.x + a0.cos() * ring_r, c.y + a0.sin() * ring_r),
                            Pos2::new(c.x + a1.cos() * ring_r, c.y + a1.sin() * ring_r),
                        ],
                        Stroke::new(1.4, fill),
                    );
                }
            }
            ui.painter().circle_filled(c, r, fill);
            if is_uniform {
                icons::paint(ui.painter(), Rect::from_center_size(c, Vec2::splat(8.0)), Icon::Check, Color32::WHITE);
            } else if is_mixed {
                ui.painter().line_segment(
                    [Pos2::new(c.x - 3.0, c.y), Pos2::new(c.x + 3.0, c.y)],
                    Stroke::new(1.4, Color32::WHITE),
                );
            }
        }
    }
    result
}

fn outlined_partial_tag_chip(ui: &mut Ui, p: &Palette, label: &str) -> Response {
    let font = FontId::new(11.0, FontFamily::Proportional);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, p.secondary);
    let w = 14.0 + galley.size().x;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 20.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let r = CornerRadius::same(10);
        if resp.hovered() {
            ui.painter().rect_filled(rect, r, p.hover);
        }
        ui.painter().rect_stroke(rect, r, Stroke::new(1.0, opaque_tint(p, p.accent, 0.55)), StrokeKind::Inside);
        ui.painter().galley(
            Pos2::new(rect.left() + 7.0, rect.center().y - galley.size().y * 0.5),
            galley,
            if resp.hovered() { p.accent } else { p.secondary },
        );
    }
    resp.on_hover_text("Partial tag — click to apply to all selected items")
}
