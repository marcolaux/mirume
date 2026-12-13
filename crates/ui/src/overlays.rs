//! Interactive 120 Hz on-canvas tools & overlays over the viewer image:
//! `Crop & Straighten (C)`, `Keystone`, `Linear`/`Radial`/`ControlPoint` masks +
//! `LayerSliderStack` (Bare-Photo Judge Rule), `Brush` cursor & live dab ring,
//! `Heal`/`Clone` source-target arrows, `WB`/`ColorRange` eyedropper loupe, and
//! `AI Select` +/- pins.

use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Key, Layout, Modifiers, Pos2, Rect,
    RichText, Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder, Vec2,
};
use mirume_develop::optics::{GeometryMath, GuideLine, KeystoneSolver};
use mirume_develop::{
    AiSelection, EditRecipe, Geometry, Keystone, LinearGradient, MaskComponent,
    MaskLayer, MaskShape, NormalizedPoint, NormalizedRect, RadialFalloff, RadialGradient, Retouch, RetouchMode,
    SwiftMask,
};

use crate::inspector::ensure_mask_layers;
use crate::state::{Action, AiMaskRequestKind, Frame, Output, OverlayTool, WindowUi};
use crate::theme::{Palette, semibold};
use crate::widgets;

const CROP_HANDLE_VISUAL: f32 = 8.0;
const CROP_HANDLE_HIT_SLOP: f32 = 7.0;
const CROP_MIN_SIZE: f64 = 0.02;
const GRADIENT_HANDLE_HIT_SLOP: f32 = 10.0;
const KEYSTONE_DOT_RADIUS: f32 = 3.5;
const LAYER_SLIDER_STACK_WIDTH: f32 = 196.0;

// ---- Coordinate mapping helpers (GeometryMath) -----------------------------------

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

/// Maps a screen position inside `photo_rect` to post-geometry normalized `[0, 1]^2`.
pub fn screen_to_output(pos: Pos2, photo_rect: Rect) -> NormalizedPoint {
    let w = f64::from(photo_rect.width().max(1.0));
    let h = f64::from(photo_rect.height().max(1.0));
    NormalizedPoint::new(
        (f64::from(pos.x - photo_rect.min.x) / w).clamp(0.0, 1.0),
        (f64::from(pos.y - photo_rect.min.y) / h).clamp(0.0, 1.0),
    )
}

/// Maps a post-geometry normalized `[0, 1]^2` point to screen coordinates in `photo_rect`.
pub fn output_to_screen(pt: NormalizedPoint, photo_rect: Rect) -> Pos2 {
    Pos2::new(
        photo_rect.min.x + (pt.x as f32) * photo_rect.width(),
        photo_rect.min.y + (pt.y as f32) * photo_rect.height(),
    )
}

/// Maps a screen position inside `photo_rect` to pre-geometry oriented normalized coordinates.
pub fn screen_to_source(
    pos: Pos2,
    photo_rect: Rect,
    geometry: Option<&Geometry>,
    keystone: Option<&Keystone>,
    oriented_frame: (f64, f64),
) -> NormalizedPoint {
    let out_pt = screen_to_output(pos, photo_rect);
    let src = GeometryMath::source_point(out_pt, geometry, keystone, oriented_frame);
    let angle = geometry.map_or(0.0, |g| g.angle);
    GeometryMath::clamp_point_to_rotated_frame(src, angle, oriented_frame)
}

/// Maps a pre-geometry oriented normalized point to screen coordinates in `photo_rect`.
pub fn source_to_screen(
    pt: NormalizedPoint,
    photo_rect: Rect,
    geometry: Option<&Geometry>,
    keystone: Option<&Keystone>,
    oriented_frame: (f64, f64),
) -> Pos2 {
    let out_pt = GeometryMath::output_point(pt, geometry, keystone, oriented_frame);
    output_to_screen(out_pt, photo_rect)
}

// ---- Bare-Photo Judge Rule state -------------------------------------------------

fn bare_judge_id() -> egui::Id {
    egui::Id::unique("mirume-bare-photo-judge-dragging")
}

/// Returns `true` when the user is actively dragging a slider in the floating
/// `LayerSliderStack`, so the red mask overlay and control pins fade out to
/// let the user judge bare photo pixels.
pub fn bare_photo_judging_active(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(bare_judge_id()).unwrap_or(false))
}

fn set_bare_photo_judging(ctx: &egui::Context, active: bool) {
    ctx.data_mut(|d| d.insert_temp(bare_judge_id(), active));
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

    // Reset Bare-Photo Judge flag when no ControlPoint tool is active.
    if st.overlay_tool != OverlayTool::MaskControlPoint {
        set_bare_photo_judging(ui.ctx(), false);
    }

    // Non-blocking 100% Loupe reticle overlay when diagnostics loupe is active.
    if st.diagnostics.loupe_100 {
        paint_loupe_reticle(ui, photo_rect, st, f);
    }

    // Subtle red mask overlay visualization when enabled and not suppressed by Bare-Photo Judge Rule.
    if st.show_mask_overlay && !bare_photo_judging_active(ui.ctx()) {
        paint_active_mask_overlay_preview(ui, photo_rect, st, f);
    }

    match st.overlay_tool {
        OverlayTool::None => false,
        OverlayTool::Crop => show_crop_overlay(ui, photo_rect, st, f, out),
        OverlayTool::Keystone => show_keystone_overlay(ui, photo_rect, st, f, out),
        OverlayTool::MaskLinear => show_linear_mask_overlay(ui, photo_rect, st, f, out),
        OverlayTool::MaskRadial => show_radial_mask_overlay(ui, photo_rect, st, f, out, false),
        OverlayTool::MaskControlPoint => show_radial_mask_overlay(ui, photo_rect, st, f, out, true),
        OverlayTool::MaskBrush => show_brush_overlay(ui, photo_rect, st, f, out),
        OverlayTool::Heal => show_retouch_overlay(ui, photo_rect, st, f, out, RetouchMode::Heal),
        OverlayTool::Clone => show_retouch_overlay(ui, photo_rect, st, f, out, RetouchMode::Clone),
        OverlayTool::EyedropperWb => show_eyedropper_overlay(ui, photo_rect, st, f, out, false),
        OverlayTool::EyedropperColorRange => show_eyedropper_overlay(ui, photo_rect, st, f, out, true),
        OverlayTool::MaskAiSelect => show_ai_select_overlay(ui, photo_rect, st, f, out),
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

fn show_crop_overlay(
    ui: &mut Ui,
    photo_rect: Rect,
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
            Pos2::new(photo_rect.min.x + c.x as f32 * photo_rect.width(), photo_rect.min.y + c.y as f32 * photo_rect.height()),
            Pos2::new(
                photo_rect.min.x + (c.x + c.width) as f32 * photo_rect.width(),
                photo_rect.min.y + (c.y + c.height) as f32 * photo_rect.height(),
            ),
        )
    };

    let crop_rect = to_rect(crop);
    let painter = ui.painter().with_clip_rect(photo_rect);

    // Darkened mask outside crop rectangle.
    let veil = Color32::from_black_alpha(132);
    painter.rect_filled(
        Rect::from_min_max(photo_rect.min, Pos2::new(photo_rect.max.x, crop_rect.min.y)),
        CornerRadius::ZERO,
        veil,
    );
    painter.rect_filled(
        Rect::from_min_max(Pos2::new(photo_rect.min.x, crop_rect.max.y), photo_rect.max),
        CornerRadius::ZERO,
        veil,
    );
    painter.rect_filled(
        Rect::from_min_max(Pos2::new(photo_rect.min.x, crop_rect.min.y), Pos2::new(crop_rect.min.x, crop_rect.max.y)),
        CornerRadius::ZERO,
        veil,
    );
    painter.rect_filled(
        Rect::from_min_max(Pos2::new(crop_rect.max.x, crop_rect.min.y), Pos2::new(photo_rect.max.x, crop_rect.max.y)),
        CornerRadius::ZERO,
        veil,
    );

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
        painter.rect_stroke(hrect, CornerRadius::same(2), Stroke::new(1.0, Color32::from_black_alpha(160)), StrokeKind::Inside);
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
        let dx = f64::from(pos.x - ds.start_pos.x) / f64::from(photo_rect.width().max(1.0));
        let dy = f64::from(pos.y - ds.start_pos.y) / f64::from(photo_rect.height().max(1.0));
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

        // Shift temporary aspect lock when dragging a corner handle.
        if shift
            && matches!(
                ds.part,
                CropDragPart::TopLeft | CropDragPart::TopRight | CropDragPart::BottomRight | CropDragPart::BottomLeft
            )
        {
            let target_norm_aspect = (ds.start_aspect * turned.1 / turned.0.max(1.0)).max(1e-4);
            let w = (x1 - x0).max(CROP_MIN_SIZE);
            let h = (w / target_norm_aspect).clamp(CROP_MIN_SIZE, 1.0);
            match ds.part {
                CropDragPart::TopLeft | CropDragPart::TopRight => {
                    y0 = (y1 - h).clamp(0.0, y1 - CROP_MIN_SIZE);
                }
                _ => {
                    y1 = (y0 + h).clamp(y0 + CROP_MIN_SIZE, 1.0);
                }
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

    widgets::paint_glass_pill_shell(ui.painter(), out, pill_rect, ui.ctx().pixels_per_point(), is_light, 0.0, 0.0, 1.0);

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
                st.overlay_tool = OverlayTool::None;
                out.actions.push(Action::SetOverlayTool(OverlayTool::None));
            }
        },
    );

    // Enter commits & exits crop; Esc exits crop.
    if ui.ctx().input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
        commit = true;
        st.overlay_tool = OverlayTool::None;
        out.actions.push(Action::SetOverlayTool(OverlayTool::None));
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
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) -> bool {
    let state_id = ui.make_persistent_id("overlay-keystone-guides");
    let mut ks_state = ui.ctx().data(|d| d.get_temp::<KeystoneGuidesState>(state_id)).unwrap_or_default();
    let frame_size = frame_size_for(f);
    let painter = ui.painter().with_clip_rect(photo_rect);
    let p = f.palette;

    // Interact with the canvas for dragging guide endpoints.
    let resp = ui.interact(photo_rect, state_id.with("hit"), Sense::click_and_drag());
    let hit_r = 12.0;

    if resp.drag_started()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let mut best: Option<(usize, bool, f32)> = None;
        for (li, line) in ks_state.lines.iter().enumerate() {
            for (is_end, pt) in [(false, line.start), (true, line.end)] {
                let sp = output_to_screen(pt, photo_rect);
                let dist = pos.distance(sp);
                if dist <= hit_r && best.is_none_or(|(_, _, bd)| dist < bd) {
                    best = Some((li, is_end, dist));
                }
            }
        }
        ks_state.dragging = best.map(|(li, is_end, _)| (li, is_end));
    }

    let mut active_loupe_pos = None;
    if resp.dragged()
        && let Some((li, is_end)) = ks_state.dragging
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let norm = screen_to_output(pos, photo_rect);
        if is_end {
            ks_state.lines[li].end = norm;
        } else {
            ks_state.lines[li].start = norm;
        }
        active_loupe_pos = Some(pos);
    }
    if resp.drag_stopped() {
        ks_state.dragging = None;
    }

    // Paint the 4 perspective guide lines + 3.5 pt endpoint dots.
    for (li, line) in ks_state.lines.iter().enumerate() {
        let a = output_to_screen(line.start, photo_rect);
        let b = output_to_screen(line.end, photo_rect);
        let col = if li < 2 { p.accent } else { Color32::from_rgb(0xf6, 0xc3, 0x3b) };
        painter.line_segment([a, b], Stroke::new(2.4, Color32::from_black_alpha(150)));
        painter.line_segment([a, b], Stroke::new(1.5, col));
        for sp in [a, b] {
            painter.circle_filled(sp, KEYSTONE_DOT_RADIUS + 1.0, Color32::from_black_alpha(170));
            painter.circle_filled(sp, KEYSTONE_DOT_RADIUS, Color32::WHITE);
            painter.circle_stroke(sp, KEYSTONE_DOT_RADIUS, Stroke::new(1.2, col));
        }
    }

    // Corner magnifier loupe while dragging an endpoint.
    if let Some(lpos) = active_loupe_pos {
        let loupe_center = Pos2::new(
            (lpos.x + 56.0).min(photo_rect.max.x - 42.0),
            (lpos.y - 56.0).max(photo_rect.min.y + 42.0),
        );
        let r = 32.0;
        painter.circle_filled(loupe_center, r, Color32::from_rgba_unmultiplied(0x16, 0x16, 0x1a, 220));
        painter.circle_stroke(loupe_center, r, Stroke::new(1.5, Color32::WHITE));
        painter.hline((loupe_center.x - r + 6.0)..=(loupe_center.x + r - 6.0), loupe_center.y, Stroke::new(1.0, p.accent));
        painter.vline(loupe_center.x, (loupe_center.y - r + 6.0)..=(loupe_center.y + r - 6.0), Stroke::new(1.0, p.accent));
    }

    // Floating Keystone GlassPill: Solve / Reset / Done.
    let pill_w = 240.0;
    let pill_h = 34.0;
    let pill_rect = Rect::from_center_size(
        Pos2::new(photo_rect.center().x, (photo_rect.max.y - 62.0).max(photo_rect.min.y + 44.0)),
        Vec2::new(pill_w, pill_h),
    );
    let is_light = f.surround_bg.is_light();
    let glass_p = widgets::glass_ink_palette(f.palette, is_light);
    widgets::paint_glass_pill_shell(ui.painter(), out, pill_rect, ui.ctx().pixels_per_point(), is_light, 0.0, 0.0, 1.0);

    ui.scope_builder(
        UiBuilder::new().max_rect(pill_rect.shrink2(Vec2::new(10.0, 2.0))).layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.label(RichText::new("Keystone").font(FontId::new(11.0, semibold())).color(glass_p.text));
            if overlay_pill_button(ui, &glass_p, "Apply", true).clicked() {
                let mut recipe = f.recipe.cloned().unwrap_or_default();
                let aspect = recipe.keystone.map_or(100.0, |k| k.aspect);
                if let Some(sol) = KeystoneSolver::solve(&ks_state.lines, frame_size, aspect) {
                    recipe.keystone = Some(sol.keystone);
                    let geom = recipe.geometry.get_or_insert_with(Geometry::default);
                    geom.angle = sol.angle;
                    out.actions.push(Action::DevelopCommit(recipe));
                }
            }
            if overlay_pill_button(ui, &glass_p, "Reset", false).clicked() {
                ks_state = KeystoneGuidesState::default();
                let mut recipe = f.recipe.cloned().unwrap_or_default();
                recipe.keystone = None;
                out.actions.push(Action::DevelopCommit(recipe));
            }
            if overlay_pill_button(ui, &glass_p, "Done", false).clicked() {
                st.overlay_tool = OverlayTool::None;
                out.actions.push(Action::SetOverlayTool(OverlayTool::None));
            }
        },
    );

    ui.ctx().data_mut(|d| d.insert_temp(state_id, ks_state));
    true
}

// ============================================================================
// 3. Linear / Radial / ControlPoint Gradients + Floating LayerSliderStack
// ============================================================================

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
    st.active_layer_idx = Some(l_idx);
    st.active_component_idx = c_idx;

    let MaskShape::Linear(mut grad) = layer.mask.components[c_idx].shape.clone() else {
        return false;
    };

    let p_start = source_to_screen(grad.start, photo_rect, geom.as_ref(), ks.as_ref(), frame_size);
    let p_end = source_to_screen(grad.end, photo_rect, geom.as_ref(), ks.as_ref(), frame_size);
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

    let drag_id = ui.make_persistent_id("overlay-linear-grad");
    let state_id = drag_id.with("state");
    let resp = ui.interact(photo_rect, drag_id, Sense::click_and_drag());
    let shift = ui.ctx().input(|i| i.modifiers.shift);

    let mut changed = false;
    let mut commit = false;

    if resp.drag_started()
        && let Some(pos) = resp.interact_pointer_pos()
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
                let mut np = screen_to_source(pos, photo_rect, geom.as_ref(), ks.as_ref(), frame_size);
                if shift {
                    np = snap_point_15_deg(ds.orig_end, np);
                }
                grad.start = np;
                changed = true;
            }
            LinearHandle::End => {
                let mut np = screen_to_source(pos, photo_rect, geom.as_ref(), ks.as_ref(), frame_size);
                if shift {
                    np = snap_point_15_deg(ds.orig_start, np);
                }
                grad.end = np;
                changed = true;
            }
            LinearHandle::Mid => {
                let p0 = screen_to_source(ds.start_ptr, photo_rect, geom.as_ref(), ks.as_ref(), frame_size);
                let p1 = screen_to_source(pos, photo_rect, geom.as_ref(), ks.as_ref(), frame_size);
                let dx = p1.x - p0.x;
                let dy = p1.y - p0.y;
                grad.start = NormalizedPoint::new((ds.orig_start.x + dx).clamp(0.0, 1.0), (ds.orig_start.y + dy).clamp(0.0, 1.0));
                grad.end = NormalizedPoint::new((ds.orig_end.x + dx).clamp(0.0, 1.0), (ds.orig_end.y + dy).clamp(0.0, 1.0));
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
        if had {
            commit = true;
        }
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
}

#[derive(Clone, Copy, Debug, Default)]
struct RadialDragState {
    handle: RadialHandle,
}

fn show_radial_mask_overlay(
    ui: &mut Ui,
    photo_rect: Rect,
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
    st.active_layer_idx = Some(l_idx);
    st.active_component_idx = c_idx;

    let MaskShape::Radial(mut grad) = layer.mask.components[c_idx].shape.clone() else {
        return false;
    };

    let center_px = source_to_screen(grad.center, photo_rect, geom.as_ref(), ks.as_ref(), frame_size);
    let rx_px = (grad.radius_x as f32 * photo_rect.width()).max(12.0);
    let ry_px = (grad.radius_y as f32 * photo_rect.height()).max(12.0);
    let theta = (grad.angle as f32).to_radians();
    let (sin_t, cos_t) = theta.sin_cos();

    let rot = |dx: f32, dy: f32| -> Pos2 {
        Pos2::new(center_px.x + dx * cos_t - dy * sin_t, center_px.y + dx * sin_t + dy * cos_t)
    };
    let h_rx = rot(rx_px, 0.0);
    let h_ry = rot(0.0, ry_px);
    let feather_frac = (1.0 - (grad.feather as f32 / 100.0).clamp(0.0, 0.95)).max(0.08);
    let h_feather = rot(-rx_px * feather_frac, 0.0);

    // Bare-Photo Judge Rule: hide red mask & handles while dragging any slider in LayerSliderStack.
    let judging_bare = is_control_point && bare_photo_judging_active(ui.ctx());
    let painter = ui.painter().with_clip_rect(photo_rect);
    let accent = f.palette.accent;

    if !judging_bare {
        // Outer ellipse & inner feather ellipse.
        paint_ellipse(&painter, center_px, rx_px, ry_px, theta, Stroke::new(2.0, Color32::from_black_alpha(120)));
        paint_ellipse(&painter, center_px, rx_px, ry_px, theta, Stroke::new(1.3, accent));
        paint_ellipse(
            &painter,
            center_px,
            rx_px * feather_frac,
            ry_px * feather_frac,
            theta,
            Stroke::new(1.0, Color32::from_white_alpha(150)),
        );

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

    let mut changed = false;
    let mut commit = false;

    // Floating `LayerSliderStack` (196 pt wide GlassCard) next to active ControlPoint.
    let mut stack_rect = Rect::NOTHING;
    if is_control_point {
        let stack_h = 186.0;
        let prefer_right = center_px.x + 22.0 + LAYER_SLIDER_STACK_WIDTH <= photo_rect.max.x - 10.0;
        let sx = if prefer_right {
            center_px.x + 22.0
        } else {
            (center_px.x - 22.0 - LAYER_SLIDER_STACK_WIDTH).max(photo_rect.min.x + 10.0)
        };
        let sy = (center_px.y - stack_h * 0.5).clamp(photo_rect.min.y + 42.0, (photo_rect.max.y - stack_h - 56.0).max(photo_rect.min.y + 42.0));
        stack_rect = Rect::from_min_size(Pos2::new(sx, sy), Vec2::new(LAYER_SLIDER_STACK_WIDTH, stack_h));

        let is_light = f.surround_bg.is_light();
        let glass_p = widgets::glass_ink_palette(f.palette, is_light);
        let mut any_slider_dragging = false;
        let mut close_tool = false;

        ui.scope_builder(UiBuilder::new().max_rect(stack_rect), |ui| {
            widgets::glass_card_frame(ui, out, is_light, 1.0, |ui| {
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
                    ui.add_space(4.0);

                    let adj = &mut *layer.adjustments;
                    let mut exp = adj.exposure.unwrap_or_default();
                    let mut hdr = adj.high_dynamic_range.unwrap_or_default();

                    let mut ev = exp.exposure as f32;
                    let r1 = widgets::precision_slider(ui, &glass_p, "cp-ev", "Exposure", &mut ev, -4.0..=4.0, 0.0, 2, " EV");
                    if r1.changed {
                        exp.exposure = f64::from(ev);
                        adj.exposure = (exp != mirume_develop::Exposure::default()).then_some(exp);
                        changed = true;
                    }
                    any_slider_dragging |= r1.dragging;
                    commit |= r1.stopped;

                    let mut con = exp.contrast as f32;
                    let r2 = widgets::precision_slider(ui, &glass_p, "cp-con", "Contrast", &mut con, -50.0..=50.0, 0.0, 0, "");
                    if r2.changed {
                        exp.contrast = f64::from(con);
                        adj.exposure = (exp != mirume_develop::Exposure::default()).then_some(exp);
                        changed = true;
                    }
                    any_slider_dragging |= r2.dragging;
                    commit |= r2.stopped;

                    let mut hi = hdr.highlights as f32;
                    let r3 = widgets::precision_slider(ui, &glass_p, "cp-hi", "Highlights", &mut hi, -100.0..=100.0, 0.0, 0, "");
                    if r3.changed {
                        hdr.highlights = f64::from(hi);
                        adj.high_dynamic_range = (hdr != mirume_develop::HighDynamicRange::default()).then_some(hdr);
                        changed = true;
                    }
                    any_slider_dragging |= r3.dragging;
                    commit |= r3.stopped;

                    let mut sh = hdr.shadows as f32;
                    let r4 = widgets::precision_slider(ui, &glass_p, "cp-sh", "Shadows", &mut sh, -100.0..=100.0, 0.0, 0, "");
                    if r4.changed {
                        hdr.shadows = f64::from(sh);
                        adj.high_dynamic_range = (hdr != mirume_develop::HighDynamicRange::default()).then_some(hdr);
                        changed = true;
                    }
                    any_slider_dragging |= r4.dragging;
                    commit |= r4.stopped;

                    let mut sat = exp.saturation as f32;
                    let r5 = widgets::precision_slider(ui, &glass_p, "cp-sat", "Saturation", &mut sat, -100.0..=100.0, 0.0, 0, "");
                    if r5.changed {
                        exp.saturation = f64::from(sat);
                        adj.exposure = (exp != mirume_develop::Exposure::default()).then_some(exp);
                        changed = true;
                    }
                    any_slider_dragging |= r5.dragging;
                    commit |= r5.stopped;
                }
            });
        });

        set_bare_photo_judging(ui.ctx(), any_slider_dragging);
        if close_tool {
            st.overlay_tool = OverlayTool::None;
            out.actions.push(Action::SetOverlayTool(OverlayTool::None));
        }
    }

    // Handle dragging on the radial handles (ignore pointer inside LayerSliderStack).
    let pointer_in_stack = ui.ctx().input(|i| i.pointer.hover_pos()).is_some_and(|p| stack_rect.contains(p));
    let drag_id = ui.make_persistent_id(("overlay-radial-grad", is_control_point));
    let state_id = drag_id.with("state");
    let resp = ui.interact(photo_rect, drag_id, Sense::click_and_drag());
    let shift = ui.ctx().input(|i| i.modifiers.shift);

    if !pointer_in_stack
        && resp.drag_started()
        && let Some(pos) = resp.interact_pointer_pos()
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

    if resp.dragged()
        && let Some(pos) = resp.interact_pointer_pos()
        && let Some(ds) = ui.ctx().data(|d| d.get_temp::<RadialDragState>(state_id))
        && ds.handle != RadialHandle::None
    {
        match ds.handle {
            RadialHandle::Center => {
                grad.center = screen_to_source(pos, photo_rect, geom.as_ref(), ks.as_ref(), frame_size);
                changed = true;
            }
            RadialHandle::RadiusX => {
                let d = pos - center_px;
                let dist = d.length().max(10.0);
                grad.radius_x = f64::from(dist / photo_rect.width().max(1.0)).clamp(0.02, 1.5);
                let mut angle = f64::from(d.y.atan2(d.x).to_degrees());
                if shift {
                    angle = (angle / 15.0).round() * 15.0;
                }
                grad.angle = angle;
                if is_control_point {
                    grad.radius_y = grad.radius_x;
                }
                changed = true;
            }
            RadialHandle::RadiusY => {
                let d = pos - center_px;
                let dist = d.length().max(10.0);
                grad.radius_y = f64::from(dist / photo_rect.height().max(1.0)).clamp(0.02, 1.5);
                changed = true;
            }
            RadialHandle::Feather => {
                let d = (pos - center_px).length();
                let frac = (d / rx_px.max(1.0)).clamp(0.05, 1.0);
                grad.feather = f64::from((1.0 - frac) * 100.0).clamp(0.0, 100.0);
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
        if had {
            commit = true;
        }
    }

    if commit {
        out.actions.push(Action::DevelopCommit(recipe));
    } else if changed {
        out.actions.push(Action::DevelopPreview { recipe, wb_dragging: false });
    }

    true
}

// ============================================================================
// 4. Mask Brush (Dual Concentric Rings, `[` / `]`, `⇧[` / `⇧]`, `E` Eraser)
// ============================================================================

fn show_brush_overlay(
    ui: &mut Ui,
    photo_rect: Rect,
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
            } else if i.consume_key(Modifiers::NONE, Key::OpenBracket) {
                st.brush_radius_norm = (st.brush_radius_norm / 1.15).clamp(0.004, 0.35);
            } else if i.consume_key(Modifiers::NONE, Key::CloseBracket) {
                st.brush_radius_norm = (st.brush_radius_norm * 1.15).clamp(0.004, 0.35);
            } else if i.consume_key(Modifiers::NONE, Key::E) {
                st.brush_erase = !st.brush_erase;
            }
        });
    }

    let layer_idx = st.active_layer_idx.unwrap_or(0);
    let component_idx = st.active_component_idx;
    let geom = f.recipe.and_then(|r| r.geometry);
    let ks = f.recipe.and_then(|r| r.keystone);
    let frame_size = frame_size_for(f);

    let resp = ui.interact(photo_rect, ui.make_persistent_id("overlay-brush-canvas"), Sense::click_and_drag());
    let short_side = photo_rect.width().min(photo_rect.height()).max(1.0);
    let outer_r = (st.brush_radius_norm * short_side).clamp(4.0, short_side * 0.45);
    let inner_r = (outer_r * st.brush_hardness.clamp(0.0, 1.0)).max(1.5);

    if let Some(pos) = resp.hover_pos().or_else(|| resp.interact_pointer_pos()) {
        let painter = ui.painter().with_clip_rect(photo_rect);
        let ring_col = if st.brush_erase { Color32::from_rgb(0xff, 0x5f, 0x56) } else { Color32::WHITE };
        painter.circle_stroke(pos, outer_r, Stroke::new(1.8, Color32::from_black_alpha(150)));
        painter.circle_stroke(pos, outer_r, Stroke::new(1.2, ring_col));
        painter.circle_stroke(pos, inner_r, Stroke::new(1.0, ring_col.gamma_multiply(0.7)));
        painter.circle_filled(pos, 1.6, ring_col);
    }

    if (resp.clicked() || resp.dragged() || resp.drag_stopped())
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let pt = screen_to_source(pos, photo_rect, geom.as_ref(), ks.as_ref(), frame_size);
        out.actions.push(Action::BrushDab {
            layer_idx,
            component_idx,
            point: pt,
            radius: st.brush_radius_norm,
            hardness: st.brush_hardness,
            flow: st.brush_flow,
            pressure: 1.0,
            erase: st.brush_erase,
            finished: resp.clicked() || resp.drag_stopped(),
        });
    }

    // Floating Brush HUD GlassPill.
    let pill_w = 290.0f32.min((photo_rect.width() - 24.0).max(180.0));
    let pill_rect = Rect::from_center_size(
        Pos2::new(photo_rect.center().x, (photo_rect.max.y - 62.0).max(photo_rect.min.y + 44.0)),
        Vec2::new(pill_w, 32.0),
    );
    let is_light = f.surround_bg.is_light();
    let glass_p = widgets::glass_ink_palette(f.palette, is_light);
    widgets::paint_glass_pill_shell(ui.painter(), out, pill_rect, ui.ctx().pixels_per_point(), is_light, 0.0, 0.0, 1.0);

    ui.scope_builder(
        UiBuilder::new().max_rect(pill_rect.shrink2(Vec2::new(10.0, 2.0))).layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let mode_lbl = if st.brush_erase { "Eraser (E)" } else { "Brush (E)" };
            if overlay_pill_button(ui, &glass_p, mode_lbl, st.brush_erase).clicked() {
                st.brush_erase = !st.brush_erase;
            }
            ui.label(
                RichText::new(format!("R {:.0}% · H {:.0}%", st.brush_radius_norm * 100.0, st.brush_hardness * 100.0))
                    .font(FontId::new(10.5, FontFamily::Monospace))
                    .color(glass_p.secondary),
            );
            if overlay_pill_button(ui, &glass_p, "Done", true).clicked() {
                st.overlay_tool = OverlayTool::None;
                out.actions.push(Action::SetOverlayTool(OverlayTool::None));
            }
        },
    );

    true
}

// ============================================================================
// 5. Heal / Clone Source→Target Arrow & Anchor Pins
// ============================================================================

#[derive(Clone, Copy, Debug, Default)]
struct RetouchAnchorState {
    target: Option<NormalizedPoint>,
    dragging_source: bool,
}

fn show_retouch_overlay(
    ui: &mut Ui,
    photo_rect: Rect,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
    mode: RetouchMode,
) -> bool {
    let mut recipe = f.recipe.cloned().unwrap_or_default();
    let geom = recipe.geometry;
    let ks = recipe.keystone;
    let frame_size = frame_size_for(f);

    let (l_idx, c_idx, layer) = active_layer_and_component(
        &mut recipe,
        st,
        || MaskShape::Brush(Default::default()),
        if mode == RetouchMode::Heal { "Heal" } else { "Clone" },
    );
    st.active_layer_idx = Some(l_idx);
    st.active_component_idx = c_idx;

    let retouch = layer.retouch.get_or_insert(Retouch {
        mode,
        offset: NormalizedPoint::new(0.08, -0.04),
    });
    retouch.mode = mode;
    let mut offset = retouch.offset;

    let state_id = ui.make_persistent_id(("overlay-retouch-anchor", l_idx));
    let mut anchor = ui.ctx().data(|d| d.get_temp::<RetouchAnchorState>(state_id)).unwrap_or_default();
    let target_pt = anchor.target.unwrap_or(NormalizedPoint::new(0.5, 0.5));
    let source_pt = NormalizedPoint::new(
        (target_pt.x + offset.x).clamp(0.0, 1.0),
        (target_pt.y + offset.y).clamp(0.0, 1.0),
    );

    let target_px = source_to_screen(target_pt, photo_rect, geom.as_ref(), ks.as_ref(), frame_size);
    let source_px = source_to_screen(source_pt, photo_rect, geom.as_ref(), ks.as_ref(), frame_size);

    let painter = ui.painter().with_clip_rect(photo_rect);
    let accent = f.palette.accent;
    let short_side = photo_rect.width().min(photo_rect.height()).max(1.0);
    let pin_r = (st.brush_radius_norm * short_side * 0.5).clamp(8.0, 28.0);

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
    // Source pin (dashed/double ring + crosshair).
    painter.circle_stroke(source_px, pin_r, Stroke::new(1.5, Color32::from_rgb(0xf6, 0xc3, 0x3b)));
    painter.hline((source_px.x - 4.0)..=(source_px.x + 4.0), source_px.y, Stroke::new(1.2, Color32::WHITE));
    painter.vline(source_px.x, (source_px.y - 4.0)..=(source_px.y + 4.0), Stroke::new(1.2, Color32::WHITE));
    // Target pin.
    painter.circle_stroke(target_px, pin_r, Stroke::new(1.5, Color32::WHITE));

    let resp = ui.interact(photo_rect, state_id.with("hit"), Sense::click_and_drag());
    let alt = ui.ctx().input(|i| i.modifiers.alt);
    let mut commit_recipe = false;
    let mut preview_recipe = false;

    if resp.clicked()
        && alt
        && let Some(pos) = resp.interact_pointer_pos()
    {
        // Option-click sets source anchor.
        let src = screen_to_source(pos, photo_rect, geom.as_ref(), ks.as_ref(), frame_size);
        offset = NormalizedPoint::new(src.x - target_pt.x, src.y - target_pt.y);
        if let Some(layers) = recipe.mask_layers.as_mut()
            && let Some(l) = layers.get_mut(l_idx)
        {
            l.retouch = Some(Retouch { mode, offset });
        }
        commit_recipe = true;
    } else if resp.drag_started()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        anchor.dragging_source = pos.distance(source_px) <= (pin_r + 6.0);
    }

    if resp.dragged()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let pt = screen_to_source(pos, photo_rect, geom.as_ref(), ks.as_ref(), frame_size);
        if anchor.dragging_source {
            offset = NormalizedPoint::new(pt.x - target_pt.x, pt.y - target_pt.y);
            if let Some(layers) = recipe.mask_layers.as_mut()
                && let Some(l) = layers.get_mut(l_idx)
            {
                l.retouch = Some(Retouch { mode, offset });
            }
            preview_recipe = true;
        } else {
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
        } else if let Some(pos) = resp.interact_pointer_pos() {
            let pt = screen_to_source(pos, photo_rect, geom.as_ref(), ks.as_ref(), frame_size);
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

    ui.ctx().data_mut(|d| d.insert_temp(state_id, anchor));

    if commit_recipe {
        out.actions.push(Action::DevelopCommit(recipe));
    } else if preview_recipe {
        out.actions.push(Action::DevelopPreview { recipe, wb_dragging: false });
    }

    true
}

// ============================================================================
// 6. Eyedropper (WB & Color Range) Magnified Pixel-Grid Reticle
// ============================================================================

fn show_eyedropper_overlay(
    ui: &mut Ui,
    photo_rect: Rect,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
    for_color_range: bool,
) -> bool {
    let geom = f.recipe.and_then(|r| r.geometry);
    let ks = f.recipe.and_then(|r| r.keystone);
    let frame_size = frame_size_for(f);

    let resp = ui.interact(photo_rect, ui.make_persistent_id(("overlay-eyedropper", for_color_range)), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
    }

    if let Some(pos) = resp.hover_pos() {
        let painter = ui.painter().with_clip_rect(photo_rect);
        let r = 24.0;
        let cell = 8.0;
        painter.circle_filled(pos, r, Color32::from_rgba_unmultiplied(0x16, 0x16, 0x1a, 180));
        // 5×5 magnified sample grid inside reticle.
        for i in -2..=2 {
            let offset = i as f32 * cell;
            painter.line_segment(
                [Pos2::new(pos.x + offset, pos.y - 16.0), Pos2::new(pos.x + offset, pos.y + 16.0)],
                Stroke::new(0.6, Color32::from_white_alpha(64)),
            );
            painter.line_segment(
                [Pos2::new(pos.x - 16.0, pos.y + offset), Pos2::new(pos.x + 16.0, pos.y + offset)],
                Stroke::new(0.6, Color32::from_white_alpha(64)),
            );
        }
        let center_box = Rect::from_center_size(pos, Vec2::splat(cell));
        painter.rect_stroke(center_box, CornerRadius::ZERO, Stroke::new(1.4, f.palette.accent), StrokeKind::Inside);
        painter.circle_stroke(pos, r, Stroke::new(2.0, Color32::from_black_alpha(160)));
        painter.circle_stroke(pos, r, Stroke::new(1.3, Color32::WHITE));
    }

    if resp.clicked()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let pt = screen_to_source(pos, photo_rect, geom.as_ref(), ks.as_ref(), frame_size);
        if for_color_range {
            out.actions.push(Action::SampleColorRangeAt {
                layer_idx: st.active_layer_idx.unwrap_or(0),
                component_idx: st.active_component_idx,
                point: pt,
            });
        } else {
            out.actions.push(Action::PickWhiteBalanceAt(pt));
        }
    }

    true
}

// ============================================================================
// 7. AI Select (`+` Positive / `-` Negative Pins)
// ============================================================================

fn show_ai_select_overlay(
    ui: &mut Ui,
    photo_rect: Rect,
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

    // Draw all positive (`+`) and negative (`-`) pins.
    for pt in &sel.include {
        let sp = source_to_screen(*pt, photo_rect, geom.as_ref(), ks.as_ref(), frame_size);
        painter.circle_filled(sp, 8.0, accent);
        painter.circle_stroke(sp, 8.0, Stroke::new(1.2, Color32::WHITE));
        painter.text(sp, Align2::CENTER_CENTER, "+", FontId::new(11.0, semibold()), Color32::WHITE);
    }
    for pt in &sel.exclude {
        let sp = source_to_screen(*pt, photo_rect, geom.as_ref(), ks.as_ref(), frame_size);
        painter.circle_filled(sp, 8.0, red);
        painter.circle_stroke(sp, 8.0, Stroke::new(1.2, Color32::WHITE));
        painter.text(sp, Align2::CENTER_CENTER, "−", FontId::new(11.0, semibold()), Color32::WHITE);
    }

    let resp = ui.interact(photo_rect, ui.make_persistent_id("overlay-ai-select"), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
    }

    let alt = ui.ctx().input(|i| i.modifiers.alt);
    if (resp.clicked() || resp.secondary_clicked())
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let pt = screen_to_source(pos, photo_rect, geom.as_ref(), ks.as_ref(), frame_size);
        if alt || resp.secondary_clicked() {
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

    // Floating AI Select hint GlassPill.
    let pill_w = 270.0f32.min((photo_rect.width() - 24.0).max(180.0));
    let pill_rect = Rect::from_center_size(
        Pos2::new(photo_rect.center().x, (photo_rect.max.y - 62.0).max(photo_rect.min.y + 44.0)),
        Vec2::new(pill_w, 32.0),
    );
    let is_light = f.surround_bg.is_light();
    let glass_p = widgets::glass_ink_palette(f.palette, is_light);
    widgets::paint_glass_pill_shell(ui.painter(), out, pill_rect, ui.ctx().pixels_per_point(), is_light, 0.0, 0.0, 1.0);

    ui.scope_builder(
        UiBuilder::new().max_rect(pill_rect.shrink2(Vec2::new(10.0, 2.0))).layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.label(
                RichText::new("Click +Include · ⌥-Click −Exclude")
                    .font(FontId::new(10.5, FontFamily::Proportional))
                    .color(glass_p.secondary),
            );
            if overlay_pill_button(ui, &glass_p, "Done", true).clicked() {
                st.overlay_tool = OverlayTool::None;
                out.actions.push(Action::SetOverlayTool(OverlayTool::None));
            }
        },
    );

    true
}

// ============================================================================
// Diagnostic & Red Mask Visualization Helpers
// ============================================================================

fn paint_active_mask_overlay_preview(ui: &Ui, photo_rect: Rect, st: &WindowUi, f: &Frame<'_>) {
    let Some(recipe) = f.recipe else { return };
    let layers = recipe.effective_mask_layers();
    let Some(idx) = st.active_layer_idx else { return };
    let Some(layer) = layers.get(idx) else { return };
    if !layer.is_enabled {
        return;
    }

    let painter = ui.painter().with_clip_rect(photo_rect);
    let geom = recipe.geometry;
    let ks = recipe.keystone;
    let frame_size = frame_size_for(f);
    let alpha = ((layer.opacity / 100.0) * 64.0).clamp(16.0, 96.0) as u8;
    let ruby = Color32::from_rgba_unmultiplied(0xe8, 0x35, 0x35, alpha);

    for comp in &layer.mask.components {
        match &comp.shape {
            MaskShape::Radial(g) => {
                let c = source_to_screen(g.center, photo_rect, geom.as_ref(), ks.as_ref(), frame_size);
                let r = ((g.radius_x as f32 * photo_rect.width()) + (g.radius_y as f32 * photo_rect.height())) * 0.5;
                painter.circle_filled(c, r.max(8.0), ruby);
            }
            MaskShape::Linear(g) => {
                let a = source_to_screen(g.start, photo_rect, geom.as_ref(), ks.as_ref(), frame_size);
                let b = source_to_screen(g.end, photo_rect, geom.as_ref(), ks.as_ref(), frame_size);
                let min_y = a.y.min(b.y).min(photo_rect.min.y);
                let max_y = a.y.max(b.y);
                let band = Rect::from_min_max(Pos2::new(photo_rect.min.x, min_y), Pos2::new(photo_rect.max.x, max_y));
                painter.rect_filled(band.intersect(photo_rect), CornerRadius::ZERO, ruby);
            }
            _ => {}
        }
    }
}

fn paint_loupe_reticle(ui: &Ui, photo_rect: Rect, st: &WindowUi, f: &Frame<'_>) {
    let Some(pos) = ui.ctx().input(|i| i.pointer.hover_pos()) else { return };
    if !photo_rect.contains(pos) {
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

fn paint_ellipse(painter: &egui::Painter, center: Pos2, rx: f32, ry: f32, angle_rad: f32, stroke: Stroke) {
    const STEPS: usize = 48;
    let (sin_t, cos_t) = angle_rad.sin_cos();
    let pts: Vec<Pos2> = (0..=STEPS)
        .map(|i| {
            let a = std::f32::consts::TAU * (i as f32 / STEPS as f32);
            let lx = a.cos() * rx;
            let ly = a.sin() * ry;
            Pos2::new(center.x + lx * cos_t - ly * sin_t, center.y + lx * sin_t + ly * cos_t)
        })
        .collect();
    painter.add(Shape::line(pts, stroke));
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
