//! Interactive 120 Hz on-canvas tools & overlays over the viewer image:
//! `Crop & Straighten (C)`, `Keystone`, `Linear`/`Radial`/`ControlPoint` masks +
//! `LayerSliderStack` (Bare-Photo Judge Rule), `Brush` cursor & live dab ring,
//! `Heal`/`Clone` source-target arrows, `WB`/`ColorRange`/`SkinTone` eyedropper
//! loupe, and `AI Select` +/- pins.

use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Key, Layout, Modifiers, Pos2, Rect,
    RichText, Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder, Vec2,
};
use mirume_develop::optics::{GeometryMath, GuideLine, KeystoneSolver};
use mirume_develop::{
    AiSelection, EditRecipe, Geometry, Keystone, LinearGradient, MaskComponent, MaskLayer, MaskShape,
    NormalizedPoint, NormalizedRect, RadialFalloff, RadialGradient, Retouch, RetouchMode, SwiftMask,
};

use crate::inspector::ensure_mask_layers;
use crate::layer_sliders;
use crate::state::{
    Action, ActiveMagnifierUi, AiMaskRequestKind, Frame, MagnifierKind, MaskPreviewMode, Output, OverlayTool, WindowUi,
};
use crate::theme::{Palette, semibold};
use crate::widgets;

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

// ---- Liquid Glass overlay helpers ------------------------------------------------

fn liquid_glass_active(st: &WindowUi, f: &Frame<'_>) -> bool {
    f.settings.liquid_glass_transparency && !st.extra.reduce_transparency
}

fn paint_overlay_glass_pill(
    ui: &Ui,
    out: &mut Output,
    rect: Rect,
    is_light_surround: bool,
    opacity: f32,
) {
    crate::theme::emit_glass_pill(ui, out, rect, is_light_surround, 0.0, 0.0, opacity);
}

fn layer_slider_stack_rect_id() -> egui::Id {
    egui::Id::unique("mirume-layer-slider-stack-last-rect")
}

fn active_tool_hud_rect_id() -> egui::Id {
    egui::Id::unique("mirume-active-tool-hud-rect")
}

fn pointer_in_layer_slider_stack(ctx: &egui::Context, pos: Pos2) -> bool {
    ctx.data(|d| d.get_temp::<Rect>(layer_slider_stack_rect_id()))
        .is_some_and(|r| r.contains(pos))
}

fn pointer_in_active_tool_hud(ctx: &egui::Context, pos: Pos2) -> bool {
    ctx.data(|d| d.get_temp::<Rect>(active_tool_hud_rect_id()))
        .is_some_and(|r| r.contains(pos))
}

fn pointer_in_overlay_chrome(ctx: &egui::Context, pos: Pos2) -> bool {
    pointer_in_layer_slider_stack(ctx, pos) || pointer_in_active_tool_hud(ctx, pos)
}

/// Returns `(tool_name, shortcut_hints)` for the Liquid Glass floating bottom
/// Active Canvas Tool HUD (for tools without their own dedicated bottom pill).
fn active_tool_hud_spec(st: &WindowUi, tr: &crate::i18n::Tr) -> Option<(String, String)> {
    match st.overlay_tool {
        OverlayTool::None | OverlayTool::Crop | OverlayTool::Keystone => None,
        OverlayTool::MaskBrush => Some(if st.brush_erase {
            (tr.t("hud-tool-eraser"), tr.t("hud-hint-eraser"))
        } else {
            (tr.t("hud-tool-brush"), tr.t("hud-hint-brush"))
        }),
        OverlayTool::Heal => Some((tr.t("hud-tool-heal"), tr.t("hud-hint-retouch"))),
        OverlayTool::Clone => Some((tr.t("hud-tool-clone"), tr.t("hud-hint-retouch"))),
        OverlayTool::MaskLinear => Some((tr.t("hud-tool-linear"), tr.t("hud-hint-mask-drag"))),
        OverlayTool::MaskRadial => Some((tr.t("hud-tool-radial"), tr.t("hud-hint-mask-drag"))),
        OverlayTool::MaskControlPoint => Some((tr.t("hud-tool-control-point"), tr.t("hud-hint-mask-drag"))),
        OverlayTool::MaskAiSelect => Some(if st.ai_select_exclude {
            (tr.t("hud-tool-ai-select-exclude"), tr.t("hud-hint-ai-select-exclude"))
        } else {
            (tr.t("hud-tool-ai-select"), tr.t("hud-hint-ai-select"))
        }),
        OverlayTool::EyedropperWb => Some((tr.t("hud-tool-wb-eyedropper"), tr.t("hud-hint-wb-eyedropper"))),
        OverlayTool::EyedropperColorRange => {
            Some((tr.t("hud-tool-color-range"), tr.t("hud-hint-color-range")))
        }
        OverlayTool::EyedropperLuminanceRange => {
            Some((tr.t("hud-tool-luma-range"), tr.t("hud-hint-luma-range")))
        }
        OverlayTool::EyedropperSkinTone => Some((tr.t("hud-tool-skin-tone"), tr.t("hud-hint-skin-tone"))),
    }
}

struct ActiveToolHudLayout {
    rect: Rect,
    show_hint: bool,
    title_font: FontId,
    hint_font: FontId,
}

fn layout_active_tool_hud(
    ui: &Ui,
    photo_rect: Rect,
    tool_name: &str,
    hint: &str,
    done_label: &str,
) -> Option<ActiveToolHudLayout> {
    let max_pill_w = (photo_rect.width() - 28.0).max(0.0);
    if max_pill_w < 110.0 {
        return None;
    }
    let title_font = FontId::new(11.5, semibold());
    let hint_font = FontId::new(11.0, FontFamily::Proportional);
    let done_font = FontId::new(10.5, semibold());

    let title_w = ui
        .painter()
        .layout_no_wrap(tool_name.to_owned(), title_font.clone(), Color32::WHITE)
        .size()
        .x;
    let hint_w = ui
        .painter()
        .layout_no_wrap(hint.to_owned(), hint_font.clone(), Color32::WHITE)
        .size()
        .x;
    let done_w = ui
        .painter()
        .layout_no_wrap(done_label.to_owned(), done_font, Color32::WHITE)
        .size()
        .x
        + 14.0;

    let pad_x = 22.0;
    let dot_and_gap = 6.0 + 6.0;
    let sep_and_gaps = 6.0 + 5.0 + 6.0;
    let gap = 6.0;
    let full_w = pad_x + dot_and_gap + title_w + sep_and_gaps + hint_w + gap + done_w;
    let compact_w = pad_x + dot_and_gap + title_w + gap + done_w;
    let show_hint = full_w <= max_pill_w;
    let pill_w = if show_hint { full_w } else { compact_w }.min(max_pill_w);
    let pill_h = 34.0;
    let center_y = (photo_rect.max.y - 14.0 - pill_h * 0.5).max(photo_rect.min.y + 44.0);
    let rect = Rect::from_center_size(Pos2::new(photo_rect.center().x, center_y), Vec2::new(pill_w, pill_h));
    Some(ActiveToolHudLayout { rect, show_hint, title_font, hint_font })
}

#[allow(clippy::too_many_arguments)]
fn show_active_tool_hud(
    ui: &mut Ui,
    photo_rect: Rect,
    layout: &ActiveToolHudLayout,
    tool_name: &str,
    hint: &str,
    done_label: &str,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) {
    let is_light = crate::theme::surround_is_light(f.surround_bg);
    let glass_p = widgets::glass_ink_palette(f.palette, is_light);
    let hud_opacity = if st.bare_photo_judging { 0.25 } else { 1.0 };
    let pill_rect = layout.rect;

    let mut done_clicked = false;
    ui.scope_builder(UiBuilder::new().max_rect(pill_rect), |ui| {
        ui.set_clip_rect(photo_rect);

        // Absorb pointer clicks on the pill background so canvas tools underneath never fire.
        let _bg = ui.interact(
            pill_rect,
            ui.make_persistent_id(("overlay-active-tool-hud-bg", st.overlay_tool as u8)),
            Sense::click(),
        );

        // Apply `hud_opacity` once to the glass/solid-fallback pill BEFORE `ui.multiply_opacity`,
        // otherwise solid fallback (Liquid Glass off / Reduce Transparency on) multiplies twice
        // (`0.25 * 0.25 = 6.25%` alpha).
        paint_overlay_glass_pill(ui, out, pill_rect, is_light, hud_opacity);

        ui.multiply_opacity(hud_opacity);

        let inner = pill_rect.shrink2(Vec2::new(11.0, 2.0));
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(inner)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;

                // Subtle active-tool accent indicator dot.
                let (dot_r, _) = ui.allocate_exact_size(Vec2::new(6.0, 14.0), Sense::hover());
                ui.painter().circle_filled(dot_r.center(), 3.0, glass_p.accent);

                ui.label(RichText::new(tool_name).font(layout.title_font.clone()).color(glass_p.text));

                if layout.show_hint {
                    let (sep_r, _) = ui.allocate_exact_size(Vec2::new(5.0, 14.0), Sense::hover());
                    ui.painter().vline(sep_r.center().x, sep_r.y_range(), Stroke::new(1.0, glass_p.hairline));
                    ui.label(RichText::new(hint).font(layout.hint_font.clone()).color(glass_p.secondary));
                }

                if overlay_pill_button(ui, &glass_p, done_label, true).clicked() {
                    done_clicked = true;
                }
            },
        );
    });

    if done_clicked {
        dismiss_overlay_tool(st, out);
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

// ============================================================================
// 1. Crop & Straighten (C)
// ============================================================================

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum CropDragPart {
    #[default]
    None,
    Inside,
    Rotate,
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
    start_angle: f64,
    start_ptr_angle: f64,
}

impl Default for CropDragState {
    fn default() -> Self {
        Self {
            part: CropDragPart::None,
            start_crop: NormalizedRect::FULL,
            start_pos: Pos2::ZERO,
            start_aspect: 1.5,
            start_angle: 0.0,
            start_ptr_angle: 0.0,
        }
    }
}

/// Paints a subtle 1 px outline around the rotated full photograph boundary so
/// outer silhouette wings stay legible even on dark/night images over dark surrounds.
fn paint_rotated_frame_outline(painter: &egui::Painter, image_rect: Rect, angle_deg: f64, is_light: bool) {
    if angle_deg.abs() <= 0.05 {
        return;
    }
    let c = image_rect.center();
    let hw = image_rect.width() * 0.5;
    let hh = image_rect.height() * 0.5;
    let (sin_a, cos_a) = (angle_deg as f32).to_radians().sin_cos();
    let rot = |dx: f32, dy: f32| -> Pos2 {
        Pos2::new(c.x + dx * cos_a - dy * sin_a, c.y + dx * sin_a + dy * cos_a)
    };
    let corners = [rot(-hw, -hh), rot(hw, -hh), rot(hw, hh), rot(-hw, hh), rot(-hw, -hh)];
    let col = if is_light {
        Color32::from_black_alpha(72)
    } else {
        Color32::from_white_alpha(68)
    };
    painter.add(Shape::line(corners.to_vec(), Stroke::new(1.0, col)));
}

/// Paints the crop border and alignment grid (rule-of-thirds normally, plus a
/// finer 9×9 leveling grid while actively rotating/straightening) with a crisp
/// 1 px dark halo behind pure-white lines so they stay legible over bright snow/sky.
fn paint_crop_grid_and_border(painter: &egui::Painter, crop_rect: Rect, fine_grid: bool) {
    let dark_halo = Color32::from_black_alpha(150);
    if fine_grid {
        let fine_halo = Stroke::new(1.6, Color32::from_black_alpha(100));
        let fine_stroke = Stroke::new(0.6, Color32::from_white_alpha(64));
        for i in 1..9 {
            if i % 3 == 0 {
                continue;
            }
            let frac = i as f32 / 9.0;
            let gx = crop_rect.min.x + crop_rect.width() * frac;
            let gy = crop_rect.min.y + crop_rect.height() * frac;
            painter.vline(gx, crop_rect.y_range(), fine_halo);
            painter.hline(crop_rect.x_range(), gy, fine_halo);
            painter.vline(gx, crop_rect.y_range(), fine_stroke);
            painter.hline(crop_rect.x_range(), gy, fine_stroke);
        }
    }
    let grid_halo = Stroke::new(2.0, dark_halo);
    let grid_stroke = Stroke::new(0.8, Color32::from_white_alpha(145));
    for i in 1..=2 {
        let frac = i as f32 / 3.0;
        let gx = crop_rect.min.x + crop_rect.width() * frac;
        let gy = crop_rect.min.y + crop_rect.height() * frac;
        painter.vline(gx, crop_rect.y_range(), grid_halo);
        painter.hline(crop_rect.x_range(), gy, grid_halo);
        painter.vline(gx, crop_rect.y_range(), grid_stroke);
        painter.hline(crop_rect.x_range(), gy, grid_stroke);
    }
    painter.rect_stroke(crop_rect.expand(1.0), CornerRadius::ZERO, Stroke::new(3.5, dark_halo), StrokeKind::Inside);
    painter.rect_stroke(crop_rect, CornerRadius::ZERO, Stroke::new(1.5, Color32::WHITE), StrokeKind::Inside);
}

/// Non-blocking crop border + fine alignment grid + rotated outer photo silhouette
/// outline shown while dragging the Inspector Straighten slider outside `OverlayTool::Crop`.
fn paint_straighten_preview_guides(ui: &Ui, photo_rect: Rect, image_rect: Rect, f: &Frame<'_>) {
    let geom = f.recipe.and_then(|r| r.geometry).unwrap_or_default();
    let frame_size = frame_size_for(f);
    let turned = GeometryMath::turned_size(frame_size, &geom);
    let crop = GeometryMath::effective_crop(&geom, turned);
    let crop_rect = Rect::from_min_max(
        norm_to_screen(NormalizedPoint::new(crop.x, crop.y), image_rect),
        norm_to_screen(NormalizedPoint::new(crop.x + crop.width, crop.y + crop.height), image_rect),
    );
    let painter = ui.painter().with_clip_rect(photo_rect);
    paint_rotated_frame_outline(&painter, image_rect, geom.angle, f.surround_bg.is_light());
    paint_crop_grid_and_border(&painter, crop_rect, true);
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
    let is_light = f.surround_bg.is_light();

    // Floating pill geometry computed up front so outside-crop rotation never hijacks pill clicks.
    let pill_w = 340.0f32.min((photo_rect.width() - 24.0).max(200.0));
    let pill_h = 34.0;
    let pill_y = (photo_rect.max.y - 62.0).max(photo_rect.min.y + 44.0);
    let pill_rect = Rect::from_center_size(Pos2::new(photo_rect.center().x, pill_y), Vec2::new(pill_w, pill_h));

    // Drag interaction across the crop overlay (GPU shader renders the pixel-accurate rotated silhouette).
    let drag_id = ui.make_persistent_id("overlay-crop-drag");
    let state_id = drag_id.with("state");
    let dial_id = drag_id.with("straighten-dial");
    let pan_override = is_canvas_pan_override(ui.ctx());
    let resp = ui.interact(photo_rect, drag_id, overlay_canvas_sense(ui.ctx(), Sense::click_and_drag()));
    let shift = ui.ctx().input(|i| i.modifiers.shift);

    let active_crop_drag = ui.ctx().data(|d| d.get_temp::<CropDragState>(state_id));
    let rotating_now = st.straighten_dragging
        || ui.ctx().is_being_dragged(dial_id)
        || (resp.dragged() && active_crop_drag.is_some_and(|ds| ds.part == CropDragPart::Rotate));

    // Subtle rotated full-image boundary + alignment grid + crisp crop border.
    paint_rotated_frame_outline(&painter, image_rect, geom.angle, is_light);
    paint_crop_grid_and_border(&painter, crop_rect, rotating_now);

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

    let handle_halo = Color32::from_black_alpha(150);
    for (_, center, _) in handles {
        let hrect = Rect::from_center_size(center, Vec2::splat(CROP_HANDLE_VISUAL));
        // Crisp 1 px dark halo behind pure-white crop handles for snow/sky legibility.
        painter.rect_stroke(
            hrect.expand(1.0),
            CornerRadius::same(3),
            Stroke::new(1.0, handle_halo),
            StrokeKind::Inside,
        );
        painter.rect_filled(hrect, CornerRadius::same(2), Color32::WHITE);
        painter.rect_stroke(
            hrect,
            CornerRadius::same(2),
            Stroke::new(1.0, handle_halo),
            StrokeKind::Inside,
        );
    }

    // Hover cursor feedback (suppressed while Space/middle-click pan override is active).
    if !pan_override
        && let Some(hover_pos) = resp.hover_pos()
        && !pill_rect.contains(hover_pos)
    {
        let hit_r = CROP_HANDLE_VISUAL * 0.5 + CROP_HANDLE_HIT_SLOP;
        if let Some((_, _, cursor)) = handles.iter().find(|(_, c, _)| hover_pos.distance(*c) <= hit_r) {
            ui.ctx().set_cursor_icon(*cursor);
        } else {
            ui.ctx().set_cursor_icon(if resp.dragged() { CursorIcon::Grabbing } else { CursorIcon::Grab });
        }
    }

    let mut changed = false;
    let mut commit = false;

    if resp.drag_started()
        && let Some(pos) = resp.interact_pointer_pos()
        && !pill_rect.contains(pos)
    {
        let hit_r = CROP_HANDLE_VISUAL * 0.5 + CROP_HANDLE_HIT_SLOP;
        let part = handles
            .iter()
            .find(|(_, c, _)| pos.distance(*c) <= hit_r)
            .map(|(p, _, _)| *p)
            .unwrap_or_else(|| {
                if crop_rect.contains(pos) {
                    CropDragPart::Inside
                } else {
                    CropDragPart::Rotate
                }
            });
        let aspect = (crop.width * turned.0) / (crop.height * turned.1).max(1e-6);
        let c = image_rect.center();
        let start_ptr_angle = f64::from((pos.y - c.y).atan2(pos.x - c.x));
        ui.ctx().data_mut(|d| {
            d.insert_temp(
                state_id,
                CropDragState {
                    part,
                    start_crop: crop,
                    start_pos: pos,
                    start_aspect: aspect,
                    start_angle: geom.angle,
                    start_ptr_angle,
                },
            );
        });
    }

    if resp.dragged()
        && let Some(pos) = resp.interact_pointer_pos()
        && let Some(ds) = ui.ctx().data(|d| d.get_temp::<CropDragState>(state_id))
        && ds.part != CropDragPart::None
    {
        if ds.part == CropDragPart::Rotate {
            let c = image_rect.center();
            let cur_ptr_angle = f64::from((pos.y - c.y).atan2(pos.x - c.x));
            let mut delta_deg = (cur_ptr_angle - ds.start_ptr_angle).to_degrees();
            while delta_deg > 180.0 {
                delta_deg -= 360.0;
            }
            while delta_deg < -180.0 {
                delta_deg += 360.0;
            }
            let mut next_angle = (ds.start_angle + delta_deg).clamp(-45.0, 45.0);
            if shift {
                next_angle = next_angle.round();
            }
            geom.angle = next_angle;
            if let Some(c_rect) = geom.crop {
                geom.crop = Some(GeometryMath::constrain_crop(c_rect, geom.angle, turned));
            }
            changed = true;
        } else {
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
            CropDragPart::Rotate | CropDragPart::None => {}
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
                CropDragPart::Inside | CropDragPart::Rotate | CropDragPart::None => {}
            }
        }

            let candidate = NormalizedRect::new(x0, y0, (x1 - x0).max(CROP_MIN_SIZE), (y1 - y0).max(CROP_MIN_SIZE));
            crop = GeometryMath::constrain_crop(candidate, geom.angle, turned);
            geom.crop = Some(crop);
            changed = true;
        }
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
    let glass_p = widgets::glass_ink_palette(f.palette, is_light);

    paint_overlay_glass_pill(ui, out, pill_rect, is_light, 1.0);

    let mut done_clicked = false;
    ui.scope_builder(
        UiBuilder::new().max_rect(pill_rect.shrink2(Vec2::new(10.0, 2.0))).layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;

            // Interactive straighten angle dial (`0.1°/pt`, `⇧` `0.01°/pt`).
            let dial_w = (pill_w - 190.0).clamp(64.0, 140.0);
            let (dial_rect, _) = ui.allocate_exact_size(Vec2::new(dial_w, 22.0), Sense::hover());
            let dial_resp = ui.interact(dial_rect, dial_id, Sense::click_and_drag());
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
        out.actions.push(Action::DevelopPreview { recipe, wb_dragging: true });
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
    let resp = ui.interact(photo_rect, state_id.with("hit"), overlay_canvas_sense(ui.ctx(), Sense::click_and_drag()));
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
    paint_overlay_glass_pill(ui, out, pill_rect, is_light, 1.0);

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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum LinearZone {
    #[default]
    Outside,
    Start,
    End,
    Inside,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum LinearDragKind {
    #[default]
    None,
    SlideStart,
    SlideEnd,
    Move,
    Rotate,
    NewLinear,
}

#[derive(Clone, Copy, Debug, Default)]
struct LinearDragState {
    kind: LinearDragKind,
    orig_start: NormalizedPoint,
    orig_end: NormalizedPoint,
    grab_src: NormalizedPoint,
    grab_angle: f32,
}

#[derive(Clone, Copy, Debug, Default)]
struct LinearCreateDragState {
    start_src: NormalizedPoint,
    cur_src: NormalizedPoint,
}

/// Pure view-space linear gradient hit-testing (exact mirror of Swift `GradientHandles.linearZone`).
fn linear_zone(p: Pos2, start: Pos2, end: Pos2, slop: f32) -> LinearZone {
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
fn linear_slid(p: Pos2, fixed: Pos2, moving: Pos2) -> Pos2 {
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
fn linear_rotated(start: Pos2, end: Pos2, grab_angle: f32, pointer_angle: f32, shift: bool) -> (Pos2, Pos2) {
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
fn draw_linear_handles_swift(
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
enum RadialZone {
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
enum RadialDragKind {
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
struct RadialDragState {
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
struct RadialCreateDragState {
    center_src: NormalizedPoint,
    cur_src: NormalizedPoint,
}

/// View-space scale: logical screen points per source pixel.
fn source_px_to_screen_scale(image_rect: Rect, geom: Option<&Geometry>, frame_size: (f64, f64)) -> f64 {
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
fn radial_zone_from_local(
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
fn radial_resize_weights(lx: f64, ly: f64, rx: f64, ry: f64) -> (f64, f64) {
    let phi = (ly / ry.max(1.0)).atan2(lx / rx.max(1.0));
    let c = phi.cos();
    let s = phi.sin();
    (c * c, s * s)
}

/// Applies directional radial resize with optional `Shift` proportional scaling and
/// `Option` anchored opposite edge (Swift `GradientHandles.resized`).
fn radial_resized(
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

fn wrap_angle_deg(mut deg: f64) -> f64 {
    deg = (deg + 180.0).rem_euclid(360.0) - 180.0;
    if deg <= -180.0 { deg + 360.0 } else { deg }
}

fn radial_pointer_angle_deg(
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
fn draw_radial_handles_swift(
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

fn show_brush_overlay(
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
// 5. Heal / Clone Retouch Overlay (Swift `drawRetouch` parity)
// ============================================================================

#[derive(Clone, Copy, Debug, Default)]
struct RetouchDragState {
    dragging_source: bool,
    dragging_stroke: bool,
    centroid: NormalizedPoint,
    last_pt: NormalizedPoint,
}

/// Computes the arithmetic centroid of all non-eraser brush stroke points on `layer`
/// (exact mirror of Swift `DevelopMaskOverlay.targetCentroid`).
fn retouch_target_centroid(layer: &MaskLayer) -> Option<NormalizedPoint> {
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
fn show_retouch_overlay(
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
enum EyedropperKind {
    WhiteBalance,
    ColorRange,
    LuminanceRange,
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

// ---- Geometry & UI micro helpers -------------------------------------------------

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
            // Passive hover does NOT pollute an untouched photo; clicking emits EnsureRetouchLayer + BrushDab(finished=true).
            assert!(
                !warm_out.actions.contains(&Action::EnsureRetouchLayer { is_clone: false }),
                "passive Heal entry must not pollute edit history before a click"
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
                click_out.actions.contains(&Action::EnsureRetouchLayer { is_clone: false }),
                "clicking in Heal must ensure a retouch layer"
            );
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

    #[test]
    fn swift_gradient_handle_zones_rotation_and_anchored_resize() {
        // Linear zone classification matches Swift GradientHandles.linearZone
        let s = Pos2::new(200.0, 100.0);
        let e = Pos2::new(200.0, 300.0);
        assert_eq!(linear_zone(Pos2::new(350.0, 102.0), s, e, 10.0), LinearZone::Start);
        assert_eq!(linear_zone(Pos2::new(50.0, 298.0), s, e, 10.0), LinearZone::End);
        assert_eq!(linear_zone(Pos2::new(260.0, 200.0), s, e, 10.0), LinearZone::Inside);
        assert_eq!(linear_zone(Pos2::new(200.0, 50.0), s, e, 10.0), LinearZone::Outside);

        // Linear slide preserves axis & enforces >= 4 pt length
        let slid = linear_slid(Pos2::new(200.0, 350.0), e, s);
        assert!((slid.x - 200.0).abs() < 1e-4 && (slid.y - 296.0).abs() < 1e-4);

        // Linear rotation with Shift snaps to 15° increments
        let (ns, ne) = linear_rotated(s, e, 0.0, 0.22, true);
        let ang_deg = (ne.y - ns.y).atan2(ne.x - ns.x).to_degrees();
        assert!((ang_deg / 15.0 - (ang_deg / 15.0).round()).abs() < 1e-3);

        // Radial zones: Center -> Inside -> Outline -> Feather -> Outside
        assert_eq!(radial_zone_from_local(2.0, 1.0, 100.0, 80.0, 50.0, 1.0, 10.0), RadialZone::Center);
        assert_eq!(radial_zone_from_local(40.0, 0.0, 100.0, 80.0, 50.0, 1.0, 10.0), RadialZone::Inside);
        assert_eq!(radial_zone_from_local(102.0, 0.0, 100.0, 80.0, 50.0, 1.0, 10.0), RadialZone::Outline);
        assert_eq!(radial_zone_from_local(130.0, 0.0, 100.0, 80.0, 50.0, 1.0, 10.0), RadialZone::Feather);
        assert_eq!(radial_zone_from_local(180.0, 0.0, 100.0, 80.0, 50.0, 1.0, 10.0), RadialZone::Outside);

        // Radial anchored resize holds opposite edge fixed by shifting center
        let orig = RadialGradient {
            center: NormalizedPoint::new(0.5, 0.5),
            radius_x: 0.2,
            radius_y: 0.1,
            angle: 0.0,
            feather: 50.0,
            falloff: RadialFalloff::Plain,
            tone: 0.0,
            color: 0.0,
        };
        let resized = radial_resized(&orig, 240.0, 0.0, (1.0, 0.0), false, true, (1000.0, 1000.0));
        assert!(resized.radius_x > orig.radius_x);
        assert!((resized.radius_y - orig.radius_y).abs() < 1e-6);
        assert!(resized.center.x > orig.center.x, "anchored resize on +x must shift center right");
    }
}
