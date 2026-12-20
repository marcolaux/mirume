use egui::epaint::{Mesh, Vertex};
use egui::{
    Align, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Layout, Margin, Pos2, Rect, RichText, Sense, Shape,
    Stroke, StrokeKind, Ui, Vec2,
};
use mirume_core::MediaKind;
use mirume_develop::{
    ColorAdjustment, ColorBand, ColorEditor, ColorEditorRange, ColorFilter, EditRecipe, Exposure, Monochrome,
    MonochromeStyle, SkinTone, Toning, ToningPreset,
};

use super::color_wheels::{
    color_balance_wheel, color_filter_label, color_filter_swatch, show_hue_range_wheel,
};
use super::{
    EditDelta, bw_channel_gradient, color_band_label, color_band_rgb, color_filter_tooltip, compact_pill,
    compact_segmented_row, compact_segmented_row_marked, monochrome_style_label, oklch_to_srgb, opaque_tint,
    show_layer_global_only_notice, show_preview_thumb_card, toning_preset_label,
};
use crate::icons::Icon;
use crate::state::{Action, ColorBalanceTab, ColorEditorTab, Frame, Output, OverlayTool, WindowUi};
use crate::theme::{Palette, lerp_color, semibold};
use crate::widgets::{self, SliderGradient, SliderScale};

#[allow(clippy::too_many_arguments)]
pub(super) fn show_tab_color(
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

pub(super) fn show_darkroom_toning_swatches(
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

pub(super) fn show_monochrome_styles_grid(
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

pub(super) fn show_monochrome_section(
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

