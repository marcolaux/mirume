use egui::{
    Color32, CornerRadius, CursorIcon, FontFamily, FontId, Key, Modifiers, Pos2, Rect, Sense, Stroke, StrokeKind, Ui,
    Vec2,
};
use mirume_develop::{MaskLayer, MaskShape, NormalizedPoint, Retouch, RetouchMode};

use crate::inspector::ensure_mask_layers;
use crate::state::{Action, ActiveMagnifierUi, Frame, MagnifierKind, Output, WindowUi};

use super::hud::*;
use super::*;

// ============================================================================
// 5. Heal / Clone Retouch Overlay (Swift `drawRetouch` parity)
// ============================================================================

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct RetouchDragState {
    dragging_source: bool,
    dragging_stroke: bool,
    centroid: NormalizedPoint,
    last_pt: NormalizedPoint,
}

/// Computes the arithmetic centroid of all non-eraser brush stroke points on `layer`
/// (exact mirror of Swift `DevelopMaskOverlay.targetCentroid`).
pub(super) fn retouch_target_centroid(layer: &MaskLayer) -> Option<NormalizedPoint> {
    let mut sx = 0.0_f64;
    let mut sy = 0.0_f64;
    let mut n = 0usize;
    for comp in &layer.mask.components {
        if let MaskShape::Brush(strokes) = &comp.shape {
            for stroke in &strokes.strokes {
                if stroke.is_eraser {
                    continue;
                }
                for pt in &stroke.points {
                    sx += pt.x;
                    sy += pt.y;
                    n += 1;
                }
            }
        }
    }
    (n > 0).then(|| NormalizedPoint::new(sx / n as f64, sy / n as f64))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn show_retouch_overlay(
    ui: &mut Ui,
    photo_rect: Rect,
    image_rect: Rect,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
    mode: RetouchMode,
) -> bool {
    // Keyboard shortcuts: `[`/`]` radius (×0.8 / ×1.25), `⇧[`/`⇧]` hardness ±0.05, `E` eraser toggle.
    if !ui.ctx().egui_wants_keyboard_input() {
        ui.ctx().input_mut(|i| {
            if i.consume_key(Modifiers::NONE, Key::OpenBracket) {
                st.brush_radius_norm = (st.brush_radius_norm * 0.8).clamp(0.002, 0.25);
            } else if i.consume_key(Modifiers::NONE, Key::CloseBracket) {
                st.brush_radius_norm = (st.brush_radius_norm * 1.25).clamp(0.002, 0.25);
            } else if i.consume_key(Modifiers::SHIFT, Key::OpenBracket) {
                st.brush_hardness = (st.brush_hardness - 0.05).clamp(0.0, 1.0);
            } else if i.consume_key(Modifiers::SHIFT, Key::CloseBracket) {
                st.brush_hardness = (st.brush_hardness + 0.05).clamp(0.0, 1.0);
            } else if i.consume_key(Modifiers::NONE, Key::E) {
                st.brush_erase = !st.brush_erase;
            }
        });
    }

    let is_clone = mode == RetouchMode::Clone;
    let mut recipe = f.recipe.cloned().unwrap_or_default();
    let geom = recipe.geometry;
    let ks = recipe.keystone;
    let frame_size = frame_size_for(f);

    let existing_layers = recipe.effective_mask_layers();
    let active_retouch_idx = st
        .active_layer_idx
        .filter(|&idx| existing_layers.get(idx).is_some_and(|l| l.retouch.is_some()));

    let (l_idx, c_idx) = if let Some(idx) = active_retouch_idx {
        let layers = ensure_mask_layers(&mut recipe);
        let ci = layers[idx]
            .mask
            .components
            .iter()
            .position(|c| matches!(c.shape, MaskShape::Brush(_)))
            .unwrap_or(0);
        (idx, ci)
    } else {
        (existing_layers.len(), 0)
    };

    let state_id = ui.make_persistent_id(("overlay-retouch-anchor", l_idx));
    let mut drag = ui.ctx().data(|d| d.get_temp::<RetouchDragState>(state_id)).unwrap_or_default();
    let active_layer_ref = active_retouch_idx.and_then(|idx| existing_layers.get(idx));
    let centroid = active_layer_ref.and_then(retouch_target_centroid);
    let offset = active_layer_ref
        .and_then(|l| l.retouch)
        .map_or(NormalizedPoint::new(0.03, 0.0), |r| r.offset);

    let source_px = centroid.map(|c| {
        let src_pt = NormalizedPoint::new((c.x + offset.x).clamp(0.0, 1.0), (c.y + offset.y).clamp(0.0, 1.0));
        source_to_screen(src_pt, image_rect, geom.as_ref(), ks.as_ref(), frame_size)
    });

    let painter = ui.painter().with_clip_rect(photo_rect);
    let pin_r = source_long_edge_to_screen_px(st.brush_radius_norm, image_rect, geom.as_ref(), frame_size);
    let inner_r = (pin_r * st.brush_hardness.clamp(0.0, 1.0)).max(1.5);

    // Draw Swift `drawRetouch` overlays: target outlines (solid), offset source outlines (dashed),
    // dashed link line, target pin (3 pt), and draggable source ring (8 pt) + crosshair (±12 pt).
    if !st.bare_photo_judging
        && let Some(layer) = active_layer_ref
        && let Some(c_pt) = centroid
    {
        for comp in &layer.mask.components {
            if let MaskShape::Brush(strokes) = &comp.shape {
                for stroke in &strokes.strokes {
                    if stroke.is_eraser || stroke.points.is_empty() {
                        continue;
                    }
                    let sr = source_long_edge_to_screen_px(stroke.radius as f32, image_rect, geom.as_ref(), frame_size);
                    // Draw stroke endpoints/bounds crisply without noisy per-sample clutter.
                    let step = (stroke.points.len() / 12).max(1);
                    for (i, pt) in stroke.points.iter().enumerate() {
                        if i % step != 0 && i + 1 != stroke.points.len() {
                            continue;
                        }
                        let tp = source_to_screen(*pt, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                        let sp = source_to_screen(
                            NormalizedPoint::new((pt.x + offset.x).clamp(0.0, 1.0), (pt.y + offset.y).clamp(0.0, 1.0)),
                            image_rect,
                            geom.as_ref(),
                            ks.as_ref(),
                            frame_size,
                        );
                        painter.circle_stroke(tp, sr, Stroke::new(1.0, Color32::from_white_alpha(160)));
                        stroke_halo_circle(&painter, sp, sr, true, Color32::from_white_alpha(150));
                    }
                }
            }
        }
        let target_px = source_to_screen(c_pt, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
        if let Some(s_px) = source_px {
            stroke_halo_segment(&painter, target_px, s_px, true, false, f.palette.accent);
            paint_mask_dot(&painter, target_px, 3.0, Color32::WHITE);
            // Source marker: 8 pt ring + ±12 pt crosshair (Swift `DevelopMaskOverlay.drawRetouch`).
            stroke_halo_circle(&painter, s_px, 8.0, false, Color32::WHITE);
            stroke_halo_segment(
                &painter,
                Pos2::new(s_px.x - 12.0, s_px.y),
                Pos2::new(s_px.x + 12.0, s_px.y),
                false,
                false,
                f.palette.accent,
            );
            stroke_halo_segment(
                &painter,
                Pos2::new(s_px.x, s_px.y - 12.0),
                Pos2::new(s_px.x, s_px.y + 12.0),
                false,
                false,
                f.palette.accent,
            );
        }
    }

    let pan_override = is_canvas_pan_override(ui.ctx());
    let resp = ui.interact(photo_rect, state_id.with("hit"), overlay_canvas_sense(ui.ctx(), Sense::click_and_drag()));
    let retouch_hover = resp
        .hover_pos()
        .or_else(|| ui.ctx().input(|i| i.pointer.hover_pos()).filter(|p| photo_rect.contains(*p)));
    let over_stack = retouch_hover.is_some_and(|p| pointer_in_overlay_chrome(ui.ctx(), p));
    let alt = ui.ctx().input(|i| i.modifiers.alt);

    // `⌥` + scroll wheel / trackpad adjusts brush radius smoothly in Heal/Clone too.
    if alt && (resp.hovered() || ui.rect_contains_pointer(photo_rect)) {
        ui.ctx().input_mut(|i| {
            let dy = i.smooth_scroll_delta.y;
            if dy.abs() > 0.1 {
                let factor = (1.0_f32 + dy * 0.008_f32).clamp(0.7, 1.4);
                st.brush_radius_norm = (st.brush_radius_norm * factor).clamp(0.002, 0.25);
                i.smooth_scroll_delta.y = 0.0;
            }
        });
    }

    if !pan_override
        && let Some(hover_pos) = retouch_hover
        && !over_stack
        && !st.bare_photo_judging
    {
        let over_source = source_px.is_some_and(|s_px| hover_pos.distance(s_px) <= MASK_DOT_HIT_SLOP * 1.5);
        if drag.dragging_source {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        } else if over_source {
            ui.ctx().set_cursor_icon(CursorIcon::Grab);
        } else {
            ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
            let ring_col = if st.brush_erase {
                Color32::from_rgb(0xff, 0x5f, 0x56)
            } else {
                Color32::WHITE
            };
            stroke_halo_circle(&painter, hover_pos, pin_r, false, ring_col);
            if st.brush_hardness < 0.95 && inner_r < pin_r - 1.5 {
                stroke_halo_circle(&painter, hover_pos, inner_r, true, ring_col);
            }
        }
    }

    let press_origin = ui.ctx().input(|i| i.pointer.press_origin());
    let started_in_stack = press_origin.is_some_and(|p| pointer_in_overlay_chrome(ui.ctx(), p));
    let mut commit_recipe = false;
    let mut preview_recipe = false;

    if !started_in_stack
        && resp.clicked()
        && let Some(pos) = resp.interact_pointer_pos()
        && !pointer_in_overlay_chrome(ui.ctx(), pos)
    {
        let pt = screen_to_source(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
        if alt {
            // Option-click sets source offset relative to painted target centroid (Swift parity).
            if let Some(c_pt) = centroid
                && active_retouch_idx.is_some()
            {
                let next_offset = NormalizedPoint::new(pt.x - c_pt.x, pt.y - c_pt.y);
                let layers = ensure_mask_layers(&mut recipe);
                if let Some(l) = layers.get_mut(l_idx) {
                    l.retouch = Some(Retouch { mode, offset: next_offset });
                    commit_recipe = true;
                }
            }
        } else {
            if active_retouch_idx.is_none() {
                out.actions.push(Action::EnsureRetouchLayer { is_clone });
            }
            out.actions.push(Action::BrushDab {
                layer_idx: l_idx,
                component_idx: c_idx,
                point: pt,
                radius: st.brush_radius_norm,
                hardness: st.brush_hardness,
                flow: st.brush_flow,
                pressure: 1.0,
                erase: st.brush_erase,
                finished: true,
            });
        }
    } else if !started_in_stack
        && resp.drag_started()
        && let Some(pos) = press_origin.or_else(|| resp.interact_pointer_pos())
    {
        let pt = screen_to_source(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
        if let (Some(c_pt), Some(s_px)) = (centroid, source_px)
            && pos.distance(s_px) <= MASK_DOT_HIT_SLOP * 1.5
        {
            drag.dragging_source = true;
            drag.dragging_stroke = false;
            drag.centroid = c_pt;
        } else if !alt {
            if active_retouch_idx.is_none() {
                out.actions.push(Action::EnsureRetouchLayer { is_clone });
            }
            drag.dragging_source = false;
            drag.dragging_stroke = true;
            drag.last_pt = pt;
            out.actions.push(Action::BrushDab {
                layer_idx: l_idx,
                component_idx: c_idx,
                point: pt,
                radius: st.brush_radius_norm,
                hardness: st.brush_hardness,
                flow: st.brush_flow,
                pressure: 1.0,
                erase: st.brush_erase,
                finished: false,
            });
        }
    }

    if resp.dragged()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let pt = screen_to_source(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
        if drag.dragging_source && active_retouch_idx.is_some() {
            // Note: dragging retouch source does NOT set `is_mask_dragging` so red mask stays hidden (Swift parity).
            let next_offset = NormalizedPoint::new(pt.x - drag.centroid.x, pt.y - drag.centroid.y);
            let layers = ensure_mask_layers(&mut recipe);
            if let Some(l) = layers.get_mut(l_idx) {
                l.retouch = Some(Retouch { mode, offset: next_offset });
                preview_recipe = true;
            }
        } else if drag.dragging_stroke {
            drag.last_pt = pt;
            st.is_mask_dragging = true;
            out.actions.push(Action::BrushDab {
                layer_idx: l_idx,
                component_idx: c_idx,
                point: pt,
                radius: st.brush_radius_norm,
                hardness: st.brush_hardness,
                flow: st.brush_flow,
                pressure: 1.0,
                erase: st.brush_erase,
                finished: false,
            });
        }
    }

    if resp.drag_stopped() {
        if drag.dragging_source {
            commit_recipe = true;
            drag.dragging_source = false;
        } else if drag.dragging_stroke {
            drag.dragging_stroke = false;
            let pt = resp
                .interact_pointer_pos()
                .map(|pos| screen_to_source(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size))
                .unwrap_or(drag.last_pt);
            out.actions.push(Action::BrushDab {
                layer_idx: l_idx,
                component_idx: c_idx,
                point: pt,
                radius: st.brush_radius_norm,
                hardness: st.brush_hardness,
                flow: st.brush_flow,
                pressure: 1.0,
                erase: st.brush_erase,
                finished: true,
            });
        }
    }

    if consume_dismiss_overlay_key(ui) {
        dismiss_overlay_tool(st, out);
    }

    ui.ctx().data_mut(|d| d.insert_temp(state_id, drag));

    if commit_recipe {
        out.actions.push(Action::DevelopCommit(recipe));
    } else if preview_recipe {
        out.actions.push(Action::DevelopPreview { recipe, wb_dragging: true });
    }

    true
}

// ============================================================================
// 6. Eyedropper (WB, Color Range, Luminance Range & Skin Tone) Live 6× GPU Loupe
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum EyedropperKind {
    WhiteBalance,
    ColorRange,
    LuminanceRange,
    SkinTone,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn show_eyedropper_overlay(
    ui: &mut Ui,
    photo_rect: Rect,
    image_rect: Rect,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
    kind: EyedropperKind,
) -> bool {
    let geom = f.recipe.and_then(|r| r.geometry);
    let ks = f.recipe.and_then(|r| r.keystone);
    let frame_size = frame_size_for(f);

    let pan_override = is_canvas_pan_override(ui.ctx());
    let resp = ui.interact(
        photo_rect,
        ui.make_persistent_id(("overlay-eyedropper", kind)),
        overlay_canvas_sense(ui.ctx(), Sense::click()),
    );
    let hover_pos = resp
        .hover_pos()
        .or_else(|| ui.ctx().input(|i| i.pointer.hover_pos()).filter(|p| photo_rect.contains(*p)));
    let over_chrome = hover_pos.is_some_and(|p| pointer_in_overlay_chrome(ui.ctx(), p));
    if !pan_override && resp.hovered() && !over_chrome {
        ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
    }

    if !pan_override
        && !over_chrome
        && let Some(pos) = hover_pos
        && image_rect.intersect(photo_rect).contains(pos)
    {
        let norm = screen_to_norm(pos, image_rect);
        let loupe_center = pos;
        let loupe_radius = 34.0_f32;
        out.gpu_magnifier = Some(ActiveMagnifierUi {
            kind: MagnifierKind::Eyedropper,
            norm_pos: [norm.x as f32, norm.y as f32],
            center_pts: [loupe_center.x, loupe_center.y],
            radius_pts: loupe_radius,
            zoom: 6.0,
        });

        // Paint ONLY the transparent reticle ring, subtle 5×5 center-pixel highlight box,
        // and compact live RGB readout pill below — NEVER an opaque fill over the lens interior!
        let painter = ui.painter().with_clip_rect(photo_rect);
        let cell = 6.0_f32;
        let half_grid = cell * 2.5;
        let grid_col = Color32::from_white_alpha(48);
        for i in -2..=2 {
            let offset = (i as f32 - 0.5) * cell;
            if i >= -1 {
                painter.line_segment(
                    [
                        Pos2::new(loupe_center.x + offset, loupe_center.y - half_grid),
                        Pos2::new(loupe_center.x + offset, loupe_center.y + half_grid),
                    ],
                    Stroke::new(0.6, grid_col),
                );
                painter.line_segment(
                    [
                        Pos2::new(loupe_center.x - half_grid, loupe_center.y + offset),
                        Pos2::new(loupe_center.x + half_grid, loupe_center.y + offset),
                    ],
                    Stroke::new(0.6, grid_col),
                );
            }
        }
        let center_box = Rect::from_center_size(loupe_center, Vec2::splat(cell));
        painter.rect_stroke(
            center_box.expand(0.6),
            CornerRadius::ZERO,
            Stroke::new(0.9, Color32::from_black_alpha(150)),
            StrokeKind::Inside,
        );
        painter.rect_stroke(center_box, CornerRadius::ZERO, Stroke::new(1.4, f.palette.accent), StrokeKind::Inside);

        // Outer drop shadow + crisp circular ring.
        painter.circle_stroke(loupe_center, loupe_radius + 1.8, Stroke::new(2.8, Color32::from_black_alpha(72)));
        painter.circle_stroke(loupe_center, loupe_radius + 0.5, Stroke::new(2.0, Color32::from_black_alpha(150)));
        painter.circle_stroke(loupe_center, loupe_radius, Stroke::new(1.4, Color32::WHITE));

        // Compact live RGB + Zone readout pill with swatch dot below the reticle.
        if let Some(([r, g, b], zone)) = st.extra.pointer_rgb_zone {
            let ru = (r.clamp(0.0, 1.0) * 255.0).round() as u8;
            let gu = (g.clamp(0.0, 1.0) * 255.0).round() as u8;
            let bu = (b.clamp(0.0, 1.0) * 255.0).round() as u8;
            let swatch = Color32::from_rgb(ru, gu, bu);
            let readout = format!("R {ru:3}  G {gu:3}  B {bu:3}  ·  Z{zone}");
            let font = FontId::new(10.0, FontFamily::Monospace);
            let galley = painter.layout_no_wrap(readout, font, Color32::WHITE);
            let pill_w = galley.size().x + 26.0;
            let pill_h = 20.0;
            let below_y = loupe_center.y + loupe_radius + 16.0;
            let pill_y = if below_y + pill_h * 0.5 <= photo_rect.max.y - 6.0 {
                below_y
            } else {
                (loupe_center.y - loupe_radius - 16.0).max(photo_rect.min.y + pill_h * 0.5 + 6.0)
            };
            let min_x = photo_rect.min.x + pill_w * 0.5 + 6.0;
            let max_x = (photo_rect.max.x - pill_w * 0.5 - 6.0).max(min_x);
            let pill_x = loupe_center.x.clamp(min_x, max_x);
            let readout_rect = Rect::from_center_size(Pos2::new(pill_x, pill_y), Vec2::new(pill_w, pill_h));
            painter.rect_filled(
                readout_rect,
                CornerRadius::same(10),
                Color32::from_rgba_unmultiplied(0x14, 0x14, 0x18, 224),
            );
            painter.rect_stroke(
                readout_rect,
                CornerRadius::same(10),
                Stroke::new(0.8, Color32::from_white_alpha(64)),
                StrokeKind::Inside,
            );
            let dot_center = Pos2::new(readout_rect.min.x + 11.0, readout_rect.center().y);
            painter.circle_filled(dot_center, 4.5, swatch);
            painter.circle_stroke(dot_center, 4.5, Stroke::new(0.8, Color32::from_white_alpha(150)));
            let text_pos = Pos2::new(readout_rect.min.x + 20.0, readout_rect.center().y - galley.size().y * 0.5);
            painter.galley(text_pos, galley, Color32::WHITE);
        }
    }

    if resp.clicked()
        && let Some(pos) = resp.interact_pointer_pos()
        && !pointer_in_overlay_chrome(ui.ctx(), pos)
    {
        let pt = screen_to_source(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
        match kind {
            EyedropperKind::WhiteBalance => {
                out.actions.push(Action::PickWhiteBalanceAt(pt));
                dismiss_overlay_tool(st, out);
            }
            EyedropperKind::ColorRange => {
                out.actions.push(Action::SampleColorRangeAt {
                    layer_idx: st.active_layer_idx.unwrap_or(0),
                    component_idx: st.active_component_idx,
                    point: pt,
                });
                dismiss_overlay_tool(st, out);
            }
            EyedropperKind::LuminanceRange => {
                out.actions.push(Action::SampleLuminanceRangeAt {
                    layer_idx: st.active_layer_idx.unwrap_or(0),
                    component_idx: st.active_component_idx,
                    point: pt,
                });
                dismiss_overlay_tool(st, out);
            }
            EyedropperKind::SkinTone => {
                out.actions.push(Action::PickSkinToneAt(pt));
                dismiss_overlay_tool(st, out);
            }
        }
    } else if !ui.ctx().egui_wants_keyboard_input()
        && ui.ctx().input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
    {
        dismiss_overlay_tool(st, out);
    }

    true
}


pub(super) fn paint_loupe_reticle(ui: &Ui, photo_rect: Rect, image_rect: Rect, st: &WindowUi, f: &Frame<'_>) {
    let Some(pos) = ui.ctx().input(|i| i.pointer.hover_pos()) else { return };
    if !image_rect.intersect(photo_rect).contains(pos) {
        return;
    }
    let painter = ui.painter().with_clip_rect(photo_rect);
    let r = 46.0;
    painter.circle_stroke(pos, r, Stroke::new(2.2, Color32::from_black_alpha(150)));
    painter.circle_stroke(pos, r, Stroke::new(1.4, Color32::WHITE));
    painter.hline((pos.x - 8.0)..=(pos.x + 8.0), pos.y, Stroke::new(1.0, f.palette.accent));
    painter.vline(pos.x, (pos.y - 8.0)..=(pos.y + 8.0), Stroke::new(1.0, f.palette.accent));
    let badge = if let Some(z) = st.diagnostics.hovered_zone {
        const ROMAN_ZONES: [&str; 11] = ["0", "I", "II", "III", "IV", "V", "VI", "VII", "VIII", "IX", "X"];
        let sym = ROMAN_ZONES.get(z as usize).copied().unwrap_or("?");
        format!("100% · Z{sym}")
    } else {
        "100%".to_owned()
    };
    let font = FontId::new(10.0, FontFamily::Monospace);
    let galley = painter.layout_no_wrap(badge, font, Color32::WHITE);
    let pill_size = Vec2::new(galley.size().x + 10.0, galley.size().y + 4.0);
    let pill_rect = Rect::from_center_size(Pos2::new(pos.x, pos.y + r + 11.0), pill_size);
    let pill_radius = CornerRadius::same((pill_size.y * 0.5).round() as u8);
    painter.rect_filled(pill_rect, pill_radius, Color32::from_rgba_unmultiplied(0x14, 0x14, 0x18, 210));
    painter.rect_stroke(
        pill_rect,
        pill_radius,
        Stroke::new(0.8, Color32::from_white_alpha(45)),
        StrokeKind::Inside,
    );
    painter.galley(
        Pos2::new(pill_rect.center().x - galley.size().x * 0.5, pill_rect.center().y - galley.size().y * 0.5),
        galley,
        Color32::WHITE,
    );
}

