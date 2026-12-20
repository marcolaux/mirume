use egui::{Color32, CursorIcon, Key, Modifiers, Pos2, Rect, Sense, Ui, Vec2};
use mirume_develop::{
    AiSelection, EditRecipe, Geometry, Keystone, LinearGradient, MaskComponent, MaskLayer, MaskShape, NormalizedPoint,
    RadialFalloff, RadialGradient, SwiftMask,
};

use crate::inspector::ensure_mask_layers;
use crate::state::{Action, AiMaskRequestKind, Frame, Output, WindowUi};

use super::hud::*;
use super::*;

/// Consumes plain or Shift arrow keys (never Cmd/Alt/Ctrl) to nudge an active
/// Linear or Radial mask shape by `1 px` (`10 px` with `Shift`), matching Swift
/// `ViewerView.swift:1822-1842`.
pub(super) fn consume_gradient_nudge(ui: &Ui) -> Option<(i32, i32)> {
    if ui.ctx().egui_wants_keyboard_input() {
        return None;
    }
    ui.ctx().input_mut(|i| {
        for (mods, step) in [(Modifiers::SHIFT, 10), (Modifiers::NONE, 1)] {
            if i.consume_key(mods, Key::ArrowLeft) {
                return Some((-step, 0));
            }
            if i.consume_key(mods, Key::ArrowRight) {
                return Some((step, 0));
            }
            if i.consume_key(mods, Key::ArrowUp) {
                return Some((0, -step));
            }
            if i.consume_key(mods, Key::ArrowDown) {
                return Some((0, step));
            }
        }
        None
    })
}

pub(super) fn nudge_source_point(
    pt: NormalizedPoint,
    dx_px: i32,
    dy_px: i32,
    geom: Option<&Geometry>,
    ks: Option<&Keystone>,
    frame_size: (f64, f64),
) -> NormalizedPoint {
    let (ow, oh) = GeometryMath::output_size(
        geom,
        (frame_size.0.round().max(1.0) as u32, frame_size.1.round().max(1.0) as u32),
    );
    let mut out_pt = GeometryMath::output_point(pt, geom, ks, frame_size);
    out_pt.x += f64::from(dx_px) / f64::from(ow.max(1));
    out_pt.y += f64::from(dy_px) / f64::from(oh.max(1));
    let src = GeometryMath::source_point(out_pt, geom, ks, frame_size);
    let angle = geom.map_or(0.0, |g| g.angle);
    GeometryMath::clamp_point_to_rotated_frame(src, angle, frame_size)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum LinearZone {
    #[default]
    Outside,
    Start,
    End,
    Inside,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum LinearDragKind {
    #[default]
    None,
    SlideStart,
    SlideEnd,
    Move,
    Rotate,
    NewLinear,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct LinearDragState {
    kind: LinearDragKind,
    orig_start: NormalizedPoint,
    orig_end: NormalizedPoint,
    grab_src: NormalizedPoint,
    grab_angle: f32,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct LinearCreateDragState {
    start_src: NormalizedPoint,
    cur_src: NormalizedPoint,
}

/// Pure view-space linear gradient hit-testing (exact mirror of Swift `GradientHandles.linearZone`).
pub(super) fn linear_zone(p: Pos2, start: Pos2, end: Pos2, slop: f32) -> LinearZone {
    let axis = end - start;
    let len = axis.length();
    if len <= 0.001 {
        return if p.distance(start) <= slop { LinearZone::Start } else { LinearZone::Outside };
    }
    let u = axis / len;
    let t = (p - start).dot(u);
    let to_start = t.abs();
    let to_end = (t - len).abs();
    if to_start <= slop || to_end <= slop {
        if to_start <= to_end { LinearZone::Start } else { LinearZone::End }
    } else if t > 0.0 && t < len {
        LinearZone::Inside
    } else {
        LinearZone::Outside
    }
}

/// Projects `p` onto the fixed axis from `fixed` to `moving`, clamping length >= `4 pt`
/// so start/end lines never flip past each other (Swift `GradientHandles.slid`).
pub(super) fn linear_slid(p: Pos2, fixed: Pos2, moving: Pos2) -> Pos2 {
    let axis = moving - fixed;
    let len = axis.length();
    if len <= 0.001 {
        return p;
    }
    let u = axis / len;
    let t = (p - fixed).dot(u).max(4.0);
    fixed + u * t
}

/// Rotates `(start, end)` around their view-space midpoint by `pointer_angle - grab_angle`,
/// snapping the resulting axis angle to `15°` increments when `shift` is held
/// (Swift `GradientHandles.rotated`).
pub(super) fn linear_rotated(start: Pos2, end: Pos2, grab_angle: f32, pointer_angle: f32, shift: bool) -> (Pos2, Pos2) {
    let mid = Pos2::new((start.x + end.x) * 0.5, (start.y + end.y) * 0.5);
    let half = (end - start).length() * 0.5;
    let base_angle = (end.y - start.y).atan2(end.x - start.x);
    let mut angle = base_angle + (pointer_angle - grab_angle);
    if shift {
        let step = 15.0_f32.to_radians();
        angle = (angle / step).round() * step;
    }
    let dir = Vec2::new(angle.cos(), angle.sin()) * half;
    (mid - dir, mid + dir)
}

pub(super) fn active_layer_and_component<'a>(
    recipe: &'a mut EditRecipe,
    st: &WindowUi,
    fallback_shape: impl Fn() -> MaskShape,
    fallback_name: &str,
) -> (usize, usize, &'a mut MaskLayer) {
    let layers = ensure_mask_layers(recipe);
    let l_idx = st.active_layer_idx.filter(|&i| i < layers.len()).unwrap_or_else(|| {
        if layers.is_empty() {
            layers.push(MaskLayer::new(
                fallback_name,
                SwiftMask { components: vec![MaskComponent::new(fallback_shape())], feather: 0.0 },
                EditRecipe::default(),
            ));
        }
        0
    });
    let layer = &mut layers[l_idx];
    if layer.mask.components.is_empty() {
        layer.mask.components.push(MaskComponent::new(fallback_shape()));
    }
    let c_idx = st.active_component_idx.min(layer.mask.components.len() - 1);
    (l_idx, c_idx, layer)
}

pub(super) fn show_linear_mask_overlay(
    ui: &mut Ui,
    photo_rect: Rect,
    image_rect: Rect,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) -> bool {
    let mut recipe = f.recipe.cloned().unwrap_or_default();
    let geom = recipe.geometry;
    let ks = recipe.keystone;
    let frame_size = frame_size_for(f);

    let drag_id = ui.make_persistent_id("overlay-linear-grad");
    let state_id = drag_id.with("state");
    let create_id = drag_id.with("create");
    let (shift, cmd) = ui.ctx().input(|i| (i.modifiers.shift, i.modifiers.command));

    // Resolve existing active Linear component without creating phantom layers.
    let existing_linear = recipe.effective_mask_layers().get(st.active_layer_idx.unwrap_or(usize::MAX)).and_then(|l| {
        let ci = st.active_component_idx.min(l.mask.components.len().saturating_sub(1));
        match l.mask.components.get(ci).map(|c| &c.shape) {
            Some(MaskShape::Linear(g)) => Some((st.active_layer_idx.unwrap_or(0), ci, *g)),
            _ => None,
        }
    });

    let Some((l_idx, c_idx, mut grad)) = existing_linear else {
        let pan_override = is_canvas_pan_override(ui.ctx());
        let resp = ui.interact(photo_rect, drag_id, overlay_canvas_sense(ui.ctx(), Sense::click_and_drag()));
        let hover_pos = resp
            .hover_pos()
            .or_else(|| ui.ctx().input(|i| i.pointer.hover_pos()).filter(|p| photo_rect.contains(*p)));
        let over_stack = hover_pos.is_some_and(|p| pointer_in_overlay_chrome(ui.ctx(), p));
        if !pan_override && resp.hovered() && !over_stack {
            ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
        }

        let mut create_state = ui.ctx().data(|d| d.get_temp::<LinearCreateDragState>(create_id));
        let mut emit_commit = false;

        let press_origin = ui.ctx().input(|i| i.pointer.press_origin());
        if resp.drag_started()
            && let Some(pos) = press_origin.or_else(|| resp.interact_pointer_pos())
            && !pointer_in_overlay_chrome(ui.ctx(), pos)
        {
            let start_src = screen_to_source_unclamped(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
            let cs = LinearCreateDragState { start_src, cur_src: start_src };
            create_state = Some(cs);
            ui.ctx().data_mut(|d| d.insert_temp(create_id, cs));
        }

        if resp.dragged()
            && let Some(pos) = resp.interact_pointer_pos()
            && let Some(mut cs) = create_state
        {
            let mut end_pos = pos;
            if shift {
                let s_px = source_to_screen(cs.start_src, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                let d = end_pos - s_px;
                let step = 15.0_f32.to_radians();
                let a = (d.y.atan2(d.x) / step).round() * step;
                let len = d.length();
                end_pos = s_px + Vec2::new(a.cos(), a.sin()) * len;
            }
            cs.cur_src = screen_to_source_unclamped(end_pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
            create_state = Some(cs);
            ui.ctx().data_mut(|d| d.insert_temp(create_id, cs));
            st.is_mask_dragging = true;
        }

        if resp.drag_stopped()
            && let Some(mut cs) = ui.ctx().data_mut(|d| d.remove_temp::<LinearCreateDragState>(create_id))
        {
            if let Some(pos) = resp.interact_pointer_pos() {
                cs.cur_src = screen_to_source_unclamped(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
            }
            create_state = Some(cs);
            emit_commit = true;
        }

        if let Some(cs) = create_state {
            let p_start = source_to_screen(cs.start_src, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
            let p_end = source_to_screen(cs.cur_src, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
            let painter = ui.painter().with_clip_rect(photo_rect);
            let accent = f.palette.accent;
            draw_linear_handles_swift(&painter, photo_rect, p_start, p_end, Some(LinearZone::End), accent);

            if emit_commit {
                let layers = ensure_mask_layers(&mut recipe);
                let n = layers.len() + 1;
                let new_grad = LinearGradient { start: cs.start_src, end: cs.cur_src, tone: 0.0, color: 0.0 };
                layers.push(MaskLayer::new(
                    format!("Layer {n}"),
                    SwiftMask { components: vec![MaskComponent::new(MaskShape::Linear(new_grad))], feather: 0.0 },
                    EditRecipe::default(),
                ));
                st.active_layer_idx = Some(layers.len() - 1);
                st.active_component_idx = 0;
                out.actions.push(Action::DevelopCommit(recipe));
            }
        }

        if consume_dismiss_overlay_key(ui) {
            dismiss_overlay_tool(st, out);
        }
        return true;
    };

    let _ = ensure_mask_layers(&mut recipe);
    let mut changed = false;
    let mut commit = false;

    // Arrow-key nudging (`1 px`, `Shift` = `10 px` in output photo coordinates).
    if let Some((dx_px, dy_px)) = consume_gradient_nudge(ui) {
        grad.start = nudge_source_point(grad.start, dx_px, dy_px, geom.as_ref(), ks.as_ref(), frame_size);
        grad.end = nudge_source_point(grad.end, dx_px, dy_px, geom.as_ref(), ks.as_ref(), frame_size);
        if let Some(layers) = recipe.mask_layers.as_mut()
            && let Some(l) = layers.get_mut(l_idx)
            && let Some(c) = l.mask.components.get_mut(c_idx)
        {
            c.shape = MaskShape::Linear(grad);
        }
        commit = true;
    }

    let p_start = source_to_screen(grad.start, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
    let p_end = source_to_screen(grad.end, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
    let p_mid = Pos2::new((p_start.x + p_end.x) * 0.5, (p_start.y + p_end.y) * 0.5);

    let press_origin = ui.ctx().input(|i| i.pointer.press_origin());
    let pan_override = is_canvas_pan_override(ui.ctx());
    let resp = ui.interact(photo_rect, drag_id, overlay_canvas_sense(ui.ctx(), Sense::click_and_drag()));
    let hover_pos = resp
        .hover_pos()
        .or_else(|| ui.ctx().input(|i| i.pointer.hover_pos()).filter(|p| photo_rect.contains(*p)));
    let over_stack = hover_pos.is_some_and(|p| pointer_in_overlay_chrome(ui.ctx(), p));
    let started_in_stack = press_origin.is_some_and(|p| pointer_in_overlay_chrome(ui.ctx(), p));

    let cur_drag = ui.ctx().data(|d| d.get_temp::<LinearDragState>(state_id));
    let hover_zone = if !over_stack {
        hover_pos.map(|p| linear_zone(p, p_start, p_end, GRADIENT_HANDLE_HIT_SLOP))
    } else {
        None
    };

    // Start drag (Swift `DevelopMaskOverlay.mouseDown` for `.linear`).
    if !started_in_stack
        && resp.drag_started()
        && let Some(pos) = press_origin.or_else(|| resp.interact_pointer_pos())
    {
        if cmd {
            // `⌘`-drag draws a fresh linear gradient in place.
            let p_src = screen_to_source_unclamped(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
            grad.start = p_src;
            grad.end = p_src;
            changed = true;
            ui.ctx().data_mut(|d| {
                d.insert_temp(
                    state_id,
                    LinearDragState {
                        kind: LinearDragKind::NewLinear,
                        orig_start: p_src,
                        orig_end: p_src,
                        grab_src: p_src,
                        grab_angle: 0.0,
                    },
                );
            });
        } else {
            let zone = linear_zone(pos, p_start, p_end, GRADIENT_HANDLE_HIT_SLOP);
            let kind = match zone {
                LinearZone::Start => LinearDragKind::SlideStart,
                LinearZone::End => LinearDragKind::SlideEnd,
                LinearZone::Inside => LinearDragKind::Move,
                LinearZone::Outside => LinearDragKind::Rotate,
            };
            let grab_src = screen_to_source_unclamped(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
            let grab_angle = (pos.y - p_mid.y).atan2(pos.x - p_mid.x);
            ui.ctx().data_mut(|d| {
                d.insert_temp(
                    state_id,
                    LinearDragState {
                        kind,
                        orig_start: grad.start,
                        orig_end: grad.end,
                        grab_src,
                        grab_angle,
                    },
                );
            });
        }
    }

    let active_drag = ui.ctx().data(|d| d.get_temp::<LinearDragState>(state_id));
    if (resp.dragged() || resp.drag_stopped())
        && let Some(pos) = resp.interact_pointer_pos()
        && let Some(ds) = active_drag
        && ds.kind != LinearDragKind::None
    {
        if resp.dragged() {
            st.is_mask_dragging = true;
        }
        match ds.kind {
            LinearDragKind::SlideStart => {
                let s0 = source_to_screen(ds.orig_start, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                let e0 = source_to_screen(ds.orig_end, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                let next_s = linear_slid(pos, e0, s0);
                grad.start = screen_to_source_unclamped(next_s, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                grad.end = ds.orig_end;
                changed = true;
            }
            LinearDragKind::SlideEnd => {
                let s0 = source_to_screen(ds.orig_start, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                let e0 = source_to_screen(ds.orig_end, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                let next_e = linear_slid(pos, s0, e0);
                grad.start = ds.orig_start;
                grad.end = screen_to_source_unclamped(next_e, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                changed = true;
            }
            LinearDragKind::Move => {
                let p_now = screen_to_source_unclamped(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                let dx = p_now.x - ds.grab_src.x;
                let dy = p_now.y - ds.grab_src.y;
                grad.start = NormalizedPoint::new(ds.orig_start.x + dx, ds.orig_start.y + dy);
                grad.end = NormalizedPoint::new(ds.orig_end.x + dx, ds.orig_end.y + dy);
                changed = true;
            }
            LinearDragKind::Rotate => {
                let s0 = source_to_screen(ds.orig_start, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                let e0 = source_to_screen(ds.orig_end, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                let mid0 = Pos2::new((s0.x + e0.x) * 0.5, (s0.y + e0.y) * 0.5);
                let ptr_angle = (pos.y - mid0.y).atan2(pos.x - mid0.x);
                let (ns, ne) = linear_rotated(s0, e0, ds.grab_angle, ptr_angle, shift);
                grad.start = screen_to_source_unclamped(ns, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                grad.end = screen_to_source_unclamped(ne, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                changed = true;
            }
            LinearDragKind::NewLinear => {
                grad.start = ds.orig_start;
                grad.end = screen_to_source_unclamped(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                changed = true;
            }
            LinearDragKind::None => {}
        }
        if let Some(layers) = recipe.mask_layers.as_mut()
            && let Some(l) = layers.get_mut(l_idx)
            && let Some(c) = l.mask.components.get_mut(c_idx)
        {
            c.shape = MaskShape::Linear(grad);
        }
    }

    if resp.drag_stopped() {
        let had = ui
            .ctx()
            .data_mut(|d| d.remove_temp::<LinearDragState>(state_id))
            .is_some_and(|ds| ds.kind != LinearDragKind::None);
        ui.ctx().data_mut(|d| d.remove_temp::<LinearCreateDragState>(create_id));
        if had {
            commit = true;
        }
    }

    // Cursor feedback (Swift `DevelopMaskOverlay.cursor`).
    if !pan_override && !over_stack && !st.bare_photo_judging {
        let axis_angle = (p_end.y - p_start.y).atan2(p_end.x - p_start.x);
        if let Some(ds) = active_drag.filter(|d| d.kind != LinearDragKind::None && resp.dragged()) {
            let icon = match ds.kind {
                LinearDragKind::Move => CursorIcon::Grabbing,
                LinearDragKind::SlideStart | LinearDragKind::SlideEnd => resize_cursor_for_angle(axis_angle),
                LinearDragKind::Rotate => CursorIcon::Grabbing,
                LinearDragKind::NewLinear | LinearDragKind::None => CursorIcon::Crosshair,
            };
            ui.ctx().set_cursor_icon(icon);
        } else if let Some(z) = hover_zone {
            let icon = if cmd {
                CursorIcon::Crosshair
            } else {
                match z {
                    LinearZone::Inside => CursorIcon::Grab,
                    LinearZone::Start | LinearZone::End => resize_cursor_for_angle(axis_angle),
                    LinearZone::Outside => CursorIcon::Grab,
                }
            };
            ui.ctx().set_cursor_icon(icon);
        }
    }

    // Render Swift-parity handles (hidden during Bare-Photo Judge Rule).
    if !st.bare_photo_judging {
        let p_s = source_to_screen(grad.start, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
        let p_e = source_to_screen(grad.end, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
        let lit_zone = cur_drag
            .filter(|d| d.kind != LinearDragKind::None && resp.dragged())
            .map(|d| match d.kind {
                LinearDragKind::SlideStart => LinearZone::Start,
                LinearDragKind::SlideEnd | LinearDragKind::NewLinear => LinearZone::End,
                LinearDragKind::Move => LinearZone::Inside,
                LinearDragKind::Rotate | LinearDragKind::None => LinearZone::Outside,
            })
            .or(hover_zone);
        let painter = ui.painter().with_clip_rect(photo_rect);
        draw_linear_handles_swift(&painter, photo_rect, p_s, p_e, lit_zone, f.palette.accent);
    }

    if consume_dismiss_overlay_key(ui) {
        dismiss_overlay_tool(st, out);
    }

    if commit {
        out.actions.push(Action::DevelopCommit(recipe));
    } else if changed {
        out.actions.push(Action::DevelopPreview { recipe, wb_dragging: true });
    }

    true
}

/// Draws the three full-span perpendicular lines (Start solid, End solid, Mid dashed `[5, 4]`),
/// the rotation guide line when outside/rotating, and crisp dots (`start`/`end` 6 pt, `mid` 4 pt),
/// matching Swift `DevelopMaskOverlay.drawLinearHandles`.
pub(super) fn draw_linear_handles_swift(
    painter: &egui::Painter,
    bounds: Rect,
    start: Pos2,
    end: Pos2,
    lit: Option<LinearZone>,
    accent: Color32,
) {
    let mid = Pos2::new((start.x + end.x) * 0.5, (start.y + end.y) * 0.5);
    let axis = end - start;
    let len = axis.length();
    if len > 0.5 {
        let across = Vec2::new(-axis.y / len, axis.x / len);
        let reach = bounds.width().hypot(bounds.height());
        let span = across * reach;
        stroke_halo_segment(painter, start - span, start + span, false, lit == Some(LinearZone::Start), accent);
        stroke_halo_segment(painter, end - span, end + span, false, lit == Some(LinearZone::End), accent);
        stroke_halo_segment(painter, mid - span, mid + span, true, lit == Some(LinearZone::Inside), accent);
        if lit == Some(LinearZone::Outside) {
            stroke_halo_segment(painter, start, end, true, true, accent);
        }
    }
    paint_mask_dot(painter, start, 6.0, Color32::WHITE);
    paint_mask_dot(painter, end, 6.0, Color32::WHITE);
    paint_mask_dot(painter, mid, 4.0, Color32::WHITE);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum RadialZone {
    #[default]
    Outside,
    Center,
    Inside,
    Outline,
    Feather,
    Knob,
    FeatherDot,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum RadialDragKind {
    #[default]
    None,
    Move,
    Resize,
    Knob,
    Rotate,
    Feather,
    NewRadial,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct RadialDragState {
    kind: RadialDragKind,
    orig: RadialGradient,
    grab_src: NormalizedPoint,
    grab_angle: f64,
    weights: (f64, f64),
    anchored: bool,
}

impl Default for RadialDragState {
    fn default() -> Self {
        Self {
            kind: RadialDragKind::None,
            orig: RadialGradient {
                center: NormalizedPoint::new(0.5, 0.5),
                radius_x: 0.25,
                radius_y: 0.18,
                angle: 0.0,
                feather: 50.0,
                falloff: RadialFalloff::Plain,
                tone: 0.0,
                color: 0.0,
            },
            grab_src: NormalizedPoint::new(0.5, 0.5),
            grab_angle: 0.0,
            weights: (1.0, 1.0),
            anchored: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct RadialCreateDragState {
    center_src: NormalizedPoint,
    cur_src: NormalizedPoint,
}

/// View-space scale: logical screen points per source pixel.
pub(super) fn source_px_to_screen_scale(image_rect: Rect, geom: Option<&Geometry>, frame_size: (f64, f64)) -> f64 {
    let (turned_w, turned_h) = match geom {
        Some(g) => GeometryMath::turned_size(frame_size, g),
        None => frame_size,
    };
    let crop_w = match geom {
        Some(g) => GeometryMath::effective_crop(g, (turned_w, turned_h)).width,
        None => 1.0,
    };
    let crop_w_px = (crop_w * turned_w).max(1.0);
    (f64::from(image_rect.width()) / crop_w_px).max(1e-4)
}

/// Pure radial zone classification (exact mirror of Swift `GradientHandles.radialZone`).
pub(super) fn radial_zone_from_local(
    lx: f64,
    ly: f64,
    rx: f64,
    ry: f64,
    feather: f64,
    scale: f64,
    slop: f64,
) -> RadialZone {
    let dist = lx.hypot(ly);
    if dist * scale <= slop {
        return RadialZone::Center;
    }
    let rx = rx.max(1.0);
    let ry = ry.max(1.0);
    let rho = (lx / rx).hypot(ly / ry);
    let reach = if rho > 1e-6 { dist / rho } else { rx };
    let ring = 1.0 + feather.clamp(0.0, 100.0) / 100.0;
    if (rho - 1.0).abs() * reach * scale <= slop {
        return RadialZone::Outline;
    }
    if feather > 0.0 && (rho - ring).abs() * reach * scale <= slop {
        return RadialZone::Feather;
    }
    if rho < 1.0 {
        RadialZone::Inside
    } else if feather > 0.0 && rho < ring {
        RadialZone::Feather
    } else {
        RadialZone::Outside
    }
}

/// Smooth axis resize weights `(cos²φ, sin²φ)` (Swift `GradientHandles.resizeWeights`).
pub(super) fn radial_resize_weights(lx: f64, ly: f64, rx: f64, ry: f64) -> (f64, f64) {
    let phi = (ly / ry.max(1.0)).atan2(lx / rx.max(1.0));
    let c = phi.cos();
    let s = phi.sin();
    (c * c, s * s)
}

/// Applies directional radial resize with optional `Shift` proportional scaling and
/// `Option` anchored opposite edge (Swift `GradientHandles.resized`).
pub(super) fn radial_resized(
    orig: &RadialGradient,
    lx: f64,
    ly: f64,
    weights: (f64, f64),
    proportional: bool,
    anchored: bool,
    frame_size: (f64, f64),
) -> RadialGradient {
    let src_w = frame_size.0.max(1.0);
    let src_h = frame_size.1.max(1.0);
    let long = src_w.max(src_h);
    let rx = (orig.radius_x * long).max(1.0);
    let ry = (orig.radius_y * long).max(1.0);
    let rho = (lx / rx).hypot(ly / ry);
    let grow = rho - 1.0;
    let w = if proportional { (1.0, 1.0) } else { weights };
    let min_r = 0.002 * long;
    let new_rx = (rx * (1.0 + grow * w.0)).max(min_r);
    let new_ry = (ry * (1.0 + grow * w.1)).max(min_r);

    let mut out = *orig;
    out.radius_x = (new_rx / long).clamp(0.002, 2.0);
    out.radius_y = (new_ry / long).clamp(0.002, 2.0);

    if anchored {
        let sign_x = if lx >= 0.0 { 1.0 } else { -1.0 };
        let sign_y = if ly >= 0.0 { 1.0 } else { -1.0 };
        let shift_lx = (new_rx - rx) * sign_x * w.0;
        let shift_ly = (new_ry - ry) * sign_y * w.1;
        let (sin_a, cos_a) = orig.angle.to_radians().sin_cos();
        let dx_px = shift_lx * cos_a - shift_ly * sin_a;
        let dy_px = shift_lx * sin_a + shift_ly * cos_a;
        out.center = NormalizedPoint::new(orig.center.x + dx_px / src_w, orig.center.y + dy_px / src_h);
    }
    out
}

pub(super) fn wrap_angle_deg(mut deg: f64) -> f64 {
    deg = (deg + 180.0).rem_euclid(360.0) - 180.0;
    if deg <= -180.0 { deg + 360.0 } else { deg }
}

pub(super) fn radial_pointer_angle_deg(
    center: NormalizedPoint,
    pos: Pos2,
    image_rect: Rect,
    geom: Option<&Geometry>,
    ks: Option<&Keystone>,
    frame_size: (f64, f64),
) -> f64 {
    let src = screen_to_source_unclamped(pos, image_rect, geom, ks, frame_size);
    let dx = (src.x - center.x) * frame_size.0.max(1.0);
    let dy = (src.y - center.y) * frame_size.1.max(1.0);
    dy.atan2(dx).to_degrees()
}

pub(super) fn build_radial_from_drag(
    center: NormalizedPoint,
    cur: NormalizedPoint,
    frame_size: (f64, f64),
    is_control_point: bool,
    shift: bool,
) -> RadialGradient {
    let src_w = frame_size.0.max(1.0);
    let src_h = frame_size.1.max(1.0);
    let long = src_w.max(src_h);
    let dx_px = ((cur.x - center.x) * src_w).abs();
    let dy_px = ((cur.y - center.y) * src_h).abs();
    let (rx, ry) = if is_control_point || shift {
        let r = (dx_px.hypot(dy_px) / long).clamp(0.002, 1.5);
        (r, r)
    } else {
        ((dx_px / long).clamp(0.002, 1.5), (dy_px / long).clamp(0.002, 1.5))
    };
    RadialGradient {
        center,
        radius_x: rx,
        radius_y: ry,
        angle: 0.0,
        feather: if is_control_point { 100.0 } else { 50.0 },
        falloff: if is_control_point { RadialFalloff::Bell } else { RadialFalloff::Plain },
        tone: if is_control_point { 50.0 } else { 0.0 },
        color: if is_control_point { 50.0 } else { 0.0 },
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn show_radial_mask_overlay(
    ui: &mut Ui,
    photo_rect: Rect,
    image_rect: Rect,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
    is_control_point: bool,
) -> bool {
    let mut recipe = f.recipe.cloned().unwrap_or_default();
    let geom = recipe.geometry;
    let ks = recipe.keystone;
    let frame_size = frame_size_for(f);

    let drag_id = ui.make_persistent_id(("overlay-radial-grad", is_control_point));
    let state_id = drag_id.with("state");
    let create_id = drag_id.with("create");
    let (shift, alt, cmd) = ui.ctx().input(|i| (i.modifiers.shift, i.modifiers.alt, i.modifiers.command));

    // Resolve existing active Radial component without creating phantom layers.
    let existing_radial = recipe.effective_mask_layers().get(st.active_layer_idx.unwrap_or(usize::MAX)).and_then(|l| {
        let ci = st.active_component_idx.min(l.mask.components.len().saturating_sub(1));
        match l.mask.components.get(ci).map(|c| &c.shape) {
            Some(MaskShape::Radial(g)) => Some((st.active_layer_idx.unwrap_or(0), ci, *g)),
            _ => None,
        }
    });

    let Some((l_idx, c_idx, mut grad)) = existing_radial else {
        let pan_override = is_canvas_pan_override(ui.ctx());
        let resp = ui.interact(photo_rect, drag_id, overlay_canvas_sense(ui.ctx(), Sense::click_and_drag()));
        let hover_pos = resp
            .hover_pos()
            .or_else(|| ui.ctx().input(|i| i.pointer.hover_pos()).filter(|p| photo_rect.contains(*p)));
        let over_stack = hover_pos.is_some_and(|p| pointer_in_overlay_chrome(ui.ctx(), p));
        if !pan_override && resp.hovered() && !over_stack {
            ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
        }

        let mut create_state = ui.ctx().data(|d| d.get_temp::<RadialCreateDragState>(create_id));
        let mut emit_commit = false;

        let press_origin = ui.ctx().input(|i| i.pointer.press_origin());
        if resp.drag_started()
            && let Some(pos) = press_origin.or_else(|| resp.interact_pointer_pos())
            && !pointer_in_overlay_chrome(ui.ctx(), pos)
        {
            let center_src = screen_to_source_unclamped(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
            let cs = RadialCreateDragState { center_src, cur_src: center_src };
            create_state = Some(cs);
            ui.ctx().data_mut(|d| d.insert_temp(create_id, cs));
        }

        if resp.dragged()
            && let Some(pos) = resp.interact_pointer_pos()
            && let Some(mut cs) = create_state
        {
            cs.cur_src = screen_to_source_unclamped(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
            create_state = Some(cs);
            ui.ctx().data_mut(|d| d.insert_temp(create_id, cs));
            st.is_mask_dragging = true;
        }

        if resp.drag_stopped()
            && let Some(mut cs) = ui.ctx().data_mut(|d| d.remove_temp::<RadialCreateDragState>(create_id))
        {
            if let Some(pos) = resp.interact_pointer_pos() {
                cs.cur_src = screen_to_source_unclamped(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
            }
            create_state = Some(cs);
            emit_commit = true;
        }

        if let Some(cs) = create_state {
            let new_grad = build_radial_from_drag(cs.center_src, cs.cur_src, frame_size, is_control_point, shift);
            let painter = ui.painter().with_clip_rect(photo_rect);
            let px_scale = source_px_to_screen_scale(image_rect, geom.as_ref(), frame_size);
            draw_radial_handles_swift(
                &painter,
                &new_grad,
                image_rect,
                geom.as_ref(),
                ks.as_ref(),
                frame_size,
                px_scale,
                Some(RadialZone::Outline),
                f.palette.accent,
            );

            if emit_commit {
                let layers = ensure_mask_layers(&mut recipe);
                let n = layers.len() + 1;
                layers.push(MaskLayer::new(
                    format!("Layer {n}"),
                    SwiftMask { components: vec![MaskComponent::new(MaskShape::Radial(new_grad))], feather: 0.0 },
                    EditRecipe::default(),
                ));
                st.active_layer_idx = Some(layers.len() - 1);
                st.active_component_idx = 0;
                out.actions.push(Action::DevelopCommit(recipe));
            }
        }

        if consume_dismiss_overlay_key(ui) {
            dismiss_overlay_tool(st, out);
        }
        return true;
    };

    let _ = ensure_mask_layers(&mut recipe);
    let mut changed = false;
    let mut commit = false;

    // Arrow-key nudging (`1 px`, `Shift` = `10 px` in output photo coordinates).
    if let Some((dx_px, dy_px)) = consume_gradient_nudge(ui) {
        grad.center = nudge_source_point(grad.center, dx_px, dy_px, geom.as_ref(), ks.as_ref(), frame_size);
        if let Some(layers) = recipe.mask_layers.as_mut()
            && let Some(l) = layers.get_mut(l_idx)
            && let Some(c) = l.mask.components.get_mut(c_idx)
        {
            c.shape = MaskShape::Radial(grad);
        }
        commit = true;
    }

    let src_w = frame_size.0.max(1.0);
    let src_h = frame_size.1.max(1.0);
    let long = src_w.max(src_h);
    let px_scale = source_px_to_screen_scale(image_rect, geom.as_ref(), frame_size);
    let rx_px = (grad.radius_x * long).max(1.0);
    let ry_px = (grad.radius_y * long).max(1.0);
    let ring = 1.0 + grad.feather.clamp(0.0, 100.0) / 100.0;

    let center_px = source_to_screen(grad.center, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
    let knob_px = radial_local_to_screen(
        &grad,
        rx_px + 26.0 / px_scale.max(0.001),
        0.0,
        image_rect,
        geom.as_ref(),
        ks.as_ref(),
        frame_size,
    );
    let f45 = std::f64::consts::FRAC_1_SQRT_2;
    let feather_dot_px = radial_local_to_screen(
        &grad,
        rx_px * ring * f45,
        ry_px * ring * f45,
        image_rect,
        geom.as_ref(),
        ks.as_ref(),
        frame_size,
    );

    let hit_radial_zone = |pos: Pos2, g: &RadialGradient| -> RadialZone {
        let cur_rx = (g.radius_x * long).max(1.0);
        let cur_ry = (g.radius_y * long).max(1.0);
        let cur_ring = 1.0 + g.feather.clamp(0.0, 100.0) / 100.0;
        let k_px = radial_local_to_screen(
            g,
            cur_rx + 26.0 / px_scale.max(0.001),
            0.0,
            image_rect,
            geom.as_ref(),
            ks.as_ref(),
            frame_size,
        );
        if pos.distance(k_px) <= MASK_DOT_HIT_SLOP {
            return RadialZone::Knob;
        }
        let fd_px = radial_local_to_screen(
            g,
            cur_rx * cur_ring * f45,
            cur_ry * cur_ring * f45,
            image_rect,
            geom.as_ref(),
            ks.as_ref(),
            frame_size,
        );
        if pos.distance(fd_px) <= MASK_DOT_HIT_SLOP {
            return RadialZone::FeatherDot;
        }
        let (lx, ly) = radial_screen_to_local(g, pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
        radial_zone_from_local(lx, ly, cur_rx, cur_ry, g.feather, px_scale, f64::from(GRADIENT_HANDLE_HIT_SLOP))
    };

    let press_origin = ui.ctx().input(|i| i.pointer.press_origin());
    let pan_override = is_canvas_pan_override(ui.ctx());
    let resp = ui.interact(photo_rect, drag_id, overlay_canvas_sense(ui.ctx(), Sense::click_and_drag()));
    let hover_pos = resp
        .hover_pos()
        .or_else(|| ui.ctx().input(|i| i.pointer.hover_pos()).filter(|p| photo_rect.contains(*p)));
    let over_stack = hover_pos.is_some_and(|p| pointer_in_overlay_chrome(ui.ctx(), p));
    let started_in_stack = press_origin.is_some_and(|p| pointer_in_overlay_chrome(ui.ctx(), p));

    let hover_zone = if !over_stack { hover_pos.map(|p| hit_radial_zone(p, &grad)) } else { None };

    if !started_in_stack
        && resp.drag_started()
        && let Some(pos) = press_origin.or_else(|| resp.interact_pointer_pos())
    {
        let p_src = screen_to_source_unclamped(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
        if cmd {
            // `⌘`-drag draws a fresh radial ellipse from center outward, preserving falloff/selectivity/feather.
            grad.center = p_src;
            grad.radius_x = 0.002;
            grad.radius_y = 0.002;
            grad.angle = 0.0;
            changed = true;
            ui.ctx().data_mut(|d| {
                d.insert_temp(
                    state_id,
                    RadialDragState {
                        kind: RadialDragKind::NewRadial,
                        orig: grad,
                        grab_src: p_src,
                        grab_angle: 0.0,
                        weights: (1.0, 1.0),
                        anchored: false,
                    },
                );
            });
        } else {
            let zone = hit_radial_zone(pos, &grad);
            let (lx, ly) = radial_screen_to_local(&grad, pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
            let weights = radial_resize_weights(lx, ly, rx_px, ry_px);
            let grab_angle = radial_pointer_angle_deg(grad.center, pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
            let kind = match zone {
                RadialZone::Center | RadialZone::Inside => RadialDragKind::Move,
                RadialZone::Outline => RadialDragKind::Resize,
                RadialZone::Knob => RadialDragKind::Knob,
                RadialZone::Outside => RadialDragKind::Rotate,
                RadialZone::Feather | RadialZone::FeatherDot => RadialDragKind::Feather,
            };
            ui.ctx().data_mut(|d| {
                d.insert_temp(
                    state_id,
                    RadialDragState {
                        kind,
                        orig: grad,
                        grab_src: p_src,
                        grab_angle,
                        weights,
                        anchored: alt,
                    },
                );
            });
        }
    }

    let active_drag = ui.ctx().data(|d| d.get_temp::<RadialDragState>(state_id));
    if (resp.dragged() || resp.drag_stopped())
        && let Some(pos) = resp.interact_pointer_pos()
        && let Some(ds) = active_drag
        && ds.kind != RadialDragKind::None
    {
        if resp.dragged() {
            st.is_mask_dragging = true;
        }
        match ds.kind {
            RadialDragKind::Move => {
                let p_now = screen_to_source_unclamped(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                grad.center = NormalizedPoint::new(
                    ds.orig.center.x + (p_now.x - ds.grab_src.x),
                    ds.orig.center.y + (p_now.y - ds.grab_src.y),
                );
                changed = true;
            }
            RadialDragKind::Resize => {
                let (lx, ly) = radial_screen_to_local(&ds.orig, pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                let proportional = shift || (is_control_point && (ds.orig.radius_x - ds.orig.radius_y).abs() < 1e-4);
                grad = radial_resized(&ds.orig, lx, ly, ds.weights, proportional, ds.anchored, frame_size);
                changed = true;
            }
            RadialDragKind::Knob => {
                let mut angle =
                    radial_pointer_angle_deg(ds.orig.center, pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                if shift {
                    angle = (angle / 15.0).round() * 15.0;
                }
                grad.angle = wrap_angle_deg(angle);
                changed = true;
            }
            RadialDragKind::Rotate => {
                let ptr_angle =
                    radial_pointer_angle_deg(ds.orig.center, pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                let mut angle = ds.orig.angle + (ptr_angle - ds.grab_angle);
                if shift {
                    angle = (angle / 15.0).round() * 15.0;
                }
                grad.angle = wrap_angle_deg(angle);
                changed = true;
            }
            RadialDragKind::Feather => {
                let (lx, ly) = radial_screen_to_local(&ds.orig, pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                let orig_rx = (ds.orig.radius_x * long).max(1.0);
                let orig_ry = (ds.orig.radius_y * long).max(1.0);
                let rho = (lx / orig_rx).hypot(ly / orig_ry);
                grad.feather = ((rho - 1.0) * 100.0).clamp(0.0, 100.0);
                changed = true;
            }
            RadialDragKind::NewRadial => {
                let p_now = screen_to_source_unclamped(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                let dx_px = ((p_now.x - ds.orig.center.x) * src_w).abs();
                let dy_px = ((p_now.y - ds.orig.center.y) * src_h).abs();
                grad = ds.orig;
                if shift {
                    let r = (dx_px.hypot(dy_px) / long).clamp(0.002, 1.5);
                    grad.radius_x = r;
                    grad.radius_y = r;
                } else {
                    grad.radius_x = (dx_px / long).clamp(0.002, 1.5);
                    grad.radius_y = (dy_px / long).clamp(0.002, 1.5);
                }
                changed = true;
            }
            RadialDragKind::None => {}
        }
        if let Some(layers) = recipe.mask_layers.as_mut()
            && let Some(l) = layers.get_mut(l_idx)
            && let Some(c) = l.mask.components.get_mut(c_idx)
        {
            c.shape = MaskShape::Radial(grad);
        }
    }

    if resp.drag_stopped() {
        let had = ui
            .ctx()
            .data_mut(|d| d.remove_temp::<RadialDragState>(state_id))
            .is_some_and(|ds| ds.kind != RadialDragKind::None);
        ui.ctx().data_mut(|d| d.remove_temp::<RadialCreateDragState>(create_id));
        if had {
            commit = true;
        }
    }

    // Cursor feedback (Swift `DevelopMaskOverlay.cursor`).
    if !pan_override && !over_stack && !st.bare_photo_judging {
        let ray_angle = hover_pos
            .or_else(|| resp.interact_pointer_pos())
            .map_or(0.0_f32, |p| (p.y - center_px.y).atan2(p.x - center_px.x));
        if let Some(ds) = active_drag.filter(|d| d.kind != RadialDragKind::None && resp.dragged()) {
            let icon = match ds.kind {
                RadialDragKind::Move => CursorIcon::Grabbing,
                RadialDragKind::Resize | RadialDragKind::Feather => resize_cursor_for_angle(ray_angle),
                RadialDragKind::Knob | RadialDragKind::Rotate => CursorIcon::Grabbing,
                RadialDragKind::NewRadial | RadialDragKind::None => CursorIcon::Crosshair,
            };
            ui.ctx().set_cursor_icon(icon);
        } else if let Some(z) = hover_zone {
            let icon = if cmd {
                CursorIcon::Crosshair
            } else {
                match z {
                    RadialZone::Center | RadialZone::Inside => CursorIcon::Grab,
                    RadialZone::Outline | RadialZone::Feather | RadialZone::FeatherDot => {
                        resize_cursor_for_angle(ray_angle)
                    }
                    RadialZone::Knob | RadialZone::Outside => CursorIcon::Grab,
                }
            };
            ui.ctx().set_cursor_icon(icon);
        }
    }

    // Render Swift-parity radial handles (hidden during Bare-Photo Judge Rule).
    let _ = (knob_px, feather_dot_px);
    if !st.bare_photo_judging {
        let lit_zone = active_drag
            .filter(|d| d.kind != RadialDragKind::None && resp.dragged())
            .map(|d| match d.kind {
                RadialDragKind::Move => RadialZone::Inside,
                RadialDragKind::Resize | RadialDragKind::NewRadial => RadialZone::Outline,
                RadialDragKind::Knob => RadialZone::Knob,
                RadialDragKind::Rotate => RadialZone::Outside,
                RadialDragKind::Feather => RadialZone::Feather,
                RadialDragKind::None => RadialZone::Outside,
            })
            .or(hover_zone);
        let painter = ui.painter().with_clip_rect(photo_rect);
        draw_radial_handles_swift(
            &painter,
            &grad,
            image_rect,
            geom.as_ref(),
            ks.as_ref(),
            frame_size,
            px_scale,
            lit_zone,
            f.palette.accent,
        );
    }

    if consume_dismiss_overlay_key(ui) {
        dismiss_overlay_tool(st, out);
    }

    if commit {
        out.actions.push(Action::DevelopCommit(recipe));
    } else if changed {
        out.actions.push(Action::DevelopPreview { recipe, wb_dragging: true });
    }

    true
}

/// Draws Swift-parity radial handles: solid main ellipse (`scale = 1`), outer dashed feather ring
/// (`scale = 1 + feather/100`), 4 axis dots, center pin, yellow rotation knob (`26 pt` stem off `+x`),
/// and teal feather dot at `45°` (Swift `DevelopMaskOverlay.drawRadialHandles`).
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_radial_handles_swift(
    painter: &egui::Painter,
    grad: &RadialGradient,
    image_rect: Rect,
    geom: Option<&Geometry>,
    ks: Option<&Keystone>,
    frame_size: (f64, f64),
    px_scale: f64,
    lit: Option<RadialZone>,
    accent: Color32,
) {
    let long = frame_size.0.max(frame_size.1).max(1.0);
    let rx_px = (grad.radius_x * long).max(1.0);
    let ry_px = (grad.radius_y * long).max(1.0);
    let ring = 1.0 + grad.feather.clamp(0.0, 100.0) / 100.0;

    let main_pts = radial_ellipse_points(grad, 1.0, image_rect, geom, ks, frame_size);
    let outline_lit = matches!(lit, Some(RadialZone::Outline | RadialZone::Outside));
    stroke_halo_polyline(painter, &main_pts, false, outline_lit, accent);

    if grad.feather > 0.0 {
        let feather_pts = radial_ellipse_points(grad, ring, image_rect, geom, ks, frame_size);
        let feather_lit = matches!(lit, Some(RadialZone::Feather | RadialZone::FeatherDot));
        stroke_halo_polyline(painter, &feather_pts, true, feather_lit, accent);
    }

    // 4 axis dots at (±rx, 0) and (0, ±ry).
    let px_pos = radial_local_to_screen(grad, rx_px, 0.0, image_rect, geom, ks, frame_size);
    let px_neg = radial_local_to_screen(grad, -rx_px, 0.0, image_rect, geom, ks, frame_size);
    let py_pos = radial_local_to_screen(grad, 0.0, ry_px, image_rect, geom, ks, frame_size);
    let py_neg = radial_local_to_screen(grad, 0.0, -ry_px, image_rect, geom, ks, frame_size);
    for pt in [px_pos, px_neg, py_pos, py_neg] {
        paint_mask_dot(painter, pt, 4.0, Color32::WHITE);
    }

    // Rotation knob: 26 pt stem off +x axis end, yellow fill.
    let knob = radial_local_to_screen(grad, rx_px + 26.0 / px_scale.max(0.001), 0.0, image_rect, geom, ks, frame_size);
    stroke_halo_segment(painter, px_pos, knob, false, lit == Some(RadialZone::Knob), accent);
    let yellow = Color32::from_rgb(0xff, 0xd6, 0x0a);
    paint_mask_dot(painter, knob, if lit == Some(RadialZone::Knob) { 6.0 } else { 5.0 }, yellow);

    // Teal feather dot at 45° on outer feather ring.
    let f45 = std::f64::consts::FRAC_1_SQRT_2;
    let feather_dot = radial_local_to_screen(grad, rx_px * ring * f45, ry_px * ring * f45, image_rect, geom, ks, frame_size);
    let teal = Color32::from_rgb(0x30, 0xb0, 0xc7);
    paint_mask_dot(painter, feather_dot, if lit == Some(RadialZone::FeatherDot) { 6.0 } else { 4.0 }, teal);

    // Center pin.
    let center = source_to_screen(grad.center, image_rect, geom, ks, frame_size);
    let center_lit = matches!(lit, Some(RadialZone::Center | RadialZone::Inside));
    paint_mask_dot(painter, center, if center_lit { 6.0 } else { 4.0 }, Color32::WHITE);
}

// ============================================================================
// 4. Mask Brush (Dual Concentric Rings, `⌥` Temporary Invert, `[`/`]` & `⌥`+Scroll)
// ============================================================================

pub(super) fn show_brush_overlay(
    ui: &mut Ui,
    photo_rect: Rect,
    image_rect: Rect,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) -> bool {
    // Keyboard shortcuts: `[`/`]` radius (×0.8 / ×1.25 matching Swift `0.002..=0.25`),
    // `⇧[`/`⇧]` hardness ±0.05, `E` eraser toggle.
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

    let alt_held = ui.ctx().input(|i| {
        i.modifiers.alt
            || i.raw.events.iter().chain(i.events.iter()).any(|ev| {
                matches!(
                    ev,
                    egui::Event::PointerButton { modifiers, .. } | egui::Event::MouseWheel { modifiers, .. }
                        if modifiers.alt
                )
            })
    });
    let effective_erase = st.brush_erase ^ alt_held;

    let drag_id = ui.make_persistent_id("overlay-brush-canvas");
    let stroke_open_id = drag_id.with("stroke-open");
    let last_pt_id = drag_id.with("last-pt");
    let pan_override = is_canvas_pan_override(ui.ctx());
    let resp = ui.interact(photo_rect, drag_id, overlay_canvas_sense(ui.ctx(), Sense::click_and_drag()));

    // `⌥` + scroll wheel / trackpad adjusts `brush_radius_norm` smoothly.
    if alt_held && (resp.hovered() || ui.rect_contains_pointer(photo_rect)) {
        ui.ctx().input_mut(|i| {
            let mut raw_dy = 0.0_f32;
            for ev in &i.raw.events {
                if let egui::Event::MouseWheel { unit, delta, .. } = ev {
                    let scale = match unit {
                        egui::MouseWheelUnit::Point => 1.0,
                        egui::MouseWheelUnit::Line => 24.0,
                        egui::MouseWheelUnit::Page => 200.0,
                    };
                    raw_dy += delta.y * scale;
                }
            }
            let dy = if raw_dy.abs() > 0.01 { raw_dy } else { i.smooth_scroll_delta.y };
            if dy.abs() > 0.1 {
                let factor = (1.0_f32 + dy * 0.008_f32).clamp(0.7, 1.4);
                st.brush_radius_norm = (st.brush_radius_norm * factor).clamp(0.002, 0.25);
                i.smooth_scroll_delta.y = 0.0;
            }
        });
    }

    let layer_idx = st.active_layer_idx.unwrap_or(0);
    let component_idx = st.active_component_idx;
    let geom = f.recipe.and_then(|r| r.geometry);
    let ks = f.recipe.and_then(|r| r.keystone);
    let frame_size = frame_size_for(f);

    let outer_r = source_long_edge_to_screen_px(st.brush_radius_norm, image_rect, geom.as_ref(), frame_size);
    let inner_r = (outer_r * st.brush_hardness.clamp(0.0, 1.0)).max(1.5);

    let brush_cursor_pos = resp
        .hover_pos()
        .or_else(|| resp.interact_pointer_pos())
        .or_else(|| ui.ctx().input(|i| i.pointer.hover_pos()).filter(|p| photo_rect.contains(*p)));
    let over_stack = brush_cursor_pos.is_some_and(|p| pointer_in_overlay_chrome(ui.ctx(), p));

    // Swift-parity brush cursor: crosshair + solid outer white/halo ring + dashed inner hardness ring (hidden >=95%).
    if !pan_override
        && let Some(pos) = brush_cursor_pos
        && !over_stack
        && !st.bare_photo_judging
    {
        ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
        let painter = ui.painter().with_clip_rect(photo_rect);
        let ring_col = if effective_erase {
            Color32::from_rgb(0xff, 0x5f, 0x56)
        } else {
            Color32::WHITE
        };
        stroke_halo_circle(&painter, pos, outer_r, false, ring_col);
        if st.brush_hardness < 0.95 && inner_r < outer_r - 1.5 {
            stroke_halo_circle(&painter, pos, inner_r, true, ring_col);
        }
    }

    let press_origin = ui.ctx().input(|i| i.pointer.press_origin());
    let started_in_stack = press_origin.is_some_and(|p| pointer_in_overlay_chrome(ui.ctx(), p));
    let mut stroke_open = ui.ctx().data(|d| d.get_temp::<bool>(stroke_open_id).unwrap_or(false));

    // Emit initial press point immediately on drag_started (never lose the stroke start!).
    if !started_in_stack
        && resp.drag_started()
        && let Some(pos) = press_origin.or_else(|| resp.interact_pointer_pos())
    {
        let pt = screen_to_source(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
        stroke_open = true;
        st.is_mask_dragging = true;
        ui.ctx().data_mut(|d| {
            d.insert_temp(stroke_open_id, true);
            d.insert_temp(last_pt_id, pt);
        });
        out.actions.push(Action::BrushDab {
            layer_idx,
            component_idx,
            point: pt,
            radius: st.brush_radius_norm,
            hardness: st.brush_hardness,
            flow: st.brush_flow,
            pressure: 1.0,
            erase: effective_erase,
            finished: false,
        });
    }

    if !started_in_stack
        && resp.dragged()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let pt = screen_to_source(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
        stroke_open = true;
        st.is_mask_dragging = true;
        ui.ctx().data_mut(|d| {
            d.insert_temp(stroke_open_id, true);
            d.insert_temp(last_pt_id, pt);
        });
        out.actions.push(Action::BrushDab {
            layer_idx,
            component_idx,
            point: pt,
            radius: st.brush_radius_norm,
            hardness: st.brush_hardness,
            flow: st.brush_flow,
            pressure: 1.0,
            erase: effective_erase,
            finished: false,
        });
    }

    // Always commit the stroke on release, even if pointer ended outside photo_rect or over LayerSliderStack.
    if resp.drag_stopped() && stroke_open {
        let pt = resp
            .interact_pointer_pos()
            .map(|pos| screen_to_source(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size))
            .or_else(|| ui.ctx().data(|d| d.get_temp::<NormalizedPoint>(last_pt_id)))
            .unwrap_or(NormalizedPoint::new(0.5, 0.5));
        ui.ctx().data_mut(|d| {
            d.insert_temp(stroke_open_id, false);
            d.remove_temp::<NormalizedPoint>(last_pt_id);
        });
        out.actions.push(Action::BrushDab {
            layer_idx,
            component_idx,
            point: pt,
            radius: st.brush_radius_norm,
            hardness: st.brush_hardness,
            flow: st.brush_flow,
            pressure: 1.0,
            erase: effective_erase,
            finished: true,
        });
    } else if !started_in_stack
        && resp.clicked()
        && let Some(pos) = resp.interact_pointer_pos()
        && !pointer_in_overlay_chrome(ui.ctx(), pos)
    {
        let pt = screen_to_source(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
        out.actions.push(Action::BrushDab {
            layer_idx,
            component_idx,
            point: pt,
            radius: st.brush_radius_norm,
            hardness: st.brush_hardness,
            flow: st.brush_flow,
            pressure: 1.0,
            erase: effective_erase,
            finished: true,
        });
    }

    if consume_dismiss_overlay_key(ui) {
        dismiss_overlay_tool(st, out);
    }

    true
}


// ============================================================================
// 7. AI Select (`+` Positive / `-` Negative Pins)
// ============================================================================

pub(super) fn show_ai_select_overlay(
    ui: &mut Ui,
    photo_rect: Rect,
    image_rect: Rect,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) -> bool {
    let mut recipe = f.recipe.cloned().unwrap_or_default();
    let geom = recipe.geometry;
    let ks = recipe.keystone;
    let frame_size = frame_size_for(f);

    let (l_idx, c_idx, layer) = active_layer_and_component(
        &mut recipe,
        st,
        || MaskShape::Select(AiSelection::default()),
        "AI Select",
    );
    st.active_layer_idx = Some(l_idx);
    st.active_component_idx = c_idx;

    let mut sel = match &layer.mask.components[c_idx].shape {
        MaskShape::Select(s) => s.clone(),
        _ => AiSelection::default(),
    };

    let painter = ui.painter().with_clip_rect(photo_rect);
    let green = Color32::from_rgb(0x30, 0xd1, 0x58);
    let red = Color32::from_rgb(0xff, 0x45, 0x3a);

    // Draw Swift-parity include (green 6 pt) and exclude (red 6 pt) dots.
    if !st.bare_photo_judging {
        for pt in &sel.include {
            let sp = source_to_screen(*pt, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
            paint_mask_dot(&painter, sp, 6.0, green);
        }
        for pt in &sel.exclude {
            let sp = source_to_screen(*pt, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
            paint_mask_dot(&painter, sp, 6.0, red);
        }
    }

    let pan_override = is_canvas_pan_override(ui.ctx());
    let resp = ui.interact(
        photo_rect,
        ui.make_persistent_id("overlay-ai-select"),
        overlay_canvas_sense(ui.ctx(), Sense::click()),
    );
    let hover_pos = resp
        .hover_pos()
        .or_else(|| ui.ctx().input(|i| i.pointer.hover_pos()).filter(|p| photo_rect.contains(*p)));
    if !pan_override && resp.hovered() && hover_pos.is_some_and(|p| !pointer_in_overlay_chrome(ui.ctx(), p)) {
        ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
    }

    let alt = ui.ctx().input(|i| i.modifiers.alt);
    if (resp.clicked() || resp.secondary_clicked())
        && let Some(pos) = resp.interact_pointer_pos()
        && !pointer_in_overlay_chrome(ui.ctx(), pos)
    {
        // Clicking within 9 pt of an existing include/exclude dot removes it (Swift parity).
        let removed_inc = sel.include.iter().position(|pt| {
            source_to_screen(*pt, image_rect, geom.as_ref(), ks.as_ref(), frame_size).distance(pos) <= MASK_DOT_HIT_SLOP
        });
        let removed_exc = if removed_inc.is_none() {
            sel.exclude.iter().position(|pt| {
                source_to_screen(*pt, image_rect, geom.as_ref(), ks.as_ref(), frame_size).distance(pos) <= MASK_DOT_HIT_SLOP
            })
        } else {
            None
        };
        if let Some(i) = removed_inc {
            sel.include.remove(i);
        } else if let Some(i) = removed_exc {
            sel.exclude.remove(i);
        } else {
            let pt = screen_to_source(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
            if st.ai_select_exclude || alt || resp.secondary_clicked() {
                sel.exclude.push(pt);
            } else {
                sel.include.push(pt);
            }
        }
        if let Some(layers) = recipe.mask_layers.as_mut()
            && let Some(l) = layers.get_mut(l_idx)
            && let Some(c) = l.mask.components.get_mut(c_idx)
        {
            c.shape = MaskShape::Select(sel.clone());
        }
        out.actions.push(Action::DevelopCommit(recipe));
        out.actions.push(Action::RequestAiMask {
            layer_idx: l_idx,
            component_idx: c_idx,
            kind: AiMaskRequestKind::Select { positive: sel.include, negative: sel.exclude },
        });
    }

    if consume_dismiss_overlay_key(ui) {
        dismiss_overlay_tool(st, out);
    }

    true
}

