use egui::epaint::{Mesh, PathShape, Vertex};
use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Layout, Pos2, Rect, RichText, Sense, Shape,
    Stroke, StrokeKind, Ui, Vec2,
};
use mirume_develop::params::bake_curve_lut;
use mirume_develop::{
    AdaptiveTone, CurvePoint, EditRecipe, Exposure, HighDynamicRange, Histogram, LevelsChannel, TonalityProtection,
    ToneCurve,
};

use super::base_optics::show_white_balance_section;
use super::{EditDelta, compact_pill, recipe_highlights_from_ui, ui_highlights_from_recipe};
use crate::icons::Icon;
use crate::state::{Action, CurveChannel, Frame, LevelsChannelChoice, Output, WindowUi};
use crate::theme::Palette;
use crate::widgets;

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
pub(super) fn show_tab_tone(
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

