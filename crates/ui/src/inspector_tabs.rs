//! 7-Tab Advanced Develop Inspector (`Base`, `Crop & Optics`, `Tone`, `Color`,
//! `Looks`, `Portrait`, `Detail`), 6-Section Easy Mode (*Customize Controls* +
//! `"In use"` auto-reveal + *"In Advanced"* banner), and
//! `MultiSelectionInspectorView` (fanned 3-thumbnail stack, tri-state color
//! labels, shared/partial batch tag chips, EXIF min-max ranges, Sync & Paste).

use std::collections::{BTreeMap, BTreeSet};
use std::f32::consts::TAU;

use egui::epaint::{Mesh, PathShape, RectShape, Vertex};
use egui::{
    Align, Align2, Color32, CornerRadius, FontFamily, FontId, Layout, Margin, Popup, PopupCloseBehavior, Pos2, Rect,
    Response, RichText, Sense, Shape, Stroke, StrokeKind, Ui, Vec2,
};
use mirume_core::MediaKind;
use mirume_develop::look_match::LookMatchTake;
use mirume_develop::params::bake_curve_lut;
use mirume_develop::portrait::PortraitSliders;
use mirume_develop::{
    AdaptiveTone, BaseToneCurve, BlackAndWhite, BurnEdge, BurnEdges, Clarity, ClarityMethod,
    ColorAdjustment, ColorBalanceZone, ColorBand, ColorEditor, ColorEditorRange, CurvePoint,
    Dehaze, EditRecipe, Exposure, GrainKind, HighDynamicRange, Keystone, LensCorrection,
    LevelsChannel, LogInterpretation, LutDomain, LutEntry, Moire, Monochrome, MonochromeStyle, NoiseReduction,
    NormalizedRect, PurpleFringe, Sharpening, SkinTone, Smoothing, TonalityProtection, ToneCurve, ToningPreset,
    WhiteBalance,
};
use mirume_session::Item as SessionItem;

use crate::icons::{self, Icon};
use crate::state::{
    Action, AdvancedEditTab, CurveChannel, EasySection, EditMode, Frame, LevelsChannelChoice, Output, OverlayTool,
    WindowUi,
};
use crate::theme::{Palette, color_label_rgb, semibold};
use crate::widgets::{self, PrecisionSliderOut, SliderGradient, SliderScale};

const COLOR_LABELS: [&str; 6] = ["red", "orange", "yellow", "green", "blue", "purple"];

/// Shared edit delta accumulator passed through Develop tabs and Easy sections.
#[derive(Default)]
pub(crate) struct EditDelta {
    pub preview: bool,
    pub commit: bool,
    pub wb_dragging: bool,
}

impl EditDelta {
    pub fn record(&mut self, out: PrecisionSliderOut, is_wb: bool) {
        if out.changed {
            self.preview = true;
        }
        if is_wb && out.dragging {
            self.wb_dragging = true;
        }
        if out.stopped {
            self.commit = true;
        }
    }
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |u: u8, v: u8| -> u8 {
        (f32::from(u) + (f32::from(v) - f32::from(u)) * t).round().clamp(0.0, 255.0) as u8
    };
    Color32::from_rgba_unmultiplied(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()), mix(a.a(), b.a()))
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
            p.accent.gamma_multiply(if p.dark { 0.24 } else { 0.14 })
        } else if resp.hovered() {
            p.hover
        } else {
            p.surface_elevated
        };
        let stroke = if active {
            Stroke::new(1.0, p.accent.gamma_multiply(0.55))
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
    match band {
        ColorBand::Red => Color32::from_rgb(0xe8, 0x45, 0x45),
        ColorBand::Orange => Color32::from_rgb(0xf2, 0x8e, 0x2c),
        ColorBand::Yellow => Color32::from_rgb(0xeb, 0xcb, 0x38),
        ColorBand::Green => Color32::from_rgb(0x46, 0xc2, 0x67),
        ColorBand::Cyan => Color32::from_rgb(0x36, 0xbe, 0xd4),
        ColorBand::Blue => Color32::from_rgb(0x3d, 0x85, 0xf2),
        ColorBand::Purple => Color32::from_rgb(0x9b, 0x5c, 0xe8),
        ColorBand::Magenta => Color32::from_rgb(0xe0, 0x4c, 0xa8),
    }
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
    match s {
        MonochromeStyle::Neutral => "Neutral",
        MonochromeStyle::Fine => "Fine",
        MonochromeStyle::Classic => "Classic",
        MonochromeStyle::Pushed => "Pushed",
        MonochromeStyle::SoftPortrait => "Soft Portrait",
        MonochromeStyle::Dramatic => "Dramatic",
        MonochromeStyle::LowKey => "Low Key",
        MonochromeStyle::HighKey => "High Key",
        MonochromeStyle::RedFilter => "Red Filter",
        MonochromeStyle::Selenium => "Selenium",
        MonochromeStyle::Sepia => "Sepia",
        MonochromeStyle::Cyanotype => "Cyanotype",
    }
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
            p.accent.gamma_multiply(if p.dark { 0.22 } else { 0.14 }),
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
        show_editing_layer_banner(ui, p, layer_name, st);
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
                show_tab_crop_optics(ui, p, st, recipe, delta, out);
            }
        }
        AdvancedEditTab::Tone => {
            show_tab_tone(ui, p, st, f, recipe, is_layer, delta, out);
        }
        AdvancedEditTab::Color => {
            show_tab_color(ui, p, st, recipe, is_layer, delta, out);
        }
        AdvancedEditTab::Looks => {
            if is_layer {
                show_layer_global_only_notice(ui, p, "LUTs, Look Match, and Styles apply to the Image Layer.");
            } else {
                show_tab_looks(ui, p, st, f, recipe, delta, out);
            }
        }
        AdvancedEditTab::Portrait => {
            show_tab_portrait(ui, p, st, recipe, is_layer, delta, out);
        }
        AdvancedEditTab::Detail => {
            show_tab_detail(ui, p, st, recipe, is_layer, delta);
        }
    }
}

fn show_editing_layer_banner(ui: &mut Ui, p: &Palette, layer_name: &str, st: &mut WindowUi) {
    egui::Frame::NONE
        .fill(p.accent.gamma_multiply(if p.dark { 0.18 } else { 0.11 }))
        .stroke(Stroke::new(1.0, p.accent.gamma_multiply(0.45)))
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

fn apply_aspect_preset(recipe: &mut EditRecipe, aspect: Option<f64>) {
    let g = recipe.geometry.get_or_insert_with(Default::default);
    match aspect {
        None => g.crop = None,
        Some(target_aspect) => {
            // Centered crop in normalized [0..1]^2 assuming 3:2 reference or square-normalized fitting
            let (w, h) = if target_aspect >= 1.0 {
                (1.0, (1.0 / target_aspect).clamp(0.05, 1.0))
            } else {
                (target_aspect.clamp(0.05, 1.0), 1.0)
            };
            g.crop = Some(NormalizedRect::new((1.0 - w) * 0.5, (1.0 - h) * 0.5, w, h));
        }
    }
    if g.is_default() {
        recipe.geometry = None;
    }
}

fn show_tab_crop_optics(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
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

        // Aspect ratio presets
        ui.label(RichText::new("Aspect Ratio").size(11.0).color(p.secondary));
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
            let presets: [(&str, Option<f64>); 7] = [
                ("Free", None),
                ("Original", None),
                ("1:1", Some(1.0)),
                ("4:3", Some(4.0 / 3.0)),
                ("3:2", Some(1.5)),
                ("16:9", Some(16.0 / 9.0)),
                ("4:5", Some(0.8)),
            ];
            for (lbl, aspect) in presets {
                if compact_pill(ui, p, None, lbl, false).clicked() {
                    apply_aspect_preset(recipe, aspect);
                    delta.commit = true;
                }
            }
        });
    }) {
        recipe.geometry = None;
        delta.commit = true;
    }

    // 2. Keystone
    let ks_mod = recipe.keystone.is_some_and(|k| !k.is_default());
    if widgets::collapsible_section_reset(ui, p, "adv-keystone-sec", "Keystone", true, ks_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        let ks_on = st.overlay_tool == OverlayTool::Keystone;
        if compact_pill(ui, p, Some(Icon::Keystone), "Perspective Guides", ks_on).clicked() {
            let next = if ks_on { OverlayTool::None } else { OverlayTool::Keystone };
            st.overlay_tool = next;
            out.actions.push(Action::SetOverlayTool(next));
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

    // 2. High Dynamic Range
    let hdr_mod = recipe.high_dynamic_range.is_some_and(|h| !h.is_identity());
    if widgets::collapsible_section_reset(ui, p, "adv-tone-hdr", "High Dynamic Range", true, hdr_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        let mut hl = recipe.high_dynamic_range.map_or(0.0, |h| h.highlights) as f32;
        let r = widgets::precision_slider(ui, p, "adv-t-hl", "Highlights", &mut hl, -100.0..=100.0, 0.0, 0, "");
        if r.changed {
            recipe.high_dynamic_range.get_or_insert_with(HighDynamicRange::default).highlights = f64::from(hl);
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

    // 5. 4-Channel Levels (RGB, R, G, B)
    let lvl_mod = recipe.levels.is_some_and(|l| !l.is_identity());
    if widgets::collapsible_section_reset(ui, p, "adv-tone-levels", "Levels", true, lvl_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 5.0;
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
        });

        let mut lv = recipe.levels.unwrap_or_default().normalized();
        let mut ch_val: LevelsChannel = match st.levels_channel {
            LevelsChannelChoice::Rgb => lv.effective_rgb(),
            LevelsChannelChoice::Red => lv.red,
            LevelsChannelChoice::Green => lv.green,
            LevelsChannelChoice::Blue => lv.blue,
        };
        let mut any_changed = false;

        let mut ib = ch_val.input_black as f32;
        let r = widgets::precision_slider(
            ui,
            p,
            ("adv-lvl-ib", st.levels_channel as u8),
            "Input Black",
            &mut ib,
            0.0..=0.95,
            0.0,
            2,
            "",
        );
        if r.changed {
            ch_val.input_black = f64::from(ib).min((ch_val.input_white - 0.01).max(0.0));
            any_changed = true;
        }
        delta.record(r, false);

        let mut mid = ch_val.midtone as f32;
        let r = widgets::precision_slider(
            ui,
            p,
            ("adv-lvl-mid", st.levels_channel as u8),
            "Midtone",
            &mut mid,
            0.1..=4.0,
            1.0,
            2,
            "",
        );
        if r.changed {
            ch_val.midtone = f64::from(mid);
            any_changed = true;
        }
        delta.record(r, false);

        let mut iw = ch_val.input_white as f32;
        let r = widgets::precision_slider(
            ui,
            p,
            ("adv-lvl-iw", st.levels_channel as u8),
            "Input White",
            &mut iw,
            0.05..=1.0,
            1.0,
            2,
            "",
        );
        if r.changed {
            ch_val.input_white = f64::from(iw).max((ch_val.input_black + 0.01).min(1.0));
            any_changed = true;
        }
        delta.record(r, false);

        let mut ob = ch_val.output_black as f32;
        let r = widgets::precision_slider(
            ui,
            p,
            ("adv-lvl-ob", st.levels_channel as u8),
            "Output Black",
            &mut ob,
            0.0..=1.0,
            0.0,
            2,
            "",
        );
        if r.changed {
            ch_val.output_black = f64::from(ob);
            any_changed = true;
        }
        delta.record(r, false);

        let mut ow = ch_val.output_white as f32;
        let r = widgets::precision_slider(
            ui,
            p,
            ("adv-lvl-ow", st.levels_channel as u8),
            "Output White",
            &mut ow,
            0.0..=1.0,
            1.0,
            2,
            "",
        );
        if r.changed {
            ch_val.output_white = f64::from(ow);
            any_changed = true;
        }
        delta.record(r, false);

        if any_changed {
            match st.levels_channel {
                LevelsChannelChoice::Rgb => lv.set_rgb(ch_val),
                LevelsChannelChoice::Red => lv.red = ch_val,
                LevelsChannelChoice::Green => lv.green = ch_val,
                LevelsChannelChoice::Blue => lv.blue = ch_val,
            }
            recipe.levels = if lv.is_identity() { None } else { Some(lv) };
        }
    }) {
        recipe.levels = None;
        delta.commit = true;
    }

    // 6. 5-Channel Curves (RGB, Luma, R, G, B) with ZERO layout jump!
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
/// with overlaid coordinate badge so widget height NEVER jumps during point drag.
pub(crate) fn show_5ch_curve_editor(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        for (ch, lbl) in [
            (CurveChannel::Rgb, "RGB"),
            (CurveChannel::Luma, "Luma"),
            (CurveChannel::Red, "R"),
            (CurveChannel::Green, "G"),
            (CurveChannel::Blue, "B"),
        ] {
            if compact_pill(ui, p, None, lbl, st.curve_channel == ch).clicked() {
                st.curve_channel = ch;
            }
        }
    });
    ui.add_space(4.0);

    let side = ui.available_width().clamp(140.0, 224.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(side, side), Sense::click_and_drag());
    let plot = rect.shrink(8.0);
    let curve_id = ui.make_persistent_id(("inspector-5ch-curve-canvas", st.curve_channel as u8));
    let drag_key = curve_id.with("drag_idx");

    let mut all_curves = recipe.curves_all().unwrap_or_default();
    let pts: &mut Vec<CurvePoint> = match st.curve_channel {
        CurveChannel::Rgb => &mut all_curves.rgb,
        CurveChannel::Luma => &mut all_curves.luma,
        CurveChannel::Red => &mut all_curves.red,
        CurveChannel::Green => &mut all_curves.green,
        CurveChannel::Blue => &mut all_curves.blue,
    };
    if pts.len() < 2 {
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
    let mut curve_modified = false;
    let mut curve_committed = false;

    if resp.double_clicked()
        && let Some(pos) = resp.interact_pointer_pos()
        && let Some((idx, _)) = pts
            .iter()
            .enumerate()
            .filter(|(i, _)| *i > 0 && *i + 1 < pts.len())
            .min_by(|(_, a), (_, b)| {
                to_screen(**a).distance(pos).total_cmp(&to_screen(**b).distance(pos))
            })
        && to_screen(pts[idx]).distance(pos) <= 12.0
    {
        pts.remove(idx);
        curve_modified = true;
        curve_committed = true;
        active_drag = None;
        ui.ctx().data_mut(|d| d.remove_temp::<usize>(drag_key));
    } else if resp.drag_started()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let hit = pts
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                to_screen(**a).distance(pos).total_cmp(&to_screen(**b).distance(pos))
            })
            .filter(|(_, pt)| to_screen(**pt).distance(pos) <= 12.0)
            .map(|(i, _)| i);
        if let Some(i) = hit {
            active_drag = Some(i);
            ui.ctx().data_mut(|d| d.insert_temp(drag_key, i));
        } else if plot.expand(4.0).contains(pos) && pts.len() < 16 {
            let np = from_screen(pos);
            let insert_at = pts.partition_point(|pt| pt.x < np.x).clamp(1, pts.len() - 1);
            pts.insert(insert_at, np);
            active_drag = Some(insert_at);
            ui.ctx().data_mut(|d| d.insert_temp(drag_key, insert_at));
            curve_modified = true;
        }
    }

    if resp.dragged()
        && let Some(idx) = active_drag
        && idx < pts.len()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let np = from_screen(pos);
        if idx == 0 {
            pts[0].x = 0.0;
            pts[0].y = np.y;
        } else if idx + 1 == pts.len() {
            pts[idx].x = 1.0;
            pts[idx].y = np.y;
        } else {
            let lo = pts[idx - 1].x + 0.015;
            let hi = pts[idx + 1].x - 0.015;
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

    // Paint canvas
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let bg = if p.dark { Color32::from_rgb(0x14, 0x14, 0x17) } else { Color32::from_rgb(0x1e, 0x1e, 0x22) };
        painter.rect_filled(rect, CornerRadius::same(6), bg);

        // Subtle backdrop histogram
        if let Some(hist) = f.histogram {
            let peak = hist.luma[2..254].iter().copied().max().unwrap_or(1).max(1) as f32;
            let mut mesh = Mesh::default();
            let fill = Color32::from_white_alpha(20);
            for (i, &bin) in hist.luma.iter().enumerate() {
                let x = plot.left() + (i as f32 / 255.0) * plot.width();
                let y = plot.bottom() - (bin as f32 / peak).clamp(0.0, 1.0) * plot.height() * 0.72;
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
            let is_active = active_drag == Some(i);
            let r = if is_active { 4.8 } else { 3.6 };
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
        }
    }
}

// ---- Tab 4: Color (WB Mired + 8-Band ColorEditor + 4-Zone ColorBalance Wheels) ----

fn show_tab_color(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    recipe: &mut EditRecipe,
    is_layer: bool,
    delta: &mut EditDelta,
    out: &mut Output,
) {
    // 1. White Balance (Auto WB, Eyedropper, Mired 2000..50000 K, Tint -150..150)
    let wb_mod = recipe.white_balance.is_some_and(|w| !w.is_identity());
    if widgets::collapsible_section_reset(ui, p, "adv-color-wb", "White Balance", true, wb_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 5.0;
        if !is_layer {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                if compact_pill(ui, p, Some(Icon::Sparkles), "Auto WB", false).clicked() {
                    out.actions.push(Action::AutoWhiteBalance);
                }
                let eye_on = st.overlay_tool == OverlayTool::EyedropperWb;
                if compact_pill(ui, p, Some(Icon::Eyedropper), "Pick WB", eye_on).clicked() {
                    let next = if eye_on { OverlayTool::None } else { OverlayTool::EyedropperWb };
                    st.overlay_tool = next;
                    out.actions.push(Action::SetOverlayTool(next));
                }
            });
        }

        let mut temp = recipe.white_balance.and_then(|w| w.temperature).unwrap_or(6500.0) as f32;
        let r = widgets::edit_slider_v2(
            ui,
            p,
            "adv-wb-temp-mired",
            "Temperature",
            &mut temp,
            2000.0..=50000.0,
            6500.0,
            0,
            " K",
            SliderGradient::Kelvin,
            SliderScale::Mired,
        );
        if r.changed {
            recipe.white_balance.get_or_insert_with(WhiteBalance::default).temperature = Some(f64::from(temp));
        }
        delta.record(r, true);

        let mut tint = recipe.white_balance.and_then(|w| w.tint).unwrap_or(0.0) as f32;
        let r = widgets::edit_slider_v2(
            ui,
            p,
            "adv-wb-tint",
            "Tint",
            &mut tint,
            -150.0..=150.0,
            0.0,
            0,
            "",
            SliderGradient::Tint,
            SliderScale::Linear,
        );
        if r.changed {
            recipe.white_balance.get_or_insert_with(WhiteBalance::default).tint = Some(f64::from(tint));
        }
        delta.record(r, true);
    }) {
        recipe.white_balance = None;
        delta.commit = true;
    }

    // 2. 8-Band ColorEditor + Custom Ranges + SkinTone Uniformity
    let ce_mod = recipe.color_editor.as_ref().is_some_and(|c| !c.is_identity());
    if widgets::collapsible_section_reset(ui, p, "adv-color-editor", "Color Editor", true, ce_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        let editor = recipe.color_editor.get_or_insert_with(ColorEditor::default);

        // 8 Hue Swatches
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for (idx, band) in ColorBand::ALL.iter().enumerate() {
                let selected = st.active_color_band_idx == idx;
                let band_mod = !editor.band(*band).is_identity();
                let (rect, resp) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
                if resp.clicked() {
                    st.active_color_band_idx = idx;
                }
                if ui.is_rect_visible(rect) {
                    let c = rect.center();
                    let col = color_band_rgb(*band);
                    if selected {
                        ui.painter().circle_stroke(c, 9.5, Stroke::new(1.8, p.accent));
                    }
                    ui.painter().circle_filled(c, 6.8, col);
                    if band_mod {
                        ui.painter().circle_filled(Pos2::new(rect.right() - 2.5, rect.top() + 2.5), 2.2, p.accent);
                    }
                }
                let _ = resp.on_hover_text(color_band_label(*band));
            }
        });

        let active_band = ColorBand::ALL[st.active_color_band_idx.min(7)];
        let mut adj = editor.band(active_band);
        let mut adj_changed = false;

        let mut h = adj.hue as f32;
        let r = widgets::precision_slider(
            ui,
            p,
            ("adv-ce-hue", st.active_color_band_idx),
            &format!("{} Hue", color_band_label(active_band)),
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

        // Custom Color Ranges + Eyedropper
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Custom Ranges").font(FontId::new(11.0, semibold())).color(p.secondary));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if compact_pill(ui, p, Some(Icon::Plus), "Range", false).clicked() {
                    editor.ranges.push(ColorEditorRange::new(200.0, 30.0, 20.0, ColorAdjustment::default()));
                    delta.commit = true;
                }
                if !is_layer {
                    let eye_cr = st.overlay_tool == OverlayTool::EyedropperColorRange;
                    if compact_pill(ui, p, Some(Icon::Eyedropper), "", eye_cr)
                        .on_hover_text("Sample Color Range")
                        .clicked()
                    {
                        let next = if eye_cr { OverlayTool::None } else { OverlayTool::EyedropperColorRange };
                        st.overlay_tool = next;
                        out.actions.push(Action::SetOverlayTool(next));
                    }
                }
            });
        });

        let mut remove_range: Option<usize> = None;
        for (ri, rng) in editor.ranges.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                if ui.checkbox(&mut rng.is_enabled, format!("Range {} ({:.0}°)", ri + 1, rng.hue)).changed() {
                    delta.commit = true;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::chrome_icon_button(ui, p, Icon::Close, false, "Delete Range").clicked() {
                        remove_range = Some(ri);
                    }
                });
            });
            let mut rh = rng.hue as f32;
            let r = widgets::edit_slider_v2(
                ui,
                p,
                ("adv-cr-hue", ri),
                "Target Hue",
                &mut rh,
                0.0..=360.0,
                200.0,
                0,
                "°",
                SliderGradient::Hue,
                SliderScale::Linear,
            );
            if r.changed {
                rng.hue = f64::from(rh);
            }
            delta.record(r, false);

            let mut rw = rng.width as f32;
            let r = widgets::precision_slider(ui, p, ("adv-cr-w", ri), "Width", &mut rw, 4.0..=180.0, 30.0, 0, "°");
            if r.changed {
                rng.width = f64::from(rw);
            }
            delta.record(r, false);

            let mut rs = rng.adjustment.saturation as f32;
            let r = widgets::precision_slider(ui, p, ("adv-cr-sat", ri), "Sat Shift", &mut rs, -100.0..=100.0, 0.0, 0, "");
            if r.changed {
                rng.adjustment.saturation = f64::from(rs);
            }
            delta.record(r, false);
        }
        if let Some(ri) = remove_range {
            editor.ranges.remove(ri);
            delta.commit = true;
        }

        // SkinTone Uniformity
        ui.add_space(4.0);
        ui.label(RichText::new("Skin Tone Uniformity").font(FontId::new(11.0, semibold())).color(p.secondary));
        let skin = editor.skin_tone.get_or_insert_with(SkinTone::default);
        let mut uh = skin.uniformity_hue as f32;
        let r = widgets::precision_slider(ui, p, "adv-skin-uh", "Hue Uniformity", &mut uh, 0.0..=100.0, 0.0, 0, "");
        if r.changed {
            skin.uniformity_hue = f64::from(uh);
        }
        delta.record(r, false);

        let mut us = skin.uniformity_saturation as f32;
        let r = widgets::precision_slider(ui, p, "adv-skin-us", "Sat Uniformity", &mut us, 0.0..=100.0, 0.0, 0, "");
        if r.changed {
            skin.uniformity_saturation = f64::from(us);
        }
        delta.record(r, false);

        let mut ul = skin.uniformity_lightness as f32;
        let r = widgets::precision_slider(ui, p, "adv-skin-ul", "Light Uniformity", &mut ul, 0.0..=100.0, 0.0, 0, "");
        if r.changed {
            skin.uniformity_lightness = f64::from(ul);
        }
        delta.record(r, false);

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

    // 3. 4-Zone Color Balance Wheels (Master, Shadows, Midtones, Highlights)
    let cb_mod = recipe.color_balance.is_some_and(|c| !c.is_identity());
    if widgets::collapsible_section_reset(ui, p, "adv-color-balance", "Color Balance", true, cb_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        let mut cb = recipe.color_balance.unwrap_or_default();
        let mut changed = false;
        let mut committed = false;

        let wheel_size = ((ui.available_width() - 12.0) * 0.5).clamp(72.0, 110.0);

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let (c1, k1) = color_balance_wheel(ui, p, "cb-master", "Master", &mut cb.master, wheel_size);
            let (c2, k2) = color_balance_wheel(ui, p, "cb-shadows", "Shadows", &mut cb.shadows, wheel_size);
            changed |= c1 || c2;
            committed |= k1 || k2;
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let (c3, k3) = color_balance_wheel(ui, p, "cb-midtones", "Midtones", &mut cb.midtones, wheel_size);
            let (c4, k4) = color_balance_wheel(ui, p, "cb-highlights", "Highlights", &mut cb.highlights, wheel_size);
            changed |= c3 || c4;
            committed |= k3 || k4;
        });

        // Zone lightness & saturation quick sliders for Master / Shadows / Midtones / Highlights
        let active_zone_id = ui.make_persistent_id("adv-cb-active-zone");
        let mut z_idx: usize = ui.ctx().data(|d| d.get_temp(active_zone_id)).unwrap_or(0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            for (i, lbl) in ["Master", "Shad", "Mid", "High"].iter().enumerate() {
                if compact_pill(ui, p, None, lbl, z_idx == i).clicked() {
                    z_idx = i;
                    ui.ctx().data_mut(|d| d.insert_temp(active_zone_id, z_idx));
                }
            }
        });

        let zone = match z_idx {
            1 => &mut cb.shadows,
            2 => &mut cb.midtones,
            3 => &mut cb.highlights,
            _ => &mut cb.master,
        };
        let mut z_lit = zone.lightness as f32;
        let r = widgets::precision_slider(ui, p, ("adv-cb-lit", z_idx), "Lightness", &mut z_lit, -100.0..=100.0, 0.0, 0, "");
        if r.changed {
            zone.lightness = f64::from(z_lit);
            changed = true;
        }
        delta.record(r, false);

        let mut z_sat = zone.saturation as f32;
        let r = widgets::precision_slider(ui, p, ("adv-cb-sat", z_idx), "Saturation", &mut z_sat, -100.0..=100.0, 0.0, 0, "");
        if r.changed {
            zone.saturation = f64::from(z_sat);
            changed = true;
        }
        delta.record(r, false);

        if changed || committed {
            recipe.color_balance = if cb.is_identity() { None } else { Some(cb) };
            if committed {
                delta.commit = true;
            } else {
                delta.preview = true;
            }
        }
    }) {
        recipe.color_balance = None;
        delta.commit = true;
    }
}

fn wheel_hue_rgb(hue_deg: f32, sat: f32) -> Color32 {
    let h = hue_deg.rem_euclid(360.0) / 60.0;
    let x = 1.0 - (h % 2.0 - 1.0).abs();
    let (r, g, b) = if h < 1.0 {
        (1.0, x, 0.0)
    } else if h < 2.0 {
        (x, 1.0, 0.0)
    } else if h < 3.0 {
        (0.0, 1.0, x)
    } else if h < 4.0 {
        (0.0, x, 1.0)
    } else if h < 5.0 {
        (x, 0.0, 1.0)
    } else {
        (1.0, 0.0, x)
    };
    let s = sat.clamp(0.0, 1.0);
    let mix = |c: f32| ((0.5 + (c - 0.5) * s) * 230.0).clamp(0.0, 255.0) as u8;
    Color32::from_rgb(mix(r), mix(g), mix(b))
}

fn color_balance_wheel(
    ui: &mut Ui,
    p: &Palette,
    id_salt: &str,
    title: &str,
    zone: &mut ColorBalanceZone,
    diameter: f32,
) -> (bool, bool) {
    let mut changed = false;
    let mut committed = false;

    ui.vertical(|ui| {
        ui.set_width(diameter);
        ui.label(RichText::new(title).size(10.5).color(p.secondary));
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(diameter), Sense::click_and_drag());
        let center = rect.center();
        let radius = (diameter * 0.5 - 3.0).max(16.0);

        if resp.double_clicked() {
            zone.amount = 0.0;
            changed = true;
            committed = true;
        } else if (resp.clicked() || resp.dragged())
            && let Some(pos) = resp.interact_pointer_pos()
        {
            let dx = pos.x - center.x;
            let dy = pos.y - center.y;
            let dist = (dx * dx + dy * dy).sqrt();
            let norm_r = (dist / radius).clamp(0.0, 1.0);
            let mut deg = dy.atan2(dx).to_degrees();
            if deg < 0.0 {
                deg += 360.0;
            }
            zone.hue = f64::from(deg);
            zone.amount = f64::from(norm_r * 100.0);
            changed = true;
            if resp.clicked() {
                committed = true;
            }
        }
        if resp.drag_stopped() {
            committed = true;
        }

        if ui.is_rect_visible(rect) {
            let painter = ui.painter();
            let segs = 32usize;
            let mut mesh = Mesh::default();
            let center_col = if p.dark { Color32::from_rgb(0x36, 0x36, 0x3b) } else { Color32::from_rgb(0xdf, 0xdf, 0xe4) };
            mesh.vertices.push(Vertex { pos: center, uv: egui::epaint::WHITE_UV, color: center_col });
            for i in 0..=segs {
                let a = (i as f32 / segs as f32) * TAU;
                let deg = (i as f32 / segs as f32) * 360.0;
                let pt = Pos2::new(center.x + a.cos() * radius, center.y + a.sin() * radius);
                mesh.vertices.push(Vertex { pos: pt, uv: egui::epaint::WHITE_UV, color: wheel_hue_rgb(deg, 0.72) });
            }
            for i in 0..segs as u32 {
                mesh.indices.extend_from_slice(&[0, 1 + i, 2 + i]);
            }
            painter.add(Shape::mesh(mesh));
            painter.circle_stroke(center, radius, Stroke::new(1.0, p.pill_stroke));

            // Crosshair
            painter.line_segment(
                [Pos2::new(center.x - 4.0, center.y), Pos2::new(center.x + 4.0, center.y)],
                Stroke::new(0.8, Color32::from_white_alpha(70)),
            );
            painter.line_segment(
                [Pos2::new(center.x, center.y - 4.0), Pos2::new(center.x, center.y + 4.0)],
                Stroke::new(0.8, Color32::from_white_alpha(70)),
            );

            // Active handle dot
            let rad = (zone.hue as f32).to_radians();
            let r_px = ((zone.amount as f32) / 100.0).clamp(0.0, 1.0) * radius;
            let dot = Pos2::new(center.x + rad.cos() * r_px, center.y + rad.sin() * r_px);
            painter.circle_filled(dot, 4.5, Color32::WHITE);
            painter.circle_stroke(dot, 4.5, Stroke::new(1.2, if zone.amount > 0.5 { p.accent } else { Color32::BLACK }));
        }
        let _ = ui.make_persistent_id(id_salt);
    });

    (changed, committed)
}

// ---- Tab 5: Looks (4-Slot LUT Stack + LookMatch AI Transfer + Styles) ------------

fn show_tab_looks(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    out: &mut Output,
) {
    // 1. 4-Slot .cube LUT Stack + 20 bundled spektrafilm Film Emulations
    let luts_mod = recipe.luts.as_ref().is_some_and(|v| !v.is_empty());
    if widgets::collapsible_section_reset(ui, p, "adv-looks-luts", "3D LUT Stack", true, luts_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        let existing_count = recipe.luts.as_ref().map_or(0, Vec::len);
        let visible_slots = (existing_count + 1).min(LutEntry::MAX_STACK);

        for slot_idx in 0..visible_slots {
            let entry_opt = recipe.luts.as_ref().and_then(|v| v.get(slot_idx)).cloned();
            egui::Frame::NONE
                .fill(p.surface_elevated)
                .stroke(Stroke::new(1.0, p.hairline))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::same(6))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.horizontal(|ui| {
                        let slot_title = entry_opt
                            .as_ref()
                            .filter(|e| !e.name.is_empty())
                            .map_or_else(|| format!("Slot {} — Empty", slot_idx + 1), |e| e.name.clone());
                        if let Some(ref e) = entry_opt {
                            let mut en = e.is_enabled;
                            if ui.checkbox(&mut en, "").changed()
                                && let Some(list) = recipe.luts.as_mut()
                                && let Some(item) = list.get_mut(slot_idx)
                            {
                                item.is_enabled = en;
                                delta.commit = true;
                            }
                        }
                        ui.label(RichText::new(slot_title).font(FontId::new(11.5, semibold())).color(p.text));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if entry_opt.is_some()
                                && widgets::chrome_icon_button(ui, p, Icon::Close, false, "Remove LUT").clicked()
                                && let Some(list) = recipe.luts.as_mut()
                                && slot_idx < list.len()
                            {
                                list.remove(slot_idx);
                                if list.is_empty() {
                                    recipe.luts = None;
                                }
                                delta.commit = true;
                            }
                        });
                    });

                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        if compact_pill(ui, p, Some(Icon::Folder), "Load .cube…", false).clicked() {
                            out.actions.push(Action::PickLutFile { slot_idx });
                        }
                        // Bundled spektrafilm film emulations dropdown
                        let film_btn = compact_pill(ui, p, Some(Icon::Film), "Film Stock ▾", false);
                        Popup::menu(&film_btn)
                            .id(ui.make_persistent_id(("adv-lut-film-menu", slot_idx)))
                            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                            .show(|ui| {
                                ui.set_min_width(180.0);
                                if st.extra.film_luts.is_empty() {
                                    ui.label(RichText::new("No film LUTs bundled").size(11.0).color(p.tertiary));
                                } else {
                                    for film in &st.extra.film_luts {
                                        let lbl = if film.category.is_empty() {
                                            film.name.clone()
                                        } else {
                                            format!("{} · {}", film.name, film.category)
                                        };
                                        if ui.button(lbl).clicked() {
                                            out.actions.push(Action::ApplyBundledFilmLut {
                                                slot_idx,
                                                lut_id: film.id.clone(),
                                            });
                                            ui.close();
                                        }
                                    }
                                }
                            });
                    });

                    if let Some(ref e) = entry_opt {
                        // 9-Domain Input Selector
                        let mut domain = e.input_domain;
                        egui::ComboBox::from_id_salt(("adv-lut-domain", slot_idx))
                            .selected_text(lut_domain_label(domain))
                            .width(150.0)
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
                    }
                });
        }

        ui.add_space(2.0);
        if compact_pill(ui, p, Some(Icon::Export), "Export .cube / #LUMIXPHOTOSTYLE…", false).clicked() {
            out.actions.push(Action::OpenExportLutSheet);
        }
    }) {
        recipe.luts = None;
        delta.commit = true;
    }

    // 2. LookMatch AI Transfer
    let lm_mod = recipe.look_match.as_ref().is_some_and(|l| !l.is_identity());
    if widgets::collapsible_section_reset(ui, p, "adv-looks-match", "Match a Look", true, lm_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        if compact_pill(ui, p, Some(Icon::Sparkles), "Match Reference Photo…", false).clicked() {
            out.actions.push(Action::PickLookMatchReferenceImage);
        }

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

        // Save Reference Look + Saved Reference Looks list
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut st.new_style_name)
                    .id_salt("adv-ref-look-name")
                    .hint_text("Save reference look…")
                    .desired_width((ui.available_width() - 56.0).max(60.0)),
            );
            if compact_pill(ui, p, None, "Save", false).clicked() && !st.new_style_name.trim().is_empty() {
                out.actions.push(Action::SaveReferenceLook(st.new_style_name.trim().to_owned()));
                st.new_style_name.clear();
            }
        });

        for look in &st.extra.reference_looks {
            ui.horizontal(|ui| {
                if compact_pill(ui, p, Some(Icon::Sparkles), &look.name, false).clicked() {
                    out.actions.push(Action::ApplySavedReferenceLook {
                        id: look.id.clone(),
                        take: LookMatchTake::Balanced,
                    });
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::chrome_icon_button(ui, p, Icon::Close, false, "Delete Look").clicked() {
                        out.actions.push(Action::DeleteSavedReferenceLook(look.id.clone()));
                    }
                });
            });
        }
    }) {
        recipe.look_match = None;
        recipe.look_match_provenance = None;
        delta.commit = true;
    }

    // 3. Styles & .mirumestyle Import/Export
    widgets::collapsible_section(ui, p, "adv-looks-styles", "Styles & .mirumestyle", true, None, |ui| {
        ui.spacing_mut().item_spacing.y = 5.0;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
            if compact_pill(ui, p, Some(Icon::FolderOpen), "Import .mirumestyle…", false).clicked() {
                out.actions.push(Action::ImportStyleFile);
            }
        });
        for style in f.styles {
            ui.horizontal(|ui| {
                if compact_pill(ui, p, None, &style.name, false).clicked() {
                    out.actions.push(Action::ApplyStyle(style.id.clone()));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    if widgets::chrome_icon_button(ui, p, Icon::Close, false, "Delete Style").clicked() {
                        out.actions.push(Action::DeleteStyle(style.id.clone()));
                    }
                    if widgets::chrome_icon_button(ui, p, Icon::Export, false, "Export .mirumestyle").clicked() {
                        out.actions.push(Action::ExportStyleFile(style.id.clone()));
                    }
                });
            });
        }
    });
}

// ---- Tab 6: Portrait --------------------------------------------------------------

fn show_tab_portrait(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    recipe: &mut EditRecipe,
    is_layer: bool,
    delta: &mut EditDelta,
    out: &mut Output,
) {
    if !is_layer {
        // Face detection status card
        egui::Frame::NONE
            .fill(p.surface_elevated)
            .stroke(Stroke::new(1.0, p.hairline))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if let Some(ref busy) = st.extra.ai_busy_label {
                        ui.add(egui::Spinner::new().size(11.0).color(p.accent));
                        ui.label(RichText::new(busy).size(11.0).color(p.secondary));
                    } else if st.extra.has_faces {
                        let (ir, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
                        icons::paint(ui.painter(), ir, Icon::Person, p.accent);
                        ui.label(RichText::new("Faces detected · Non-destructive Face Masks").size(11.0).color(p.text));
                    } else {
                        let (ir, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
                        icons::paint(ui.painter(), ir, Icon::Person, p.tertiary);
                        ui.label(RichText::new("No faces detected yet").size(11.0).color(p.secondary));
                    }
                });
            });

        ui.add_space(6.0);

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
                out.actions.push(Action::SetPortraitSliders { sliders: *ps, commit: any_commit });
            }
        }) {
            *ps = PortraitSliders::default();
            out.actions.push(Action::SetPortraitSliders { sliders: *ps, commit: true });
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
    _st: &mut WindowUi,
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

    // 3. Monochrome Lab (B&W 6-hue mixer, 12 MonochromeStyle presets, 5-band structure, 8 ToningPresets + split toning)
    let mono_mod = recipe.black_and_white.is_some_and(|b| !b.is_default())
        || recipe.monochrome.is_some_and(|m| !m.is_identity());
    if widgets::collapsible_section_reset(ui, p, "adv-det-mono", "Monochrome Lab", false, mono_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 5.0;

        if !is_layer {
            let mut bw_en = recipe.black_and_white.is_some_and(|b| b.enabled);
            if ui.checkbox(&mut bw_en, "Enable Black & White").changed() {
                recipe.black_and_white.get_or_insert_with(BlackAndWhite::default).enabled = bw_en;
                delta.commit = true;
            }

            // 12 Built-in MonochromeStyle buttons
            ui.label(RichText::new("Monochrome Styles").size(10.5).color(p.secondary));
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                for style in MonochromeStyle::ALL {
                    if compact_pill(ui, p, None, monochrome_style_label(style), false).clicked() {
                        *recipe = style.applied(recipe, false);
                        delta.commit = true;
                    }
                }
            });

            // 6-Hue Channel Mixer
            ui.label(RichText::new("6-Hue Sensitivity Mixer").size(10.5).color(p.secondary));
            let bw = recipe.black_and_white.get_or_insert_with(BlackAndWhite::default);
            for (id, lbl, field) in [
                ("adv-bw-r", "Red", &mut bw.red),
                ("adv-bw-y", "Yellow", &mut bw.yellow),
                ("adv-bw-g", "Green", &mut bw.green),
                ("adv-bw-c", "Cyan", &mut bw.cyan),
                ("adv-bw-b", "Blue", &mut bw.blue),
                ("adv-bw-m", "Magenta", &mut bw.magenta),
            ] {
                let mut v = *field as f32;
                let r = widgets::precision_slider(ui, p, id, lbl, &mut v, -100.0..=100.0, 0.0, 0, "");
                if r.changed {
                    *field = f64::from(v);
                }
                delta.record(r, false);
            }
        }

        // 5-Band Tonal Structure (layer-capable!)
        ui.label(RichText::new("5-Band Tonal Structure").size(10.5).color(p.secondary));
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

        // 8 Darkroom Toning Presets + Silver/Paper Split Toning (global only)
        if !is_layer {
            ui.label(RichText::new("Darkroom Toning").size(10.5).color(p.secondary));
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                for preset in ToningPreset::ALL {
                    let active = mono.toning == preset.toning();
                    if compact_pill(ui, p, None, toning_preset_label(preset), active).clicked() {
                        mono.toning = preset.toning();
                        delta.commit = true;
                    }
                }
            });

            let mut sh = mono.toning.silver_hue as f32;
            let r = widgets::edit_slider_v2(
                ui, p, "adv-tone-sh", "Silver Hue", &mut sh, 0.0..=360.0, 60.0, 0, "°", SliderGradient::Hue, SliderScale::Linear,
            );
            if r.changed { mono.toning.silver_hue = f64::from(sh); }
            delta.record(r, false);

            let mut ss = mono.toning.silver_strength as f32;
            let r = widgets::precision_slider(ui, p, "adv-tone-ss", "Silver Strength", &mut ss, 0.0..=100.0, 0.0, 0, "");
            if r.changed { mono.toning.silver_strength = f64::from(ss); }
            delta.record(r, false);

            let mut ph = mono.toning.paper_hue as f32;
            let r = widgets::edit_slider_v2(
                ui, p, "adv-tone-ph", "Paper Hue", &mut ph, 0.0..=360.0, 85.0, 0, "°", SliderGradient::Hue, SliderScale::Linear,
            );
            if r.changed { mono.toning.paper_hue = f64::from(ph); }
            delta.record(r, false);

            let mut ps = mono.toning.paper_strength as f32;
            let r = widgets::precision_slider(ui, p, "adv-tone-ps", "Paper Strength", &mut ps, 0.0..=100.0, 0.0, 0, "");
            if r.changed { mono.toning.paper_strength = f64::from(ps); }
            delta.record(r, false);

            let mut bal = mono.toning.balance as f32;
            let r = widgets::precision_slider(ui, p, "adv-tone-bal", "Balance", &mut bal, -100.0..=100.0, 0.0, 0, "");
            if r.changed { mono.toning.balance = f64::from(bal); }
            delta.record(r, false);
        }

        if recipe.monochrome.is_some_and(|m| m.is_identity()) {
            recipe.monochrome = None;
        }
        if recipe.black_and_white.is_some_and(|b| b.is_default()) {
            recipe.black_and_white = None;
        }
    }) {
        recipe.monochrome = None;
        if !is_layer {
            recipe.black_and_white = None;
        }
        delta.commit = true;
    }

    if is_layer {
        return;
    }

    // 4. Sharpening
    let sh_mod = recipe.sharpening.is_some_and(|s| !s.is_default());
    if widgets::collapsible_section_reset(ui, p, "adv-det-sharp", "Sharpening", false, sh_mod, |ui| {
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

    // 5. Noise Reduction, Moiré & Purple Fringe
    let nr_mod = recipe.noise_reduction.is_some_and(|n| !n.is_default())
        || recipe.moire.is_some_and(|m| !m.is_default())
        || recipe.purple_fringe.is_some_and(|pf| !pf.is_identity());
    if widgets::collapsible_section_reset(ui, p, "adv-det-nr", "Noise, Moiré & Fringe", false, nr_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        let mut lum = recipe.noise_reduction.and_then(|n| n.luminance).unwrap_or(0.0) as f32;
        let r = widgets::precision_slider(ui, p, "adv-nr-lum", "Luminance NR", &mut lum, 0.0..=100.0, 0.0, 0, "");
        if r.changed { recipe.noise_reduction.get_or_insert_with(NoiseReduction::default).luminance = Some(f64::from(lum)); }
        delta.record(r, false);

        let mut col = recipe.noise_reduction.and_then(|n| n.color).unwrap_or(0.0) as f32;
        let r = widgets::precision_slider(ui, p, "adv-nr-col", "Color NR", &mut col, 0.0..=100.0, 0.0, 0, "");
        if r.changed { recipe.noise_reduction.get_or_insert_with(NoiseReduction::default).color = Some(f64::from(col)); }
        delta.record(r, false);

        let mut det = recipe.noise_reduction.and_then(|n| n.detail).unwrap_or(50.0) as f32;
        let r = widgets::precision_slider(ui, p, "adv-nr-det", "NR Detail", &mut det, 0.0..=100.0, 50.0, 0, "");
        if r.changed { recipe.noise_reduction.get_or_insert_with(NoiseReduction::default).detail = Some(f64::from(det)); }
        delta.record(r, false);

        let mut moi = recipe.moire.and_then(|m| m.amount).unwrap_or(0.0) as f32;
        let r = widgets::precision_slider(ui, p, "adv-det-moire", "Moiré", &mut moi, 0.0..=100.0, 0.0, 0, "");
        if r.changed { recipe.moire.get_or_insert_with(Moire::default).amount = Some(f64::from(moi)); }
        delta.record(r, false);

        let mut pf = recipe.purple_fringe.map_or(0.0, |v| v.amount) as f32;
        let r = widgets::precision_slider(ui, p, "adv-det-pf", "Purple Fringe", &mut pf, 0.0..=100.0, 0.0, 0, "");
        if r.changed { recipe.purple_fringe.get_or_insert_with(PurpleFringe::default).amount = f64::from(pf); }
        delta.record(r, false);
    }) {
        recipe.noise_reduction = None;
        recipe.moire = None;
        recipe.purple_fringe = None;
        delta.commit = true;
    }

    // 6. VignetteFull (all 6 fields)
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

    // 7. BurnEdges (Left, Right, Top, Bottom)
    let burn_mod = recipe.burn_edges.is_some_and(|b| !b.is_identity());
    if widgets::collapsible_section_reset(ui, p, "adv-det-burn", "Burn Edges", false, burn_mod, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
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
        let be = recipe.burn_edges.get_or_insert_with(BurnEdges::default);
        let edge: &mut BurnEdge = match edge_idx {
            1 => &mut be.right,
            2 => &mut be.top,
            3 => &mut be.bottom,
            _ => &mut be.left,
        };
        let mut st_v = edge.strength as f32;
        let r = widgets::precision_slider(ui, p, ("adv-be-s", edge_idx), "Strength", &mut st_v, 0.0..=100.0, 0.0, 0, "");
        if r.changed { edge.strength = f64::from(st_v); }
        delta.record(r, false);

        let mut sz_v = edge.size as f32;
        let r = widgets::precision_slider(ui, p, ("adv-be-sz", edge_idx), "Size", &mut sz_v, 0.0..=100.0, 50.0, 0, "");
        if r.changed { edge.size = f64::from(sz_v); }
        delta.record(r, false);

        let mut tr_v = edge.transition as f32;
        let r = widgets::precision_slider(ui, p, ("adv-be-tr", edge_idx), "Transition", &mut tr_v, 0.0..=100.0, 50.0, 0, "");
        if r.changed { edge.transition = f64::from(tr_v); }
        delta.record(r, false);

        if be.is_identity() {
            recipe.burn_edges = None;
        }
    }) {
        recipe.burn_edges = None;
        delta.commit = true;
    }

    // 8. GrainFull (4 Styles: Fine / Soft / Harsh / Film + Amount, Granularity, Hardness)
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

        let mut hard = gf.hardness as f32;
        let r = widgets::precision_slider(ui, p, "adv-gf-hard", "Hardness", &mut hard, -100.0..=100.0, 0.0, 0, "");
        if r.changed { gf.hardness = f64::from(hard); changed = true; }
        delta.record(r, false);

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
            .fill(p.accent.gamma_multiply(if p.dark { 0.14 } else { 0.09 }))
            .stroke(Stroke::new(1.0, p.accent.gamma_multiply(0.38)))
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
                    st.edit_mode = EditMode::Advanced;
                }
            });
    }

    ui.add_space(4.0);

    for section in EasySection::ALL {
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

                        let mut hl = recipe.high_dynamic_range.map_or(0.0, |h| h.highlights) as f32;
                        let r = widgets::precision_slider(ui, p, "e6-hl", "Highlights", &mut hl, -100.0..=100.0, 0.0, 0, "");
                        if r.changed { recipe.high_dynamic_range.get_or_insert_with(HighDynamicRange::default).highlights = f64::from(hl); }
                        delta.record(r, false);

                        let mut sh = recipe.high_dynamic_range.map_or(0.0, |h| h.shadows) as f32;
                        let r = widgets::precision_slider(ui, p, "e6-sh", "Shadows", &mut sh, -100.0..=100.0, 0.0, 0, "");
                        if r.changed { recipe.high_dynamic_range.get_or_insert_with(HighDynamicRange::default).shadows = f64::from(sh); }
                        delta.record(r, false);
                    }
                    EasySection::Color => {
                        if compact_pill(ui, p, Some(Icon::Sparkles), "Auto WB", false).clicked() {
                            out.actions.push(Action::AutoWhiteBalance);
                        }
                        let mut temp = recipe.white_balance.and_then(|w| w.temperature).unwrap_or(6500.0) as f32;
                        let r = widgets::edit_slider_v2(
                            ui, p, "e6-temp", "Warmth", &mut temp, 2000.0..=50000.0, 6500.0, 0, " K", SliderGradient::Kelvin, SliderScale::Mired,
                        );
                        if r.changed { recipe.white_balance.get_or_insert_with(WhiteBalance::default).temperature = Some(f64::from(temp)); }
                        delta.record(r, true);

                        let mut tint = recipe.white_balance.and_then(|w| w.tint).unwrap_or(0.0) as f32;
                        let r = widgets::precision_slider_gradient(ui, p, "e6-tint", "Tint", &mut tint, -150.0..=150.0, 0.0, 0, "", SliderGradient::Tint);
                        if r.changed { recipe.white_balance.get_or_insert_with(WhiteBalance::default).tint = Some(f64::from(tint)); }
                        delta.record(r, true);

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
                        let ps = &mut st.extra.portrait_sliders;
                        let mut sm = ps.skin_smoothing as f32;
                        let r = widgets::precision_slider(ui, p, "e6-prt-sm", "Skin Smoothing", &mut sm, 0.0..=100.0, 0.0, 0, "");
                        if r.changed || r.stopped {
                            ps.skin_smoothing = f64::from(sm);
                            out.actions.push(Action::SetPortraitSliders { sliders: *ps, commit: r.stopped });
                        }
                        let mut ev = ps.skin_evenness as f32;
                        let r = widgets::precision_slider(ui, p, "e6-prt-ev", "Skin Evenness", &mut ev, 0.0..=100.0, 0.0, 0, "");
                        if r.changed || r.stopped {
                            ps.skin_evenness = f64::from(ev);
                            out.actions.push(Action::SetPortraitSliders { sliders: *ps, commit: r.stopped });
                        }
                        let mut eb = ps.eye_brightness as f32;
                        let r = widgets::precision_slider(ui, p, "e6-prt-eb", "Eye Brilliance", &mut eb, 0.0..=100.0, 0.0, 0, "");
                        if r.changed || r.stopped {
                            ps.eye_brightness = f64::from(eb);
                            out.actions.push(Action::SetPortraitSliders { sliders: *ps, commit: r.stopped });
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
                        delta.record(r, false);
                    }
                    EasySection::Presets => {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                            if compact_pill(ui, p, Some(Icon::Sparkles), "Match Look…", false).clicked() {
                                out.actions.push(Action::PickLookMatchReferenceImage);
                            }
                            if compact_pill(ui, p, Some(Icon::Film), "Load LUT…", false).clicked() {
                                out.actions.push(Action::PickLutFile { slot_idx: 0 });
                            }
                        });
                        for style in f.styles.iter().take(6) {
                            if compact_pill(ui, p, None, &style.name, false).clicked() {
                                out.actions.push(Action::ApplyStyle(style.id.clone()));
                            }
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
                    out.actions.push(Action::SetPortraitSliders {
                        sliders: PortraitSliders::default(),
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

    // 1. Fanned 3-Thumbnail Stack (-6°, 0°, +6°)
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
        if s > 0 {
            min_stars = Some(min_stars.map_or(s, |m| m.min(s)));
            max_stars = Some(max_stars.map_or(s, |m| m.max(s)));
        }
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

    // 2. Rating & Tri-State Color Label Picker (dashed ring when mixed!)
    let uniform_stars = if all_same_rating { first_rating.unwrap_or(0) } else { 0 };
    if let Some(new_r) = widgets::star_rating_bar(ui, p, uniform_stars, 15.0) {
        out.actions.push(Action::SetRating(new_r));
    }
    if !all_same_rating
        && let (Some(lo), Some(hi)) = (min_stars, max_stars)
    {
        ui.label(RichText::new(format!("Mixed ratings: {lo}–{hi}★")).size(10.5).color(p.tertiary));
    }

    ui.add_space(6.0);
    let uniform_label = if all_same_label { first_label.as_ref().map(|o| o.as_deref()) } else { None };
    if let Some(next_lbl) = tristate_color_label_picker(ui, p, uniform_label, &present_labels) {
        out.actions.push(Action::SetColorLabel(next_lbl.map(str::to_owned)));
    }

    ui.add_space(8.0);

    // 3. Shared (solid) vs Partial (n/m outlined — click applies to all!) Batch Tag Chips
    widgets::collapsible_section(ui, p, "multi-tags-sec", "Batch Tags", true, None, |ui| {
        let total = f.selected_count.max(items.len()).max(1);
        let mut tag_counts: BTreeMap<&str, usize> = BTreeMap::new();
        for t in f.selected_tags {
            *tag_counts.entry(t.as_str()).or_insert(0) += 1;
        }
        // Also surface library tags with partial counts when present in sidebar_data
        if !f.selected_tags.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
                for (tag, cnt) in &tag_counts {
                    let is_shared = *cnt >= total || tag_counts.len() == f.selected_tags.len();
                    if is_shared {
                        if widgets::filter_chip(ui, p, tag) {
                            out.actions.push(Action::RemoveTag((*tag).to_owned()));
                        }
                    } else {
                        let lbl = format!("{tag} ({cnt}/{total})");
                        if compact_pill(ui, p, None, &lbl, false)
                            .on_hover_text("Click to apply tag to all selected items")
                            .clicked()
                        {
                            out.actions.push(Action::AddTag((*tag).to_owned()));
                        }
                    }
                }
            });
            ui.add_space(4.0);
        }

        // Partial tags from sidebar_data not yet on all selected items
        let partial_candidates: Vec<(&str, usize)> = f
            .sidebar_data
            .tags
            .iter()
            .filter(|(t, c)| *c > 0 && *c < total && !f.selected_tags.iter().any(|s| s == t))
            .take(4)
            .map(|(t, c)| (t.as_str(), *c))
            .collect();
        if !partial_candidates.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                for (tag, cnt) in partial_candidates {
                    let lbl = format!("{tag} {cnt}/{total}");
                    let resp = outlined_partial_tag_chip(ui, p, &lbl);
                    if resp.clicked() {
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

    // 4. Min–Max Capture / EXIF Summary & Camera List
    widgets::collapsible_section(ui, p, "multi-exif-range-sec", "Summary & Ranges", true, None, |ui| {
        egui::Grid::new("multi-exif-range-grid").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
            if !cameras.is_empty() {
                let cam_list: Vec<&str> = cameras.iter().map(String::as_str).collect();
                ui.label(RichText::new("Cameras").size(11.0).color(p.secondary));
                ui.add(egui::Label::new(RichText::new(cam_list.join(", ")).size(11.0).color(p.text)).wrap());
                ui.end_row();
            }
            if let (Some(lo), Some(hi)) = (min_date, max_date) {
                let d0 = crate::chrome::format_day((lo / 86_400.0).floor() as i32);
                let d1 = crate::chrome::format_day((hi / 86_400.0).floor() as i32);
                let range_s = if d0 == d1 { d0 } else { format!("{d0} – {d1}") };
                ui.label(RichText::new("Date").size(11.0).color(p.secondary));
                ui.label(RichText::new(range_s).font(FontId::new(11.0, FontFamily::Monospace)).color(p.text));
                ui.end_row();
            }
            if let Some(ex) = f.selected_exif {
                if let Some(iso) = ex.iso {
                    ui.label(RichText::new("ISO").size(11.0).color(p.secondary));
                    ui.label(RichText::new(format!("ISO {iso}")).font(FontId::new(11.0, FontFamily::Monospace)).color(p.text));
                    ui.end_row();
                }
                if let Some(ap) = ex.f_number {
                    ui.label(RichText::new("Aperture").size(11.0).color(p.secondary));
                    ui.label(RichText::new(format!("f/{ap:.1}")).font(FontId::new(11.0, FontFamily::Monospace)).color(p.text));
                    ui.end_row();
                }
                if let Some(sh) = ex.exposure_time_seconds
                    && sh > 0.0
                {
                    let s_txt = if sh < 1.0 { format!("1/{:.0} s", (1.0 / sh).round()) } else { format!("{sh:.1} s") };
                    ui.label(RichText::new("Shutter").size(11.0).color(p.secondary));
                    ui.label(RichText::new(s_txt).font(FontId::new(11.0, FontFamily::Monospace)).color(p.text));
                    ui.end_row();
                }
            }
        });
    });

    ui.add_space(6.0);

    // 5. Sync Edits to Selected, Selective Paste, Reject / Bin, Add to Album
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
        if compact_pill(ui, p, Some(Icon::Sliders), "Sync Edits to Selected", true).clicked() {
            out.actions.push(Action::DevelopSyncToSelected);
        }
        if compact_pill(ui, p, Some(Icon::Paste), "Selective Paste…", false).clicked() {
            st.paste_sheet.open = true;
        }
        if compact_pill(ui, p, Some(Icon::Reject), "Reject", rejected_n > 0).clicked() {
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
    let card_w = 78.0f32;
    let card_h = 58.0f32;

    // Back-to-front: -6° (item 2), +6° (item 1), 0° (item 0)
    let cards: [(usize, f32, Vec2); 3] = [
        (2, -6.0f32.to_radians(), Vec2::new(-14.0, 2.0)),
        (1, 6.0f32.to_radians(), Vec2::new(14.0, 2.0)),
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

        // Soft shadow polygon
        let shadow_pts: Vec<Pos2> = corners.iter().map(|&(dx, dy)| rot(dx, dy, 3.0)).collect();
        painter.add(Shape::convex_polygon(
            shadow_pts,
            Color32::from_black_alpha(if p.dark { 95 } else { 42 }),
            Stroke::NONE,
        ));

        let fill = if p.dark { Color32::from_rgb(0x28, 0x28, 0x2d) } else { Color32::from_rgb(0xe8, 0xe8, 0xee) };
        let card_pts: Vec<Pos2> = corners.iter().map(|&(dx, dy)| rot(dx, dy, 0.0)).collect();
        painter.add(Shape::convex_polygon(card_pts, fill, Stroke::new(1.0, p.pill_stroke)));

        // For the front 0° card, render actual thumbnail texture when loaded!
        if item_idx == 0
            && let Some(item) = items.first()
            && let Some(&tex) = f.filmstrip_thumbs.get(&item.key)
        {
            let img_rect = Rect::from_center_size(c, Vec2::new(card_w - 4.0, card_h - 4.0));
            let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
            painter.add(Shape::Rect(
                RectShape::filled(img_rect, CornerRadius::same(3), Color32::WHITE).with_texture(tex, uv),
            ));
        }
    }

    // Count pill badge at bottom-right of front card
    let badge_text = format!("{}", f.selected_count.max(items.len()));
    let badge_rect = Rect::from_center_size(Pos2::new(center.x + card_w * 0.45, center.y + card_h * 0.42), Vec2::new(26.0, 18.0));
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
        ui.painter().rect_stroke(rect, r, Stroke::new(1.0, p.accent.gamma_multiply(0.55)), StrokeKind::Inside);
        ui.painter().galley(
            Pos2::new(rect.left() + 7.0, rect.center().y - galley.size().y * 0.5),
            galley,
            if resp.hovered() { p.accent } else { p.secondary },
        );
    }
    resp.on_hover_text("Partial tag — click to apply to all selected items")
}
