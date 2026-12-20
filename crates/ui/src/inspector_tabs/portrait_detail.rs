use egui::{Align, CornerRadius, Layout, Margin, RichText, Sense, Stroke, Ui, Vec2};
use mirume_core::MediaKind;
use mirume_develop::portrait::PortraitSliders;
use mirume_develop::{
    BurnEdges, Clarity, ClarityMethod, Dehaze, EditRecipe, GrainKind, Moire, NoiseReduction, PurpleFringe, Sharpening,
    Smoothing,
};

use super::{EditDelta, compact_pill, compact_segmented_row, grain_kind_label, show_layer_global_only_notice};
use crate::icons::{self, Icon};
use crate::state::{Action, BurnEdgesTab, Frame, Output, WindowUi};
use crate::theme::Palette;
use crate::widgets;

// ---- Tab 6: Portrait --------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(super) fn show_tab_portrait(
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

pub(super) fn show_tab_detail(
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

