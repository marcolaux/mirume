use std::f32::consts::FRAC_PI_2;

use egui::epaint::{Mesh, PathShape, Vertex};
use egui::{Align2, Color32, CursorIcon, FontFamily, FontId, Pos2, Rect, Sense, Shape, Stroke, Ui, Vec2};
use mirume_develop::{ColorBalanceZone, ColorFilter};

use super::{oklch_to_srgb, oklch_to_srgb_alpha, polar_difference, polar_of, polar_point};
use crate::theme::{Palette, lerp_color};

// ---- Tab 4: Color (3-Way OKLCh Color Balance + Perceptual Color Editor + B&W + Monochrome) ----

pub(super) fn color_filter_label(f: ColorFilter) -> &'static str {
    match f {
        ColorFilter::Neutral => "Neutral",
        ColorFilter::Red => "Red",
        ColorFilter::Orange => "Orange",
        ColorFilter::Yellow => "Yellow",
        ColorFilter::Green => "Green",
        ColorFilter::Blue => "Blue",
    }
}

pub(super) fn color_filter_swatch(f: ColorFilter) -> Color32 {
    match f {
        ColorFilter::Neutral => Color32::from_gray(152),
        ColorFilter::Red => oklch_to_srgb(0.60, 0.20, 29.0),
        ColorFilter::Orange => oklch_to_srgb(0.72, 0.17, 60.0),
        ColorFilter::Yellow => oklch_to_srgb(0.88, 0.17, 100.0),
        ColorFilter::Green => oklch_to_srgb(0.70, 0.18, 142.0),
        ColorFilter::Blue => oklch_to_srgb(0.55, 0.18, 264.0),
    }
}

/// Sub-pixel anti-aliased perceptual OKLCh annulus (`1.0 / ppp` premultiplied transparent feathering
/// on both inner and outer circular edges so `epaint` renders zero jagged staircases at any DPI).
#[allow(clippy::too_many_arguments)]
fn paint_oklch_ring(
    painter: &egui::Painter,
    center: Pos2,
    r_inner: f32,
    r_outer: f32,
    lightness: f32,
    chroma: f32,
    alpha: u8,
    aa: f32,
) {
    if r_outer <= r_inner + 0.2 {
        return;
    }
    let segs = 120usize;
    let aa = aa.clamp(0.45, 1.5);
    let mid_r = (r_inner + r_outer) * 0.5;
    let r0 = (r_inner - aa * 0.5).max(0.0);
    let r1 = (r_inner + aa * 0.5).min(mid_r);
    let r2 = (r_outer - aa * 0.5).max(r1);
    let r3 = r_outer + aa * 0.5;

    let mut mesh = Mesh::default();
    mesh.vertices.reserve((segs + 1) * 4);
    mesh.indices.reserve(segs * 18);

    for i in 0..=segs {
        let deg = (i as f32 / segs as f32) * 360.0;
        let col = oklch_to_srgb_alpha(lightness, chroma, deg, alpha);
        mesh.vertices.push(Vertex {
            pos: polar_point(center, r0, deg),
            uv: egui::epaint::WHITE_UV,
            color: Color32::TRANSPARENT,
        });
        mesh.vertices.push(Vertex {
            pos: polar_point(center, r1, deg),
            uv: egui::epaint::WHITE_UV,
            color: col,
        });
        mesh.vertices.push(Vertex {
            pos: polar_point(center, r2, deg),
            uv: egui::epaint::WHITE_UV,
            color: col,
        });
        mesh.vertices.push(Vertex {
            pos: polar_point(center, r3, deg),
            uv: egui::epaint::WHITE_UV,
            color: Color32::TRANSPARENT,
        });
    }
    for i in 0..segs as u32 {
        let a = i * 4;
        let b = (i + 1) * 4;
        for k in 0..3u32 {
            mesh.indices
                .extend_from_slice(&[a + k, a + k + 1, b + k, a + k + 1, b + k + 1, b + k]);
        }
    }
    painter.add(Shape::mesh(mesh));
}

/// Sub-pixel anti-aliased round-capped curved gradient arc (`StrokeStyle(lineWidth: 5, lineCap: .round)`
/// parity with Swift `ColorWheel.drawArc` in `ColorControls.swift:271`).
///
/// Builds a seamless curved strip plus two outward-facing orthonormal semicircular endcaps with
/// `1.0 / ppp` premultiplied transparent feathering — zero butt-cap cracks and zero overdraw seams.
#[allow(clippy::too_many_arguments)]
fn paint_aa_value_arc(
    painter: &egui::Painter,
    center: Pos2,
    arc_r: f32,
    from_deg: f32,
    to_deg: f32,
    stroke_w: f32,
    col_from: Color32,
    col_to: Color32,
    aa: f32,
) {
    if (to_deg - from_deg).abs() < 0.1 || arc_r <= 1.0 {
        return;
    }
    let aa = aa.clamp(0.45, 1.5);
    let half_w = (stroke_w * 0.5).max(1.2);
    let r0 = (arc_r - half_w - aa * 0.5).max(0.0);
    let r1 = (arc_r - half_w + aa * 0.5).min(arc_r);
    let r2 = (arc_r + half_w - aa * 0.5).max(r1);
    let r3 = arc_r + half_w + aa * 0.5;

    let steps = 48usize;
    let cap_steps = 14usize;
    let mut mesh = Mesh::default();
    mesh.vertices.reserve((steps + 1) * 4 + 2 * (1 + (cap_steps + 1) * 2));
    mesh.indices.reserve(steps * 18 + 2 * cap_steps * 9);

    for s in 0..=steps {
        let t = s as f32 / steps as f32;
        let deg = from_deg + (to_deg - from_deg) * t;
        let col = lerp_color(col_from, col_to, t);
        mesh.vertices.push(Vertex {
            pos: polar_point(center, r0, deg),
            uv: egui::epaint::WHITE_UV,
            color: Color32::TRANSPARENT,
        });
        mesh.vertices.push(Vertex {
            pos: polar_point(center, r1, deg),
            uv: egui::epaint::WHITE_UV,
            color: col,
        });
        mesh.vertices.push(Vertex {
            pos: polar_point(center, r2, deg),
            uv: egui::epaint::WHITE_UV,
            color: col,
        });
        mesh.vertices.push(Vertex {
            pos: polar_point(center, r3, deg),
            uv: egui::epaint::WHITE_UV,
            color: Color32::TRANSPARENT,
        });
    }
    for s in 0..steps as u32 {
        let a = s * 4;
        let b = (s + 1) * 4;
        for k in 0..3u32 {
            mesh.indices
                .extend_from_slice(&[a + k, a + k + 1, b + k, a + k + 1, b + k + 1, b + k]);
        }
    }

    // Outward-facing semicircular round endcaps at `from_deg` and `to_deg`.
    let s_dir = (to_deg - from_deg).signum();
    let r_solid = (half_w - aa * 0.5).max(0.2);
    let r_feath = half_w + aa * 0.5;
    let add_cap = |mesh: &mut Mesh, deg: f32, outward_sign: f32, col: Color32| {
        let rad = deg.to_radians();
        let u_rad = Vec2::new(rad.cos(), -rad.sin());
        let u_out = Vec2::new(outward_sign * rad.sin(), outward_sign * rad.cos());
        let cap_c = polar_point(center, arc_r, deg);
        let c_idx = mesh.vertices.len() as u32;
        mesh.vertices.push(Vertex {
            pos: cap_c,
            uv: egui::epaint::WHITE_UV,
            color: col,
        });
        for k in 0..=cap_steps {
            let phi = -FRAC_PI_2 + std::f32::consts::PI * (k as f32 / cap_steps as f32);
            let dir = u_rad * phi.sin() + u_out * phi.cos();
            mesh.vertices.push(Vertex {
                pos: cap_c + dir * r_solid,
                uv: egui::epaint::WHITE_UV,
                color: col,
            });
            mesh.vertices.push(Vertex {
                pos: cap_c + dir * r_feath,
                uv: egui::epaint::WHITE_UV,
                color: Color32::TRANSPARENT,
            });
        }
        for k in 0..cap_steps as u32 {
            let s0 = c_idx + 1 + k * 2;
            let f0 = s0 + 1;
            let s1 = s0 + 2;
            let f1 = s0 + 3;
            mesh.indices.extend_from_slice(&[c_idx, s0, s1, s0, f0, s1, f0, f1, s1]);
        }
    };
    add_cap(&mut mesh, from_deg, s_dir, col_from);
    add_cap(&mut mesh, to_deg, -s_dir, col_to);

    painter.add(Shape::mesh(mesh));
}

fn paint_oklch_pie_wedge(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    from_deg: f32,
    to_deg: f32,
    fill_at_deg: impl Fn(f32) -> Color32,
) {
    let span = (to_deg - from_deg).abs();
    if span < 0.05 || radius <= 0.5 {
        return;
    }
    let steps = ((span / 2.0).ceil() as usize).clamp(1, 180);
    let mut mesh = Mesh::default();
    let mid_deg = from_deg + (to_deg - from_deg) * 0.5;
    let center_col = fill_at_deg(mid_deg);
    mesh.vertices.push(Vertex { pos: center, uv: egui::epaint::WHITE_UV, color: center_col });
    for i in 0..=steps {
        let deg = from_deg + (to_deg - from_deg) * (i as f32 / steps as f32);
        mesh.vertices.push(Vertex {
            pos: polar_point(center, radius, deg),
            uv: egui::epaint::WHITE_UV,
            color: fill_at_deg(deg),
        });
    }
    for i in 0..steps as u32 {
        mesh.indices.extend_from_slice(&[0, 1 + i, 2 + i]);
    }
    painter.add(Shape::mesh(mesh));
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum WheelDragZone {
    Puck,
    Saturation,
    Lightness,
    #[default]
    Ignored,
}

#[derive(Clone, Copy, Debug, Default)]
struct WheelDragState {
    zone: WheelDragZone,
    origin_pos: Pos2,
    last_pos: Pos2,
    last_angle: f32,
    puck_vec: [f32; 2],
    puck_offset: [f32; 2],
    use_puck_offset: bool,
    arc_val_offset: f32,
    use_arc_offset: bool,
    was_fine: bool,
    has_moved: bool,
}

const WHEEL_SAT_CENTRE: f32 = 180.0;
const WHEEL_LIT_CENTRE: f32 = 0.0;
const WHEEL_ARC_HALF_SPAN: f32 = 60.0;
const WHEEL_NUDGE_IDLE_SECS: f64 = 0.40;

/// Returns the last painted square `Rect` of a `color_balance_wheel` identified by `id_salt`
/// (stored per-frame in `egui::Context` temp data for exact layout & hit-test verification).
pub fn last_color_wheel_rect(ctx: &egui::Context, id_salt: &str) -> Option<Rect> {
    ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique(("cb_wheel_rect", id_salt))))
}

/// Interactive Capture One / macOS Mirume perceptual OKLCh Color Balance wheel (`ColorControls.swift:150` parity):
/// - Direct self-contained `(diameter, title_h + diameter)` allocation so `3-Way` pyramid centering and
///   single-zone centering align dead-center at every inspector width (`264..=400 pt`).
/// - Math-standard `+Y = UP` polar coordinate mapping (`dy = center.y - pos.y`).
/// - Sub-pixel anti-aliased OKLCh outer hue ring (`L = 0.75, C = 0.15`, `0.70..0.80 * h`) + crisp dark
///   neutral grading disc (`white: 0.11`, `0.67 * h`) with subtle crosshair guides and translucent-at-rest puck.
/// - Sub-pixel anti-aliased round-capped Saturation (left) & Lightness (right) gradient arcs (`±60°` at `0.92 * h`).
/// - Priority handle hit-testing at `press_origin()`, zero-jump puck grab & mid-drag `⌥` (`0.1×` trackball)
///   re-anchoring, `⌥`-scroll wheel fine nudging, and double-click zone reset.
pub fn color_balance_wheel(
    ui: &mut Ui,
    p: &Palette,
    id_salt: &str,
    title: Option<&str>,
    zone: &mut ColorBalanceZone,
    diameter: f32,
) -> (bool, bool) {
    let mut changed = false;
    let mut committed = false;

    let title_h = if title.is_some() { 16.0 } else { 0.0 };
    let (outer_rect, _) = ui.allocate_exact_size(Vec2::new(diameter, title_h + diameter), Sense::hover());
    let rect = Rect::from_min_size(
        Pos2::new(outer_rect.left(), outer_rect.top() + title_h),
        Vec2::splat(diameter),
    );
    let wheel_id = ui.make_persistent_id(id_salt);
    let drag_key = wheel_id.with("wheel_drag");
    let nudge_key = wheel_id.with("wheel_nudge_at");
    let resp = ui.interact(rect, wheel_id, Sense::click_and_drag());

    ui.ctx()
        .data_mut(|d| d.insert_temp(egui::Id::unique(("cb_wheel_rect", id_salt)), rect));

    let center = rect.center();
    let h = diameter * 0.5;
    let ring_outer = h * 0.80;
    let ring_inner = h * 0.70;
    let disc = (h * 0.67).max(12.0);
    let arc_r = h * 0.92;
    let arc_w = (diameter * 0.038).clamp(3.6, 5.0);
    let handle_r = (diameter * 0.034).clamp(3.6, 4.5);
    let puck_r = (diameter * 0.045).clamp(4.8, 6.0);
    let scale = 100.0 / WHEEL_ARC_HALF_SPAN;

    let cur_sat_deg = WHEEL_SAT_CENTRE - ((zone.saturation as f32).clamp(-100.0, 100.0) / 100.0) * WHEEL_ARC_HALF_SPAN;
    let cur_lit_deg = WHEEL_LIT_CENTRE + ((zone.lightness as f32).clamp(-100.0, 100.0) / 100.0) * WHEEL_ARC_HALF_SPAN;
    let sat_handle_pos = polar_point(center, arc_r, cur_sat_deg);
    let lit_handle_pos = polar_point(center, arc_r, cur_lit_deg);
    let cur_puck_px = ((zone.amount as f32) / 100.0).clamp(0.0, 1.0) * disc;
    let cur_puck_pos = polar_point(center, cur_puck_px, zone.hue as f32);

    let classify_zone = |pos: Pos2| -> WheelDragZone {
        // Direct arc-handle hit priority so grabbing the inner edge of a Saturation or Lightness handle
        // on compact 3-Way wheels never misclassifies as a Puck drag.
        let handle_hit = handle_r + 5.0;
        if pos.distance(sat_handle_pos) <= handle_hit {
            return WheelDragZone::Saturation;
        }
        if pos.distance(lit_handle_pos) <= handle_hit {
            return WheelDragZone::Lightness;
        }
        let (r, deg) = polar_of(pos, center);
        let split_r = (ring_outer + (arc_r - arc_w * 0.5)) * 0.5;
        if r <= split_r {
            WheelDragZone::Puck
        } else if r <= h * 1.12 {
            let margin = WHEEL_ARC_HALF_SPAN + 12.0;
            if polar_difference(deg, WHEEL_SAT_CENTRE).abs() <= margin {
                WheelDragZone::Saturation
            } else if polar_difference(deg, WHEEL_LIT_CENTRE).abs() <= margin {
                WheelDragZone::Lightness
            } else {
                WheelDragZone::Ignored
            }
        } else {
            WheelDragZone::Ignored
        }
    };

    let mut active: Option<WheelDragState> = ui.ctx().data(|d| d.get_temp(drag_key));

    // Coalesced `⌥`-scroll wheel nudge commit check (400 ms idle, matching `edit_slider_v2`).
    let now_secs = ui.input(|i| i.time);
    if let Some(last_nudge_t) = ui.ctx().data(|d| d.get_temp::<f64>(nudge_key)) {
        if now_secs - last_nudge_t >= WHEEL_NUDGE_IDLE_SECS {
            committed = true;
            ui.ctx().data_mut(|d| d.remove_temp::<f64>(nudge_key));
        } else {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(120));
        }
    }

    if resp.double_clicked()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        ui.ctx().data_mut(|d| d.remove_temp::<f64>(nudge_key));
        match classify_zone(pos) {
            WheelDragZone::Puck => {
                zone.amount = 0.0;
                changed = true;
                committed = true;
            }
            WheelDragZone::Saturation => {
                zone.saturation = 0.0;
                changed = true;
                committed = true;
            }
            WheelDragZone::Lightness => {
                zone.lightness = 0.0;
                changed = true;
                committed = true;
            }
            WheelDragZone::Ignored => {}
        }
        active = None;
        ui.ctx().data_mut(|d| d.remove_temp::<WheelDragState>(drag_key));
    } else if resp.drag_started()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        ui.ctx().data_mut(|d| d.remove_temp::<f64>(nudge_key));
        // Classify at the true mouse-down `press_origin()` (before egui's drag threshold movement)
        // so dragging inward from a peripheral arc never hijacks the color puck.
        let origin = ui
            .input(|i| i.pointer.press_origin())
            .filter(|o| rect.expand(12.0).contains(*o))
            .unwrap_or(pos);
        let wz = classify_zone(origin);
        let (_, origin_deg) = polar_of(origin, center);
        let rad = (zone.hue as f32).to_radians();
        let mag = ((zone.amount as f32) / 100.0).clamp(0.0, 1.0);
        let puck_vec = [mag * rad.cos(), mag * rad.sin()];
        let origin_unit = [(origin.x - center.x) / disc, (center.y - origin.y) / disc];
        let grabbed_puck = origin.distance(cur_puck_pos) <= puck_r + 2.5;
        let puck_offset = if grabbed_puck {
            [puck_vec[0] - origin_unit[0], puck_vec[1] - origin_unit[1]]
        } else {
            [0.0, 0.0]
        };
        let grabbed_handle = match wz {
            WheelDragZone::Saturation => origin.distance(sat_handle_pos) <= handle_r + 6.0,
            WheelDragZone::Lightness => origin.distance(lit_handle_pos) <= handle_r + 6.0,
            _ => false,
        };
        let raw_arc_val = match wz {
            WheelDragZone::Saturation => -polar_difference(origin_deg, WHEEL_SAT_CENTRE) * scale,
            WheelDragZone::Lightness => polar_difference(origin_deg, WHEEL_LIT_CENTRE) * scale,
            _ => 0.0,
        };
        let cur_arc_val = match wz {
            WheelDragZone::Saturation => zone.saturation as f32,
            WheelDragZone::Lightness => zone.lightness as f32,
            _ => 0.0,
        };
        let fine = ui.input(|i| i.modifiers.alt);
        let st_drag = WheelDragState {
            zone: wz,
            origin_pos: origin,
            last_pos: origin,
            last_angle: origin_deg,
            puck_vec,
            puck_offset,
            use_puck_offset: grabbed_puck,
            arc_val_offset: if grabbed_handle { cur_arc_val - raw_arc_val } else { 0.0 },
            use_arc_offset: grabbed_handle,
            was_fine: fine,
            has_moved: false,
        };
        active = Some(st_drag);
        ui.ctx().data_mut(|d| d.insert_temp(drag_key, st_drag));
    }

    if (resp.dragged() || resp.drag_stopped())
        && let Some(mut st_drag) = active
        && st_drag.zone != WheelDragZone::Ignored
        && let Some(pos) = resp.interact_pointer_pos()
    {
        if !st_drag.has_moved && pos.distance(st_drag.origin_pos) > 1.5 {
            st_drag.has_moved = true;
        }
        if st_drag.has_moved {
            let fine = ui.input(|i| i.modifiers.alt);
            let (_, angle) = polar_of(pos, center);
            let step = polar_difference(angle, st_drag.last_angle);

            // Smooth mid-drag re-anchoring if `⌥` is released before the mouse button, so the puck or arc
            // never snaps violently to the drifted cursor location.
            if st_drag.was_fine && !fine {
                let cursor_unit = [(pos.x - center.x) / disc, (center.y - pos.y) / disc];
                st_drag.puck_offset = [
                    st_drag.puck_vec[0] - cursor_unit[0],
                    st_drag.puck_vec[1] - cursor_unit[1],
                ];
                st_drag.use_puck_offset = true;
                let raw_arc = match st_drag.zone {
                    WheelDragZone::Saturation => -polar_difference(angle, WHEEL_SAT_CENTRE) * scale,
                    WheelDragZone::Lightness => polar_difference(angle, WHEEL_LIT_CENTRE) * scale,
                    _ => 0.0,
                };
                let cur_arc = match st_drag.zone {
                    WheelDragZone::Saturation => zone.saturation as f32,
                    WheelDragZone::Lightness => zone.lightness as f32,
                    _ => 0.0,
                };
                st_drag.arc_val_offset = cur_arc - raw_arc;
                st_drag.use_arc_offset = true;
            }

            match st_drag.zone {
                WheelDragZone::Puck => {
                    if fine {
                        st_drag.puck_vec[0] += ((pos.x - st_drag.last_pos.x) / disc) * 0.1;
                        st_drag.puck_vec[1] += ((st_drag.last_pos.y - pos.y) / disc) * 0.1;
                    } else if st_drag.use_puck_offset {
                        st_drag.puck_vec[0] = (pos.x - center.x) / disc + st_drag.puck_offset[0];
                        st_drag.puck_vec[1] = (center.y - pos.y) / disc + st_drag.puck_offset[1];
                    } else {
                        st_drag.puck_vec[0] = (pos.x - center.x) / disc;
                        st_drag.puck_vec[1] = (center.y - pos.y) / disc;
                    }
                    let len = st_drag.puck_vec[0].hypot(st_drag.puck_vec[1]);
                    if len > 1.0 {
                        st_drag.puck_vec[0] /= len;
                        st_drag.puck_vec[1] /= len;
                    }
                    let clamped = len.min(1.0);
                    // Passing straight through neutral keeps the last hue angle (`ColorControls.swift:340`).
                    if clamped > 1e-4 {
                        let mut deg = st_drag.puck_vec[1].atan2(st_drag.puck_vec[0]).to_degrees().rem_euclid(360.0);
                        if deg >= 360.0 {
                            deg = 0.0;
                        }
                        zone.hue = f64::from(deg);
                    }
                    zone.amount = f64::from(clamped * 100.0);
                    changed = true;
                }
                WheelDragZone::Saturation => {
                    let raw = -polar_difference(angle, WHEEL_SAT_CENTRE) * scale;
                    let next_sat = if fine {
                        (zone.saturation as f32) - step * scale * 0.1
                    } else if st_drag.use_arc_offset {
                        raw + st_drag.arc_val_offset
                    } else {
                        raw
                    };
                    zone.saturation = f64::from(next_sat.clamp(-100.0, 100.0));
                    changed = true;
                }
                WheelDragZone::Lightness => {
                    let raw = polar_difference(angle, WHEEL_LIT_CENTRE) * scale;
                    let next_lit = if fine {
                        (zone.lightness as f32) + step * scale * 0.1
                    } else if st_drag.use_arc_offset {
                        raw + st_drag.arc_val_offset
                    } else {
                        raw
                    };
                    zone.lightness = f64::from(next_lit.clamp(-100.0, 100.0));
                    changed = true;
                }
                WheelDragZone::Ignored => {}
            }
            st_drag.last_pos = pos;
            st_drag.last_angle = angle;
            st_drag.was_fine = fine;
        }
        active = Some(st_drag);
        ui.ctx().data_mut(|d| d.insert_temp(drag_key, st_drag));
    }

    if resp.drag_stopped() {
        if active.is_some_and(|s| s.has_moved && s.zone != WheelDragZone::Ignored) {
            committed = true;
        }
        active = None;
        ui.ctx().data_mut(|d| d.remove_temp::<WheelDragState>(drag_key));
    }

    // `⌥`-scroll wheel fine nudging on whichever wheel zone is hovered (`0.5` per notch).
    let hover_pos = ui.input(|i| i.pointer.hover_pos());
    let hovered_zone = if resp.hovered() {
        hover_pos.map_or(WheelDragZone::Ignored, classify_zone)
    } else {
        WheelDragZone::Ignored
    };

    if active.is_none() && hovered_zone != WheelDragZone::Ignored && ui.input(|i| i.modifiers.alt) {
        let mut scroll_y = 0.0_f32;
        ui.ctx().input_mut(|i| {
            let dy = i.smooth_scroll_delta.y;
            if dy.abs() > 0.01 {
                scroll_y = dy;
                i.smooth_scroll_delta.y = 0.0;
            }
        });
        if scroll_y.abs() > 0.01 {
            let notches = (scroll_y / 12.0).clamp(-4.0, 4.0);
            let step_val = f64::from(if notches.abs() < 0.35 {
                scroll_y.signum() * 0.5
            } else {
                notches * 1.0
            });
            match hovered_zone {
                WheelDragZone::Puck => {
                    zone.amount = (zone.amount + step_val).clamp(0.0, 100.0);
                }
                WheelDragZone::Saturation => {
                    zone.saturation = (zone.saturation + step_val).clamp(-100.0, 100.0);
                }
                WheelDragZone::Lightness => {
                    zone.lightness = (zone.lightness + step_val).clamp(-100.0, 100.0);
                }
                WheelDragZone::Ignored => {}
            }
            changed = true;
            ui.ctx().data_mut(|d| d.insert_temp(nudge_key, now_secs));
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(120));
        }
    }

    if active.is_some_and(|s| s.zone != WheelDragZone::Ignored) {
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    } else if hovered_zone != WheelDragZone::Ignored {
        ui.ctx().set_cursor_icon(CursorIcon::Grab);
    }

    if active.is_none() && hovered_zone != WheelDragZone::Ignored {
        let tip = format!(
            "Hue {:.0}° · Amount {:.0}%\nSaturation {:+.0} · Lightness {:+.0}\nDouble-click to reset · Hold ⌥ for fine control",
            zone.hue, zone.amount, zone.saturation, zone.lightness
        );
        let _ = resp.clone().on_hover_text(tip);
    }

    if ui.is_rect_visible(outer_rect) {
        let painter = ui.painter();
        let aa = 1.0 / ui.ctx().pixels_per_point().max(1.0);

        if let Some(t) = title {
            painter.text(
                Pos2::new(outer_rect.center().x, outer_rect.top() + title_h * 0.5 - 0.5),
                Align2::CENTER_CENTER,
                t,
                FontId::new(11.0, FontFamily::Proportional),
                p.secondary,
            );
        }

        // 1. Sub-pixel anti-aliased OKLCh outer hue ring (`L = 0.75, C = 0.15`, `ColorControls.swift:230-235`)
        paint_oklch_ring(painter, center, ring_inner, ring_outer, 0.75, 0.15, 255, aa);

        // 2. Crisp dark neutral disc (`Color(white: 0.11)` = gray 28) + subtle rim & crosshairs (`ColorControls.swift:237-246`)
        painter.circle_filled(center, disc, Color32::from_gray(28));
        let guide_s = Stroke::new(1.0, Color32::from_white_alpha(18));
        let g_len = (disc - 0.5).max(1.0);
        painter.line_segment(
            [Pos2::new(center.x - g_len, center.y), Pos2::new(center.x + g_len, center.y)],
            guide_s,
        );
        painter.line_segment(
            [Pos2::new(center.x, center.y - g_len), Pos2::new(center.x, center.y + g_len)],
            guide_s,
        );
        painter.circle_stroke(center, disc, Stroke::new(1.0, Color32::from_white_alpha(21)));

        // 3. Sub-pixel anti-aliased round-capped Saturation (left) & Lightness (right) gradient arcs (`ColorControls.swift:259-293`)
        let draw_value_arc = |centre_deg: f32, reversed: bool, val: f64, col_lo: Color32, col_hi: Color32, is_hot: bool| {
            let neg_deg = if reversed {
                centre_deg + WHEEL_ARC_HALF_SPAN
            } else {
                centre_deg - WHEEL_ARC_HALF_SPAN
            };
            let pos_deg = if reversed {
                centre_deg - WHEEL_ARC_HALF_SPAN
            } else {
                centre_deg + WHEEL_ARC_HALF_SPAN
            };
            paint_aa_value_arc(painter, center, arc_r, neg_deg, pos_deg, arc_w, col_lo, col_hi, aa);

            // Zero centre tick (`r - 5.5` to `r + 5.5`): crisp dark ink in Light mode, luminous tick in Dark mode.
            let tick_half = (arc_w * 0.5 + 2.8).min(6.0);
            let zero_tick_color = if p.dark {
                Color32::from_white_alpha(118)
            } else {
                p.secondary
            };
            painter.line_segment(
                [
                    polar_point(center, arc_r - tick_half, centre_deg),
                    polar_point(center, arc_r + tick_half, centre_deg),
                ],
                Stroke::new(1.0, zero_tick_color),
            );

            // Draggable circular arc handle
            let sign = if reversed { -1.0 } else { 1.0 };
            let h_deg = centre_deg + sign * ((val as f32).clamp(-100.0, 100.0) / 100.0) * WHEEL_ARC_HALF_SPAN;
            let hp = polar_point(center, arc_r, h_deg);
            let hr = if is_hot { handle_r + 0.45 } else { handle_r };
            painter.circle_filled(hp, hr, Color32::WHITE);
            painter.circle_stroke(hp, hr, Stroke::new(1.0, Color32::from_black_alpha(158)));
        };

        let sat_active = active.is_some_and(|s| s.zone == WheelDragZone::Saturation)
            || hovered_zone == WheelDragZone::Saturation;
        let lit_active = active.is_some_and(|s| s.zone == WheelDragZone::Lightness)
            || hovered_zone == WheelDragZone::Lightness;
        let sat_hi = if zone.amount > 1.0 {
            oklch_to_srgb(0.68, 0.20, zone.hue as f32)
        } else {
            oklch_to_srgb(0.65, 0.22, 25.0)
        };
        draw_value_arc(
            WHEEL_SAT_CENTRE,
            true,
            zone.saturation,
            Color32::from_gray(128),
            sat_hi,
            sat_active,
        );
        draw_value_arc(
            WHEEL_LIT_CENTRE,
            false,
            zone.lightness,
            Color32::from_gray(31),
            Color32::from_gray(242),
            lit_active,
        );

        // 4. Radial tether + Active OKLCh Puck (`ColorControls.swift:247-258`)
        let r_px = ((zone.amount as f32) / 100.0).clamp(0.0, 1.0) * disc;
        let puck = polar_point(center, r_px, zone.hue as f32);
        if r_px > 1.0 {
            painter.line_segment([center, puck], Stroke::new(1.0, Color32::from_white_alpha(64)));
        }
        let puck_hot = active.is_some_and(|s| s.zone == WheelDragZone::Puck) || hovered_zone == WheelDragZone::Puck;
        let pr = if puck_hot { puck_r + 0.4 } else { puck_r };
        let puck_tint = oklch_to_srgb(0.75, 0.15, zone.hue as f32);
        let puck_fill = if r_px > 1.0 {
            puck_tint
        } else {
            lerp_color(Color32::from_gray(28), puck_tint, 0.40)
        };
        painter.circle_filled(puck, pr, puck_fill);
        painter.circle_stroke(puck, pr + 0.9, Stroke::new(1.0, Color32::from_black_alpha(180)));
        painter.circle_stroke(puck, pr, Stroke::new(1.5, Color32::WHITE));
    }

    (changed, committed)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum HueRangeZone {
    Rotate,
    Width,
    Smoothness,
    #[default]
    Ignored,
}

#[derive(Clone, Copy, Debug, Default)]
struct HueRangeDragState {
    zone: HueRangeZone,
    start_pos: Pos2,
    last_angle: f32,
    last_distance: f32,
    offset: f32,
    has_moved: bool,
}

/// Interactive `HueRangeEditor` pie-wedge OKLCh wheel matching Swift `HueRangeEditor` (`ColorControls.swift:385`):
/// - Visualizes center hue wedge + 10-step feather falloff arcs on the OKLCh ring + sibling range outlines
/// - Drag center dot or wedge interior to rotate `hue`, radial boundary lines to widen/narrow `width` (`4..=180°`),
///   or outer ring feather ticks to adjust `smoothness` (`0..=100`), with `⌥` `0.1×` fine drag and double-click reset.
#[allow(clippy::too_many_arguments)]
pub(super) fn show_hue_range_wheel(
    ui: &mut Ui,
    _p: &Palette,
    id_salt: &str,
    hue: &mut f64,
    width: &mut f64,
    smoothness: &mut f64,
    default_width: f64,
    default_smoothness: f64,
    others: &[(f64, f64)],
    diameter: f32,
) -> (bool, bool) {
    let mut changed = false;
    let mut committed = false;

    let (rect, _) = ui.allocate_exact_size(Vec2::splat(diameter), Sense::hover());
    let id = ui.make_persistent_id(id_salt);
    let drag_key = id.with("hue_range_drag");
    let resp = ui.interact(rect, id, Sense::click_and_drag());

    let center = rect.center();
    let h = diameter * 0.5;
    let ring_outer = h * 0.96;
    let ring_inner = h * 0.80;
    let inner = (ring_inner - 2.0).max(12.0);
    let handle_inner = ring_outer * 0.35;

    let feather_deg = |w_val: f64, s_val: f64| -> f32 {
        let w = (w_val as f32).clamp(4.0, 180.0);
        let s = (s_val as f32).clamp(0.0, 100.0);
        (w * s / 100.0).min((360.0 - w) * 0.5)
    };

    let classify = |pos: Pos2, cur_h: f64, cur_w: f64, cur_s: f64| -> (HueRangeZone, f32, f32) {
        let (r, a) = polar_of(pos, center);
        let h_f = (cur_h as f32).rem_euclid(360.0);
        let dist = polar_difference(a, h_f).abs();
        let half = (cur_w as f32).clamp(4.0, 180.0) * 0.5;
        let fth = feather_deg(cur_w, cur_s);
        let dot = polar_point(center, inner * 0.82, h_f);
        if pos.distance(dot) < 9.5 {
            return (HueRangeZone::Rotate, a, dist);
        }
        if r >= ring_inner * 0.94 && r <= ring_outer * 1.06 && (dist - (half + fth)).abs() < 6.5 {
            return (HueRangeZone::Smoothness, a, dist);
        }
        if r >= handle_inner && r < ring_inner * 0.96 && (dist - half).abs() < 7.0 {
            return (HueRangeZone::Width, a, dist);
        }
        if r <= ring_outer * 1.03 {
            return (HueRangeZone::Rotate, a, dist);
        }
        (HueRangeZone::Ignored, a, dist)
    };

    let mut active: Option<HueRangeDragState> = ui.ctx().data(|d| d.get_temp(drag_key));

    if resp.double_clicked()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let (z, _, _) = classify(pos, *hue, *width, *smoothness);
        if z != HueRangeZone::Ignored {
            *width = default_width;
            *smoothness = default_smoothness;
            changed = true;
            committed = true;
        }
        active = None;
        ui.ctx().data_mut(|d| d.remove_temp::<HueRangeDragState>(drag_key));
    } else if resp.drag_started()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let origin = ui
            .input(|i| i.pointer.press_origin())
            .filter(|o| rect.expand(12.0).contains(*o))
            .unwrap_or(pos);
        let (z, a, dist) = classify(origin, *hue, *width, *smoothness);
        let half = (*width as f32).clamp(4.0, 180.0) * 0.5;
        let inside = dist <= half;
        let offset = if inside { polar_difference(*hue as f32, a) } else { 0.0 };
        let st_drag = HueRangeDragState {
            zone: z,
            start_pos: origin,
            last_angle: a,
            last_distance: dist,
            offset,
            has_moved: false,
        };
        active = Some(st_drag);
        ui.ctx().data_mut(|d| d.insert_temp(drag_key, st_drag));
    }

    if (resp.dragged() || resp.drag_stopped())
        && let Some(mut st_drag) = active
        && st_drag.zone != HueRangeZone::Ignored
        && let Some(pos) = resp.interact_pointer_pos()
    {
        if !st_drag.has_moved && pos.distance(st_drag.start_pos) > 1.5 {
            st_drag.has_moved = true;
        }
        if st_drag.has_moved {
            let fine = ui.input(|i| i.modifiers.alt);
            let (_, angle) = polar_of(pos, center);
            let dist = polar_difference(angle, *hue as f32).abs();
            match st_drag.zone {
                HueRangeZone::Rotate => {
                    let next_h = if fine {
                        (*hue as f32) + polar_difference(angle, st_drag.last_angle) * 0.1
                    } else {
                        angle + st_drag.offset
                    };
                    *hue = f64::from(next_h.rem_euclid(360.0));
                    changed = true;
                }
                HueRangeZone::Width => {
                    let next_w = if fine {
                        (*width as f32) + (dist - st_drag.last_distance) * 2.0 * 0.1
                    } else {
                        dist * 2.0
                    };
                    *width = f64::from(next_w.clamp(4.0, 180.0));
                    changed = true;
                }
                HueRangeZone::Smoothness => {
                    let w = (*width as f32).clamp(4.0, 180.0);
                    let delta_s = ((dist - st_drag.last_distance) / w) * 100.0;
                    let next_s = if fine {
                        (*smoothness as f32) + delta_s * 0.1
                    } else {
                        ((dist - w * 0.5) / w) * 100.0
                    };
                    *smoothness = f64::from(next_s.clamp(0.0, 100.0));
                    changed = true;
                }
                HueRangeZone::Ignored => {}
            }
            st_drag.last_angle = angle;
            st_drag.last_distance = polar_difference(angle, *hue as f32).abs();
        }
        active = Some(st_drag);
        ui.ctx().data_mut(|d| d.insert_temp(drag_key, st_drag));
    }

    if resp.drag_stopped() {
        if active.is_some_and(|s| s.has_moved && s.zone != HueRangeZone::Ignored) {
            committed = true;
        }
        active = None;
        ui.ctx().data_mut(|d| d.remove_temp::<HueRangeDragState>(drag_key));
    }

    let hovered_zone = if resp.hovered() {
        ui.input(|i| i.pointer.hover_pos())
            .map_or(HueRangeZone::Ignored, |pos| classify(pos, *hue, *width, *smoothness).0)
    } else {
        HueRangeZone::Ignored
    };
    if active.is_some_and(|s| s.zone != HueRangeZone::Ignored) {
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    } else if hovered_zone != HueRangeZone::Ignored {
        ui.ctx().set_cursor_icon(CursorIcon::Grab);
    }

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let aa = 1.0 / ui.ctx().pixels_per_point().max(1.0);
        let centre = (*hue as f32).rem_euclid(360.0);
        let w = (*width as f32).clamp(4.0, 180.0);
        let half = w * 0.5;
        let fth = feather_deg(*width, *smoothness);

        // 1. Sub-pixel anti-aliased outer OKLCh hue ring
        paint_oklch_ring(painter, center, ring_inner, ring_outer, 0.75, 0.15, 255, aa);

        // 2. Dark inner backdrop disc (`Color(white: 0.11)` = gray 28)
        painter.circle_filled(center, inner, Color32::from_gray(28));
        painter.circle_stroke(center, inner, Stroke::new(1.0, Color32::from_white_alpha(21)));

        // 3. Faint outlines for other ranges (radial edges + outer arc, `ColorControls.swift:479-482`)
        let ghost_stroke = Stroke::new(1.0, Color32::from_white_alpha(56));
        for &(oh, ow) in others {
            let oc = (oh as f32).rem_euclid(360.0);
            let ohalf = (ow as f32).clamp(4.0, 180.0) * 0.5;
            let from_deg = oc - ohalf;
            let to_deg = oc + ohalf;
            painter.line_segment(
                [polar_point(center, handle_inner, from_deg), polar_point(center, inner, from_deg)],
                ghost_stroke,
            );
            painter.line_segment(
                [polar_point(center, handle_inner, to_deg), polar_point(center, inner, to_deg)],
                ghost_stroke,
            );
            let arc_steps = (((to_deg - from_deg).abs() / 3.0).ceil() as usize).clamp(2, 120);
            let arc_pts: Vec<Pos2> = (0..=arc_steps)
                .map(|k| polar_point(center, inner, from_deg + (to_deg - from_deg) * (k as f32 / arc_steps as f32)))
                .collect();
            painter.add(Shape::Path(PathShape::line(arc_pts, ghost_stroke)));
        }

        // 4. Feathered falloff wedges (10 slices per side)
        if fth > 0.2 {
            let slices = 10usize;
            let each = fth / slices as f32;
            for i in 0..slices {
                let alpha = ((1.0 - (i as f32 + 0.5) / slices as f32) * 96.0).round().clamp(4.0, 120.0) as u8;
                let near = i as f32 * each;
                paint_oklch_pie_wedge(
                    painter,
                    center,
                    inner,
                    centre + half + near,
                    centre + half + near + each,
                    |deg| oklch_to_srgb_alpha(0.72, 0.14, deg, alpha),
                );
                paint_oklch_pie_wedge(
                    painter,
                    center,
                    inner,
                    centre - half - near - each,
                    centre - half - near,
                    |deg| oklch_to_srgb_alpha(0.72, 0.14, deg, alpha),
                );
            }
        }

        // 5. Core hue pie wedge
        paint_oklch_pie_wedge(painter, center, inner, centre - half, centre + half, |deg| {
            oklch_to_srgb_alpha(0.75, 0.15, deg, 132)
        });

        // 6. Core boundary lines, outer ring feather ticks, and center rotation dot
        for sign in [-1.0f32, 1.0] {
            let edge = centre + sign * half;
            painter.line_segment(
                [polar_point(center, handle_inner, edge), polar_point(center, inner, edge)],
                Stroke::new(1.6, Color32::from_white_alpha(230)),
            );
            let tick = centre + sign * (half + fth);
            painter.line_segment(
                [polar_point(center, ring_inner, tick), polar_point(center, ring_outer, tick)],
                Stroke::new(3.6, Color32::from_black_alpha(180)),
            );
            painter.line_segment(
                [polar_point(center, ring_inner, tick), polar_point(center, ring_outer, tick)],
                Stroke::new(1.8, Color32::WHITE),
            );
        }

        let dot = polar_point(center, inner * 0.82, centre);
        painter.circle_filled(dot, 4.2, Color32::WHITE);
        painter.circle_stroke(dot, 4.2, Stroke::new(1.1, Color32::from_black_alpha(170)));
    }

    (changed, committed)
}

