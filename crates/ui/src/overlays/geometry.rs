use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Key, Layout, Modifiers, Pos2, Rect, RichText,
    Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder, Vec2,
};
use mirume_develop::optics::{GeometryMath, GuideLine, KeystoneSolver};
use mirume_develop::{Geometry, NormalizedPoint, NormalizedRect};

use crate::state::{Action, ActiveMagnifierUi, Frame, MagnifierKind, Output, OverlayTool, WindowUi};
use crate::theme::semibold;
use crate::widgets;

use super::hud::*;
use super::*;

// ============================================================================
// 1. Crop & Straighten (C)
// ============================================================================

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum CropDragPart {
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
pub(super) struct CropDragState {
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
pub(super) fn paint_rotated_frame_outline(painter: &egui::Painter, image_rect: Rect, angle_deg: f64, is_light: bool) {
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
pub(super) fn paint_crop_grid_and_border(painter: &egui::Painter, crop_rect: Rect, fine_grid: bool) {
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
pub(super) fn paint_straighten_preview_guides(ui: &Ui, photo_rect: Rect, image_rect: Rect, f: &Frame<'_>) {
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

pub(super) fn exit_crop_overlay(st: &mut WindowUi, out: &mut Output) {
    st.overlay_tool = OverlayTool::None;
    out.actions.push(Action::SetCropEditing(false));
    out.actions.push(Action::SetOverlayTool(OverlayTool::None));
}

pub(super) fn show_crop_overlay(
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
pub(super) struct KeystoneGuidesState {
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

pub(super) fn show_keystone_overlay(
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

