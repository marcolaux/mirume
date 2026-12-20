use egui::{Align, CornerRadius, FontFamily, FontId, Layout, Margin, RichText, Stroke, Ui, Vec2};
use mirume_core::{FileMetadata, MediaKind};
use mirume_develop::portrait::PortraitSliders;
use mirume_develop::{
    BaseToneCurve, BlackAndWhite, Clarity, Dehaze, EditRecipe, Exposure, HighDynamicRange, Keystone, LensCorrection,
    LogInterpretation, NormalizedRect, WhiteBalance,
};
use mirume_session::Item as SessionItem;

use super::color_looks::{show_darkroom_toning_swatches, show_monochrome_styles_grid};
use super::{
    EditDelta, compact_pill, easy_section_label, opaque_tint, recipe_highlights_from_ui, ui_highlights_from_recipe,
};
use crate::design;
use crate::icons::Icon;
use crate::state::{Action, AdvancedEditTab, EasySection, EditMode, Frame, Output, OverlayTool, WindowUi};
use crate::theme::{Palette, semibold};
use crate::widgets::{self, SliderGradient, SliderScale};

// ---- Tab 1: Base ------------------------------------------------------------------

pub(super) fn show_tab_base(ui: &mut Ui, p: &Palette, f: &Frame<'_>, recipe: &mut EditRecipe, delta: &mut EditDelta) {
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
pub(super) fn show_tab_crop_optics(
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

pub(super) fn show_white_balance_section(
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

