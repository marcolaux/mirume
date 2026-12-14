//! Interactive 120 Hz on-canvas tools & overlays over the viewer image:
//! `Crop & Straighten (C)`, `Keystone`, `Linear`/`Radial`/`ControlPoint` masks +
//! `LayerSliderStack` (Bare-Photo Judge Rule), `Brush` cursor & live dab ring,
//! `Heal`/`Clone` source-target arrows, `WB`/`ColorRange`/`SkinTone` eyedropper
//! loupe, and `AI Select` +/- pins.

use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Key, Layout, Margin, Modifiers, Pos2, Rect,
    RichText, Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder, Vec2,
};
use mirume_develop::optics::{GeometryMath, GuideLine, KeystoneSolver};
use mirume_develop::{
    AiSelection, EditRecipe, Geometry, Keystone, LinearGradient, MaskComponent, MaskLayer, MaskShape,
    NormalizedPoint, NormalizedRect, RadialFalloff, RadialGradient, Retouch, RetouchMode, SwiftMask, WhiteBalance,
};

use crate::inspector::ensure_mask_layers;
use crate::state::{
    Action, ActiveMagnifierUi, AiMaskRequestKind, Frame, MagnifierKind, MaskPreviewMode, Output, OverlayTool, WindowUi,
};
use crate::theme::{Palette, semibold};
use crate::widgets::{self, SliderGradient, SliderScale};

const CROP_HANDLE_VISUAL: f32 = 8.0;
const CROP_HANDLE_HIT_SLOP: f32 = 7.0;
const CROP_MIN_SIZE: f64 = 0.02;
const CROP_FIT_INSET_PT: f32 = 16.0;
const GRADIENT_HANDLE_HIT_SLOP: f32 = 10.0;
const KEYSTONE_DOT_RADIUS: f32 = 3.5;
const LAYER_SLIDER_STACK_WIDTH: f32 = 204.0;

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
fn radial_local_to_screen(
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

/// Samples a closed 64-segment polyline of a radial gradient ellipse at `scale`
/// (`1.0` = outer boundary, `inner_scale` = feather ring) projected through `source_to_screen`.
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

// ---- Liquid Glass overlay helpers ------------------------------------------------

fn liquid_glass_active(st: &WindowUi, f: &Frame<'_>) -> bool {
    f.settings.liquid_glass_transparency && !st.extra.reduce_transparency
}

fn paint_overlay_glass_pill(
    ui: &Ui,
    out: &mut Output,
    rect: Rect,
    is_light_surround: bool,
    glass_active: bool,
) {
    if glass_active {
        widgets::emit_glass_pill(out, rect, ui.ctx().pixels_per_point(), is_light_surround, 0.0, 0.0, 1.0);
    } else {
        let r = CornerRadius::same(((rect.height() * 0.5).round()).clamp(4.0, 255.0) as u8);
        let (fill, rim) = if is_light_surround {
            (Color32::from_rgba_unmultiplied(0xf4, 0xf4, 0xf7, 236), Color32::from_black_alpha(44))
        } else {
            (Color32::from_rgba_unmultiplied(0x16, 0x16, 0x1a, 232), Color32::from_white_alpha(44))
        };
        ui.painter().rect_filled(rect, r, fill);
        ui.painter().rect_stroke(rect, r, Stroke::new(1.0, rim), StrokeKind::Inside);
    }
}

fn overlay_glass_card_frame<R>(
    ui: &mut Ui,
    out: &mut Output,
    is_light_surround: bool,
    glass_active: bool,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<R> {
    let frame = if glass_active {
        egui::Frame::NONE
            .fill(Color32::TRANSPARENT)
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(10))
    } else {
        let (fill, rim) = if is_light_surround {
            (Color32::from_rgba_unmultiplied(0xf4, 0xf4, 0xf7, 238), Color32::from_black_alpha(44))
        } else {
            (Color32::from_rgba_unmultiplied(0x18, 0x18, 0x1c, 234), Color32::from_white_alpha(44))
        };
        egui::Frame::NONE
            .fill(fill)
            .stroke(Stroke::new(1.0, rim))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(10))
    };
    let inner = frame.show(ui, add_contents);
    if glass_active {
        let rect = inner.response.rect;
        let hovered = ui.rect_contains_pointer(rect);
        widgets::emit_glass_card(
            out,
            rect,
            12.0,
            ui.ctx().pixels_per_point(),
            is_light_surround,
            if hovered { 1.0 } else { 0.0 },
            1.0,
        );
    }
    inner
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

    let image_rect = active_image_rect(photo_rect, st, f);

    // Reset Bare-Photo Judge flag when no ControlPoint tool is active.
    if st.overlay_tool != OverlayTool::MaskControlPoint {
        set_bare_photo_judging(ui.ctx(), false);
    }

    // Non-blocking 100% Loupe reticle overlay when diagnostics loupe is active.
    if st.diagnostics.loupe_100 {
        paint_loupe_reticle(ui, photo_rect, image_rect, st, f);
    }

    // Mask overlay visualization when enabled and not suppressed by Bare-Photo Judge Rule.
    if st.show_mask_overlay && !bare_photo_judging_active(ui.ctx()) {
        paint_active_mask_overlay_preview(ui, photo_rect, image_rect, st, f);
    }

    match st.overlay_tool {
        OverlayTool::None => false,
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
        OverlayTool::EyedropperSkinTone => {
            show_eyedropper_overlay(ui, photo_rect, image_rect, st, f, out, EyedropperKind::SkinTone)
        }
        OverlayTool::MaskAiSelect => show_ai_select_overlay(ui, photo_rect, image_rect, st, f, out),
    }
}

// ============================================================================
// 1. Crop & Straighten (C)
// ============================================================================

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum CropDragPart {
    #[default]
    None,
    Inside,
    TopLeft,
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
    Left,
}

#[derive(Clone, Copy, Debug)]
struct CropDragState {
    part: CropDragPart,
    start_crop: NormalizedRect,
    start_pos: Pos2,
    start_aspect: f64,
}

impl Default for CropDragState {
    fn default() -> Self {
        Self {
            part: CropDragPart::None,
            start_crop: NormalizedRect::FULL,
            start_pos: Pos2::ZERO,
            start_aspect: 1.5,
        }
    }
}

fn exit_crop_overlay(st: &mut WindowUi, out: &mut Output) {
    st.overlay_tool = OverlayTool::None;
    out.actions.push(Action::SetCropEditing(false));
    out.actions.push(Action::SetOverlayTool(OverlayTool::None));
}

fn show_crop_overlay(
    ui: &mut Ui,
    photo_rect: Rect,
    image_rect: Rect,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) -> bool {
    let mut recipe = f.recipe.cloned().unwrap_or_default();
    let frame_size = frame_size_for(f);
    let mut geom = recipe.geometry.unwrap_or_default();
    let turned = GeometryMath::turned_size(frame_size, &geom);
    let mut crop = GeometryMath::effective_crop(&geom, turned);

    let to_rect = |c: NormalizedRect| -> Rect {
        Rect::from_min_max(
            norm_to_screen(NormalizedPoint::new(c.x, c.y), image_rect),
            norm_to_screen(NormalizedPoint::new(c.x + c.width, c.y + c.height), image_rect),
        )
    };

    let crop_rect = to_rect(crop);
    let painter = ui.painter().with_clip_rect(photo_rect);

    // Darkened mask outside crop rectangle over the actual image canvas.
    let veil_bounds = image_rect.intersect(photo_rect);
    let clamped_crop = crop_rect.intersect(veil_bounds);
    let veil = Color32::from_black_alpha(132);
    if veil_bounds.is_positive() {
        painter.rect_filled(
            Rect::from_min_max(veil_bounds.min, Pos2::new(veil_bounds.max.x, clamped_crop.min.y)),
            CornerRadius::ZERO,
            veil,
        );
        painter.rect_filled(
            Rect::from_min_max(Pos2::new(veil_bounds.min.x, clamped_crop.max.y), veil_bounds.max),
            CornerRadius::ZERO,
            veil,
        );
        painter.rect_filled(
            Rect::from_min_max(
                Pos2::new(veil_bounds.min.x, clamped_crop.min.y),
                Pos2::new(clamped_crop.min.x, clamped_crop.max.y),
            ),
            CornerRadius::ZERO,
            veil,
        );
        painter.rect_filled(
            Rect::from_min_max(
                Pos2::new(clamped_crop.max.x, clamped_crop.min.y),
                Pos2::new(veil_bounds.max.x, clamped_crop.max.y),
            ),
            CornerRadius::ZERO,
            veil,
        );
    }

    // Rule-of-thirds grid + crisp crop border.
    let grid_stroke = Stroke::new(0.8, Color32::from_white_alpha(120));
    for i in 1..=2 {
        let frac = i as f32 / 3.0;
        let gx = crop_rect.min.x + crop_rect.width() * frac;
        let gy = crop_rect.min.y + crop_rect.height() * frac;
        painter.vline(gx, crop_rect.y_range(), grid_stroke);
        painter.hline(crop_rect.x_range(), gy, grid_stroke);
    }
    painter.rect_stroke(crop_rect, CornerRadius::ZERO, Stroke::new(1.5, Color32::WHITE), StrokeKind::Inside);

    // 8 handles (8 pt visual, 7 pt hit slop).
    let handles: [(CropDragPart, Pos2, CursorIcon); 8] = [
        (CropDragPart::TopLeft, crop_rect.left_top(), CursorIcon::ResizeNwSe),
        (CropDragPart::Top, Pos2::new(crop_rect.center().x, crop_rect.top()), CursorIcon::ResizeVertical),
        (CropDragPart::TopRight, crop_rect.right_top(), CursorIcon::ResizeNeSw),
        (CropDragPart::Right, Pos2::new(crop_rect.right(), crop_rect.center().y), CursorIcon::ResizeHorizontal),
        (CropDragPart::BottomRight, crop_rect.right_bottom(), CursorIcon::ResizeNwSe),
        (CropDragPart::Bottom, Pos2::new(crop_rect.center().x, crop_rect.bottom()), CursorIcon::ResizeVertical),
        (CropDragPart::BottomLeft, crop_rect.left_bottom(), CursorIcon::ResizeNeSw),
        (CropDragPart::Left, Pos2::new(crop_rect.left(), crop_rect.center().y), CursorIcon::ResizeHorizontal),
    ];

    for (_, center, _) in handles {
        let hrect = Rect::from_center_size(center, Vec2::splat(CROP_HANDLE_VISUAL));
        painter.rect_filled(hrect, CornerRadius::same(2), Color32::WHITE);
        painter.rect_stroke(
            hrect,
            CornerRadius::same(2),
            Stroke::new(1.0, Color32::from_black_alpha(160)),
            StrokeKind::Inside,
        );
    }

    // Drag interaction across the crop overlay.
    let drag_id = ui.make_persistent_id("overlay-crop-drag");
    let resp = ui.interact(photo_rect, drag_id, Sense::click_and_drag());
    let state_id = drag_id.with("state");
    let shift = ui.ctx().input(|i| i.modifiers.shift);

    // Hover cursor feedback.
    if let Some(hover_pos) = resp.hover_pos() {
        let hit_r = CROP_HANDLE_VISUAL * 0.5 + CROP_HANDLE_HIT_SLOP;
        if let Some((_, _, cursor)) = handles.iter().find(|(_, c, _)| hover_pos.distance(*c) <= hit_r) {
            ui.ctx().set_cursor_icon(*cursor);
        } else if crop_rect.contains(hover_pos) {
            ui.ctx().set_cursor_icon(CursorIcon::Grab);
        }
    }

    let mut changed = false;
    let mut commit = false;

    if resp.drag_started()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let hit_r = CROP_HANDLE_VISUAL * 0.5 + CROP_HANDLE_HIT_SLOP;
        let part = handles
            .iter()
            .find(|(_, c, _)| pos.distance(*c) <= hit_r)
            .map(|(p, _, _)| *p)
            .unwrap_or_else(|| if crop_rect.contains(pos) { CropDragPart::Inside } else { CropDragPart::None });
        let aspect = (crop.width * turned.0) / (crop.height * turned.1).max(1e-6);
        ui.ctx().data_mut(|d| {
            d.insert_temp(state_id, CropDragState { part, start_crop: crop, start_pos: pos, start_aspect: aspect });
        });
    }

    if resp.dragged()
        && let Some(pos) = resp.interact_pointer_pos()
        && let Some(ds) = ui.ctx().data(|d| d.get_temp::<CropDragState>(state_id))
        && ds.part != CropDragPart::None
    {
        let dx = f64::from(pos.x - ds.start_pos.x) / f64::from(image_rect.width().max(1.0));
        let dy = f64::from(pos.y - ds.start_pos.y) / f64::from(image_rect.height().max(1.0));
        let sc = ds.start_crop;
        let mut x0 = sc.x;
        let mut y0 = sc.y;
        let mut x1 = sc.x + sc.width;
        let mut y1 = sc.y + sc.height;

        match ds.part {
            CropDragPart::Inside => {
                let nx = (sc.x + dx).clamp(0.0, 1.0 - sc.width);
                let ny = (sc.y + dy).clamp(0.0, 1.0 - sc.height);
                x0 = nx;
                y0 = ny;
                x1 = nx + sc.width;
                y1 = ny + sc.height;
            }
            CropDragPart::TopLeft => {
                x0 = (sc.x + dx).clamp(0.0, x1 - CROP_MIN_SIZE);
                y0 = (sc.y + dy).clamp(0.0, y1 - CROP_MIN_SIZE);
            }
            CropDragPart::Top => {
                y0 = (sc.y + dy).clamp(0.0, y1 - CROP_MIN_SIZE);
            }
            CropDragPart::TopRight => {
                x1 = (sc.x + sc.width + dx).clamp(x0 + CROP_MIN_SIZE, 1.0);
                y0 = (sc.y + dy).clamp(0.0, y1 - CROP_MIN_SIZE);
            }
            CropDragPart::Right => {
                x1 = (sc.x + sc.width + dx).clamp(x0 + CROP_MIN_SIZE, 1.0);
            }
            CropDragPart::BottomRight => {
                x1 = (sc.x + sc.width + dx).clamp(x0 + CROP_MIN_SIZE, 1.0);
                y1 = (sc.y + sc.height + dy).clamp(y0 + CROP_MIN_SIZE, 1.0);
            }
            CropDragPart::Bottom => {
                y1 = (sc.y + sc.height + dy).clamp(y0 + CROP_MIN_SIZE, 1.0);
            }
            CropDragPart::BottomLeft => {
                x0 = (sc.x + dx).clamp(0.0, x1 - CROP_MIN_SIZE);
                y1 = (sc.y + sc.height + dy).clamp(y0 + CROP_MIN_SIZE, 1.0);
            }
            CropDragPart::Left => {
                x0 = (sc.x + dx).clamp(0.0, x1 - CROP_MIN_SIZE);
            }
            CropDragPart::None => {}
        }

        // Aspect lock from `crop_aspect_preset`, `crop_aspect_locked`, or Shift-drag.
        let locked_pixel_aspect = if let Some((aw, ah)) = st.crop_aspect_preset.filter(|&(w, h)| w > 0 && h > 0) {
            Some(f64::from(aw) / f64::from(ah))
        } else if st.crop_aspect_locked || shift {
            Some(ds.start_aspect)
        } else {
            None
        };

        if let Some(px_aspect) = locked_pixel_aspect
            && ds.part != CropDragPart::Inside
            && ds.part != CropDragPart::None
        {
            let target_norm_aspect = (px_aspect * turned.1 / turned.0.max(1.0)).max(1e-4);
            let raw_w = (x1 - x0).max(CROP_MIN_SIZE);
            let raw_h = (y1 - y0).max(CROP_MIN_SIZE);

            match ds.part {
                CropDragPart::TopLeft
                | CropDragPart::TopRight
                | CropDragPart::BottomRight
                | CropDragPart::BottomLeft => {
                    let (ax, ay, max_w, max_h) = match ds.part {
                        CropDragPart::TopLeft => (sc.x + sc.width, sc.y + sc.height, sc.x + sc.width, sc.y + sc.height),
                        CropDragPart::TopRight => (sc.x, sc.y + sc.height, 1.0 - sc.x, sc.y + sc.height),
                        CropDragPart::BottomRight => (sc.x, sc.y, 1.0 - sc.x, 1.0 - sc.y),
                        _ => (sc.x + sc.width, sc.y, sc.x + sc.width, 1.0 - sc.y),
                    };
                    let desired_w = if (raw_w - sc.width).abs() >= (raw_h - sc.height).abs() * target_norm_aspect {
                        raw_w
                    } else {
                        raw_h * target_norm_aspect
                    };
                    let min_w = CROP_MIN_SIZE.max(CROP_MIN_SIZE * target_norm_aspect);
                    let cap_w = max_w.min(max_h * target_norm_aspect).max(min_w);
                    let w = desired_w.clamp(min_w, cap_w);
                    let h = (w / target_norm_aspect).clamp(CROP_MIN_SIZE, max_h);
                    let w = (h * target_norm_aspect).min(max_w);
                    match ds.part {
                        CropDragPart::TopLeft => {
                            x0 = ax - w;
                            x1 = ax;
                            y0 = ay - h;
                            y1 = ay;
                        }
                        CropDragPart::TopRight => {
                            x0 = ax;
                            x1 = ax + w;
                            y0 = ay - h;
                            y1 = ay;
                        }
                        CropDragPart::BottomRight => {
                            x0 = ax;
                            x1 = ax + w;
                            y0 = ay;
                            y1 = ay + h;
                        }
                        _ => {
                            x0 = ax - w;
                            x1 = ax;
                            y0 = ay;
                            y1 = ay + h;
                        }
                    }
                }
                CropDragPart::Left | CropDragPart::Right => {
                    let is_left = ds.part == CropDragPart::Left;
                    let anchor_x = if is_left { sc.x + sc.width } else { sc.x };
                    let max_w = if is_left { anchor_x } else { 1.0 - anchor_x };
                    let cap_h = 1.0_f64.min(max_w / target_norm_aspect).max(CROP_MIN_SIZE);
                    let h = (raw_w / target_norm_aspect).clamp(CROP_MIN_SIZE, cap_h);
                    let w = (h * target_norm_aspect).min(max_w);
                    let cy = sc.y + sc.height * 0.5;
                    y0 = (cy - h * 0.5).clamp(0.0, (1.0 - h).max(0.0));
                    y1 = y0 + h;
                    if is_left {
                        x0 = anchor_x - w;
                        x1 = anchor_x;
                    } else {
                        x0 = anchor_x;
                        x1 = anchor_x + w;
                    }
                }
                CropDragPart::Top | CropDragPart::Bottom => {
                    let is_top = ds.part == CropDragPart::Top;
                    let anchor_y = if is_top { sc.y + sc.height } else { sc.y };
                    let max_h = if is_top { anchor_y } else { 1.0 - anchor_y };
                    let cap_w = 1.0_f64.min(max_h * target_norm_aspect).max(CROP_MIN_SIZE);
                    let w = (raw_h * target_norm_aspect).clamp(CROP_MIN_SIZE, cap_w);
                    let h = (w / target_norm_aspect).min(max_h);
                    let cx = sc.x + sc.width * 0.5;
                    x0 = (cx - w * 0.5).clamp(0.0, (1.0 - w).max(0.0));
                    x1 = x0 + w;
                    if is_top {
                        y0 = anchor_y - h;
                        y1 = anchor_y;
                    } else {
                        y0 = anchor_y;
                        y1 = anchor_y + h;
                    }
                }
                CropDragPart::Inside | CropDragPart::None => {}
            }
        }

        let candidate = NormalizedRect::new(x0, y0, (x1 - x0).max(CROP_MIN_SIZE), (y1 - y0).max(CROP_MIN_SIZE));
        crop = GeometryMath::constrain_crop(candidate, geom.angle, turned);
        geom.crop = Some(crop);
        changed = true;
    }

    if resp.drag_stopped() {
        let had_part = ui
            .ctx()
            .data_mut(|d| d.remove_temp::<CropDragState>(state_id))
            .is_some_and(|ds| ds.part != CropDragPart::None);
        if had_part {
            commit = true;
        }
    }

    // Floating Straighten Angle Wheel + Auto / Reset / Done GlassPill.
    let pill_w = 340.0f32.min((photo_rect.width() - 24.0).max(200.0));
    let pill_h = 34.0;
    let pill_y = (photo_rect.max.y - 62.0).max(photo_rect.min.y + 44.0);
    let pill_rect = Rect::from_center_size(Pos2::new(photo_rect.center().x, pill_y), Vec2::new(pill_w, pill_h));
    let is_light = f.surround_bg.is_light();
    let glass_p = widgets::glass_ink_palette(f.palette, is_light);
    let glass_active = liquid_glass_active(st, f);

    paint_overlay_glass_pill(ui, out, pill_rect, is_light, glass_active);

    let mut done_clicked = false;
    ui.scope_builder(
        UiBuilder::new().max_rect(pill_rect.shrink2(Vec2::new(10.0, 2.0))).layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;

            // Interactive straighten angle dial (`0.1°/pt`, `⇧` `0.01°/pt`).
            let dial_w = (pill_w - 190.0).clamp(64.0, 140.0);
            let (dial_rect, dial_resp) = ui.allocate_exact_size(Vec2::new(dial_w, 22.0), Sense::click_and_drag());
            if dial_resp.hovered() || dial_resp.dragged() {
                ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
            }
            if dial_resp.double_clicked() {
                geom.angle = 0.0;
                changed = true;
                commit = true;
            } else if dial_resp.dragged() {
                let scale = if shift { 0.01 } else { 0.1 };
                geom.angle = (geom.angle + f64::from(dial_resp.drag_delta().x) * scale).clamp(-45.0, 45.0);
                if let Some(c) = geom.crop {
                    geom.crop = Some(GeometryMath::constrain_crop(c, geom.angle, turned));
                }
                changed = true;
            }
            if dial_resp.drag_stopped() {
                commit = true;
            }

            // Paint straighten wheel ticks.
            let dp = ui.painter();
            let cy = dial_rect.center().y;
            let cx = dial_rect.center().x;
            for i in -8..=8 {
                let tick_x = cx + i as f32 * (dial_w / 18.0) - (geom.angle as f32 * 0.8).rem_euclid(dial_w / 18.0);
                if tick_x >= dial_rect.left() + 2.0 && tick_x <= dial_rect.right() - 2.0 {
                    let tall = i % 4 == 0;
                    let half = if tall { 5.5 } else { 3.0 };
                    dp.vline(tick_x, (cy - half)..=(cy + half), Stroke::new(1.0, glass_p.secondary));
                }
            }
            dp.vline(cx, (cy - 7.5)..=(cy + 7.5), Stroke::new(1.8, glass_p.accent));

            ui.label(
                RichText::new(format!("{:+.1}°", geom.angle))
                    .font(FontId::new(11.0, FontFamily::Monospace))
                    .color(glass_p.text),
            );

            if overlay_pill_button(ui, &glass_p, "Auto", false).clicked() {
                out.actions.push(Action::AutoStraighten);
            }
            if overlay_pill_button(ui, &glass_p, "Reset", false).clicked() {
                geom = Geometry::default();
                changed = true;
                commit = true;
            }
            if overlay_pill_button(ui, &glass_p, "Done", true).clicked() {
                done_clicked = true;
            }
        },
    );

    if done_clicked {
        exit_crop_overlay(st, out);
    } else if !ui.ctx().egui_wants_keyboard_input()
        && ui.ctx().input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter))
    {
        // Enter commits & exits crop.
        commit = true;
        exit_crop_overlay(st, out);
    } else if !ui.ctx().egui_wants_keyboard_input()
        && ui.ctx().input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
    {
        // Esc exits crop and emits SetCropEditing(false).
        exit_crop_overlay(st, out);
    }

    if commit {
        recipe.geometry = (!geom.is_default()).then_some(geom);
        out.actions.push(Action::DevelopCommit(recipe));
    } else if changed {
        recipe.geometry = (!geom.is_default()).then_some(geom);
        out.actions.push(Action::DevelopPreview { recipe, wb_dragging: false });
    }

    true
}

// ============================================================================
// 2. Keystone Quad Guides + Corner Magnifier Loupe
// ============================================================================

#[derive(Clone, Debug)]
struct KeystoneGuidesState {
    /// 4 guide lines: 2 vertical (left, right) + 2 horizontal (top, bottom).
    lines: [GuideLine; 4],
    dragging: Option<(usize, bool)>, // (line_idx, is_end)
}

impl Default for KeystoneGuidesState {
    fn default() -> Self {
        Self {
            lines: [
                GuideLine::new(NormalizedPoint::new(0.22, 0.16), NormalizedPoint::new(0.20, 0.84)),
                GuideLine::new(NormalizedPoint::new(0.78, 0.16), NormalizedPoint::new(0.80, 0.84)),
                GuideLine::new(NormalizedPoint::new(0.18, 0.24), NormalizedPoint::new(0.82, 0.24)),
                GuideLine::new(NormalizedPoint::new(0.18, 0.76), NormalizedPoint::new(0.82, 0.76)),
            ],
            dragging: None,
        }
    }
}

fn show_keystone_overlay(
    ui: &mut Ui,
    photo_rect: Rect,
    image_rect: Rect,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) -> bool {
    let state_id = ui.make_persistent_id("overlay-keystone-guides");
    let mut ks_state = ui.ctx().data(|d| d.get_temp::<KeystoneGuidesState>(state_id)).unwrap_or_default();
    let frame_size = frame_size_for(f);
    let painter = ui.painter().with_clip_rect(photo_rect);
    let p = f.palette;

    // Floating Keystone GlassPill geometry (computed before drag check so pill clicks stay out of canvas drag).
    let pill_w = 240.0;
    let pill_h = 34.0;
    let pill_rect = Rect::from_center_size(
        Pos2::new(photo_rect.center().x, (photo_rect.max.y - 62.0).max(photo_rect.min.y + 44.0)),
        Vec2::new(pill_w, pill_h),
    );

    // Interact with the canvas for dragging guide endpoints.
    let press_origin = ui.ctx().input(|i| i.pointer.press_origin());
    let resp = ui.interact(photo_rect, state_id.with("hit"), Sense::click_and_drag());
    let hit_r = 12.0;

    if resp.drag_started()
        && let Some(pos) = press_origin.or_else(|| resp.interact_pointer_pos())
        && !pill_rect.contains(pos)
    {
        let mut best: Option<(usize, bool, f32)> = None;
        for (li, line) in ks_state.lines.iter().enumerate() {
            for (is_end, pt) in [(false, line.start), (true, line.end)] {
                let sp = norm_to_screen(pt, image_rect);
                let dist = pos.distance(sp);
                if dist <= hit_r && best.is_none_or(|(_, _, bd)| dist < bd) {
                    best = Some((li, is_end, dist));
                }
            }
        }
        ks_state.dragging = best.map(|(li, is_end, _)| (li, is_end));
    }

    let mut active_loupe: Option<(Pos2, NormalizedPoint, &'static str)> = None;
    if resp.dragged()
        && let Some((li, is_end)) = ks_state.dragging
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let norm = screen_to_norm(pos, image_rect);
        if is_end {
            ks_state.lines[li].end = norm;
        } else {
            ks_state.lines[li].start = norm;
        }
        let corner_lbl = match (li, is_end) {
            (0, false) | (2, false) => "TL",
            (1, false) | (2, true) => "TR",
            (0, true) | (3, false) => "BL",
            _ => "BR",
        };
        active_loupe = Some((pos, norm, corner_lbl));
    }
    if resp.drag_stopped() {
        ks_state.dragging = None;
    }

    // Paint the 4 perspective guide lines + 3.5 pt endpoint dots in photo space.
    for (li, line) in ks_state.lines.iter().enumerate() {
        let a = norm_to_screen(line.start, image_rect);
        let b = norm_to_screen(line.end, image_rect);
        let col = if li < 2 { p.accent } else { Color32::from_rgb(0xf6, 0xc3, 0x3b) };
        painter.line_segment([a, b], Stroke::new(2.4, Color32::from_black_alpha(150)));
        painter.line_segment([a, b], Stroke::new(1.5, col));
        for sp in [a, b] {
            painter.circle_filled(sp, KEYSTONE_DOT_RADIUS + 1.0, Color32::from_black_alpha(170));
            painter.circle_filled(sp, KEYSTONE_DOT_RADIUS, Color32::WHITE);
            painter.circle_stroke(sp, KEYSTONE_DOT_RADIUS, Stroke::new(1.2, col));
        }
    }

    // Live 4× GPU-sampled corner magnifier while dragging an endpoint.
    // Never paint an opaque fill over the circular interior so the real GPU pixels shine through.
    if let Some((lpos, norm, corner_lbl)) = active_loupe {
        let loupe_radius = 38.0_f32;
        let margin = loupe_radius + 10.0;
        let lx = if lpos.x + 62.0 + loupe_radius <= photo_rect.max.x - 8.0 {
            lpos.x + 62.0
        } else {
            (lpos.x - 62.0).max(photo_rect.min.x + margin)
        };
        let ly = if lpos.y - 62.0 - loupe_radius >= photo_rect.min.y + 8.0 {
            lpos.y - 62.0
        } else {
            (lpos.y + 62.0).min(photo_rect.max.y - margin)
        };
        let loupe_center = Pos2::new(lx, ly);

        out.gpu_magnifier = Some(ActiveMagnifierUi {
            kind: MagnifierKind::KeystoneCorner,
            norm_pos: [norm.x as f32, norm.y as f32],
            center_pts: [loupe_center.x, loupe_center.y],
            radius_pts: loupe_radius,
            zoom: 4.0,
        });

        // Subtle outer drop shadow + crisp circular rim.
        painter.circle_stroke(loupe_center, loupe_radius + 2.0, Stroke::new(3.0, Color32::from_black_alpha(72)));
        // Thin translucent crosshair lines with a tiny center gap so the corner edge stays visible.
        let cross_col = p.accent.gamma_multiply(0.78);
        let cross_shadow = Color32::from_black_alpha(110);
        let inner_gap = 3.0;
        let arm_outer = loupe_radius - 5.0;
        for seg in [
            [Pos2::new(loupe_center.x - arm_outer, loupe_center.y), Pos2::new(loupe_center.x - inner_gap, loupe_center.y)],
            [Pos2::new(loupe_center.x + inner_gap, loupe_center.y), Pos2::new(loupe_center.x + arm_outer, loupe_center.y)],
            [Pos2::new(loupe_center.x, loupe_center.y - arm_outer), Pos2::new(loupe_center.x, loupe_center.y - inner_gap)],
            [Pos2::new(loupe_center.x, loupe_center.y + inner_gap), Pos2::new(loupe_center.x, loupe_center.y + arm_outer)],
        ] {
            painter.line_segment(seg, Stroke::new(1.6, cross_shadow));
            painter.line_segment(seg, Stroke::new(0.9, cross_col));
        }
        painter.circle_stroke(loupe_center, loupe_radius + 0.5, Stroke::new(2.2, Color32::from_black_alpha(150)));
        painter.circle_stroke(loupe_center, loupe_radius, Stroke::new(1.5, Color32::WHITE));

        // Compact corner label badge (`TL` / `TR` / `BL` / `BR`) tucked below the rim.
        let lbl_rect = Rect::from_center_size(
            Pos2::new(loupe_center.x, loupe_center.y + loupe_radius + 11.0),
            Vec2::new(28.0, 16.0),
        );
        painter.rect_filled(lbl_rect, CornerRadius::same(8), Color32::from_rgba_unmultiplied(0x14, 0x14, 0x18, 212));
        painter.rect_stroke(
            lbl_rect,
            CornerRadius::same(8),
            Stroke::new(0.8, Color32::from_white_alpha(64)),
            StrokeKind::Inside,
        );
        painter.text(
            lbl_rect.center(),
            Align2::CENTER_CENTER,
            corner_lbl,
            FontId::new(9.5, semibold()),
            Color32::WHITE,
        );
    }

    // Floating Keystone GlassPill: Apply / Reset / Done.
    let is_light = f.surround_bg.is_light();
    let glass_p = widgets::glass_ink_palette(f.palette, is_light);
    let glass_active = liquid_glass_active(st, f);
    paint_overlay_glass_pill(ui, out, pill_rect, is_light, glass_active);

    let mut apply_keystone = false;
    let mut dismiss_keystone = false;

    ui.scope_builder(
        UiBuilder::new().max_rect(pill_rect.shrink2(Vec2::new(10.0, 2.0))).layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.label(RichText::new("Keystone").font(FontId::new(11.0, semibold())).color(glass_p.text));
            if overlay_pill_button(ui, &glass_p, "Apply", true).clicked() {
                apply_keystone = true;
            }
            if overlay_pill_button(ui, &glass_p, "Reset", false).clicked() {
                ks_state = KeystoneGuidesState::default();
                let mut recipe = f.recipe.cloned().unwrap_or_default();
                recipe.keystone = None;
                out.actions.push(Action::DevelopCommit(recipe));
            }
            if overlay_pill_button(ui, &glass_p, "Done", false).clicked() {
                dismiss_keystone = true;
            }
        },
    );

    if !ui.ctx().egui_wants_keyboard_input() {
        if ui.ctx().input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
            apply_keystone = true;
            dismiss_keystone = true;
        } else if ui.ctx().input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            dismiss_keystone = true;
        }
    }

    if apply_keystone {
        let mut recipe = f.recipe.cloned().unwrap_or_default();
        let aspect = recipe.keystone.map_or(100.0, |k| k.aspect);
        if let Some(sol) = KeystoneSolver::solve(&ks_state.lines, frame_size, aspect) {
            recipe.keystone = Some(sol.keystone);
            let geom = recipe.geometry.get_or_insert_with(Geometry::default);
            geom.angle = sol.angle;
            out.actions.push(Action::DevelopCommit(recipe));
        }
    }
    if dismiss_keystone {
        st.overlay_tool = OverlayTool::None;
        out.actions.push(Action::SetOverlayTool(OverlayTool::None));
    }

    ui.ctx().data_mut(|d| d.insert_temp(state_id, ks_state));
    true
}

// ============================================================================
// 3. Linear / Radial / ControlPoint Gradients + Floating LayerSliderStack
// ============================================================================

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

/// Consumes plain or Shift arrow keys (never Cmd/Alt/Ctrl) to nudge an active
/// Linear or Radial mask shape by `1 px` (`10 px` with `Shift`), matching Swift
/// `ViewerView.swift:1822-1842`.
fn consume_gradient_nudge(ui: &Ui) -> Option<(i32, i32)> {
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

fn nudge_source_point(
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

fn overlay_bottom_pill_rect(photo_rect: Rect, width: f32, height: f32) -> Rect {
    let pill_w = width.min((photo_rect.width() - 24.0).max(160.0));
    Rect::from_center_size(
        Pos2::new(photo_rect.center().x, (photo_rect.max.y - 62.0).max(photo_rect.min.y + 44.0)),
        Vec2::new(pill_w, height),
    )
}

fn show_simple_mask_done_pill(
    ui: &mut Ui,
    pill_rect: Rect,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
    label: &str,
) {
    let is_light = f.surround_bg.is_light();
    let glass_p = widgets::glass_ink_palette(f.palette, is_light);
    let glass_active = liquid_glass_active(st, f);
    paint_overlay_glass_pill(ui, out, pill_rect, is_light, glass_active);

    let mut done_clicked = false;
    ui.scope_builder(
        UiBuilder::new().max_rect(pill_rect.shrink2(Vec2::new(10.0, 2.0))).layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(RichText::new(label).font(FontId::new(10.5, FontFamily::Proportional)).color(glass_p.secondary));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if overlay_pill_button(ui, &glass_p, "Done", true).clicked() {
                    done_clicked = true;
                }
            });
        },
    );
    if done_clicked {
        dismiss_overlay_tool(st, out);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum LinearHandle {
    #[default]
    None,
    Start,
    End,
    Mid,
}

#[derive(Clone, Copy, Debug, Default)]
struct LinearDragState {
    handle: LinearHandle,
    orig_start: NormalizedPoint,
    orig_end: NormalizedPoint,
    start_ptr: Pos2,
}

#[derive(Clone, Copy, Debug, Default)]
struct LinearCreateDragState {
    start_src: NormalizedPoint,
    cur_src: NormalizedPoint,
}

fn active_layer_and_component<'a>(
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

fn show_linear_mask_overlay(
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
        || {
            MaskShape::Linear(LinearGradient {
                start: NormalizedPoint::new(0.5, 0.2),
                end: NormalizedPoint::new(0.5, 0.75),
                tone: 0.0,
                color: 0.0,
            })
        },
        "Linear Gradient",
    );

    let drag_id = ui.make_persistent_id("overlay-linear-grad");
    let state_id = drag_id.with("state");
    let create_id = drag_id.with("create");
    let shift = ui.ctx().input(|i| i.modifiers.shift);

    // If the active layer/component holds a different mask shape (e.g., Brush/AI/Radial),
    // allow dragging directly on the canvas to create a new Linear Gradient layer instead
    // of silently dropping the tool.
    let MaskShape::Linear(mut grad) = layer.mask.components[c_idx].shape.clone() else {
        let pill_rect = overlay_bottom_pill_rect(photo_rect, 250.0, 32.0);
        let resp = ui.interact(photo_rect, drag_id, Sense::click_and_drag());
        if resp.hovered() && resp.hover_pos().is_some_and(|p| !pill_rect.contains(p)) {
            ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
        }

        let mut create_state = ui.ctx().data(|d| d.get_temp::<LinearCreateDragState>(create_id));
        let mut emit_preview = false;
        let mut emit_commit = false;

        let press_origin = ui.ctx().input(|i| i.pointer.press_origin());
        if resp.drag_started()
            && let Some(pos) = press_origin.or_else(|| resp.interact_pointer_pos())
            && !pill_rect.contains(pos)
        {
            let start_src = screen_to_source(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
            let cs = LinearCreateDragState { start_src, cur_src: start_src };
            create_state = Some(cs);
            ui.ctx().data_mut(|d| {
                d.insert_temp(create_id, cs);
                d.insert_temp(
                    state_id,
                    LinearDragState {
                        handle: LinearHandle::End,
                        orig_start: start_src,
                        orig_end: start_src,
                        start_ptr: pos,
                    },
                );
            });
            emit_preview = true;
        }

        if resp.dragged()
            && let Some(pos) = resp.interact_pointer_pos()
            && let Some(mut cs) = create_state
        {
            let mut end_src = screen_to_source(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
            if shift {
                end_src = snap_point_15_deg(cs.start_src, end_src);
            }
            cs.cur_src = end_src;
            create_state = Some(cs);
            ui.ctx().data_mut(|d| d.insert_temp(create_id, cs));
            emit_preview = true;
        }

        if resp.drag_stopped() {
            if let Some(mut cs) = ui.ctx().data_mut(|d| d.remove_temp::<LinearCreateDragState>(create_id)) {
                if let Some(pos) = resp.interact_pointer_pos() {
                    let mut end_src = screen_to_source(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                    if shift {
                        end_src = snap_point_15_deg(cs.start_src, end_src);
                    }
                    cs.cur_src = end_src;
                }
                create_state = Some(cs);
                emit_commit = true;
            }
            ui.ctx().data_mut(|d| d.remove_temp::<LinearDragState>(state_id));
        }

        if let Some(cs) = create_state {
            let p_start = source_to_screen(cs.start_src, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
            let p_end = source_to_screen(cs.cur_src, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
            let painter = ui.painter().with_clip_rect(photo_rect);
            let accent = f.palette.accent;
            painter.line_segment([p_start, p_end], Stroke::new(2.2, Color32::from_black_alpha(130)));
            painter.line_segment([p_start, p_end], Stroke::new(1.4, accent));
            for pt in [p_start, p_end] {
                painter.circle_filled(pt, 6.5, Color32::from_black_alpha(150));
                painter.circle_filled(pt, 5.5, Color32::WHITE);
                painter.circle_stroke(pt, 5.5, Stroke::new(1.2, accent));
            }

            if emit_commit || emit_preview {
                let layers = ensure_mask_layers(&mut recipe);
                let n = layers.len() + 1;
                let new_grad = LinearGradient { start: cs.start_src, end: cs.cur_src, tone: 0.0, color: 0.0 };
                layers.push(MaskLayer::new(
                    format!("Linear Gradient {n}"),
                    SwiftMask { components: vec![MaskComponent::new(MaskShape::Linear(new_grad))], feather: 0.0 },
                    EditRecipe::default(),
                ));
                st.active_layer_idx = Some(layers.len() - 1);
                st.active_component_idx = 0;
                if emit_commit {
                    out.actions.push(Action::DevelopCommit(recipe));
                } else {
                    out.actions.push(Action::DevelopPreview { recipe, wb_dragging: false });
                }
            }
        }

        show_simple_mask_done_pill(ui, pill_rect, st, f, out, "Drag to draw Linear Gradient");
        if consume_dismiss_overlay_key(ui) {
            dismiss_overlay_tool(st, out);
        }
        return true;
    };

    st.active_layer_idx = Some(l_idx);
    st.active_component_idx = c_idx;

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

    let painter = ui.painter().with_clip_rect(photo_rect);
    let accent = f.palette.accent;

    // Guide line + feather perpendicular ticks.
    let dir = p_end - p_start;
    let len = dir.length().max(1.0);
    let perp = Vec2::new(-dir.y / len, dir.x / len) * 28.0;
    painter.line_segment([p_start - perp, p_start + perp], Stroke::new(1.2, Color32::from_white_alpha(190)));
    painter.line_segment([p_end - perp, p_end + perp], Stroke::new(1.2, Color32::from_white_alpha(140)));
    painter.line_segment([p_start, p_end], Stroke::new(2.2, Color32::from_black_alpha(130)));
    painter.line_segment([p_start, p_end], Stroke::new(1.4, accent));

    for (pt, r, fill) in [(p_start, 5.5, Color32::WHITE), (p_mid, 4.5, accent), (p_end, 5.5, Color32::WHITE)] {
        painter.circle_filled(pt, r + 1.0, Color32::from_black_alpha(150));
        painter.circle_filled(pt, r, fill);
        painter.circle_stroke(pt, r, Stroke::new(1.2, accent));
    }

    let pill_rect = overlay_bottom_pill_rect(photo_rect, 210.0, 32.0);
    let press_origin = ui.ctx().input(|i| i.pointer.press_origin());
    let resp = ui.interact(photo_rect, drag_id, Sense::click_and_drag());

    if resp.drag_started()
        && let Some(pos) = press_origin.or_else(|| resp.interact_pointer_pos())
        && !pill_rect.contains(pos)
    {
        let handle = if pos.distance(p_start) <= GRADIENT_HANDLE_HIT_SLOP {
            LinearHandle::Start
        } else if pos.distance(p_end) <= GRADIENT_HANDLE_HIT_SLOP {
            LinearHandle::End
        } else if pos.distance(p_mid) <= GRADIENT_HANDLE_HIT_SLOP {
            LinearHandle::Mid
        } else {
            LinearHandle::None
        };
        ui.ctx().data_mut(|d| {
            d.insert_temp(
                state_id,
                LinearDragState { handle, orig_start: grad.start, orig_end: grad.end, start_ptr: pos },
            );
        });
    }

    if resp.dragged()
        && let Some(pos) = resp.interact_pointer_pos()
        && let Some(ds) = ui.ctx().data(|d| d.get_temp::<LinearDragState>(state_id))
        && ds.handle != LinearHandle::None
    {
        match ds.handle {
            LinearHandle::Start => {
                let mut np = screen_to_source(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                if shift {
                    np = snap_point_15_deg(ds.orig_end, np);
                }
                grad.start = np;
                changed = true;
            }
            LinearHandle::End => {
                let mut np = screen_to_source(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                if shift {
                    np = snap_point_15_deg(ds.orig_start, np);
                }
                grad.end = np;
                changed = true;
            }
            LinearHandle::Mid => {
                let p0 = screen_to_source(ds.start_ptr, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                let p1 = screen_to_source(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                let dx = p1.x - p0.x;
                let dy = p1.y - p0.y;
                grad.start =
                    NormalizedPoint::new((ds.orig_start.x + dx).clamp(0.0, 1.0), (ds.orig_start.y + dy).clamp(0.0, 1.0));
                grad.end =
                    NormalizedPoint::new((ds.orig_end.x + dx).clamp(0.0, 1.0), (ds.orig_end.y + dy).clamp(0.0, 1.0));
                changed = true;
            }
            LinearHandle::None => {}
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
            .is_some_and(|ds| ds.handle != LinearHandle::None);
        ui.ctx().data_mut(|d| d.remove_temp::<LinearCreateDragState>(create_id));
        if had {
            commit = true;
        }
    }

    show_simple_mask_done_pill(ui, pill_rect, st, f, out, "Linear Gradient");
    if consume_dismiss_overlay_key(ui) {
        dismiss_overlay_tool(st, out);
    }

    if commit {
        out.actions.push(Action::DevelopCommit(recipe));
    } else if changed {
        out.actions.push(Action::DevelopPreview { recipe, wb_dragging: false });
    }

    true
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum RadialHandle {
    #[default]
    None,
    Center,
    RadiusX,
    RadiusY,
    Feather,
    Create,
}

#[derive(Clone, Copy, Debug, Default)]
struct RadialDragState {
    handle: RadialHandle,
}

#[derive(Clone, Copy, Debug, Default)]
struct RadialCreateDragState {
    center_src: NormalizedPoint,
    cur_src: NormalizedPoint,
}

fn build_radial_from_drag(
    center: NormalizedPoint,
    cur: NormalizedPoint,
    frame_size: (f64, f64),
    is_control_point: bool,
    shift: bool,
) -> RadialGradient {
    let src_w = frame_size.0.max(1.0);
    let src_h = frame_size.1.max(1.0);
    let long = src_w.max(src_h);
    let dx_px = (cur.x - center.x) * src_w;
    let dy_px = (cur.y - center.y) * src_h;
    let dist_px = dx_px.hypot(dy_px);
    let mut angle = if dist_px > 1.0 { dy_px.atan2(dx_px).to_degrees() } else { 0.0 };
    if shift {
        angle = (angle / 15.0).round() * 15.0;
    }
    let rx = (dist_px / long).clamp(0.02, 1.5);
    let ry = if is_control_point { rx } else { (rx * 0.8).clamp(0.02, 1.5) };
    RadialGradient {
        center,
        radius_x: rx,
        radius_y: ry,
        angle,
        feather: if is_control_point { 60.0 } else { 50.0 },
        falloff: if is_control_point { RadialFalloff::Bell } else { RadialFalloff::Plain },
        tone: if is_control_point { 35.0 } else { 0.0 },
        color: if is_control_point { 35.0 } else { 0.0 },
    }
}

#[allow(clippy::too_many_arguments)]
fn show_radial_mask_overlay(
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

    let (l_idx, c_idx, layer) = active_layer_and_component(
        &mut recipe,
        st,
        || {
            MaskShape::Radial(RadialGradient {
                center: NormalizedPoint::new(0.5, 0.5),
                radius_x: if is_control_point { 0.16 } else { 0.25 },
                radius_y: if is_control_point { 0.16 } else { 0.20 },
                angle: 0.0,
                feather: 50.0,
                falloff: if is_control_point { RadialFalloff::Bell } else { RadialFalloff::Plain },
                tone: if is_control_point { 35.0 } else { 0.0 },
                color: if is_control_point { 35.0 } else { 0.0 },
            })
        },
        if is_control_point { "Control Point" } else { "Radial Gradient" },
    );

    let drag_id = ui.make_persistent_id(("overlay-radial-grad", is_control_point));
    let state_id = drag_id.with("state");
    let create_id = drag_id.with("create");
    let shift = ui.ctx().input(|i| i.modifiers.shift);

    // If the active layer/component holds a different mask shape (e.g., Brush/AI/Linear),
    // allow dragging directly on the canvas to create a new Radial Gradient / Control Point layer.
    let MaskShape::Radial(mut grad) = layer.mask.components[c_idx].shape.clone() else {
        let pill_rect = overlay_bottom_pill_rect(photo_rect, 250.0, 32.0);
        let resp = ui.interact(photo_rect, drag_id, Sense::click_and_drag());
        if resp.hovered() && resp.hover_pos().is_some_and(|p| !pill_rect.contains(p)) {
            ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
        }

        let mut create_state = ui.ctx().data(|d| d.get_temp::<RadialCreateDragState>(create_id));
        let mut emit_preview = false;
        let mut emit_commit = false;

        let press_origin = ui.ctx().input(|i| i.pointer.press_origin());
        if resp.drag_started()
            && let Some(pos) = press_origin.or_else(|| resp.interact_pointer_pos())
            && !pill_rect.contains(pos)
        {
            let center_src = screen_to_source(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
            let cs = RadialCreateDragState { center_src, cur_src: center_src };
            create_state = Some(cs);
            ui.ctx().data_mut(|d| {
                d.insert_temp(create_id, cs);
                d.insert_temp(state_id, RadialDragState { handle: RadialHandle::Create });
            });
            emit_preview = true;
        }

        if resp.dragged()
            && let Some(pos) = resp.interact_pointer_pos()
            && let Some(mut cs) = create_state
        {
            cs.cur_src = screen_to_source_unclamped(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
            create_state = Some(cs);
            ui.ctx().data_mut(|d| d.insert_temp(create_id, cs));
            emit_preview = true;
        }

        if resp.drag_stopped() {
            if let Some(mut cs) = ui.ctx().data_mut(|d| d.remove_temp::<RadialCreateDragState>(create_id)) {
                if let Some(pos) = resp.interact_pointer_pos() {
                    cs.cur_src = screen_to_source_unclamped(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                }
                create_state = Some(cs);
                emit_commit = true;
            }
            ui.ctx().data_mut(|d| d.remove_temp::<RadialDragState>(state_id));
        }

        if let Some(cs) = create_state {
            let new_grad = build_radial_from_drag(cs.center_src, cs.cur_src, frame_size, is_control_point, shift);
            let painter = ui.painter().with_clip_rect(photo_rect);
            let accent = f.palette.accent;
            let outer_pts = radial_ellipse_points(&new_grad, 1.0, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
            painter.add(Shape::line(outer_pts.clone(), Stroke::new(2.0, Color32::from_black_alpha(120))));
            painter.add(Shape::line(outer_pts, Stroke::new(1.3, accent)));
            let c_px = source_to_screen(new_grad.center, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
            painter.circle_filled(c_px, 6.0, accent);

            if emit_commit || emit_preview {
                let layers = ensure_mask_layers(&mut recipe);
                let n = layers.len() + 1;
                let base = if is_control_point { "Control Point" } else { "Radial Gradient" };
                layers.push(MaskLayer::new(
                    format!("{base} {n}"),
                    SwiftMask { components: vec![MaskComponent::new(MaskShape::Radial(new_grad))], feather: 0.0 },
                    EditRecipe::default(),
                ));
                st.active_layer_idx = Some(layers.len() - 1);
                st.active_component_idx = 0;
                if emit_commit {
                    out.actions.push(Action::DevelopCommit(recipe));
                } else {
                    out.actions.push(Action::DevelopPreview { recipe, wb_dragging: false });
                }
            }
        }

        let prompt = if is_control_point {
            "Drag to place Control Point"
        } else {
            "Drag to draw Radial Gradient"
        };
        show_simple_mask_done_pill(ui, pill_rect, st, f, out, prompt);
        if consume_dismiss_overlay_key(ui) {
            dismiss_overlay_tool(st, out);
        }
        return true;
    };

    st.active_layer_idx = Some(l_idx);
    st.active_component_idx = c_idx;

    let mut changed = false;
    let mut commit = false;
    let mut wb_dragging = false;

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
    let rx_px = (grad.radius_x * long).max(1.0);
    let ry_px = (grad.radius_y * long).max(1.0);
    let inner_scale = (1.0 - grad.feather / 100.0).clamp(0.05, 0.99);

    let center_px = source_to_screen(grad.center, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
    let h_rx = radial_local_to_screen(&grad, rx_px, 0.0, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
    let h_ry = radial_local_to_screen(&grad, 0.0, ry_px, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
    let h_feather =
        radial_local_to_screen(&grad, -rx_px * inner_scale, 0.0, image_rect, geom.as_ref(), ks.as_ref(), frame_size);

    // Bare-Photo Judge Rule: hide mask & handles while dragging any slider in LayerSliderStack.
    let judging_bare = is_control_point && bare_photo_judging_active(ui.ctx());
    let painter = ui.painter().with_clip_rect(photo_rect);
    let accent = f.palette.accent;

    if !judging_bare {
        // Outer ellipse & inner feather ellipse projected through `source_to_screen` (64 segments).
        let outer_pts = radial_ellipse_points(&grad, 1.0, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
        let inner_pts = radial_ellipse_points(&grad, inner_scale, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
        painter.add(Shape::line(outer_pts.clone(), Stroke::new(2.0, Color32::from_black_alpha(120))));
        painter.add(Shape::line(outer_pts, Stroke::new(1.3, accent)));
        painter.add(Shape::line(inner_pts, Stroke::new(1.0, Color32::from_white_alpha(150))));

        for (pt, r, fill) in [
            (center_px, 6.0, accent),
            (h_rx, 5.0, Color32::WHITE),
            (h_ry, 5.0, Color32::WHITE),
            (h_feather, 4.5, Color32::from_rgb(0xf5, 0xd0, 0x42)),
        ] {
            painter.circle_filled(pt, r + 1.0, Color32::from_black_alpha(150));
            painter.circle_filled(pt, r, fill);
            painter.circle_stroke(pt, r, Stroke::new(1.2, accent));
        }
    }

    let active_handle_drag = ui
        .ctx()
        .data(|d| d.get_temp::<RadialDragState>(state_id))
        .is_some_and(|ds| ds.handle != RadialHandle::None);

    // Floating `LayerSliderStack` card next to selected ControlPoint (hidden while actively dragging handle).
    let mut stack_rect = Rect::NOTHING;
    if is_control_point && !active_handle_drag {
        let stack_h = 202.0;
        let prefer_right = center_px.x + 22.0 + LAYER_SLIDER_STACK_WIDTH <= photo_rect.max.x - 10.0;
        let sx = if prefer_right {
            center_px.x + 22.0
        } else {
            (center_px.x - 22.0 - LAYER_SLIDER_STACK_WIDTH).max(photo_rect.min.x + 10.0)
        };
        let sy = (center_px.y - stack_h * 0.5).clamp(
            photo_rect.min.y + 42.0,
            (photo_rect.max.y - stack_h - 48.0).max(photo_rect.min.y + 42.0),
        );
        stack_rect = Rect::from_min_size(Pos2::new(sx, sy), Vec2::new(LAYER_SLIDER_STACK_WIDTH, stack_h));

        let is_light = f.surround_bg.is_light();
        let glass_p = widgets::glass_ink_palette(f.palette, is_light);
        let glass_active = liquid_glass_active(st, f);
        let mut any_slider_dragging = false;
        let mut close_tool = false;

        ui.scope_builder(UiBuilder::new().max_rect(stack_rect), |ui| {
            overlay_glass_card_frame(ui, out, is_light, glass_active, |ui| {
                if let Some(layers) = recipe.mask_layers.as_mut()
                    && let Some(layer) = layers.get_mut(l_idx)
                {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&layer.name).font(FontId::new(11.0, semibold())).color(glass_p.text));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if overlay_pill_button(ui, &glass_p, "Done", false).clicked() {
                                close_tool = true;
                            }
                        });
                    });
                    ui.add_space(3.0);

                    // 1. Range / Sensitivity (`grad.tone` & `grad.color`).
                    let mut range_pct = ((grad.tone + grad.color) * 0.5).clamp(0.0, 100.0) as f32;
                    let r_range =
                        widgets::precision_slider(ui, &glass_p, "cp-range", "Range", &mut range_pct, 0.0..=100.0, 35.0, 0, "%");
                    if r_range.changed {
                        grad.tone = f64::from(range_pct);
                        grad.color = f64::from(range_pct);
                        if let Some(comp) = layer.mask.components.get_mut(c_idx) {
                            comp.shape = MaskShape::Radial(grad);
                        }
                        changed = true;
                    }
                    any_slider_dragging |= r_range.dragging;
                    commit |= r_range.stopped;

                    let adj = &mut *layer.adjustments;
                    let mut exp = adj.exposure.unwrap_or_default();

                    // 2. Exposure
                    let mut ev = exp.exposure as f32;
                    let r_ev =
                        widgets::precision_slider(ui, &glass_p, "cp-ev", "Exposure", &mut ev, -4.0..=4.0, 0.0, 2, " EV");
                    if r_ev.changed {
                        exp.exposure = f64::from(ev);
                        adj.exposure = (!exp.is_identity()).then_some(exp);
                        changed = true;
                    }
                    any_slider_dragging |= r_ev.dragging;
                    commit |= r_ev.stopped;

                    // 3. Contrast
                    let mut con = exp.contrast as f32;
                    let r_con =
                        widgets::precision_slider(ui, &glass_p, "cp-con", "Contrast", &mut con, -100.0..=100.0, 0.0, 0, "");
                    if r_con.changed {
                        exp.contrast = f64::from(con);
                        adj.exposure = (!exp.is_identity()).then_some(exp);
                        changed = true;
                    }
                    any_slider_dragging |= r_con.dragging;
                    commit |= r_con.stopped;

                    // 4. Saturation
                    let mut sat = exp.saturation as f32;
                    let r_sat = widgets::precision_slider(
                        ui,
                        &glass_p,
                        "cp-sat",
                        "Saturation",
                        &mut sat,
                        -100.0..=100.0,
                        0.0,
                        0,
                        "",
                    );
                    if r_sat.changed {
                        exp.saturation = f64::from(sat);
                        adj.exposure = (!exp.is_identity()).then_some(exp);
                        changed = true;
                    }
                    any_slider_dragging |= r_sat.dragging;
                    commit |= r_sat.stopped;

                    // 5. Warmth (perceptual Mired Kelvin temperature on layer white balance).
                    let mut temp = adj
                        .white_balance
                        .and_then(|w| w.temperature)
                        .unwrap_or(WhiteBalance::NEUTRAL_TEMP) as f32;
                    let r_wb = widgets::edit_slider_v2(
                        ui,
                        &glass_p,
                        "cp-warmth",
                        "Warmth",
                        &mut temp,
                        2000.0..=50000.0,
                        WhiteBalance::NEUTRAL_TEMP as f32,
                        0,
                        " K",
                        SliderGradient::Kelvin,
                        SliderScale::Mired,
                    );
                    if r_wb.changed {
                        let mut wb = adj.white_balance.unwrap_or_default();
                        if (f64::from(temp) - WhiteBalance::NEUTRAL_TEMP).abs() < 1.0 && wb.tint.is_none() {
                            wb.temperature = None;
                        } else {
                            wb.temperature = Some(f64::from(temp));
                        }
                        adj.white_balance = (!wb.is_identity()).then_some(wb);
                        changed = true;
                    }
                    wb_dragging |= r_wb.dragging;
                    any_slider_dragging |= r_wb.dragging;
                    commit |= r_wb.stopped;
                }
            });
        });

        set_bare_photo_judging(ui.ctx(), any_slider_dragging);
        if close_tool {
            dismiss_overlay_tool(st, out);
        }
    }

    let pill_rect = if is_control_point {
        Rect::NOTHING
    } else {
        overlay_bottom_pill_rect(photo_rect, 210.0, 32.0)
    };

    // Handle dragging on the radial handles (ignore pointer inside LayerSliderStack or Done pill).
    let press_origin = ui.ctx().input(|i| i.pointer.press_origin());
    let pointer_in_hud = press_origin
        .or_else(|| ui.ctx().input(|i| i.pointer.hover_pos()))
        .is_some_and(|p| stack_rect.contains(p) || pill_rect.contains(p));
    let resp = ui.interact(photo_rect, drag_id, Sense::click_and_drag());

    if !pointer_in_hud
        && resp.drag_started()
        && let Some(pos) = press_origin.or_else(|| resp.interact_pointer_pos())
    {
        let handle = if pos.distance(center_px) <= GRADIENT_HANDLE_HIT_SLOP {
            RadialHandle::Center
        } else if pos.distance(h_rx) <= GRADIENT_HANDLE_HIT_SLOP {
            RadialHandle::RadiusX
        } else if pos.distance(h_ry) <= GRADIENT_HANDLE_HIT_SLOP {
            RadialHandle::RadiusY
        } else if pos.distance(h_feather) <= GRADIENT_HANDLE_HIT_SLOP {
            RadialHandle::Feather
        } else {
            RadialHandle::None
        };
        ui.ctx().data_mut(|d| {
            d.insert_temp(state_id, RadialDragState { handle });
        });
    }

    if (resp.dragged() || resp.drag_stopped())
        && let Some(pos) = resp.interact_pointer_pos()
        && let Some(ds) = ui.ctx().data(|d| d.get_temp::<RadialDragState>(state_id))
        && ds.handle != RadialHandle::None
    {
        match ds.handle {
            RadialHandle::Center => {
                grad.center = screen_to_source(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                changed = true;
            }
            RadialHandle::RadiusX => {
                let src = screen_to_source_unclamped(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                let dx_px = (src.x - grad.center.x) * src_w;
                let dy_px = (src.y - grad.center.y) * src_h;
                let mut angle = dy_px.atan2(dx_px).to_degrees();
                if shift {
                    angle = (angle / 15.0).round() * 15.0;
                }
                grad.angle = angle;
                let (sin_a, cos_a) = grad.angle.to_radians().sin_cos();
                let lx_px = (dx_px * cos_a + dy_px * sin_a).abs().max(dx_px.hypot(dy_px) * 0.25);
                grad.radius_x = (lx_px / long).clamp(0.02, 1.5);
                if is_control_point {
                    grad.radius_y = grad.radius_x;
                }
                changed = true;
            }
            RadialHandle::RadiusY => {
                let (_, ly_px) = radial_screen_to_local(&grad, pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                grad.radius_y = (ly_px.abs() / long).clamp(0.02, 1.5);
                if is_control_point {
                    grad.radius_x = grad.radius_y;
                }
                changed = true;
            }
            RadialHandle::Feather => {
                let (lx_px, ly_px) =
                    radial_screen_to_local(&grad, pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                let rx_cur = (grad.radius_x * long).max(1.0);
                let ry_cur = (grad.radius_y * long).max(1.0);
                let frac = (lx_px / rx_cur).hypot(ly_px / ry_cur).clamp(0.0, 1.0);
                grad.feather = ((1.0 - frac) * 100.0).clamp(0.0, 100.0);
                changed = true;
            }
            RadialHandle::Create => {
                let src = screen_to_source_unclamped(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                grad = build_radial_from_drag(grad.center, src, frame_size, is_control_point, shift);
                changed = true;
            }
            RadialHandle::None => {}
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
            .is_some_and(|ds| ds.handle != RadialHandle::None);
        ui.ctx().data_mut(|d| d.remove_temp::<RadialCreateDragState>(create_id));
        if had {
            commit = true;
        }
    }

    if !is_control_point {
        show_simple_mask_done_pill(ui, pill_rect, st, f, out, "Radial Gradient");
    }
    if consume_dismiss_overlay_key(ui) {
        dismiss_overlay_tool(st, out);
    }

    if commit {
        out.actions.push(Action::DevelopCommit(recipe));
    } else if changed {
        out.actions.push(Action::DevelopPreview { recipe, wb_dragging });
    }

    true
}

// ============================================================================
// 4. Mask Brush (Dual Concentric Rings, `⌥` Temporary Invert, `[`/`]` & `⌥`+Scroll)
// ============================================================================

fn consume_bracket_text(input: &mut egui::InputState, target: char) -> bool {
    if input.modifiers.command || input.modifiers.mac_cmd {
        return false;
    }
    let mut hit = false;
    input.events.retain(|ev| {
        if !hit
            && let egui::Event::Text(t) = ev
            && t.chars().count() == 1
            && t.starts_with(target)
        {
            hit = true;
            return false;
        }
        true
    });
    hit
}

fn show_brush_overlay(
    ui: &mut Ui,
    photo_rect: Rect,
    image_rect: Rect,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) -> bool {
    // Keyboard shortcuts: `[`/`]` radius ×1.15, `⇧[`/`⇧]` hardness ±0.05, `E` eraser toggle.
    if !ui.ctx().egui_wants_keyboard_input() {
        ui.ctx().input_mut(|i| {
            if i.consume_key(Modifiers::SHIFT, Key::OpenBracket) {
                st.brush_hardness = (st.brush_hardness - 0.05).clamp(0.0, 1.0);
            } else if i.consume_key(Modifiers::SHIFT, Key::CloseBracket) {
                st.brush_hardness = (st.brush_hardness + 0.05).clamp(0.0, 1.0);
            } else if i.consume_key(Modifiers::NONE, Key::OpenBracket) || consume_bracket_text(i, '[') {
                st.brush_radius_norm = (st.brush_radius_norm / 1.15).clamp(0.004, 0.35);
            } else if i.consume_key(Modifiers::NONE, Key::CloseBracket) || consume_bracket_text(i, ']') {
                st.brush_radius_norm = (st.brush_radius_norm * 1.15).clamp(0.004, 0.35);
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

    let resp = ui.interact(photo_rect, ui.make_persistent_id("overlay-brush-canvas"), Sense::click_and_drag());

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
                st.brush_radius_norm = (st.brush_radius_norm * factor).clamp(0.004, 0.35);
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
    if let Some(pos) = brush_cursor_pos {
        let painter = ui.painter().with_clip_rect(photo_rect);
        let ring_col = if effective_erase {
            Color32::from_rgb(0xff, 0x5f, 0x56)
        } else {
            Color32::WHITE
        };
        painter.circle_stroke(pos, outer_r, Stroke::new(1.8, Color32::from_black_alpha(150)));
        painter.circle_stroke(pos, outer_r, Stroke::new(1.2, ring_col));
        painter.circle_stroke(pos, inner_r, Stroke::new(1.0, ring_col.gamma_multiply(0.7)));

        // Crisp `+` (paint) vs `−` (erase) center indicator inside the brush ring.
        let half_arm = 3.2_f32.min((outer_r - 1.5).max(1.5));
        painter.hline((pos.x - half_arm)..=(pos.x + half_arm), pos.y, Stroke::new(1.4, ring_col));
        if !effective_erase {
            painter.vline(pos.x, (pos.y - half_arm)..=(pos.y + half_arm), Stroke::new(1.4, ring_col));
        }
    }

    // Floating Brush HUD GlassPill geometry (computed before dab checks so pill clicks never paint).
    let pill_rect = overlay_bottom_pill_rect(photo_rect, 296.0, 32.0);
    let press_origin = ui.ctx().input(|i| i.pointer.press_origin());
    let started_in_pill = press_origin.is_some_and(|p| pill_rect.contains(p));

    if !started_in_pill
        && (resp.clicked() || resp.dragged() || resp.drag_stopped())
        && let Some(pos) = resp.interact_pointer_pos()
        && !pill_rect.contains(pos)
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
            finished: resp.clicked() || resp.drag_stopped(),
        });
    }

    // Floating Brush HUD GlassPill.
    let is_light = f.surround_bg.is_light();
    let glass_p = widgets::glass_ink_palette(f.palette, is_light);
    let glass_active = liquid_glass_active(st, f);
    paint_overlay_glass_pill(ui, out, pill_rect, is_light, glass_active);

    ui.scope_builder(
        UiBuilder::new().max_rect(pill_rect.shrink2(Vec2::new(10.0, 2.0))).layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let mode_lbl = if effective_erase { "− Eraser (E)" } else { "+ Brush (E)" };
            if overlay_pill_button(ui, &glass_p, mode_lbl, effective_erase).clicked() {
                st.brush_erase = !st.brush_erase;
            }
            ui.label(
                RichText::new(format!("R {:.0}% · H {:.0}%", st.brush_radius_norm * 100.0, st.brush_hardness * 100.0))
                    .font(FontId::new(10.5, FontFamily::Monospace))
                    .color(glass_p.secondary),
            );
            if overlay_pill_button(ui, &glass_p, "Done", true).clicked() {
                dismiss_overlay_tool(st, out);
            }
        },
    );

    if consume_dismiss_overlay_key(ui) {
        dismiss_overlay_tool(st, out);
    }

    true
}

// ============================================================================
// 5. Heal / Clone Source→Target Arrow & Anchor Pins
// ============================================================================

#[derive(Clone, Copy, Debug, Default)]
struct RetouchAnchorState {
    target: Option<NormalizedPoint>,
    dragging_source: bool,
    dragging_stroke: bool,
}

#[allow(clippy::too_many_arguments)]
fn show_retouch_overlay(
    ui: &mut Ui,
    photo_rect: Rect,
    image_rect: Rect,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
    mode: RetouchMode,
) -> bool {
    // Keyboard shortcuts: `[`/`]` radius ×1.15, `⇧[`/`⇧]` hardness ±0.05.
    if !ui.ctx().egui_wants_keyboard_input() {
        ui.ctx().input_mut(|i| {
            if i.consume_key(Modifiers::SHIFT, Key::OpenBracket) {
                st.brush_hardness = (st.brush_hardness - 0.05).clamp(0.0, 1.0);
            } else if i.consume_key(Modifiers::SHIFT, Key::CloseBracket) {
                st.brush_hardness = (st.brush_hardness + 0.05).clamp(0.0, 1.0);
            } else if i.consume_key(Modifiers::NONE, Key::OpenBracket) || consume_bracket_text(i, '[') {
                st.brush_radius_norm = (st.brush_radius_norm / 1.15).clamp(0.004, 0.35);
            } else if i.consume_key(Modifiers::NONE, Key::CloseBracket) || consume_bracket_text(i, ']') {
                st.brush_radius_norm = (st.brush_radius_norm * 1.15).clamp(0.004, 0.35);
            }
        });
    }

    let is_clone = mode == RetouchMode::Clone;
    let existing_layers = f.recipe.map(|r| r.effective_mask_layers()).unwrap_or_default();
    let has_active_retouch_layer = st
        .active_layer_idx
        .and_then(|idx| existing_layers.get(idx))
        .is_some_and(|layer| layer.retouch.is_some());

    // If no active retouch layer exists yet, ask the host to create and activate a real
    // retouch layer (`retouch: Some(...)`) before any dab/click is applied.
    if !has_active_retouch_layer {
        out.actions.push(Action::EnsureRetouchLayer { is_clone });
    }

    let mut recipe = f.recipe.cloned().unwrap_or_default();
    let geom = recipe.geometry;
    let ks = recipe.keystone;
    let frame_size = frame_size_for(f);

    let (l_idx, c_idx) = if has_active_retouch_layer {
        let idx = st.active_layer_idx.unwrap_or(0);
        let layers = ensure_mask_layers(&mut recipe);
        let layer = &mut layers[idx];
        if layer.mask.components.is_empty() {
            layer.mask.components.push(MaskComponent::new(MaskShape::Brush(Default::default())));
        }
        let ci = st.active_component_idx.min(layer.mask.components.len() - 1);
        (idx, ci)
    } else {
        let layers = ensure_mask_layers(&mut recipe);
        let n = layers.len() + 1;
        let name = if is_clone { format!("Clone {n}") } else { format!("Heal {n}") };
        let mut layer = MaskLayer::new(
            name,
            SwiftMask { components: vec![MaskComponent::new(MaskShape::Brush(Default::default()))], feather: 0.0 },
            EditRecipe::default(),
        );
        layer.retouch = Some(Retouch { mode, offset: NormalizedPoint::new(0.08, -0.04) });
        layers.push(layer);
        (layers.len() - 1, 0)
    };

    let (mut offset, mut layer_opacity) = {
        let layers = ensure_mask_layers(&mut recipe);
        let layer = &mut layers[l_idx];
        let retouch = layer.retouch.get_or_insert(Retouch {
            mode,
            offset: NormalizedPoint::new(0.08, -0.04),
        });
        retouch.mode = mode;
        (retouch.offset, layer.opacity as f32)
    };

    let state_id = ui.make_persistent_id(("overlay-retouch-anchor", l_idx));
    let mut anchor = ui.ctx().data(|d| d.get_temp::<RetouchAnchorState>(state_id)).unwrap_or_default();
    let target_pt = anchor.target.unwrap_or(NormalizedPoint::new(0.5, 0.5));
    let source_pt = NormalizedPoint::new(
        (target_pt.x + offset.x).clamp(0.0, 1.0),
        (target_pt.y + offset.y).clamp(0.0, 1.0),
    );

    let target_px = source_to_screen(target_pt, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
    let source_px = source_to_screen(source_pt, image_rect, geom.as_ref(), ks.as_ref(), frame_size);

    let painter = ui.painter().with_clip_rect(photo_rect);
    let accent = f.palette.accent;
    let pin_r = source_long_edge_to_screen_px(st.brush_radius_norm, image_rect, geom.as_ref(), frame_size);

    // Draw stored retouch spot circles in true long-edge screen coordinates.
    if let Some(layers) = recipe.mask_layers.as_ref()
        && let Some(layer) = layers.get(l_idx)
    {
        for comp in &layer.mask.components {
            if let MaskShape::Brush(strokes) = &comp.shape {
                for stroke in &strokes.strokes {
                    if stroke.is_eraser {
                        continue;
                    }
                    let spot_r =
                        source_long_edge_to_screen_px(stroke.radius as f32, image_rect, geom.as_ref(), frame_size);
                    for pt in &stroke.points {
                        let sp = source_to_screen(*pt, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                        painter.circle_stroke(sp, spot_r, Stroke::new(1.0, Color32::from_white_alpha(110)));
                    }
                }
            }
        }
    }

    // Draw crisp source→target arrow + pins.
    painter.line_segment([source_px, target_px], Stroke::new(2.2, Color32::from_black_alpha(150)));
    painter.line_segment([source_px, target_px], Stroke::new(1.4, accent));
    let dir = target_px - source_px;
    let dlen = dir.length();
    if dlen > 8.0 {
        let u = dir / dlen;
        let perp = Vec2::new(-u.y, u.x);
        let tip = target_px - u * (pin_r + 2.0);
        let left = tip - u * 7.0 + perp * 4.5;
        let right = tip - u * 7.0 - perp * 4.5;
        painter.add(Shape::line(vec![left, tip, right], Stroke::new(1.5, accent)));
    }
    // Source pin (gold ring + crosshair).
    painter.circle_stroke(source_px, pin_r, Stroke::new(1.5, Color32::from_rgb(0xf6, 0xc3, 0x3b)));
    painter.hline((source_px.x - 4.0)..=(source_px.x + 4.0), source_px.y, Stroke::new(1.2, Color32::WHITE));
    painter.vline(source_px.x, (source_px.y - 4.0)..=(source_px.y + 4.0), Stroke::new(1.2, Color32::WHITE));
    // Target pin.
    painter.circle_stroke(target_px, pin_r, Stroke::new(1.5, Color32::WHITE));

    let pill_rect = overlay_bottom_pill_rect(photo_rect, 430.0, 34.0);
    let resp = ui.interact(photo_rect, state_id.with("hit"), Sense::click_and_drag());
    let retouch_hover = resp
        .hover_pos()
        .or_else(|| ui.ctx().input(|i| i.pointer.hover_pos()).filter(|p| photo_rect.contains(*p)));
    if let Some(hover_pos) = retouch_hover
        && !pill_rect.contains(hover_pos)
    {
        ui.painter()
            .with_clip_rect(photo_rect)
            .circle_stroke(hover_pos, pin_r, Stroke::new(1.1, Color32::from_white_alpha(190)));
    }

    let alt = ui.ctx().input(|i| i.modifiers.alt);
    let press_origin = ui.ctx().input(|i| i.pointer.press_origin());
    let started_in_pill = press_origin.is_some_and(|p| pill_rect.contains(p));
    let mut commit_recipe = false;
    let mut preview_recipe = false;

    if !started_in_pill
        && resp.clicked()
        && let Some(pos) = resp.interact_pointer_pos()
        && !pill_rect.contains(pos)
    {
        let pt = screen_to_source(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
        if alt {
            // Option-click sets source anchor.
            offset = NormalizedPoint::new(pt.x - target_pt.x, pt.y - target_pt.y);
            if let Some(layers) = recipe.mask_layers.as_mut()
                && let Some(l) = layers.get_mut(l_idx)
            {
                l.retouch = Some(Retouch { mode, offset });
            }
            commit_recipe = true;
        } else {
            // Plain single-click spot heal / clone dab.
            anchor.target = Some(pt);
            out.actions.push(Action::BrushDab {
                layer_idx: l_idx,
                component_idx: c_idx,
                point: pt,
                radius: st.brush_radius_norm,
                hardness: st.brush_hardness,
                flow: st.brush_flow,
                pressure: 1.0,
                erase: false,
                finished: true,
            });
        }
    } else if !started_in_pill
        && resp.drag_started()
        && let Some(pos) = press_origin.or_else(|| resp.interact_pointer_pos())
        && !pill_rect.contains(pos)
    {
        if pos.distance(source_px) <= (pin_r + 6.0) {
            anchor.dragging_source = true;
            anchor.dragging_stroke = false;
        } else {
            anchor.dragging_source = false;
            anchor.dragging_stroke = true;
        }
    }

    if resp.dragged()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let pt = screen_to_source(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
        if anchor.dragging_source {
            offset = NormalizedPoint::new(pt.x - target_pt.x, pt.y - target_pt.y);
            if let Some(layers) = recipe.mask_layers.as_mut()
                && let Some(l) = layers.get_mut(l_idx)
            {
                l.retouch = Some(Retouch { mode, offset });
            }
            preview_recipe = true;
        } else if anchor.dragging_stroke {
            anchor.target = Some(pt);
            out.actions.push(Action::BrushDab {
                layer_idx: l_idx,
                component_idx: c_idx,
                point: pt,
                radius: st.brush_radius_norm,
                hardness: st.brush_hardness,
                flow: st.brush_flow,
                pressure: 1.0,
                erase: false,
                finished: false,
            });
        }
    }

    if resp.drag_stopped() {
        if anchor.dragging_source {
            commit_recipe = true;
            anchor.dragging_source = false;
        } else if anchor.dragging_stroke {
            anchor.dragging_stroke = false;
            if let Some(pos) = resp.interact_pointer_pos() {
                let pt = screen_to_source(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                out.actions.push(Action::BrushDab {
                    layer_idx: l_idx,
                    component_idx: c_idx,
                    point: pt,
                    radius: st.brush_radius_norm,
                    hardness: st.brush_hardness,
                    flow: st.brush_flow,
                    pressure: 1.0,
                    erase: false,
                    finished: true,
                });
            }
        }
    }

    // Floating Heal / Clone HUD GlassPill: Mode toggle, Size, Feather, Opacity, Done.
    let is_light = f.surround_bg.is_light();
    let glass_p = widgets::glass_ink_palette(f.palette, is_light);
    let glass_active = liquid_glass_active(st, f);
    paint_overlay_glass_pill(ui, out, pill_rect, is_light, glass_active);

    let mut done_clicked = false;
    ui.scope_builder(
        UiBuilder::new().max_rect(pill_rect.shrink2(Vec2::new(10.0, 2.0))).layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            if overlay_pill_button(ui, &glass_p, "Heal", mode == RetouchMode::Heal).clicked() && mode != RetouchMode::Heal
            {
                st.overlay_tool = OverlayTool::Heal;
                out.actions.push(Action::SetOverlayTool(OverlayTool::Heal));
                if has_active_retouch_layer
                    && let Some(layers) = recipe.mask_layers.as_mut()
                    && let Some(l) = layers.get_mut(l_idx)
                {
                    l.retouch = Some(Retouch { mode: RetouchMode::Heal, offset });
                    commit_recipe = true;
                }
            }
            if overlay_pill_button(ui, &glass_p, "Clone", mode == RetouchMode::Clone).clicked()
                && mode != RetouchMode::Clone
            {
                st.overlay_tool = OverlayTool::Clone;
                out.actions.push(Action::SetOverlayTool(OverlayTool::Clone));
                if has_active_retouch_layer
                    && let Some(layers) = recipe.mask_layers.as_mut()
                    && let Some(l) = layers.get_mut(l_idx)
                {
                    l.retouch = Some(Retouch { mode: RetouchMode::Clone, offset });
                    commit_recipe = true;
                }
            }

            let mut size_pct = st.brush_radius_norm * 100.0;
            let _ = overlay_inline_scrub(ui, &glass_p, "retouch-size", "Size", &mut size_pct, 0.5..=25.0, 4.0, "%");
            st.brush_radius_norm = (size_pct / 100.0).clamp(0.004, 0.35);

            let mut feather_pct = (1.0 - st.brush_hardness) * 100.0;
            let _ = overlay_inline_scrub(
                ui,
                &glass_p,
                "retouch-feather",
                "Feather",
                &mut feather_pct,
                0.0..=100.0,
                45.0,
                "%",
            );
            st.brush_hardness = (1.0 - feather_pct / 100.0).clamp(0.0, 1.0);

            let (op_changed, op_committed) = overlay_inline_scrub(
                ui,
                &glass_p,
                "retouch-opacity",
                "Opacity",
                &mut layer_opacity,
                0.0..=100.0,
                100.0,
                "%",
            );
            if (op_changed || op_committed)
                && has_active_retouch_layer
                && let Some(layers) = recipe.mask_layers.as_mut()
                && let Some(l) = layers.get_mut(l_idx)
            {
                l.opacity = f64::from(layer_opacity);
                if op_committed {
                    commit_recipe = true;
                } else {
                    preview_recipe = true;
                }
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if overlay_pill_button(ui, &glass_p, "Done", true).clicked() {
                    done_clicked = true;
                }
            });
        },
    );

    if done_clicked || consume_dismiss_overlay_key(ui) {
        dismiss_overlay_tool(st, out);
    }

    ui.ctx().data_mut(|d| d.insert_temp(state_id, anchor));

    if commit_recipe {
        out.actions.push(Action::DevelopCommit(recipe));
    } else if preview_recipe {
        out.actions.push(Action::DevelopPreview { recipe, wb_dragging: false });
    }

    true
}

// ============================================================================
// 6. Eyedropper (WB, Color Range & Skin Tone) Live 6× GPU Magnifier Reticle
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum EyedropperKind {
    WhiteBalance,
    ColorRange,
    SkinTone,
}

#[allow(clippy::too_many_arguments)]
fn show_eyedropper_overlay(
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

    let resp = ui.interact(photo_rect, ui.make_persistent_id(("overlay-eyedropper", kind)), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
    }

    let hover_pos = resp
        .hover_pos()
        .or_else(|| ui.ctx().input(|i| i.pointer.hover_pos()).filter(|p| photo_rect.contains(*p)));
    if let Some(pos) = hover_pos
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

// ============================================================================
// 7. AI Select (`+` Positive / `-` Negative Pins)
// ============================================================================

fn show_ai_select_overlay(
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
    let accent = f.palette.accent;
    let red = Color32::from_rgb(0xff, 0x45, 0x3a);

    // Draw all positive (`+`) and negative (`−`) pins in photo space.
    for pt in &sel.include {
        let sp = source_to_screen(*pt, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
        painter.circle_filled(sp, 8.0, accent);
        painter.circle_stroke(sp, 8.0, Stroke::new(1.2, Color32::WHITE));
        painter.text(sp, Align2::CENTER_CENTER, "+", FontId::new(11.0, semibold()), Color32::WHITE);
    }
    for pt in &sel.exclude {
        let sp = source_to_screen(*pt, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
        painter.circle_filled(sp, 8.0, red);
        painter.circle_stroke(sp, 8.0, Stroke::new(1.2, Color32::WHITE));
        painter.text(sp, Align2::CENTER_CENTER, "−", FontId::new(11.0, semibold()), Color32::WHITE);
    }

    let pill_rect = overlay_bottom_pill_rect(photo_rect, 286.0, 32.0);
    let resp = ui.interact(photo_rect, ui.make_persistent_id("overlay-ai-select"), Sense::click());
    if resp.hovered() && resp.hover_pos().is_some_and(|p| !pill_rect.contains(p)) {
        ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
    }

    let alt = ui.ctx().input(|i| i.modifiers.alt);
    if (resp.clicked() || resp.secondary_clicked())
        && let Some(pos) = resp.interact_pointer_pos()
        && !pill_rect.contains(pos)
    {
        let pt = screen_to_source(pos, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
        if st.ai_select_exclude || alt || resp.secondary_clicked() {
            sel.exclude.push(pt);
        } else {
            sel.include.push(pt);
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
            kind: AiMaskRequestKind::Select { positive: sel.include, negative: sel.exclude },
        });
    }

    // Floating AI Select GlassPill: + Include / − Exclude / Done.
    let is_light = f.surround_bg.is_light();
    let glass_p = widgets::glass_ink_palette(f.palette, is_light);
    let glass_active = liquid_glass_active(st, f);
    paint_overlay_glass_pill(ui, out, pill_rect, is_light, glass_active);

    ui.scope_builder(
        UiBuilder::new().max_rect(pill_rect.shrink2(Vec2::new(10.0, 2.0))).layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if overlay_pill_button(ui, &glass_p, "+ Include", !st.ai_select_exclude).clicked() {
                st.ai_select_exclude = false;
            }
            if overlay_pill_button(ui, &glass_p, "− Exclude", st.ai_select_exclude).clicked() {
                st.ai_select_exclude = true;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if overlay_pill_button(ui, &glass_p, "Done", true).clicked() {
                    dismiss_overlay_tool(st, out);
                }
            });
        },
    );

    if consume_dismiss_overlay_key(ui) {
        dismiss_overlay_tool(st, out);
    }

    true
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

fn paint_active_mask_overlay_preview(
    ui: &Ui,
    photo_rect: Rect,
    image_rect: Rect,
    st: &WindowUi,
    f: &Frame<'_>,
) {
    let Some(recipe) = f.recipe else { return };
    let layers = recipe.effective_mask_layers();
    let Some(idx) = st.active_layer_idx else { return };
    let Some(layer) = layers.get(idx) else { return };
    if !layer.is_enabled {
        return;
    }

    let clip = image_rect.intersect(photo_rect);
    if !clip.is_positive() {
        return;
    }
    let painter = ui.painter().with_clip_rect(clip);
    let geom = recipe.geometry;
    let ks = recipe.keystone;
    let frame_size = frame_size_for(f);
    let (backdrop, mask_fill) = mask_preview_colors(st.mask_preview_mode, layer.opacity);

    if let Some(bg) = backdrop {
        painter.rect_filled(clip, CornerRadius::ZERO, bg);
    }

    for comp in &layer.mask.components {
        match &comp.shape {
            MaskShape::Radial(g) => {
                let mut pts = radial_ellipse_points(g, 1.0, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                pts.pop();
                if pts.len() >= 3 {
                    painter.add(Shape::convex_polygon(pts, mask_fill, Stroke::NONE));
                }
            }
            MaskShape::Linear(g) => {
                let a = source_to_screen(g.start, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                let b = source_to_screen(g.end, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                let min_y = a.y.min(b.y).min(image_rect.min.y);
                let max_y = a.y.max(b.y);
                let band = Rect::from_min_max(Pos2::new(image_rect.min.x, min_y), Pos2::new(image_rect.max.x, max_y));
                painter.rect_filled(band.intersect(clip), CornerRadius::ZERO, mask_fill);
            }
            MaskShape::Brush(strokes) => {
                for stroke in &strokes.strokes {
                    if stroke.is_eraser {
                        continue;
                    }
                    let r = source_long_edge_to_screen_px(stroke.radius as f32, image_rect, geom.as_ref(), frame_size);
                    for pt in &stroke.points {
                        let sp = source_to_screen(*pt, image_rect, geom.as_ref(), ks.as_ref(), frame_size);
                        painter.circle_filled(sp, r, mask_fill);
                    }
                }
            }
            _ => {}
        }
    }
}

fn paint_loupe_reticle(ui: &Ui, photo_rect: Rect, image_rect: Rect, st: &WindowUi, f: &Frame<'_>) {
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
        format!("100% · Z{z}")
    } else {
        "100%".to_owned()
    };
    painter.text(
        Pos2::new(pos.x, pos.y + r + 10.0),
        Align2::CENTER_CENTER,
        badge,
        FontId::new(10.0, FontFamily::Monospace),
        Color32::WHITE,
    );
}

// ---- Geometry & UI micro helpers -------------------------------------------------

fn snap_point_15_deg(origin: NormalizedPoint, target: NormalizedPoint) -> NormalizedPoint {
    let dx = target.x - origin.x;
    let dy = target.y - origin.y;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1e-6 {
        return target;
    }
    let angle = dy.atan2(dx).to_degrees();
    let snapped = ((angle / 15.0).round() * 15.0).to_radians();
    NormalizedPoint::new(
        (origin.x + len * snapped.cos()).clamp(0.0, 1.0),
        (origin.y + len * snapped.sin()).clamp(0.0, 1.0),
    )
}

fn overlay_pill_button(ui: &mut Ui, p: &Palette, label: &str, primary: bool) -> egui::Response {
    let font = FontId::new(10.5, semibold());
    let fg = if primary { Color32::WHITE } else { p.text };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, fg);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(galley.size().x + 14.0, 20.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let fill = if primary {
            p.accent
        } else if resp.hovered() {
            p.hover
        } else {
            p.pill_bg
        };
        ui.painter().rect_filled(rect, CornerRadius::same(10), fill);
        if !primary {
            ui.painter().rect_stroke(rect, CornerRadius::same(10), Stroke::new(1.0, p.pill_stroke), StrokeKind::Inside);
        }
        let pos = Pos2::new(rect.center().x - galley.size().x * 0.5, rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(pos, galley, fg);
    }
    resp
}

/// Compact horizontal drag-scrub pill (`Label 45%`) for floating HUD bars.
/// Returns `(changed, committed)`.
#[allow(clippy::too_many_arguments)]
fn overlay_inline_scrub(
    ui: &mut Ui,
    p: &Palette,
    id: &str,
    label: &str,
    val: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    default_val: f32,
    suffix: &str,
) -> (bool, bool) {
    let text = format!("{label} {:.0}{suffix}", *val);
    let font = FontId::new(10.0, FontFamily::Monospace);
    let galley = ui.painter().layout_no_wrap(text, font, p.text);
    let w = (galley.size().x + 12.0).max(58.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 20.0), Sense::click_and_drag());
    let _ = ui.make_persistent_id(id);
    if resp.hovered() || resp.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
    }
    let mut changed = false;
    let mut committed = false;
    let (lo, hi) = (*range.start(), *range.end());
    let span = (hi - lo).max(1e-3);
    if resp.double_clicked() {
        *val = default_val.clamp(lo, hi);
        changed = true;
        committed = true;
    } else if resp.dragged() {
        let dx = resp.drag_delta().x;
        if dx.abs() > 0.0 {
            let speed = if ui.ctx().input(|i| i.modifiers.shift) { 0.002 } else { 0.008 };
            *val = (*val + dx * span * speed).clamp(lo, hi);
            changed = true;
        }
    }
    if resp.drag_stopped() {
        committed = true;
    }
    if ui.is_rect_visible(rect) {
        let fill = if resp.dragged() || resp.hovered() { p.hover } else { p.pill_bg };
        ui.painter().rect_filled(rect, CornerRadius::same(10), fill);
        ui.painter().rect_stroke(rect, CornerRadius::same(10), Stroke::new(1.0, p.pill_stroke), StrokeKind::Inside);
        let pos = Pos2::new(rect.center().x - galley.size().x * 0.5, rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(pos, galley, p.text);
    }
    (changed, committed)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;

    use egui::{Event, PointerButton};
    use mirume_core::MediaKind;
    use mirume_session::Item as SessionItem;

    use super::*;
    use crate::i18n::{Language, Tr};
    use crate::state::{CompareChoice, GridFilter, Settings, SidebarData, SidebarScope, SurroundBg};
    use crate::theme::SystemLook;

    fn sample_item(pixel_size: Option<(u32, u32)>, orientation: Option<u16>) -> SessionItem {
        SessionItem {
            key: 1,
            root_key: 1,
            path: PathBuf::from("/photos/portrait.RAF"),
            rel_path: "portrait.RAF".into(),
            kind: MediaKind::Raw,
            size: 24_000_000,
            modified: None,
            modified_secs: None,
            pixel_size,
            orientation,
            rating: Some(4),
            is_rejected: false,
            label: None,
            camera_make: None,
            camera_model: None,
            has_edit: false,
            has_note: false,
            is_binned: false,
            duration_seconds: None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn make_frame<'a>(
        tr: &'a Tr,
        palette: &'a Palette,
        sidebar_data: &'a SidebarData,
        scope: &'a SidebarScope,
        filter: &'a GridFilter,
        items: &'a [SessionItem],
        thumbs: &'a HashMap<i64, egui::TextureId>,
        thumb_sizes: &'a HashMap<i64, [u32; 2]>,
        recipe: Option<&'a EditRecipe>,
        zoom_pct: Option<u32>,
    ) -> Frame<'a> {
        Frame {
            tr,
            palette,
            roots: &[],
            sidebar_data,
            scope,
            filter,
            tabs: &[],
            items,
            total_items: items.len(),
            selected_index: items.first().map(|_| 0),
            selected_count: items.len(),
            selected_total_bytes: 0,
            selected_items: items,
            selected_item: items.first(),
            selected_exif: None,
            selected_note: None,
            selected_tags: &[],
            selected_snapshots: &[],
            selected_copies: &[],
            active_copy_id: None,
            styles: &[],
            has_copied_recipe: false,
            history_entries: &[],
            history_cursor: 0,
            viewing: true,
            split_active: false,
            last_scan: None,
            progress: None,
            grid_headers: &[],
            visible_tiles: &[],
            day_bands: &[],
            grid_visible_fraction: 1.0,
            grid_tile: 160.0,
            grid_scroll_fraction: 0.0,
            grid_date_range: None,
            filmstrip_thumbs: thumbs,
            filmstrip_thumb_sizes: thumb_sizes,
            viewer_zoom_pct: zoom_pct,
            viewer_visible_rect: [0.0, 0.0, 1.0, 1.0],
            compare: CompareChoice::Off,
            surround_bg: SurroundBg::Dark,
            histogram: None,
            video_playing: None,
            video_time: None,
            video_muted: false,
            video_volume: 1.0,
            log_label: None,
            recipe,
            can_undo_edit: false,
            can_redo_edit: false,
            full_screen: false,
            mac: true,
            leading_inset: 84.0,
            surface: "Rgba16Float",
            headroom: None,
            fps: None,
            cache_bytes: 0,
            team_status: None,
            updates_available: false,
            app_version: "0.0.0",
            settings: Settings::default(),
        }
    }

    #[test]
    fn active_image_rect_prefers_viewer_rect_and_fits_pillarbox_with_crop_inset() {
        let tr = Tr::new(Language::English);
        let palette = Palette::new(SystemLook { dark: true, accent: None });
        let sd = SidebarData::default();
        let sc = SidebarScope::default();
        let flt = GridFilter::default();
        let thumbs = HashMap::new();
        let sizes = HashMap::new();

        // 2:3 portrait (4000x6000) inside a 1200x900 landscape viewport -> pillarboxed 600x900 centered at x=300..900.
        let items = [sample_item(Some((4000, 6000)), Some(1))];
        let f = make_frame(&tr, &palette, &sd, &sc, &flt, &items, &thumbs, &sizes, None, None);
        let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 900.0));
        let mut st = WindowUi::default();

        let fitted = active_image_rect(viewport, &st, &f);
        assert!((fitted.width() - 600.0).abs() < 0.5);
        assert!((fitted.height() - 900.0).abs() < 0.5);
        assert!((fitted.min.x - 300.0).abs() < 0.5);
        assert_eq!(norm_to_screen(NormalizedPoint::new(0.0, 0.5), fitted), Pos2::new(300.0, 450.0));
        assert_eq!(screen_to_norm(Pos2::new(100.0, 450.0), fitted), NormalizedPoint::new(0.0, 0.5));

        // Crop tool at Fit applies 16 pt inset so corner handles never clip against window edges.
        st.overlay_tool = OverlayTool::Crop;
        let crop_fitted = active_image_rect(viewport, &st, &f);
        assert!((crop_fitted.min.y - 16.0).abs() < 0.5);
        assert!((crop_fitted.max.y - 884.0).abs() < 0.5);

        // Explicit `viewer_image_rect` (zoomed/panned) takes strict precedence.
        let zoomed = Rect::from_min_size(Pos2::new(-240.0, -180.0), Vec2::new(1800.0, 2700.0));
        st.extra.viewer_image_rect = Some(zoomed);
        assert_eq!(active_image_rect(viewport, &st, &f), zoomed);
    }

    #[test]
    fn skin_tone_eyedropper_emits_pick_skin_tone_in_image_space_and_exits_tool() {
        let tr = Tr::new(Language::English);
        let palette = Palette::new(SystemLook { dark: true, accent: None });
        let sd = SidebarData::default();
        let sc = SidebarScope::default();
        let flt = GridFilter::default();
        let thumbs = HashMap::new();
        let sizes = HashMap::new();
        let items = [sample_item(Some((4000, 6000)), Some(1))];
        let f = make_frame(&tr, &palette, &sd, &sc, &flt, &items, &thumbs, &sizes, None, None);

        let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 900.0));
        // Fitted portrait sits at x=300..900, y=0..900. Clicking (450, 225) is (0.25, 0.25) in photo space!
        let click_pos = Pos2::new(450.0, 225.0);
        let ctx = egui::Context::default();
        let mut st = WindowUi {
            overlay_tool: OverlayTool::EyedropperSkinTone,
            ..WindowUi::default()
        };

        // Warm-up layout pass so egui registers the eyedropper widget hit rect, then press + release.
        let mut warm = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(viewport),
                time: Some(0.05),
                ..egui::RawInput::default()
            },
            |ui| {
                let mut o = Output::default();
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let _ = show_canvas_overlays(ui, viewport, &mut st, &f, &mut o);
                });
            },
        );
        warm.textures_delta.clear();

        // Press + release primary button at `click_pos`.
        for (t, pressed) in [(0.1, true), (0.12, false)] {
            let mut raw = egui::RawInput {
                screen_rect: Some(viewport),
                time: Some(t),
                ..egui::RawInput::default()
            };
            raw.events.push(Event::PointerMoved(click_pos));
            raw.events.push(Event::PointerButton {
                pos: click_pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
            let mut out = Output::default();
            let mut full = ctx.run_ui(raw, |ui| {
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let _ = show_canvas_overlays(ui, viewport, &mut st, &f, &mut out);
                });
            });
            full.textures_delta.clear();
            if !pressed {
                assert_eq!(st.overlay_tool, OverlayTool::None);
                let picked = out.actions.iter().find_map(|a| match a {
                    Action::PickSkinToneAt(pt) => Some(*pt),
                    _ => None,
                });
                let pt = picked.expect("expected PickSkinToneAt");
                assert!((pt.x - 0.25).abs() < 1e-3 && (pt.y - 0.25).abs() < 1e-3, "got {pt:?}");
                assert!(out.actions.contains(&Action::SetOverlayTool(OverlayTool::None)));
            }
        }
    }

    #[test]
    fn crop_exit_emits_set_crop_editing_false_and_brush_alt_inverts_erase_and_scrolls_radius() {
        let tr = Tr::new(Language::English);
        let palette = Palette::new(SystemLook { dark: true, accent: None });
        let sd = SidebarData::default();
        let sc = SidebarScope::default();
        let flt = GridFilter::default();
        let thumbs = HashMap::new();
        let sizes = HashMap::new();
        let items = [sample_item(Some((6000, 4000)), Some(1))];
        let f = make_frame(&tr, &palette, &sd, &sc, &flt, &items, &thumbs, &sizes, None, None);
        let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0));

        // 1. Pressing Enter in Crop overlay commits & emits SetCropEditing(false).
        let ctx = egui::Context::default();
        let mut st = WindowUi {
            overlay_tool: OverlayTool::Crop,
            crop_aspect_preset: Some((1, 1)),
            ..WindowUi::default()
        };
        let mut raw = egui::RawInput {
            screen_rect: Some(viewport),
            ..egui::RawInput::default()
        };
        raw.events.push(Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        let mut out = Output::default();
        let mut full = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = show_canvas_overlays(ui, viewport, &mut st, &f, &mut out);
            });
        });
        full.textures_delta.clear();
        assert_eq!(st.overlay_tool, OverlayTool::None);
        assert!(out.actions.contains(&Action::SetCropEditing(false)));

        // 2. Brush with Option/Alt held temporarily inverts `erase` and Option+scroll adjusts radius.
        let mut st_b = WindowUi {
            overlay_tool: OverlayTool::MaskBrush,
            brush_erase: false,
            brush_radius_norm: 0.05,
            ..WindowUi::default()
        };
        let alt_mod = Modifiers { alt: true, ..Modifiers::NONE };
        let center = Pos2::new(600.0, 400.0);
        // Warm-up layout pass so egui registers the brush canvas hit rect before pointer press.
        let mut warm_b = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(viewport),
                time: Some(0.15),
                ..egui::RawInput::default()
            },
            |ui| {
                let mut o = Output::default();
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let _ = show_canvas_overlays(ui, viewport, &mut st_b, &f, &mut o);
                });
            },
        );
        warm_b.textures_delta.clear();

        for (t, pressed, scroll_y) in [(0.2, true, 15.0_f32), (0.22, false, 0.0)] {
            let mut raw_b = egui::RawInput {
                screen_rect: Some(viewport),
                time: Some(t),
                ..egui::RawInput::default()
            };
            raw_b.events.push(Event::PointerMoved(center));
            if scroll_y != 0.0 {
                raw_b.events.push(Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: Vec2::new(0.0, scroll_y),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                    modifiers: alt_mod,
                });
            }
            raw_b.events.push(Event::PointerButton {
                pos: center,
                button: PointerButton::Primary,
                pressed,
                modifiers: alt_mod,
            });
            let mut out_b = Output::default();
            let mut full_b = ctx.run_ui(raw_b, |ui| {
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let _ = show_canvas_overlays(ui, viewport, &mut st_b, &f, &mut out_b);
                });
            });
            full_b.textures_delta.clear();
            if !pressed {
                assert!(st_b.brush_radius_norm > 0.05, "Option+scroll should enlarge brush radius");
                assert!(!st_b.brush_erase, "persistent brush_erase flag must stay false");
                let dab_erase = out_b.actions.iter().find_map(|a| match a {
                    Action::BrushDab { erase, .. } => Some(*erase),
                    _ => None,
                });
                assert_eq!(dab_erase, Some(true), "Option-click brush dab must temporarily invert erase to true");
            }
        }

        // 3. Mask preview colors match Red, Green, BlackAndWhite (in unmultiplied sRGBA).
        let (bg_r, col_r) = mask_preview_colors(MaskPreviewMode::Red, 100.0);
        let [rr, rg, _, _] = col_r.to_srgba_unmultiplied();
        assert!(bg_r.is_none() && rr > 200 && rg < 80);
        let (bg_g, col_g) = mask_preview_colors(MaskPreviewMode::Green, 100.0);
        let [gr, gg, _, _] = col_g.to_srgba_unmultiplied();
        assert!(bg_g.is_none() && gg > 180 && gr < 80);
        let (bg_bw, col_bw) = mask_preview_colors(MaskPreviewMode::BlackAndWhite, 100.0);
        let [wr, wg, wb, _] = col_bw.to_srgba_unmultiplied();
        assert!(bg_bw.is_some() && wr == 255 && wg == 255 && wb == 255);
    }

    #[test]
    fn ai_select_exclude_and_retouch_click_and_gpu_magnifiers_and_gradient_nudge() {
        let tr = Tr::new(Language::English);
        let palette = Palette::new(SystemLook { dark: true, accent: None });
        let sd = SidebarData::default();
        let sc = SidebarScope::default();
        let flt = GridFilter::default();
        let thumbs = HashMap::new();
        let sizes = HashMap::new();
        let items = [sample_item(Some((1000, 1000)), Some(1))];
        let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 1000.0));

        let run_pass = |ctx: &egui::Context,
                        raw: egui::RawInput,
                        st: &mut WindowUi,
                        f: &Frame<'_>|
         -> (bool, Output) {
            let mut out = Output::default();
            let mut consumed = false;
            let mut full = ctx.run_ui(raw, |ui| {
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    consumed = show_canvas_overlays(ui, viewport, st, f, &mut out);
                });
            });
            full.textures_delta.clear();
            (consumed, out)
        };

        // 1. AI Select with `st.ai_select_exclude = true` adds a negative pin on plain left-click.
        {
            let ctx = egui::Context::default();
            let f = make_frame(&tr, &palette, &sd, &sc, &flt, &items, &thumbs, &sizes, None, None);
            let mut st = WindowUi {
                overlay_tool: OverlayTool::MaskAiSelect,
                ai_select_exclude: true,
                brush_erase: false,
                ..WindowUi::default()
            };
            let click_pos = Pos2::new(400.0, 300.0);
            let _ = run_pass(
                &ctx,
                egui::RawInput { screen_rect: Some(viewport), time: Some(0.05), ..Default::default() },
                &mut st,
                &f,
            );
            let mut last_out = Output::default();
            for (t, pressed) in [(0.1, true), (0.12, false)] {
                let mut raw = egui::RawInput { screen_rect: Some(viewport), time: Some(t), ..Default::default() };
                raw.events.push(Event::PointerMoved(click_pos));
                raw.events.push(Event::PointerButton {
                    pos: click_pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                });
                (_, last_out) = run_pass(&ctx, raw, &mut st, &f);
            }
            assert!(!st.brush_erase);
            let neg_count = last_out.actions.iter().find_map(|a| match a {
                Action::RequestAiMask { kind: AiMaskRequestKind::Select { positive, negative }, .. } => {
                    Some((positive.len(), negative.len()))
                }
                _ => None,
            });
            assert_eq!(neg_count, Some((0, 1)), "left-click in ai_select_exclude mode must emit negative pin");
        }

        // 2. Retouch `Heal` emits EnsureRetouchLayer when no retouch layer exists & single-click emits BrushDab(finished=true).
        {
            let ctx = egui::Context::default();
            let f = make_frame(&tr, &palette, &sd, &sc, &flt, &items, &thumbs, &sizes, None, None);
            let mut st = WindowUi {
                overlay_tool: OverlayTool::Heal,
                ..WindowUi::default()
            };
            let click_pos = Pos2::new(300.0, 300.0);
            let (_, warm_out) = run_pass(
                &ctx,
                egui::RawInput { screen_rect: Some(viewport), time: Some(0.05), ..Default::default() },
                &mut st,
                &f,
            );
            assert!(
                warm_out.actions.contains(&Action::EnsureRetouchLayer { is_clone: false }),
                "expected EnsureRetouchLayer on Heal entry"
            );
            let mut click_out = Output::default();
            for (t, pressed) in [(0.1, true), (0.12, false)] {
                let mut raw = egui::RawInput { screen_rect: Some(viewport), time: Some(t), ..Default::default() };
                raw.events.push(Event::PointerMoved(click_pos));
                raw.events.push(Event::PointerButton {
                    pos: click_pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                });
                (_, click_out) = run_pass(&ctx, raw, &mut st, &f);
            }
            assert!(
                click_out.actions.iter().any(|a| matches!(a, Action::BrushDab { finished: true, .. })),
                "single-click spot heal must emit BrushDab with finished=true"
            );
        }

        // 3. Eyedropper hover populates live 6× GPU magnifier; Keystone drag populates 4× magnifier & Enter commits+exits.
        {
            let ctx = egui::Context::default();
            let f = make_frame(&tr, &palette, &sd, &sc, &flt, &items, &thumbs, &sizes, None, None);
            let mut st = WindowUi {
                overlay_tool: OverlayTool::EyedropperWb,
                ..WindowUi::default()
            };
            st.extra.pointer_rgb_zone = Some(([0.5, 0.55, 0.6], 5));
            let hover_pos = Pos2::new(500.0, 500.0);
            let mut raw = egui::RawInput { screen_rect: Some(viewport), time: Some(0.1), ..Default::default() };
            raw.events.push(Event::PointerMoved(hover_pos));
            let (_, out) = run_pass(&ctx, raw, &mut st, &f);
            let mag = out.gpu_magnifier.expect("expected live GPU magnifier for eyedropper hover");
            assert_eq!(mag.kind, MagnifierKind::Eyedropper);
            assert!((mag.zoom - 6.0).abs() < 1e-3);

            // Keystone corner drag emits live 4× GPU magnifier.
            st.overlay_tool = OverlayTool::Keystone;
            let _ = run_pass(
                &ctx,
                egui::RawInput { screen_rect: Some(viewport), time: Some(0.15), ..Default::default() },
                &mut st,
                &f,
            );
            let tl_start = Pos2::new(220.0, 160.0);
            let tl_drag = Pos2::new(240.0, 175.0);
            let mut ks_mag = None;
            for (t, pos, btn) in [(0.16, tl_start, Some(true)), (0.18, tl_drag, None), (0.20, tl_drag, Some(false))] {
                let mut raw_d = egui::RawInput { screen_rect: Some(viewport), time: Some(t), ..Default::default() };
                raw_d.events.push(Event::PointerMoved(pos));
                if let Some(pressed) = btn {
                    raw_d.events.push(Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    });
                }
                let (_, out_d) = run_pass(&ctx, raw_d, &mut st, &f);
                if out_d.gpu_magnifier.is_some() {
                    ks_mag = out_d.gpu_magnifier;
                }
            }
            let ks_mag = ks_mag.expect("expected live 4x GPU magnifier while dragging keystone corner");
            assert_eq!(ks_mag.kind, MagnifierKind::KeystoneCorner);
            assert!((ks_mag.zoom - 4.0).abs() < 1e-3);

            // Keystone Return applies & exits to OverlayTool::None.
            let mut raw_k = egui::RawInput { screen_rect: Some(viewport), time: Some(0.25), ..Default::default() };
            raw_k.events.push(Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            });
            let (_, out_k) = run_pass(&ctx, raw_k, &mut st, &f);
            assert_eq!(st.overlay_tool, OverlayTool::None);
            assert!(out_k.actions.iter().any(|a| matches!(a, Action::DevelopCommit(_))));
        }

        // 4. Arrow-key nudge on Linear mask shifts gradient by 10 px with Shift and emits DevelopCommit.
        {
            let ctx = egui::Context::default();
            let recipe = EditRecipe {
                mask_layers: Some(vec![MaskLayer::new(
                    "Linear 1",
                    SwiftMask {
                        components: vec![MaskComponent::new(MaskShape::Linear(LinearGradient {
                            start: NormalizedPoint::new(0.5, 0.2),
                            end: NormalizedPoint::new(0.5, 0.7),
                            tone: 0.0,
                            color: 0.0,
                        }))],
                        feather: 0.0,
                    },
                    EditRecipe::default(),
                )]),
                ..EditRecipe::default()
            };
            let f = make_frame(&tr, &palette, &sd, &sc, &flt, &items, &thumbs, &sizes, Some(&recipe), None);
            let mut st = WindowUi {
                overlay_tool: OverlayTool::MaskLinear,
                active_layer_idx: Some(0),
                ..WindowUi::default()
            };
            let mut raw = egui::RawInput { screen_rect: Some(viewport), time: Some(0.1), ..Default::default() };
            raw.events.push(Event::Key {
                key: Key::ArrowRight,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::SHIFT,
            });
            let (_, out) = run_pass(&ctx, raw, &mut st, &f);
            let nudged_x = out.actions.iter().find_map(|a| match a {
                Action::DevelopCommit(r) => r.mask_layers.as_ref().and_then(|ls| match &ls[0].mask.components[0].shape {
                    MaskShape::Linear(g) => Some(g.start.x),
                    _ => None,
                }),
                _ => None,
            });
            assert!(
                nudged_x.is_some_and(|x| (x - 0.51).abs() < 1e-4),
                "expected 10px/1000px = +0.01 nudge, got {nudged_x:?}"
            );
        }

        // 5. MaskLinear when active layer is a Brush layer allows dragging to create a new Linear layer.
        {
            let ctx = egui::Context::default();
            let recipe = EditRecipe {
                mask_layers: Some(vec![MaskLayer::new(
                    "Brush 1",
                    SwiftMask {
                        components: vec![MaskComponent::new(MaskShape::Brush(Default::default()))],
                        feather: 0.0,
                    },
                    EditRecipe::default(),
                )]),
                ..EditRecipe::default()
            };
            let f = make_frame(&tr, &palette, &sd, &sc, &flt, &items, &thumbs, &sizes, Some(&recipe), None);
            let mut st = WindowUi {
                overlay_tool: OverlayTool::MaskLinear,
                active_layer_idx: Some(0),
                ..WindowUi::default()
            };
            let (consumed, _) = run_pass(
                &ctx,
                egui::RawInput { screen_rect: Some(viewport), time: Some(0.05), ..Default::default() },
                &mut st,
                &f,
            );
            assert!(consumed);
            let p0 = Pos2::new(300.0, 200.0);
            let p1 = Pos2::new(300.0, 600.0);
            let mut committed_layers = 0usize;
            for (t, pos, btn) in [(0.1, p0, Some(true)), (0.15, p1, None), (0.2, p1, Some(false))] {
                let mut raw = egui::RawInput { screen_rect: Some(viewport), time: Some(t), ..Default::default() };
                raw.events.push(Event::PointerMoved(pos));
                if let Some(pressed) = btn {
                    raw.events.push(Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    });
                }
                let (c, o) = run_pass(&ctx, raw, &mut st, &f);
                assert!(c);
                for a in &o.actions {
                    if let Action::DevelopCommit(r) = a {
                        committed_layers = r.effective_mask_layers().len();
                    }
                }
            }
            assert_eq!(committed_layers, 2, "dragging MaskLinear over Brush layer must create new Linear layer");
        }
    }
}
