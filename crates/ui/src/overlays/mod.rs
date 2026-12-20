//! Interactive 120 Hz on-canvas tools & overlays over the viewer image:
//! `Crop & Straighten (C)`, `Keystone`, `Linear`/`Radial`/`ControlPoint` masks +
//! `LayerSliderStack` (Bare-Photo Judge Rule), `Brush` cursor & live dab ring,
//! `Heal`/`Clone` source-target arrows, `WB`/`ColorRange`/`SkinTone` eyedropper
//! loupe, and `AI Select` +/- pins.

use egui::{Color32, CursorIcon, Key, Modifiers, Pos2, Rect, Sense, Shape, Stroke, Ui, Vec2};
use mirume_develop::optics::GeometryMath;
use mirume_develop::{Geometry, Keystone, NormalizedPoint, RadialGradient, RetouchMode};

use crate::inspector::ensure_mask_layers;
use crate::layer_sliders;
use crate::state::{Action, Frame, MaskPreviewMode, Output, OverlayTool, WindowUi};

mod geometry;
mod hud;
mod masks;
mod retouch_sample;
#[cfg(test)]
mod tests;

use geometry::*;
use hud::*;
use masks::*;
use retouch_sample::*;

const CROP_HANDLE_VISUAL: f32 = 8.0;
const CROP_HANDLE_HIT_SLOP: f32 = 7.0;
const CROP_MIN_SIZE: f64 = 0.02;
const CROP_FIT_INSET_PT: f32 = 16.0;
const GRADIENT_HANDLE_HIT_SLOP: f32 = 10.0;
const MASK_DOT_HIT_SLOP: f32 = 9.0;
const KEYSTONE_DOT_RADIUS: f32 = 3.5;

// ---- Coordinate mapping helpers (Photo-Space `[0, 1]^2` & GeometryMath) ----------

/// Orientation-aware source frame size in pixels for `GeometryMath`.
pub fn frame_size_for(f: &Frame<'_>) -> (f64, f64) {
    let raw = f
        .selected_item
        .and_then(|it| it.pixel_size)
        .map(|(w, h)| (f64::from(w.max(1)), f64::from(h.max(1))))
        .unwrap_or((3000.0, 2000.0));
    let ori = f.selected_item.and_then(|it| it.orientation).unwrap_or(1);
    if matches!(ori, 5..=8) { (raw.1, raw.0) } else { raw }
}

/// Resolves the active photo canvas rectangle in logical points inside `photo_rect`:
/// 1. Prefers `st.extra.viewer_image_rect` when `Some(r)` (populated from `ViewerModel::canvas_image_rect`).
/// 2. Otherwise computes the exact aspect-fit rectangle inside `photo_rect` (with a `16 pt`
///    `fit_inset` when `st.overlay_tool == OverlayTool::Crop` and the viewer is at Fit so
///    crop corner handles never clip against window edges) from `selected_item.pixel_size`
///    and `selected_item.orientation`, falling back to `fit_bounds` only when unknown.
pub fn active_image_rect(photo_rect: Rect, st: &WindowUi, f: &Frame<'_>) -> Rect {
    if let Some(r) = st.extra.viewer_image_rect
        && r.width() > 1.0
        && r.height() > 1.0
    {
        return r;
    }

    let fit_bounds = if st.overlay_tool == OverlayTool::Crop
        && f.viewer_zoom_pct.is_none()
        && photo_rect.width() > CROP_FIT_INSET_PT * 2.5
        && photo_rect.height() > CROP_FIT_INSET_PT * 2.5
    {
        photo_rect.shrink(CROP_FIT_INSET_PT)
    } else {
        photo_rect
    };

    let Some((raw_w, raw_h)) = f.selected_item.and_then(|it| it.pixel_size).filter(|&(w, h)| w > 0 && h > 0) else {
        return fit_bounds;
    };
    let ori = f.selected_item.and_then(|it| it.orientation).unwrap_or(1);
    let (mut ow, mut oh) = if matches!(ori, 5..=8) {
        (raw_h as f32, raw_w as f32)
    } else {
        (raw_w as f32, raw_h as f32)
    };
    if let Some(geom) = f.recipe.and_then(|r| r.geometry)
        && geom.quarter_turns.rem_euclid(2) == 1
    {
        std::mem::swap(&mut ow, &mut oh);
    }

    let img_aspect = ow / oh.max(1.0);
    let box_w = fit_bounds.width().max(1.0);
    let box_h = fit_bounds.height().max(1.0);
    let box_aspect = box_w / box_h;
    let (fw, fh) = if img_aspect > box_aspect {
        (box_w, (box_w / img_aspect.max(1e-4)).min(box_h))
    } else {
        ((box_h * img_aspect).min(box_w), box_h)
    };
    Rect::from_center_size(fit_bounds.center(), Vec2::new(fw.max(1.0), fh.max(1.0)))
}

/// Maps a screen position to normalized `[0, 1]^2` inside `image_rect`.
pub fn screen_to_norm(pos: Pos2, image_rect: Rect) -> NormalizedPoint {
    let w = f64::from(image_rect.width().max(1.0));
    let h = f64::from(image_rect.height().max(1.0));
    NormalizedPoint::new(
        (f64::from(pos.x - image_rect.min.x) / w).clamp(0.0, 1.0),
        (f64::from(pos.y - image_rect.min.y) / h).clamp(0.0, 1.0),
    )
}

/// Maps a normalized `[0, 1]^2` point in `image_rect` to screen coordinates.
pub fn norm_to_screen(pt: NormalizedPoint, image_rect: Rect) -> Pos2 {
    Pos2::new(
        image_rect.min.x + (pt.x as f32) * image_rect.width(),
        image_rect.min.y + (pt.y as f32) * image_rect.height(),
    )
}

/// Maps a screen position inside `image_rect` to post-geometry normalized `[0, 1]^2`.
pub fn screen_to_output(pos: Pos2, image_rect: Rect) -> NormalizedPoint {
    screen_to_norm(pos, image_rect)
}

/// Maps a post-geometry normalized `[0, 1]^2` point to screen coordinates in `image_rect`.
pub fn output_to_screen(pt: NormalizedPoint, image_rect: Rect) -> Pos2 {
    norm_to_screen(pt, image_rect)
}

/// Maps a screen position inside `image_rect` to pre-geometry oriented normalized coordinates.
pub fn screen_to_source(
    pos: Pos2,
    image_rect: Rect,
    geometry: Option<&Geometry>,
    keystone: Option<&Keystone>,
    oriented_frame: (f64, f64),
) -> NormalizedPoint {
    let out_pt = screen_to_norm(pos, image_rect);
    let src = GeometryMath::source_point(out_pt, geometry, keystone, oriented_frame);
    let angle = geometry.map_or(0.0, |g| g.angle);
    GeometryMath::clamp_point_to_rotated_frame(src, angle, oriented_frame)
}

/// Maps a pre-geometry oriented normalized point to screen coordinates in `image_rect`.
pub fn source_to_screen(
    pt: NormalizedPoint,
    image_rect: Rect,
    geometry: Option<&Geometry>,
    keystone: Option<&Keystone>,
    oriented_frame: (f64, f64),
) -> Pos2 {
    let out_pt = GeometryMath::output_point(pt, geometry, keystone, oriented_frame);
    norm_to_screen(out_pt, image_rect)
}

/// Maps a screen position to pre-geometry oriented normalized coordinates without
/// clamping to `[0, 1]^2` (used for radial mask handles extending past crop bounds).
fn screen_to_source_unclamped(
    pos: Pos2,
    image_rect: Rect,
    geometry: Option<&Geometry>,
    keystone: Option<&Keystone>,
    oriented_frame: (f64, f64),
) -> NormalizedPoint {
    let w = f64::from(image_rect.width().max(1.0));
    let h = f64::from(image_rect.height().max(1.0));
    let out_pt = NormalizedPoint::new(
        f64::from(pos.x - image_rect.min.x) / w,
        f64::from(pos.y - image_rect.min.y) / h,
    );
    GeometryMath::source_point(out_pt, geometry, keystone, oriented_frame)
}

/// Converts a brush / retouch radius defined as a fraction of the oriented source
/// frame's LONG EDGE (`stroke.radius * max(src_w, src_h)`) into logical screen points
/// inside `image_rect`, accounting for quarter turns and crop magnification
/// (matching Swift `DevelopMaskOverlay.swift:667`).
pub fn source_long_edge_to_screen_px(
    radius_norm: f32,
    image_rect: Rect,
    geom: Option<&Geometry>,
    frame_size: (f64, f64),
) -> f32 {
    let long_src = frame_size.0.max(frame_size.1).max(1.0);
    let (turned_w, turned_h) = match geom {
        Some(g) => GeometryMath::turned_size(frame_size, g),
        None => frame_size,
    };
    let crop_w = match geom {
        Some(g) => GeometryMath::effective_crop(g, (turned_w, turned_h)).width,
        None => 1.0,
    };
    let crop_w_px = (crop_w * turned_w).max(1.0);
    let px_scale = image_rect.width() / (crop_w_px as f32);
    (radius_norm * (long_src as f32) * px_scale).max(2.0)
}

/// Projects an offset `(lx_px, ly_px)` in a radial gradient's unrotated local
/// source-pixel space (rotated by `grad.angle`) through `source_to_screen`.
pub(crate) fn radial_local_to_screen(
    grad: &RadialGradient,
    lx_px: f64,
    ly_px: f64,
    image_rect: Rect,
    geom: Option<&Geometry>,
    ks: Option<&Keystone>,
    frame_size: (f64, f64),
) -> Pos2 {
    let src_w = frame_size.0.max(1.0);
    let src_h = frame_size.1.max(1.0);
    let (sin_a, cos_a) = grad.angle.to_radians().sin_cos();
    let dx_px = lx_px * cos_a - ly_px * sin_a;
    let dy_px = lx_px * sin_a + ly_px * cos_a;
    let src_pt = NormalizedPoint::new(grad.center.x + dx_px / src_w, grad.center.y + dy_px / src_h);
    source_to_screen(src_pt, image_rect, geom, ks, frame_size)
}

/// Maps a screen `Pos2` into a radial gradient's unrotated local source-pixel
/// axes `(lx_px, ly_px)` relative to `grad.center`.
fn radial_screen_to_local(
    grad: &RadialGradient,
    pos: Pos2,
    image_rect: Rect,
    geom: Option<&Geometry>,
    ks: Option<&Keystone>,
    frame_size: (f64, f64),
) -> (f64, f64) {
    let src_w = frame_size.0.max(1.0);
    let src_h = frame_size.1.max(1.0);
    let src = screen_to_source_unclamped(pos, image_rect, geom, ks, frame_size);
    let dx_px = (src.x - grad.center.x) * src_w;
    let dy_px = (src.y - grad.center.y) * src_h;
    let (sin_a, cos_a) = grad.angle.to_radians().sin_cos();
    (dx_px * cos_a + dy_px * sin_a, -dx_px * sin_a + dy_px * cos_a)
}

/// Samples a closed 72-segment polyline of a radial gradient ellipse at `scale`
/// (`1.0` = main outline, `1.0 + feather/100` = outer feather ring) projected through `source_to_screen`.
fn radial_ellipse_points(
    grad: &RadialGradient,
    scale: f64,
    image_rect: Rect,
    geom: Option<&Geometry>,
    ks: Option<&Keystone>,
    frame_size: (f64, f64),
) -> Vec<Pos2> {
    const STEPS: usize = 64;
    let long = frame_size.0.max(frame_size.1).max(1.0);
    let rx_px = (grad.radius_x * long * scale).max(1.0);
    let ry_px = (grad.radius_y * long * scale).max(1.0);
    (0..=STEPS)
        .map(|i| {
            let a = std::f64::consts::TAU * (i as f64 / STEPS as f64);
            radial_local_to_screen(grad, rx_px * a.cos(), ry_px * a.sin(), image_rect, geom, ks, frame_size)
        })
        .collect()
}

// ---- Bare-Photo Judge Rule state -------------------------------------------------

fn bare_judge_id() -> egui::Id {
    egui::Id::unique("mirume-bare-photo-judge-dragging")
}

/// Returns `true` when the user is actively dragging a slider in the floating
/// `LayerSliderStack`, so the mask overlay and control pins fade out to
/// let the user judge bare photo pixels.
pub fn bare_photo_judging_active(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(bare_judge_id()).unwrap_or(false))
}

fn set_bare_photo_judging(ctx: &egui::Context, active: bool) {
    ctx.data_mut(|d| d.insert_temp(bare_judge_id(), active));
}

fn canvas_pan_override_id() -> egui::Id {
    egui::Id::unique("mirume-canvas-pan-override")
}

/// Marks whether Space-pan or middle-click pan temporarily overrides interactive
/// canvas tools for this frame so panning always works while zoomed in.
pub fn set_canvas_pan_override(ctx: &egui::Context, active: bool) {
    ctx.data_mut(|d| d.insert_temp(canvas_pan_override_id(), active));
}

/// Returns `true` when Space-pan or middle-click pan is currently overriding
/// canvas tools for this frame.
pub fn is_canvas_pan_override(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(canvas_pan_override_id()).unwrap_or(false))
        || ctx.input(|i| i.pointer.button_down(egui::PointerButton::Middle))
}

#[inline]
fn overlay_canvas_sense(ctx: &egui::Context, normal: Sense) -> Sense {
    if is_canvas_pan_override(ctx) {
        Sense::hover()
    } else {
        normal
    }
}


// ---- Swift-parity mask halo/dash/dot/cursor drawing helpers ----------------------

fn stroke_halo_segment(
    painter: &egui::Painter,
    a: Pos2,
    b: Pos2,
    dashed: bool,
    lit: bool,
    accent: Color32,
) {
    let halo_w = if lit { 4.0 } else { 3.0 };
    let fg_w = if lit { 2.0 } else { 1.0 };
    let halo = Stroke::new(halo_w, Color32::from_black_alpha(115));
    let fg = Stroke::new(fg_w, if lit { accent } else { Color32::WHITE });
    if !dashed {
        painter.line_segment([a, b], halo);
        painter.line_segment([a, b], fg);
        return;
    }
    let delta = b - a;
    let total = delta.length();
    if total < 0.5 {
        return;
    }
    let u = delta / total;
    let dash = 5.0_f32;
    let gap = 4.0_f32;
    let period = dash + gap;
    let mut t = 0.0_f32;
    while t < total {
        let end = (t + dash).min(total);
        let p0 = a + u * t;
        let p1 = a + u * end;
        painter.line_segment([p0, p1], halo);
        painter.line_segment([p0, p1], fg);
        t += period;
    }
}

fn stroke_halo_polyline(
    painter: &egui::Painter,
    pts: &[Pos2],
    dashed: bool,
    lit: bool,
    accent: Color32,
) {
    if pts.len() < 2 {
        return;
    }
    let halo_w = if lit { 4.0 } else { 3.0 };
    let fg_w = if lit { 2.0 } else { 1.0 };
    let halo = Stroke::new(halo_w, Color32::from_black_alpha(115));
    let fg = Stroke::new(fg_w, if lit { accent } else { Color32::WHITE });
    if !dashed {
        painter.add(Shape::line(pts.to_vec(), halo));
        painter.add(Shape::line(pts.to_vec(), fg));
        return;
    }
    let dash = 5.0_f32;
    let gap = 4.0_f32;
    let mut draw = true;
    let mut rem = dash;
    for seg in pts.windows(2) {
        let mut cur = seg[0];
        let mut left = (seg[1] - seg[0]).length();
        if left < 1e-4 {
            continue;
        }
        let u = (seg[1] - seg[0]) / left;
        while left > 1e-4 {
            let step = left.min(rem);
            let next = cur + u * step;
            if draw {
                painter.line_segment([cur, next], halo);
                painter.line_segment([cur, next], fg);
            }
            cur = next;
            left -= step;
            rem -= step;
            if rem <= 1e-4 {
                draw = !draw;
                rem = if draw { dash } else { gap };
            }
        }
    }
}

fn stroke_halo_circle(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    dashed: bool,
    ring_col: Color32,
) {
    if !dashed {
        painter.circle_stroke(center, radius, Stroke::new(3.0, Color32::from_black_alpha(115)));
        painter.circle_stroke(center, radius, Stroke::new(1.0, ring_col));
        return;
    }
    const STEPS: usize = 64;
    let pts: Vec<Pos2> = (0..=STEPS)
        .map(|i| {
            let a = std::f32::consts::TAU * (i as f32 / STEPS as f32);
            Pos2::new(center.x + radius * a.cos(), center.y + radius * a.sin())
        })
        .collect();
    stroke_halo_polyline(painter, &pts, true, false, ring_col);
}

fn paint_mask_dot(painter: &egui::Painter, center: Pos2, radius: f32, fill: Color32) {
    painter.circle_filled(center, radius, fill);
    painter.circle_stroke(center, radius, Stroke::new(1.0, Color32::from_black_alpha(153)));
}

/// Maps a view-space direction angle (radians) to the nearest 4-way resize cursor.
fn resize_cursor_for_angle(angle_rad: f32) -> CursorIcon {
    let deg = angle_rad.to_degrees().rem_euclid(180.0);
    if !(22.5..157.5).contains(&deg) {
        CursorIcon::ResizeHorizontal
    } else if deg < 67.5 {
        CursorIcon::ResizeNwSe
    } else if deg < 112.5 {
        CursorIcon::ResizeVertical
    } else {
        CursorIcon::ResizeNeSw
    }
}

// ---- Entrypoint ------------------------------------------------------------------

/// Renders interactive 120 Hz on-canvas tools & overlays over `photo_rect`.
/// Returns `true` when the active overlay consumed/blocked pointer events so
/// `viewer_ui` suppresses pan/zoom canvas gestures underneath.
pub fn show_canvas_overlays(
    ui: &mut Ui,
    photo_rect: Rect,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) -> bool {
    if photo_rect.width() < 8.0 || photo_rect.height() < 8.0 {
        return false;
    }
    // Only render interactive overlays on the focused viewer pane in multi-pane splits.
    if !st.rendering_pane_focused {
        return false;
    }

    let image_rect = active_image_rect(photo_rect, st, f);
    crate::theme::set_liquid_glass_active(ui.ctx(), liquid_glass_active(st, f));

    // Pre-compute the Active Canvas Tool HUD rect before dispatching the active
    // tool handler so hovering/clicking the HUD pill never fires a canvas dab/pick
    // even on frame 0.
    let hud_done = f.tr.t("hud-done");
    let hud_spec = active_tool_hud_spec(st, f.tr);
    let hud_layout = hud_spec
        .as_ref()
        .and_then(|(name, hint)| layout_active_tool_hud(ui, photo_rect, name, hint, &hud_done));
    ui.ctx().data_mut(|d| {
        d.insert_temp(
            active_tool_hud_rect_id(),
            hud_layout.as_ref().map_or(Rect::NOTHING, |l| l.rect),
        );
    });

    // Reset per-frame mask-drag flag; active mask drags set it to true below.
    st.is_mask_dragging = false;

    // Non-blocking 100% Loupe reticle overlay when diagnostics loupe is active.
    if st.diagnostics.loupe_100 {
        paint_loupe_reticle(ui, photo_rect, image_rect, st, f);
    }

    // NOTE: Pixel-accurate mask visualization (Red/Green rubylith tint or B&W matte,
    // full feathering, boolean ops, inversion, selectivity, brush hardness/eraser,
    // AI/face/luma/color range, layer opacity & geometry warping) is rendered on the GPU
    // by `LayerCompositor::apply_mask_overlay`. Never paint crude flat egui polygons on top!

    let pan_override = is_canvas_pan_override(ui.ctx());
    let tool_blocked = match st.overlay_tool {
        OverlayTool::None => {
            if st.straighten_dragging {
                paint_straighten_preview_guides(ui, photo_rect, image_rect, f);
            }
            false
        }
        OverlayTool::Crop => show_crop_overlay(ui, photo_rect, image_rect, st, f, out),
        OverlayTool::Keystone => show_keystone_overlay(ui, photo_rect, image_rect, st, f, out),
        OverlayTool::MaskLinear => show_linear_mask_overlay(ui, photo_rect, image_rect, st, f, out),
        OverlayTool::MaskRadial => show_radial_mask_overlay(ui, photo_rect, image_rect, st, f, out, false),
        OverlayTool::MaskControlPoint => show_radial_mask_overlay(ui, photo_rect, image_rect, st, f, out, true),
        OverlayTool::MaskBrush => show_brush_overlay(ui, photo_rect, image_rect, st, f, out),
        OverlayTool::Heal => show_retouch_overlay(ui, photo_rect, image_rect, st, f, out, RetouchMode::Heal),
        OverlayTool::Clone => show_retouch_overlay(ui, photo_rect, image_rect, st, f, out, RetouchMode::Clone),
        OverlayTool::EyedropperWb => {
            show_eyedropper_overlay(ui, photo_rect, image_rect, st, f, out, EyedropperKind::WhiteBalance)
        }
        OverlayTool::EyedropperColorRange => {
            show_eyedropper_overlay(ui, photo_rect, image_rect, st, f, out, EyedropperKind::ColorRange)
        }
        OverlayTool::EyedropperLuminanceRange => {
            show_eyedropper_overlay(ui, photo_rect, image_rect, st, f, out, EyedropperKind::LuminanceRange)
        }
        OverlayTool::EyedropperSkinTone => {
            show_eyedropper_overlay(ui, photo_rect, image_rect, st, f, out, EyedropperKind::SkinTone)
        }
        OverlayTool::MaskAiSelect => show_ai_select_overlay(ui, photo_rect, image_rect, st, f, out),
    };
    if st.overlay_tool != OverlayTool::None && st.overlay_tool != OverlayTool::Crop && st.straighten_dragging {
        paint_straighten_preview_guides(ui, photo_rect, image_rect, f);
    }

    // Floating Liquid Glass Active Canvas Tool HUD (`Brush`, `Heal`/`Clone`,
    // `Linear`/`Radial`/`Control Point`, `AI Select`, `Eyedropper`) painted ON TOP
    // of canvas handles with a prominent 1-click `Done` button.
    if let Some((tool_name, hint)) = active_tool_hud_spec(st, f.tr)
        && let Some(layout) = hud_layout.as_ref()
    {
        show_active_tool_hud(ui, photo_rect, layout, &tool_name, &hint, &hud_done, st, f, out);
    }

    // Universal Swift-parity floating on-canvas quick settings (`LayerSliderStack`) for ANY active layer.
    let mut stack_rect = Rect::NOTHING;
    if layer_sliders::should_show_layer_sliders(st, f)
        && let Some(layer_idx) = st.active_layer_idx
        && let Some(orig_recipe) = f.recipe
    {
        let mut recipe = orig_recipe.clone();
        let _ = ensure_mask_layers(&mut recipe);
        if recipe.mask_layers.as_ref().is_some_and(|ls| layer_idx < ls.len()) {
            let res = layer_sliders::show_layer_slider_stack(
                ui,
                photo_rect,
                image_rect,
                st,
                f,
                out,
                &mut recipe,
                layer_idx,
            );
            stack_rect = res.rect;
            set_bare_photo_judging(ui.ctx(), res.dragging);
            if res.committed {
                out.actions.push(Action::DevelopCommit(recipe));
            } else if res.changed {
                out.actions.push(Action::DevelopPreview { recipe, wb_dragging: true });
            }
        } else {
            st.bare_photo_judging = false;
            set_bare_photo_judging(ui.ctx(), false);
        }
    } else {
        st.bare_photo_judging = false;
        set_bare_photo_judging(ui.ctx(), false);
    }
    ui.ctx().data_mut(|d| d.insert_temp(layer_slider_stack_rect_id(), stack_rect));

    let pointer_in_stack = ui
        .ctx()
        .input(|i| i.pointer.hover_pos().or_else(|| i.pointer.press_origin()))
        .is_some_and(|p| stack_rect.contains(p));
    if pan_override {
        return false;
    }
    tool_blocked || pointer_in_stack || st.bare_photo_judging
}


fn consume_dismiss_overlay_key(ui: &Ui) -> bool {
    if ui.ctx().egui_wants_keyboard_input() {
        return false;
    }
    ui.ctx().input_mut(|i| {
        i.consume_key(Modifiers::NONE, Key::Enter) || i.consume_key(Modifiers::NONE, Key::Escape)
    })
}

fn dismiss_overlay_tool(st: &mut WindowUi, out: &mut Output) {
    st.overlay_tool = OverlayTool::None;
    out.actions.push(Action::SetOverlayTool(OverlayTool::None));
}

// ============================================================================
// Diagnostic & Mask Visualization Helpers (`Red`, `Green`, `BlackAndWhite`)
// ============================================================================

/// Resolves the mask overlay preview tint color (and optional dark backdrop for `BlackAndWhite`)
/// from `st.mask_preview_mode` and layer opacity.
pub fn mask_preview_colors(mode: MaskPreviewMode, opacity_pct: f64) -> (Option<Color32>, Color32) {
    let frac = (opacity_pct / 100.0).clamp(0.15, 1.0);
    let alpha = (frac * 96.0).round().clamp(24.0, 128.0) as u8;
    match mode {
        MaskPreviewMode::Off | MaskPreviewMode::Red => (None, Color32::from_rgba_unmultiplied(0xe8, 0x35, 0x35, alpha)),
        MaskPreviewMode::Green => (None, Color32::from_rgba_unmultiplied(0x28, 0xd4, 0x58, alpha)),
        MaskPreviewMode::BlackAndWhite => {
            let white_a = (frac * 235.0).round().clamp(48.0, 245.0) as u8;
            (Some(Color32::from_black_alpha(196)), Color32::from_white_alpha(white_a))
        }
    }
}

