//! Refined macOS photography UI widgets: chrome buttons, floating segmented
//! pills, sidebar rows, Capture One–style precision sliders, collapsible
//! sections, RGB+Luma histogram, filter chips, star rating bar, and colour
//! label picker.

use std::collections::hash_map::DefaultHasher;
use std::f32::consts::FRAC_PI_2;
use std::hash::{Hash, Hasher};
use std::ops::RangeInclusive;
use std::time::{Duration, Instant};

use egui::epaint::{Mesh, PathShape, Vertex};
use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    Align, Align2, Color32, CornerRadius, FontFamily, FontId, Key, Layout, Margin, Pos2, Rect, Response, Sense, Shape,
    Stroke, StrokeKind, Ui, UiBuilder, Vec2,
};
use mirume_develop::Histogram;
use mirume_gpu::liquid_glass::GlassPrimitive;

use crate::icons::{self, Icon};
use crate::state::Output;
use crate::theme::{Palette, color_label_rgb, semibold};

fn hash_salt(id: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    id.hash(&mut h);
    h.finish()
}

/// Linearly blends two premultiplied egui colours with `t` clamped to `0.0..=1.0`.
fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |u: u8, v: u8| -> u8 { (f32::from(u) + (f32::from(v) - f32::from(u)) * t).round().clamp(0.0, 255.0) as u8 };
    Color32::from_rgba_premultiplied(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()), mix(a.a(), b.a()))
}

/// Paints a crisp 2-segment disclosure chevron rotated by `angle` radians
/// (`0.0` = pointing right, `FRAC_PI_2` = pointing down).
fn paint_rotated_chevron(
    painter: &egui::Painter,
    center: Pos2,
    angle: f32,
    half_w: f32,
    half_h: f32,
    color: Color32,
) {
    let (s, c) = angle.sin_cos();
    let rot = |dx: f32, dy: f32| -> Pos2 {
        Pos2::new(center.x + dx * c - dy * s, center.y + dx * s + dy * c)
    };
    let pts = vec![rot(-half_w, -half_h), rot(half_w, 0.0), rot(-half_w, half_h)];
    painter.add(Shape::Path(PathShape::line(pts, Stroke::new(1.35, color))));
}

/// A 28×22 subtle rounded macOS corner chrome button with vector iconography.
pub fn chrome_icon_button(ui: &mut Ui, p: &Palette, icon: Icon, active: bool, tooltip: &str) -> Response {
    let size = Vec2::new(28.0, 22.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let pressed = resp.is_pointer_button_down_on();
        let reduce_motion = crate::theme::is_reduce_motion(ui.ctx());
        let hov_t = crate::theme::anim_bool(ui.ctx(), resp.id.with("hov"), hovered, 0.10, reduce_motion);
        let act_t = crate::theme::anim_bool(ui.ctx(), resp.id.with("act"), active, 0.14, reduce_motion);

        let inactive_bg = if pressed {
            if p.dark { Color32::from_white_alpha(24) } else { Color32::from_black_alpha(20) }
        } else {
            lerp_color(Color32::TRANSPARENT, p.hover, hov_t)
        };
        let active_rest = p.accent.gamma_multiply(if p.dark { 0.20 } else { 0.13 });
        let active_hov = p.accent.gamma_multiply(if p.dark { 0.26 } else { 0.18 });
        let active_bg = if pressed {
            p.accent.gamma_multiply(if p.dark { 0.32 } else { 0.22 })
        } else {
            lerp_color(active_rest, active_hov, hov_t)
        };
        let bg = lerp_color(inactive_bg, active_bg, act_t);

        let radius = CornerRadius::same(6);
        if bg.a() > 0 {
            ui.painter().rect_filled(rect, radius, bg);
        }
        if act_t > 0.01 {
            let stroke_color = lerp_color(
                Color32::TRANSPARENT,
                p.accent.gamma_multiply(if p.dark { 0.36 } else { 0.28 }),
                act_t,
            );
            ui.painter().rect_stroke(rect, radius, Stroke::new(1.0, stroke_color), StrokeKind::Inside);
        }
        let fg = lerp_color(lerp_color(p.secondary, p.text, hov_t), p.accent, act_t);
        let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(14.0));
        icons::paint(ui.painter(), icon_rect, icon, fg);
    }
    if !tooltip.is_empty() {
        resp = resp.on_hover_text(tooltip);
    }
    resp
}

/// Sleek 24 pt tall pill button for the grid header bar (Rating, Type, Tags, Sort).
pub fn toolbar_pill_button(ui: &mut Ui, p: &Palette, icon: Option<Icon>, label: &str, active: bool) -> Response {
    let font = if active { FontId::new(12.0, semibold()) } else { FontId::new(12.0, FontFamily::Proportional) };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, Color32::PLACEHOLDER);

    let icon_size = 13.0;
    let icon_gap = if icon.is_some() && !label.is_empty() { 5.0 } else { 0.0 };
    let icon_w = if icon.is_some() { icon_size } else { 0.0 };
    let h_pad = 10.0;
    let width = (h_pad * 2.0 + icon_w + icon_gap + galley.size().x).max(28.0);
    let height = 24.0;

    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let pressed = resp.is_pointer_button_down_on();
        let reduce_motion = crate::theme::is_reduce_motion(ui.ctx());
        let hov_t = crate::theme::anim_bool(ui.ctx(), resp.id.with("hov"), hovered, 0.10, reduce_motion);
        let act_t = crate::theme::anim_bool(ui.ctx(), resp.id.with("act"), active, 0.14, reduce_motion);
        let radius = CornerRadius::same(12);

        let rest_fill = if p.dark { Color32::from_white_alpha(14) } else { Color32::from_black_alpha(10) };
        let hover_fill = if p.dark { Color32::from_white_alpha(26) } else { Color32::from_black_alpha(18) };
        let inactive_bg = if pressed { p.pill_active } else { lerp_color(rest_fill, hover_fill, hov_t) };

        let active_rest = p.accent.gamma_multiply(if p.dark { 0.18 } else { 0.12 });
        let active_hov = p.accent.gamma_multiply(if p.dark { 0.25 } else { 0.17 });
        let active_bg = if pressed {
            p.accent.gamma_multiply(if p.dark { 0.30 } else { 0.21 })
        } else {
            lerp_color(active_rest, active_hov, hov_t)
        };
        let bg = lerp_color(inactive_bg, active_bg, act_t);

        let inactive_stroke = lerp_color(
            Color32::TRANSPARENT,
            p.pill_stroke.gamma_multiply(0.70),
            hov_t,
        );
        let active_stroke = p.accent.gamma_multiply(if p.dark { 0.40 } else { 0.30 });
        let stroke_color = lerp_color(inactive_stroke, active_stroke, act_t);

        ui.painter().rect_filled(rect, radius, bg);
        if stroke_color.a() > 0 {
            ui.painter().rect_stroke(rect, radius, Stroke::new(1.0, stroke_color), StrokeKind::Inside);
        }

        let mut x = rect.left() + h_pad;
        if let Some(ic) = icon {
            let fg = lerp_color(lerp_color(p.secondary, p.text, hov_t), p.accent, act_t);
            let icon_rect = Rect::from_center_size(Pos2::new(x + icon_size * 0.5, rect.center().y), Vec2::splat(icon_size));
            icons::paint(ui.painter(), icon_rect, ic, fg);
            x += icon_size + icon_gap;
        }
        if !label.is_empty() {
            let text_color = lerp_color(lerp_color(p.text.gamma_multiply(0.90), p.text, hov_t), p.accent, act_t);
            let text_pos = Pos2::new(x, rect.center().y - galley.size().y * 0.5);
            ui.painter().galley(text_pos, galley, text_color);
        }
    }
    resp
}

/// Floating macOS capsule segmented pill matching Swift Mirume's `ModePill`.
///
/// Renders a translucent capsule with a 1 px rim stroke and a smoothly sliding
/// active segment indicator. Returns `true` when `*current` changes.
pub fn mode_pill<T: Copy + PartialEq>(
    ui: &mut Ui,
    p: &Palette,
    current: &mut T,
    items: &[(T, Icon, &str)],
) -> bool {
    if items.is_empty() {
        return false;
    }

    let outer_pad = 3.0;
    let seg_gap = 2.0;
    let seg_height = 22.0;
    let total_height = seg_height + outer_pad * 2.0;
    let icon_size = 13.0;

    // Measure using semibold width so segment bounds never jitter when switching.
    let mut seg_widths = Vec::with_capacity(items.len());
    let mut galleys = Vec::with_capacity(items.len());
    for &(val, _icon, label) in items {
        if label.is_empty() {
            seg_widths.push(34.0);
            galleys.push(None);
        } else {
            let is_selected = *current == val;
            let measure_w = ui
                .painter()
                .layout_no_wrap(label.to_owned(), FontId::new(12.0, semibold()), Color32::PLACEHOLDER)
                .size()
                .x;
            let font = if is_selected {
                FontId::new(12.0, semibold())
            } else {
                FontId::new(12.0, FontFamily::Proportional)
            };
            let galley = ui.painter().layout_no_wrap(label.to_owned(), font, Color32::PLACEHOLDER);
            let w = 9.0 + icon_size + 5.0 + measure_w + 10.0;
            seg_widths.push(w);
            galleys.push(Some(galley));
        }
    }

    let total_width = outer_pad * 2.0
        + seg_widths.iter().sum::<f32>()
        + seg_gap * (items.len().saturating_sub(1) as f32);

    let (outer_rect, outer_resp) = ui.allocate_exact_size(Vec2::new(total_width, total_height), Sense::hover());
    let pill_id = outer_resp.id;
    let outer_radius = CornerRadius::same((total_height * 0.5).round() as u8);
    let seg_radius = CornerRadius::same((seg_height * 0.5).round() as u8);

    // Precompute segment rects & collect interactions first so clicks update `selected_idx` immediately.
    let mut seg_rects = Vec::with_capacity(items.len());
    let mut hovered_flags = Vec::with_capacity(items.len());
    let mut changed = false;
    let mut x = outer_rect.left() + outer_pad;

    for (idx, (&(val, _icon, _label), &w)) in items.iter().zip(seg_widths.iter()).enumerate() {
        let seg_rect = Rect::from_min_size(Pos2::new(x, outer_rect.top() + outer_pad), Vec2::new(w, seg_height));
        let seg_id = pill_id.with(("mode_pill_seg", idx));
        let resp = ui.interact(seg_rect, seg_id, Sense::click());
        if resp.clicked() && *current != val {
            *current = val;
            changed = true;
        }
        seg_rects.push(seg_rect);
        hovered_flags.push(resp.hovered());
        x += w + seg_gap;
    }

    let selected_idx = items.iter().position(|&(val, _, _)| *current == val).unwrap_or(0);
    let reduce_motion = crate::theme::is_reduce_motion(ui.ctx());
    let slide_pos = if reduce_motion {
        selected_idx as f32
    } else {
        ui.ctx().animate_value_with_time(pill_id.with("slide"), selected_idx as f32, 0.16)
    };

    if ui.is_rect_visible(outer_rect) {
        // 1. Translucent outer capsule
        ui.painter().rect_filled(outer_rect, outer_radius, p.pill_bg);
        ui.painter()
            .rect_stroke(outer_rect, outer_radius, Stroke::new(1.0, p.pill_stroke), StrokeKind::Inside);

        // 2. Smooth hover highlights behind inactive segments
        for (idx, &seg_rect) in seg_rects.iter().enumerate() {
            let is_selected = idx == selected_idx;
            let hov_t = crate::theme::anim_bool(
                ui.ctx(),
                pill_id.with(("mode_pill_hov", idx)),
                hovered_flags[idx] && !is_selected,
                0.10,
                reduce_motion,
            );
            if hov_t > 0.01 {
                let hov_bg = lerp_color(Color32::TRANSPARENT, p.hover, hov_t);
                ui.painter().rect_filled(seg_rect, seg_radius, hov_bg);
            }
        }

        // 3. Sliding active segment capsule at interpolated bounds
        let max_idx = seg_rects.len().saturating_sub(1);
        let clamped = slide_pos.clamp(0.0, max_idx as f32);
        let lo = (clamped.floor() as usize).min(max_idx);
        let hi = (lo + 1).min(max_idx);
        let frac = clamped - lo as f32;
        let r_lo = seg_rects[lo];
        let r_hi = seg_rects[hi];
        let capsule_min_x = r_lo.min.x + (r_hi.min.x - r_lo.min.x) * frac;
        let capsule_max_x = r_lo.max.x + (r_hi.max.x - r_lo.max.x) * frac;
        let capsule_rect = Rect::from_min_max(
            Pos2::new(capsule_min_x, outer_rect.top() + outer_pad),
            Pos2::new(capsule_max_x, outer_rect.top() + outer_pad + seg_height),
        );
        ui.painter().rect_filled(capsule_rect, seg_radius, p.pill_active);
        let rim = if p.dark { Color32::from_white_alpha(22) } else { Color32::from_black_alpha(14) };
        ui.painter()
            .rect_stroke(capsule_rect, seg_radius, Stroke::new(1.0, rim), StrokeKind::Inside);

        // 4. Foreground icons & labels painted cleanly over the sliding capsule
        for (idx, (&(_val, icon, _label), &seg_rect)) in items.iter().zip(seg_rects.iter()).enumerate() {
            let sel_t = (1.0 - (slide_pos - idx as f32).abs()).clamp(0.0, 1.0);
            let hov_t = if hovered_flags[idx] { 1.0 } else { 0.0 };
            let fg = lerp_color(p.secondary, p.text, sel_t.max(hov_t * 0.75));
            if let Some(galley) = galleys[idx].take() {
                let ix = seg_rect.left() + 9.0 + icon_size * 0.5;
                let icon_rect = Rect::from_center_size(Pos2::new(ix, seg_rect.center().y), Vec2::splat(icon_size));
                icons::paint(ui.painter(), icon_rect, icon, fg);
                let tx = seg_rect.left() + 9.0 + icon_size + 5.0;
                let ty = seg_rect.center().y - galley.size().y * 0.5;
                ui.painter().galley(Pos2::new(tx, ty), galley, fg);
            } else {
                let icon_rect = Rect::from_center_size(seg_rect.center(), Vec2::splat(icon_size));
                icons::paint(ui.painter(), icon_rect, icon, fg);
            }
        }
    }

    changed
}

/// Interaction output of [`sidebar_row`].
pub struct SidebarRowOut {
    pub clicked: bool,
    pub middle_clicked: bool,
    pub toggle_expanded: bool,
    pub response: Response,
}

/// A 26 pt macOS sidebar row with rounded selection capsule, optional
/// disclosure chevron, vector icon, truncated label, and right-aligned count.
#[allow(clippy::too_many_arguments)]
pub fn sidebar_row(
    ui: &mut Ui,
    p: &Palette,
    icon: Icon,
    label: &str,
    count: Option<usize>,
    selected: bool,
    indent: f32,
    disclosure: Option<bool>,
) -> SidebarRowOut {
    sidebar_row_with_sense(ui, p, icon, label, count, selected, indent, disclosure, Sense::click())
}

#[allow(clippy::too_many_arguments)]
pub fn sidebar_row_with_sense(
    ui: &mut Ui,
    p: &Palette,
    icon: Icon,
    label: &str,
    count: Option<usize>,
    selected: bool,
    indent: f32,
    disclosure: Option<bool>,
    sense: Sense,
) -> SidebarRowOut {
    let height = 26.0;
    let width = ui.available_width().max(40.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), sense);

    let chevron_rect = disclosure.map(|_| {
        Rect::from_min_size(Pos2::new(rect.left() + 4.0 + indent, rect.top()), Vec2::new(16.0, height))
    });

    // Rows act as the button goes down, like `NSOutlineView`: no wait for the release, and a
    // little pointer drift during the click can no longer turn it into a drag that selects nothing.
    let (primary_pressed, press_origin) = ui.ctx().input(|i| (i.pointer.primary_pressed(), i.pointer.press_origin()));
    let press = (primary_pressed && resp.hovered()).then_some(press_origin).flatten().filter(|pt| rect.contains(*pt));
    let pointer_in_chevron = chevron_rect.is_some_and(|cr| press.is_some_and(|pos| cr.contains(pos)));

    let toggle_expanded = press.is_some() && pointer_in_chevron;
    let clicked = press.is_some() && !pointer_in_chevron;
    let middle_clicked = resp.middle_clicked();

    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let reduce_motion = crate::theme::is_reduce_motion(ui.ctx());
        let hov_t = crate::theme::anim_bool(ui.ctx(), resp.id.with("hov"), hovered && !selected, 0.10, reduce_motion);
        // Selection highlights instantly, as in a native sidebar; only hover eases.
        let sel_t = if selected { 1.0 } else { 0.0 };
        let radius = CornerRadius::same(6);
        let hov_bg = lerp_color(Color32::TRANSPARENT, p.hover, hov_t);
        let bg = lerp_color(hov_bg, p.sidebar_selected, sel_t);
        if bg.a() > 0 {
            ui.painter().rect_filled(rect, radius, bg);
        }

        let mut x = rect.left() + 8.0 + indent;

        if let (Some(expanded), Some(cr)) = (disclosure, chevron_rect) {
            let open_t = collapse_t(ui.ctx(), resp.id.with("rot"), expanded);
            let chev_color = lerp_color(p.tertiary, p.secondary, sel_t.max(hov_t));
            paint_rotated_chevron(ui.painter(), cr.center(), open_t * FRAC_PI_2, 1.6, 2.8, chev_color);
            x = cr.right() + 2.0;
        }

        let icon_size = 14.0;
        let icon_color = lerp_color(p.accent.gamma_multiply(0.88), p.accent, sel_t.max(hov_t * 0.6));
        let icon_rect = Rect::from_center_size(Pos2::new(x + icon_size * 0.5, rect.center().y), Vec2::splat(icon_size));
        icons::paint(ui.painter(), icon_rect, icon, icon_color);
        x += icon_size + 7.0;

        // Right-aligned tabular count badge
        let mut right_limit = rect.right() - 8.0;
        if let Some(n) = count {
            let count_text = n.to_string();
            let count_font = FontId::new(11.0, FontFamily::Monospace);
            let count_color = lerp_color(p.tertiary, p.secondary, sel_t);
            let count_galley = ui.painter().layout_no_wrap(count_text, count_font, count_color);
            let count_w = count_galley.size().x;
            let count_pos = Pos2::new(right_limit - count_w, rect.center().y - count_galley.size().y * 0.5);
            ui.painter().galley(count_pos, count_galley, count_color);
            right_limit = count_pos.x - 6.0;
        }

        // Single-line truncated label
        let label_w = (right_limit - x).max(0.0);
        if label_w > 4.0 {
            let text_color = lerp_color(p.text.gamma_multiply(0.88), p.text, sel_t.max(hov_t * 0.6));
            // Same weight selected or not: a weight swap re-flows the text and makes it jump.
            let font = FontId::new(12.5, FontFamily::Proportional);
            let mut job = LayoutJob::single_section(
                label.to_owned(),
                TextFormat { font_id: font, color: text_color, ..Default::default() },
            );
            job.wrap = TextWrapping {
                max_width: label_w,
                max_rows: 1,
                break_anywhere: true,
                overflow_character: Some('…'),
            };
            let galley = ui.painter().layout_job(job);
            let text_pos = Pos2::new(x, rect.center().y - galley.size().y * 0.5);
            ui.painter().galley(text_pos, galley, text_color);
        }
    }

    SidebarRowOut { clicked, middle_clicked, toggle_expanded, response: resp }
}

/// Track gradient style for [`precision_slider_gradient`] and [`edit_slider_v2`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SliderGradient {
    #[default]
    None,
    Kelvin,
    Tint,
    Hue,
    /// Custom 3-stop gradient `[left, mid, right]` (e.g., hue-tinted B&W color sensitivity sliders).
    Stops([Color32; 3]),
}

/// How an [`edit_slider_v2`] maps track position (`0..=1`) to value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SliderScale {
    #[default]
    Linear,
    /// Perceptual mired scale (`1e6 / kelvin`) for `2000..=50000 K` white balance.
    Mired,
}

/// Fixed numeric readout box width in points (`>= 56 pt`) so label & track rects
/// never shift by even 1 px during drag or inline numeric editing.
pub const SLIDER_READOUT_WIDTH: f32 = 58.0;
/// Height of one compact single-row edit slider (label | track | readout).
pub const SLIDER_ROW_H: f32 = 22.0;
/// Gap between the label, track and readout columns of a slider row.
const SLIDER_GAP: f32 = 6.0;

/// Narrowest the label column of a slider row gets.
const SLIDER_LABEL_MIN: f32 = 48.0;

/// `(label column width, readout column width)` for a slider row of `width`
/// whose labels need `label_need` points.
///
/// The label column is as wide as the longest label shown beside it and no
/// wider, so the track gets every point the labels do not use: fine
/// adjustments need track length. It is capped at 30 % of the row (64..=96 pt);
/// a longer label is truncated with "…" and shown whole on hover. The track
/// keeps at least 40 pt even in the narrowest inspector.
pub fn slider_columns(width: f32, label_need: f32) -> (f32, f32) {
    let readout = SLIDER_READOUT_WIDTH;
    let cap = (width * 0.30).clamp(64.0, 96.0);
    let label = label_need
        .clamp(SLIDER_LABEL_MIN, cap)
        .min((width - readout - 2.0 * SLIDER_GAP - 40.0).max(40.0));
    (label, readout)
}

/// `UiStack` tag on a collapsible section's body (`animated_body`): the slider
/// rows inside it form one group with one label column.
const SLIDER_GROUP_TAG: &str = "mirume-slider-group";

/// Tracks the widest slider label drawn in one group (`collapsible_section` or layer)
/// so sibling tracks align, while resetting cleanly on UI locale switch (`DE → EN`),
/// inspector width bucket change, or when longer labels are no longer rendered.
#[derive(Clone, Copy, Debug, Default)]
struct SliderLabelColumn {
    language: Option<crate::i18n::Language>,
    width_bucket: i32,
    prev_frame_widest: f32,
    cur_frame_widest: f32,
    last_pass: u64,
}

/// Records this row's label width and returns the width its group's label column needs.
fn slider_label_need(ui: &Ui, label_width: f32, row_width: f32) -> f32 {
    let group = ui
        .stack()
        .iter()
        .find_map(|frame| frame.info.tags.get_downcast::<egui::Id>(SLIDER_GROUP_TAG).copied());
    let key = egui::Id::unique("mirume-slider-label-column").with(group.unwrap_or_else(|| ui.layer_id().id));
    let lang = crate::theme::ui_language(ui.ctx());
    let width_bucket = (row_width / 16.0).round() as i32;
    let pass = ui.ctx().cumulative_pass_nr();
    ui.ctx().data_mut(|d| {
        let col = d.get_temp_mut_or_default::<SliderLabelColumn>(key);
        if col.language != Some(lang) {
            *col = SliderLabelColumn {
                language: Some(lang),
                width_bucket,
                prev_frame_widest: 0.0,
                cur_frame_widest: label_width,
                last_pass: pass,
            };
            return label_width;
        }
        if pass != col.last_pass {
            if col.width_bucket != width_bucket {
                col.prev_frame_widest = 0.0;
                col.width_bucket = width_bucket;
            } else {
                col.prev_frame_widest = col.cur_frame_widest;
            }
            col.cur_frame_widest = label_width;
            col.last_pass = pass;
        } else {
            col.cur_frame_widest = col.cur_frame_widest.max(label_width);
        }
        col.prev_frame_widest.max(col.cur_frame_widest)
    })
}

/// Coalescing idle window for `⌥`-scroll wheel nudging so a wheel burst commits
/// one single undo step.
pub const SLIDER_NUDGE_COALESCE_MS: u64 = 400;

/// Converts a Kelvin temperature into normalized mired track space (`0..=1`).
pub fn mired_to_unit(kelvin: f32, min_k: f32, max_k: f32) -> f32 {
    let lo = 1_000_000.0 / max_k.max(1.0);
    let hi = 1_000_000.0 / min_k.max(1.0);
    let span = (hi - lo).max(1e-6);
    (1.0 - (1_000_000.0 / kelvin.max(1.0) - lo) / span).clamp(0.0, 1.0)
}

/// Converts normalized mired track space (`0..=1`) back into Kelvin (`min_k..=max_k`).
pub fn unit_to_mired(unit: f32, min_k: f32, max_k: f32) -> f32 {
    let lo = 1_000_000.0 / max_k.max(1.0);
    let hi = 1_000_000.0 / min_k.max(1.0);
    let u = unit.clamp(0.0, 1.0);
    let mired = hi - u * (hi - lo);
    (1_000_000.0 / mired.max(1.0)).round().clamp(min_k, max_k)
}

/// Interaction output of [`precision_slider`], [`precision_slider_gradient`], and [`edit_slider_v2`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PrecisionSliderOut {
    pub changed: bool,
    pub dragging: bool,
    pub stopped: bool,
}

/// Alias for [`PrecisionSliderOut`].
pub type SliderResult = PrecisionSliderOut;

#[derive(Clone, Debug, Default)]
struct InlineSliderEdit {
    draft: String,
    initial: String,
    just_started: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct SliderDragState {
    anchor_unit: f32,
    anchor_x: f32,
    was_alt: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct ScrollNudgeState {
    last_nudge: Option<Instant>,
}

pub fn format_slider_value(v: f32, decimals: usize, suffix: &str, signed: bool) -> String {
    let clean = if v.abs() < 0.5 * 10f32.powi(-(decimals as i32)).min(1e-5) { 0.0 } else { v };
    let sign = if signed && clean > 0.0 { "+" } else { "" };
    if suffix.is_empty() {
        format!("{sign}{clean:.decimals$}")
    } else {
        format!("{sign}{clean:.decimals$}{suffix}")
    }
}

pub fn parse_slider_input(raw: &str, suffix: &str) -> Option<f32> {
    let trimmed = raw.trim();
    let stripped = if !suffix.is_empty() {
        trimmed.strip_suffix(suffix.trim()).unwrap_or(trimmed).trim()
    } else {
        trimmed
    };
    let normalized = stripped.replace(',', ".");
    normalized.parse::<f32>().ok().filter(|v| v.is_finite())
}

/// Perceptual OKLCh hue ramp (`lightness = 0.72, chroma = 0.14`) matching Swift `hueGradient`
/// (`EditColorTools.swift:40`) so every `0..=360°` Hue slider matches the OKLCh color wheels and shader.
fn oklch_hue_rgb(hue_deg: f32) -> Color32 {
    let rad = hue_deg.rem_euclid(360.0).to_radians();
    let lightness = 0.72_f32;
    let chroma = 0.14_f32;
    let a = chroma * rad.cos();
    let b = chroma * rad.sin();
    let l_ = lightness + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = lightness - 0.105_561_35 * a - 0.063_854_17 * b;
    let s_ = lightness - 0.089_484_18 * a - 1.291_485_5 * b;
    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;
    let r_lin = 4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_93 * s;
    let g_lin = -1.268_438 * l + 2.609_757_4 * m - 0.341_319_4 * s;
    let b_lin = -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s;
    let encode = |v: f32| -> u8 {
        let c = v.clamp(0.0, 1.0);
        let srgb = if c <= 0.003_130_8 {
            12.92 * c
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        };
        (srgb * 255.0).round().clamp(0.0, 255.0) as u8
    };
    Color32::from_rgb(encode(r_lin), encode(g_lin), encode(b_lin))
}

fn paint_gradient_groove(painter: &egui::Painter, groove: Rect, gradient: SliderGradient, dark: bool) {
    if gradient == SliderGradient::None {
        return;
    }

    let cap_r = (groove.height() * 0.5).max(1.5);
    let inner_left = groove.left() + cap_r;
    let inner_right = (groove.right() - cap_r).max(inner_left);

    let color_at = |t: f32| -> Color32 {
        match gradient {
            SliderGradient::None => Color32::TRANSPARENT,
            SliderGradient::Kelvin => {
                let c_left = Color32::from_rgb(0x4e, 0x89, 0xff);
                let c_mid = Color32::from_rgb(0xe8, 0xe8, 0xec);
                let c_right = Color32::from_rgb(0xff, 0xaa, 0x44);
                if t <= 0.5 {
                    lerp_color(c_left, c_mid, t * 2.0)
                } else {
                    lerp_color(c_mid, c_right, (t - 0.5) * 2.0)
                }
            }
            SliderGradient::Tint => {
                let c_left = Color32::from_rgb(0x46, 0xc4, 0x78);
                let c_mid = Color32::from_rgb(0xe8, 0xe8, 0xec);
                let c_right = Color32::from_rgb(0xe0, 0x58, 0xb0);
                if t <= 0.5 {
                    lerp_color(c_left, c_mid, t * 2.0)
                } else {
                    lerp_color(c_mid, c_right, (t - 0.5) * 2.0)
                }
            }
            SliderGradient::Hue => oklch_hue_rgb(t * 360.0),
            SliderGradient::Stops([c_left, c_mid, c_right]) => {
                if t <= 0.5 {
                    lerp_color(c_left, c_mid, t * 2.0)
                } else {
                    lerp_color(c_mid, c_right, (t - 0.5) * 2.0)
                }
            }
        }
    };

    // Rounded endcaps matching the outer stops.
    painter.circle_filled(Pos2::new(inner_left, groove.center().y), cap_r, color_at(0.0));
    painter.circle_filled(Pos2::new(inner_right, groove.center().y), cap_r, color_at(1.0));

    let segments = if gradient == SliderGradient::Hue { 36usize } else { 16usize };
    let mut mesh = Mesh::default();
    let span_w = (inner_right - inner_left).max(0.5);
    for i in 0..=segments {
        let t = i as f32 / segments as f32;
        let x = inner_left + t * span_w;
        let color = color_at(t);
        mesh.vertices.push(Vertex { pos: Pos2::new(x, groove.top()), uv: egui::epaint::WHITE_UV, color });
        mesh.vertices.push(Vertex { pos: Pos2::new(x, groove.bottom()), uv: egui::epaint::WHITE_UV, color });
    }
    for i in 0..segments as u32 {
        let a = i * 2;
        mesh.indices.extend_from_slice(&[a, a + 1, a + 2, a + 1, a + 3, a + 2]);
    }
    painter.add(Shape::mesh(mesh));
    painter.rect_stroke(
        groove,
        CornerRadius::same(cap_r.round() as u8),
        Stroke::new(0.75, Color32::from_black_alpha(if dark { 80 } else { 42 })),
        StrokeKind::Inside,
    );
}

/// Capture One / Swift Mirume precision slider (delegates to [`edit_slider_v2`]).
#[allow(clippy::too_many_arguments)]
pub fn precision_slider(
    ui: &mut Ui,
    p: &Palette,
    id: impl Hash,
    label: &str,
    value: &mut f32,
    range: RangeInclusive<f32>,
    default_value: f32,
    decimals: usize,
    suffix: &str,
) -> PrecisionSliderOut {
    edit_slider_v2(
        ui,
        p,
        id,
        label,
        value,
        range,
        default_value,
        decimals,
        suffix,
        SliderGradient::None,
        SliderScale::Linear,
    )
}

/// Capture One / Swift Mirume precision slider with optional Kelvin/Tint/Hue
/// gradient track (delegates to [`edit_slider_v2`]).
#[allow(clippy::too_many_arguments)]
pub fn precision_slider_gradient(
    ui: &mut Ui,
    p: &Palette,
    id: impl Hash,
    label: &str,
    value: &mut f32,
    range: RangeInclusive<f32>,
    default_value: f32,
    decimals: usize,
    suffix: &str,
    gradient: SliderGradient,
) -> PrecisionSliderOut {
    edit_slider_v2(ui, p, id, label, value, range, default_value, decimals, suffix, gradient, SliderScale::Linear)
}

/// Pro `EditSlider` v2 (`EditControls.swift` parity):
/// - Fixed numeric readout box width (`SLIDER_READOUT_WIDTH = 58 pt >= 56 pt`) for zero layout jump.
/// - No jump within `6 pt` of knob; clicking open track jumps then drags smoothly.
/// - `⌥`-drag `0.1×` fine gearing with smooth mid-drag re-anchoring (zero snap).
/// - `⌥`-scroll wheel / trackpad nudge (`range / 200.0` per notch) coalesced over `400 ms`
///   into one single undo commit (`dragging = true` during burst, `stopped = true` after 400 ms idle).
/// - Double-click label or knob resets to `default_value` as a single clean undo step.
/// - Click numeric readout for inline keyboard entry (`Enter` or focus-loss commits, `Esc` reverts,
///   accepts `.` and `,` decimal separators).
/// - Linear and Mired (`2000..=50000 K`) scale + bipolar centre-origin fill + AccessKit `WidgetInfo::slider`.
#[allow(clippy::too_many_arguments)]
pub fn edit_slider_v2(
    ui: &mut Ui,
    p: &Palette,
    id: impl Hash,
    label: &str,
    value: &mut f32,
    range: RangeInclusive<f32>,
    default_value: f32,
    decimals: usize,
    suffix: &str,
    gradient: SliderGradient,
    scale: SliderScale,
) -> PrecisionSliderOut {
    let min = *range.start();
    let max = *range.end();
    let span = (max - min).max(1e-6);
    let signed = min < 0.0 && max > 0.0;

    let to_unit = |v: f32| -> f32 {
        match scale {
            SliderScale::Linear => ((v - min) / span).clamp(0.0, 1.0),
            SliderScale::Mired => mired_to_unit(v, min, max),
        }
    };
    let from_unit = |u: f32| -> f32 {
        match scale {
            SliderScale::Linear => (min + u.clamp(0.0, 1.0) * span).clamp(min, max),
            SliderScale::Mired => unit_to_mired(u, min, max),
        }
    };

    let base_id = ui.make_persistent_id(hash_salt(id));
    let edit_state_id = base_id.with("inline_edit");
    let drag_state_id = base_id.with("drag_state");
    let nudge_state_id = base_id.with("scroll_nudge");

    let width = ui.available_width().max(110.0);
    let total_h = SLIDER_ROW_H;

    let (full_rect, _) = ui.allocate_exact_size(Vec2::new(width, total_h), Sense::hover());

    let mut inline_edit: Option<InlineSliderEdit> = ui.ctx().data(|d| d.get_temp(edit_state_id));
    let is_modified = (*value - default_value).abs() > span * 1e-4;
    let readout_text = format_slider_value(*value, decimals, suffix, signed);
    let readout_font = FontId::new(11.0, FontFamily::Monospace);
    let readout_color = if is_modified { p.text.gamma_multiply(0.92) } else { p.secondary.gamma_multiply(0.84) };
    let readout_galley = ui.painter().layout_no_wrap(readout_text, readout_font, readout_color);

    // Single compact row (Swift `EditSlider`): label | thin track | fixed readout.
    // Readout box is strictly fixed width so label & track rects NEVER shift during drag.
    let label_font = FontId::new(12.0, FontFamily::Proportional);
    let label_natural_w = ui.painter().layout_no_wrap(label.to_owned(), label_font.clone(), p.text).size().x;
    // A little air between the label and the track's knob travel.
    let (label_w_cols, readout_w) = slider_columns(width, slider_label_need(ui, label_natural_w, width) + 4.0);
    let label_truncated = label_natural_w + 4.0 > label_w_cols;
    let readout_rect = Rect::from_min_max(Pos2::new(full_rect.right() - readout_w, full_rect.top()), full_rect.max);
    let label_rect = Rect::from_min_size(full_rect.min, Vec2::new(label_w_cols, total_h));
    let track_rect = Rect::from_min_max(
        Pos2::new(label_rect.right() + SLIDER_GAP, full_rect.top()),
        Pos2::new((readout_rect.left() - SLIDER_GAP).max(label_rect.right() + SLIDER_GAP + 20.0), full_rect.bottom()),
    );

    let enabled = ui.is_enabled();
    let mut label_resp =
        ui.interact(label_rect, base_id.with("label"), if enabled { Sense::click() } else { Sense::hover() });
    if label_truncated {
        label_resp = label_resp.on_hover_text(label);
    }
    let track_resp = ui.interact(
        track_rect,
        base_id.with("track"),
        if enabled { Sense::click_and_drag() } else { Sense::hover() },
    );
    if enabled && (track_resp.hovered() || track_resp.dragged()) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    track_resp.widget_info(|| egui::WidgetInfo::slider(enabled, f64::from(*value), label));

    let mut out = PrecisionSliderOut::default();

    let track_pad = 6.0;
    let track_left = track_rect.left() + track_pad;
    let track_right = (track_rect.right() - track_pad).max(track_left + 1.0);
    let track_w = (track_right - track_left).max(1.0);

    // Flush coalesced ⌥-scroll nudge once 400 ms idle window elapses.
    let pending_nudge: Option<ScrollNudgeState> = ui.ctx().data(|d| d.get_temp(nudge_state_id));
    if let Some(ns) = pending_nudge
        && let Some(ts) = ns.last_nudge
    {
        let elapsed = ts.elapsed();
        if elapsed >= Duration::from_millis(SLIDER_NUDGE_COALESCE_MS) {
            ui.ctx().data_mut(|d| d.remove_temp::<ScrollNudgeState>(nudge_state_id));
            out.stopped = true;
        } else {
            let rem = Duration::from_millis(SLIDER_NUDGE_COALESCE_MS + 10).saturating_sub(elapsed);
            ui.ctx().request_repaint_after(rem);
        }
    }

    // Inline numeric editor or clickable readout pill
    let mut readout_hovered = false;
    if let Some(mut edit) = inline_edit.take() {
        let radius = CornerRadius::same(4);
        let fill = if p.dark { Color32::from_rgb(0x1b, 0x1b, 0x1e) } else { Color32::WHITE };
        ui.painter().rect_filled(readout_rect, radius, fill);
        ui.painter()
            .rect_stroke(readout_rect, radius, Stroke::new(1.1, p.accent.gamma_multiply(0.85)), StrokeKind::Inside);

        let inner_edit = readout_rect.shrink2(Vec2::new(4.0, 1.0));
        let text_edit_id = base_id.with("inline_text_edit");
        let edit_resp = ui
            .scope_builder(
                UiBuilder::new()
                    .max_rect(inner_edit)
                    .layout(Layout::left_to_right(Align::Center)),
                |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut edit.draft)
                            .id(text_edit_id)
                            .frame(egui::Frame::NONE)
                            .font(FontId::new(11.0, FontFamily::Monospace))
                            .align(Align2::RIGHT_CENTER)
                            .desired_width(inner_edit.width().max(20.0)),
                    )
                },
            )
            .inner;

        if edit.just_started {
            edit_resp.request_focus();
            if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), text_edit_id) {
                let len = edit.draft.chars().count();
                state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                    egui::text::CCursor::new(0),
                    egui::text::CCursor::new(len),
                )));
                state.store(ui.ctx(), text_edit_id);
            }
            edit.just_started = false;
        }

        let enter = ui.input(|i| i.key_pressed(Key::Enter));
        let escape = ui.input(|i| i.key_pressed(Key::Escape));

        if escape {
            // Esc reverts without committing.
            ui.ctx().data_mut(|d| d.remove_temp::<InlineSliderEdit>(edit_state_id));
        } else if (enter && (edit_resp.has_focus() || edit_resp.lost_focus())) || edit_resp.lost_focus() {
            // Enter or focus-loss commits if edited (matching Swift EditControls.swift).
            if edit.draft != edit.initial
                && let Some(parsed) = parse_slider_input(&edit.draft, suffix)
            {
                let clamped = parsed.clamp(min, max);
                if (clamped - *value).abs() > 1e-7 {
                    *value = clamped;
                    out.changed = true;
                }
                ui.ctx().data_mut(|d| d.remove_temp::<ScrollNudgeState>(nudge_state_id));
                out.stopped = true;
            }
            ui.ctx().data_mut(|d| d.remove_temp::<InlineSliderEdit>(edit_state_id));
        } else {
            ui.ctx().data_mut(|d| d.insert_temp(edit_state_id, edit.clone()));
            inline_edit = Some(edit);
        }
    } else {
        let readout_resp = ui.interact(
            readout_rect,
            base_id.with("readout"),
            if enabled { Sense::click() } else { Sense::hover() },
        );
        readout_hovered = enabled && readout_resp.hovered();
        if readout_hovered {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        }
        if enabled && readout_resp.clicked() {
            let clean = if value.abs() < 0.5 * 10f32.powi(-(decimals as i32)).min(1e-5) { 0.0 } else { *value };
            let draft = format!("{clean:.decimals$}");
            let state = InlineSliderEdit { draft: draft.clone(), initial: draft, just_started: true };
            ui.ctx().data_mut(|d| d.insert_temp(edit_state_id, state.clone()));
            inline_edit = Some(state);
        }
    }

    // Double-click on label or track/knob resets to default as one single undo step.
    let reset_requested = enabled && (label_resp.double_clicked() || track_resp.double_clicked());

    if reset_requested {
        ui.ctx().data_mut(|d| {
            d.remove_temp::<InlineSliderEdit>(edit_state_id);
            d.remove_temp::<SliderDragState>(drag_state_id);
            d.remove_temp::<ScrollNudgeState>(nudge_state_id);
        });
        let clamped_def = default_value.clamp(min, max);
        if (*value - clamped_def).abs() > 1e-7 {
            *value = clamped_def;
            out.changed = true;
            out.stopped = true;
        }
    } else if track_resp.dragged() {
        out.dragging = true;
        ui.ctx().data_mut(|d| d.remove_temp::<ScrollNudgeState>(nudge_state_id));
        let alt = ui.input(|i| i.modifiers.alt);
        if let Some(pos) = track_resp.interact_pointer_pos() {
            let mut state: SliderDragState = match ui.ctx().data(|d| d.get_temp(drag_state_id)) {
                Some(s) => s,
                None => {
                    // First drag frame: no jump within 6 pt of knob; click on open track jumps then drags smoothly!
                    let cur_unit = to_unit(*value);
                    let knob_x = track_left + cur_unit * track_w;
                    let start_unit = if (pos.x - knob_x).abs() <= 6.0 {
                        cur_unit
                    } else {
                        ((pos.x - track_left) / track_w).clamp(0.0, 1.0)
                    };
                    let jumped = from_unit(start_unit);
                    if (jumped - *value).abs() > 1e-7 {
                        *value = jumped;
                        out.changed = true;
                    }
                    SliderDragState { anchor_unit: start_unit, anchor_x: pos.x, was_alt: alt }
                }
            };

            // Re-anchor smoothly whenever ⌥ is pressed or released mid-drag (zero value snap!).
            if alt != state.was_alt {
                state.anchor_unit = to_unit(*value);
                state.anchor_x = pos.x;
                state.was_alt = alt;
            }

            let gain = if alt { 0.1 } else { 1.0 };
            let delta_unit = ((pos.x - state.anchor_x) / track_w) * gain;
            let next_unit = (state.anchor_unit + delta_unit).clamp(0.0, 1.0);
            let next = from_unit(next_unit);
            if (next - *value).abs() > 1e-7 {
                *value = next;
                out.changed = true;
            }
            ui.ctx().data_mut(|d| d.insert_temp(drag_state_id, state));
        }
    } else if track_resp.clicked()
        && let Some(pos) = track_resp.interact_pointer_pos()
    {
        ui.ctx().data_mut(|d| {
            d.remove_temp::<SliderDragState>(drag_state_id);
            d.remove_temp::<ScrollNudgeState>(nudge_state_id);
        });
        let cur_unit = to_unit(*value);
        let knob_x = track_left + cur_unit * track_w;
        // No jump within 6 pt of knob on simple click; open-track click jumps cleanly.
        if (pos.x - knob_x).abs() > 6.0 {
            let t = ((pos.x - track_left) / track_w).clamp(0.0, 1.0);
            let next = from_unit(t);
            if (next - *value).abs() > 1e-7 {
                *value = next;
                out.changed = true;
                out.stopped = true;
            }
        }
    } else {
        ui.ctx().data_mut(|d| d.remove_temp::<SliderDragState>(drag_state_id));
    }

    if track_resp.drag_stopped() {
        ui.ctx().data_mut(|d| d.remove_temp::<SliderDragState>(drag_state_id));
        out.stopped = true;
    }

    // Option/Alt + scroll wheel while hovering nudges by `range / 200.0` per notch,
    // coalesced over a 400 ms idle window into one single undo step.
    let slider_hovered = enabled
        && inline_edit.is_none()
        && (track_resp.hovered()
            || label_resp.hovered()
            || readout_hovered
            || ui.rect_contains_pointer(full_rect));
    if slider_hovered && ui.input(|i| i.modifiers.alt) {
        let mut nudge_y = 0.0f32;
        ui.ctx().input_mut(|i| {
            let dy = i.smooth_scroll_delta.y;
            if dy.abs() > 0.01 {
                nudge_y = dy;
                i.smooth_scroll_delta.y = 0.0;
            }
        });
        if nudge_y.abs() > 0.01 {
            let ticks = if nudge_y.abs() >= 10.0 {
                (nudge_y / 12.0).clamp(-6.0, 6.0)
            } else {
                nudge_y.signum()
            };
            let next = match scale {
                SliderScale::Linear => (*value + ticks * (span / 200.0)).clamp(min, max),
                SliderScale::Mired => from_unit((to_unit(*value) + ticks / 200.0).clamp(0.0, 1.0)),
            };
            if (next - *value).abs() > 1e-7 {
                *value = next;
                out.changed = true;
                out.dragging = true;
                ui.ctx()
                    .data_mut(|d| d.insert_temp(nudge_state_id, ScrollNudgeState { last_nudge: Some(Instant::now()) }));
                ui.ctx()
                    .request_repaint_after(Duration::from_millis(SLIDER_NUDGE_COALESCE_MS + 10));
            }
        }
    }

    // Paint
    if ui.is_rect_visible(full_rect) {
        let dim = if enabled { 1.0 } else { 0.45 };
        let hovered = enabled && track_resp.hovered();
        let dragging = enabled && track_resp.dragged();
        let reduce_motion = crate::theme::is_reduce_motion(ui.ctx());
        let hover_t = crate::theme::anim_bool(ui.ctx(), base_id.with("thumb"), hovered || dragging, 0.10, reduce_motion);
        let drag_t = crate::theme::anim_bool(ui.ctx(), base_id.with("drag"), dragging, 0.10, reduce_motion);
        let readout_hov_t =
            crate::theme::anim_bool(ui.ctx(), base_id.with("readout_hov"), readout_hovered, 0.10, reduce_motion);
        let painter = ui.painter();

        // Label on left (soft serene contrast, smoothly brightening on interaction)
        let rest_label = if is_modified { p.text.gamma_multiply(0.92 * dim) } else { p.secondary.gamma_multiply(0.92 * dim) };
        let label_color = lerp_color(rest_label, p.text.gamma_multiply(dim), hover_t * 0.85);
        let label_w = label_rect.width().max(0.0);
        if label_w > 4.0 {
            let mut job = LayoutJob::single_section(
                label.to_owned(),
                TextFormat {
                    font_id: label_font,
                    color: label_color,
                    ..Default::default()
                },
            );
            job.wrap = TextWrapping {
                max_width: label_w,
                max_rows: 1,
                break_anywhere: true,
                overflow_character: Some('…'),
            };
            let galley = painter.layout_job(job);
            painter.galley(
                Pos2::new(label_rect.left(), label_rect.center().y - galley.size().y * 0.5),
                galley,
                label_color,
            );
        }

        // Value readout pill on right (fixed width, hidden while inline TextEdit is active)
        if inline_edit.is_none() {
            if readout_hov_t > 0.01 {
                let pill_bg = lerp_color(Color32::TRANSPARENT, p.hover, readout_hov_t);
                painter.rect_filled(readout_rect, CornerRadius::same(4), pill_bg);
            }
            let readout_pos = Pos2::new(
                readout_rect.right() - 4.0 - readout_galley.size().x,
                readout_rect.center().y - readout_galley.size().y * 0.5,
            );
            painter.galley(readout_pos, readout_galley, readout_color.gamma_multiply(dim));
        }

        // Sleek 3.0 pt track groove with subtle default center tick & bipolar fill
        let cy = track_rect.center().y;
        let val_t = to_unit(*value);
        let def_t = to_unit(default_value);
        let val_x = track_left + val_t * track_w;
        let def_x = track_left + def_t * track_w;
        let gh = if gradient == SliderGradient::None { 1.25 } else { 2.0 };
        let groove = Rect::from_min_max(Pos2::new(track_left, cy - gh), Pos2::new(track_right, cy + gh));

        if gradient == SliderGradient::None {
            painter.rect_filled(groove, CornerRadius::same(2), p.slider_track);

            // Subtle default center tick mark
            painter.line_segment(
                [Pos2::new(def_x, cy - 2.5), Pos2::new(def_x, cy + 2.5)],
                Stroke::new(1.0, p.tertiary.gamma_multiply(0.72)),
            );

            // Active accent bar from default_value to current value (bipolar centre-origin fill)
            if (val_x - def_x).abs() > 0.75 {
                let fill_rect = Rect::from_min_max(
                    Pos2::new(val_x.min(def_x), cy - 1.25),
                    Pos2::new(val_x.max(def_x), cy + 1.25),
                );
                painter.rect_filled(fill_rect, CornerRadius::same(2), p.accent.gamma_multiply(0.92));
            }
        } else {
            paint_gradient_groove(painter, groove, gradient, p.dark);

            // Subtle default tick mark over the gradient
            painter.line_segment(
                [Pos2::new(def_x, cy - 3.2), Pos2::new(def_x, cy + 3.2)],
                Stroke::new(1.0, Color32::from_black_alpha(if p.dark { 130 } else { 95 })),
            );
        }

        // Smoothly animated circular thumb (5.0 -> 6.2 pt on hover/drag)
        let r = 4.5 + 1.0 * hover_t;
        let thumb_center = Pos2::new(val_x, cy);
        painter.circle_filled(
            Pos2::new(thumb_center.x, thumb_center.y + 0.8),
            r,
            Color32::from_black_alpha(if p.dark { 90 } else { 42 }),
        );
        let thumb_fill = if p.dark { Color32::from_rgb(0xf2, 0xf2, 0xf5) } else { Color32::WHITE };
        let rest_stroke = Color32::from_black_alpha(if p.dark { 105 } else { 54 });
        let thumb_stroke = Stroke::new(1.0 + 0.25 * drag_t, lerp_color(rest_stroke, p.accent, drag_t));
        painter.circle_filled(thumb_center, r, thumb_fill);
        painter.circle_stroke(thumb_center, r, thumb_stroke);
    }

    out
}

// ============================================================================
// Liquid Glass Widget Helpers (GlassPill / GlassCard + Surround-Adaptive Ink)
// ============================================================================

/// Returns a foreground/control [`Palette`] adapted to `is_light_surround`
/// (`SurroundBg::is_light()`): crisp dark ink on `MidGrey`/`LightGrey`/`White`
/// surrounds, luminous light ink on `Black`/`Dark` surrounds.
pub fn glass_ink_palette(p: &Palette, is_light_surround: bool) -> Palette {
    if is_light_surround {
        Palette {
            dark: false,
            text: Color32::from_rgb(0x18, 0x18, 0x1c),
            secondary: Color32::from_rgb(0x4a, 0x4a, 0x52),
            muted: Color32::from_rgb(0x5c, 0x5c, 0x66),
            tertiary: Color32::from_rgb(0x6e, 0x6e, 0x76),
            hover: Color32::from_black_alpha(20),
            hairline: Color32::from_black_alpha(28),
            pill_bg: Color32::from_black_alpha(14),
            pill_active: Color32::from_black_alpha(26),
            pill_stroke: Color32::from_black_alpha(36),
            slider_track: Color32::from_black_alpha(44),
            ..*p
        }
    } else {
        Palette {
            dark: true,
            text: Color32::from_rgb(0xf2, 0xf2, 0xf6),
            secondary: Color32::from_rgb(0xb4, 0xb4, 0xbc),
            muted: Color32::from_rgb(0x96, 0x96, 0xa0),
            tertiary: Color32::from_rgb(0x78, 0x78, 0x82),
            hover: Color32::from_white_alpha(26),
            hairline: Color32::from_white_alpha(28),
            pill_bg: Color32::from_white_alpha(16),
            pill_active: Color32::from_white_alpha(38),
            pill_stroke: Color32::from_white_alpha(36),
            slider_track: Color32::from_white_alpha(48),
            ..*p
        }
    }
}

/// Emits a [`GlassPrimitive`] capsule (`GlassShape::Capsule`) into `out.glass_primitives`
/// when `opacity >= 0.01`. `interactive_press` MUST be non-zero ONLY for single-button pills.
#[allow(clippy::too_many_arguments)]
pub fn emit_glass_pill(
    out: &mut Output,
    rect: Rect,
    scale_factor: f32,
    is_light_surround: bool,
    interactive_press: f32,
    hover: f32,
    opacity: f32,
) {
    if opacity < 0.01 || rect.width() <= 1.0 || rect.height() <= 1.0 {
        return;
    }
    let mut prim = GlassPrimitive::pill_pts(
        [rect.min.x, rect.min.y, rect.width(), rect.height()],
        scale_factor,
        is_light_surround,
    );
    prim.interactive_press = interactive_press.clamp(0.0, 1.0);
    prim.hover = hover.clamp(0.0, 1.0);
    prim.opacity = opacity.clamp(0.0, 1.0);
    out.glass_primitives.push(prim);
}

/// Emits a [`GlassPrimitive`] squircle card (`12.0 pt` default radius) into `out.glass_primitives`
/// when `opacity >= 0.01`.
#[allow(clippy::too_many_arguments)]
pub fn emit_glass_card(
    out: &mut Output,
    rect: Rect,
    radius_pt: f32,
    scale_factor: f32,
    is_light_surround: bool,
    hover: f32,
    opacity: f32,
) {
    if opacity < 0.01 || rect.width() <= 1.0 || rect.height() <= 1.0 {
        return;
    }
    let mut prim = GlassPrimitive::card_pts(
        [rect.min.x, rect.min.y, rect.width(), rect.height()],
        radius_pt,
        scale_factor,
        is_light_surround,
    );
    prim.hover = hover.clamp(0.0, 1.0);
    prim.opacity = opacity.clamp(0.0, 1.0);
    out.glass_primitives.push(prim);
}

/// Emits a [`GlassPrimitive::pill_pts`] onto `out.glass_primitives`.
/// When Liquid Glass is active (`theme::is_liquid_glass_active`), leaves egui's
/// background completely transparent (`Color32::TRANSPARENT`, `Stroke::NONE`) so
/// `LiquidGlassPass` renders the single clean frosted capsule without
/// double-painting; paints a solid opaque fallback + 1 px hairline ONLY when
/// Liquid Glass is disabled or *Reduce Transparency* is active.
#[allow(clippy::too_many_arguments)]
pub fn paint_glass_pill_shell(
    painter: &egui::Painter,
    out: &mut Output,
    rect: Rect,
    scale_factor: f32,
    is_light_surround: bool,
    interactive_press: f32,
    hover: f32,
    opacity: f32,
) {
    let alpha = opacity.clamp(0.0, 1.0);
    if alpha < 0.01 {
        return;
    }
    if crate::theme::is_liquid_glass_active(painter.ctx()) {
        emit_glass_pill(out, rect, scale_factor, is_light_surround, interactive_press, hover, alpha);
    } else {
        let r = CornerRadius::same(((rect.height() * 0.5).round()).clamp(4.0, 255.0) as u8);
        let (fill, rim) = crate::theme::solid_glass_fallback_colors(is_light_surround, hover, alpha);
        painter.rect_filled(rect, r, fill);
        painter.rect_stroke(rect, r, Stroke::new(1.0, rim), StrokeKind::Inside);
    }
}

/// Convenience container that wraps contents inside a floating Liquid Glass capsule
/// (`GlassPill`) and records its [`GlassPrimitive::pill_pts`] in `out.glass_primitives`
/// when Liquid Glass is active (or paints a single solid fallback frame when disabled).
pub fn glass_pill_frame<R>(
    ui: &mut Ui,
    out: &mut Output,
    is_light_surround: bool,
    interactive_single_button: bool,
    opacity: f32,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<R> {
    let alpha = opacity.clamp(0.0, 1.0);
    let glass_active = crate::theme::is_liquid_glass_active(ui.ctx());
    let frame = if glass_active {
        egui::Frame::NONE
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::NONE)
            .inner_margin(Margin::symmetric(8, 4))
    } else {
        let (fill, rim) = crate::theme::solid_glass_fallback_colors(is_light_surround, 0.0, alpha);
        egui::Frame::NONE
            .fill(fill)
            .stroke(Stroke::new(1.0, rim))
            .corner_radius(CornerRadius::same(16))
            .inner_margin(Margin::symmetric(8, 4))
    };
    let inner = frame.show(ui, |ui| {
        ui.multiply_opacity(alpha);
        add_contents(ui)
    });
    if glass_active {
        let rect = inner.response.rect;
        let hovered = ui.rect_contains_pointer(rect);
        let pressed = interactive_single_button && hovered && ui.input(|i| i.pointer.primary_down());
        emit_glass_pill(
            out,
            rect,
            ui.ctx().pixels_per_point(),
            is_light_surround,
            if pressed { 1.0 } else { 0.0 },
            if hovered { 1.0 } else { 0.0 },
            alpha,
        );
    }
    inner
}

/// Convenience container that wraps contents inside a floating Liquid Glass squircle card
/// (`GlassCard`, `12.0 pt` radius) and records its [`GlassPrimitive::card_pts`] in `out.glass_primitives`
/// when Liquid Glass is active (or paints a single solid fallback frame when disabled).
pub fn glass_card_frame<R>(
    ui: &mut Ui,
    out: &mut Output,
    is_light_surround: bool,
    opacity: f32,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<R> {
    let alpha = opacity.clamp(0.0, 1.0);
    let glass_active = crate::theme::is_liquid_glass_active(ui.ctx());
    let frame = if glass_active {
        egui::Frame::NONE
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::NONE)
            .inner_margin(Margin::same(10))
    } else {
        let (fill, rim) = crate::theme::solid_glass_fallback_colors(is_light_surround, 0.0, alpha);
        egui::Frame::NONE
            .fill(fill)
            .stroke(Stroke::new(1.0, rim))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(10))
    };
    let inner = frame.show(ui, |ui| {
        ui.multiply_opacity(alpha);
        add_contents(ui)
    });
    if glass_active {
        let rect = inner.response.rect;
        let hovered = ui.rect_contains_pointer(rect);
        emit_glass_card(
            out,
            rect,
            12.0,
            ui.ctx().pixels_per_point(),
            is_light_surround,
            if hovered { 1.0 } else { 0.0 },
            alpha,
        );
    }
    inner
}

/// Duration of section open/close height animations (ease-out, clipped).
pub const COLLAPSE_ANIM_S: f32 = 0.18;

/// Open fraction (0..=1, eased out) of a collapsible region keyed by `id`.
/// Snaps immediately (`0.0` or `1.0`) when *Reduce Motion* is enabled.
pub fn collapse_t(ctx: &egui::Context, id: egui::Id, open: bool) -> f32 {
    if crate::theme::is_reduce_motion(ctx) {
        if open { 1.0 } else { 0.0 }
    } else {
        ctx.animate_bool_with_time_and_easing(id, open, COLLAPSE_ANIM_S, egui::emath::easing::cubic_out)
    }
}

/// Runs `add_body` while `open_t > 0`, clipping the body to `open_t ×` its
/// natural height while animating (natural height is remembered per `id`, so
/// the clip is exact from the second frame on). Returns `None` when closed.
pub fn animated_body<R>(ui: &mut Ui, id: egui::Id, open_t: f32, add_body: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    let h_id = id.with("natural_h");
    if open_t <= 0.0 {
        return None;
    }
    // Tag the body as one group of slider rows: they share a label column (see `slider_label_need`).
    let group = egui::UiStackInfo::default().with_tag_value(SLIDER_GROUP_TAG, id);
    if open_t >= 1.0 {
        let top = ui.cursor().min.y;
        let res = ui.scope_builder(UiBuilder::new().ui_stack_info(group), add_body).inner;
        let h = ui.cursor().min.y - top;
        ui.ctx().data_mut(|d| d.insert_temp(h_id, h));
        return Some(res);
    }
    let known: f32 = ui.ctx().data(|d| d.get_temp(h_id)).unwrap_or(160.0);
    let width = ui.available_width();
    let top = ui.cursor().min;
    let clip = Rect::from_min_size(top, Vec2::new(width, (known * open_t).max(0.0)));
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(Rect::from_min_size(top, Vec2::new(width, 10_000.0)))
            .layout(Layout::top_down(Align::Min))
            .ui_stack_info(group),
    );
    child.shrink_clip_rect(clip);
    let res = add_body(&mut child);
    let full_h = child.min_rect().height();
    ui.ctx().data_mut(|d| d.insert_temp(h_id, full_h));
    ui.allocate_space(Vec2::new(width, clip.height()));
    ui.ctx().request_repaint();
    Some(res)
}

/// Collapsible inspector section with hairline top divider, animated chevron,
/// semibold title, optional right-side badge, and cleanly padded body.
pub fn collapsible_section<R>(
    ui: &mut Ui,
    p: &Palette,
    id: impl Hash,
    title: &str,
    default_open: bool,
    badge: Option<&str>,
    add_body: impl FnOnce(&mut Ui) -> R,
) -> Option<R> {
    let section_id = ui.make_persistent_id(hash_salt(id));
    let mut is_open = ui
        .ctx()
        .data_mut(|d| *d.get_persisted_mut_or(section_id, default_open));

    let width = ui.available_width().max(40.0);
    let header_h = 26.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, header_h), Sense::click());

    if resp.clicked() {
        is_open = !is_open;
        ui.ctx().data_mut(|d| d.insert_persisted(section_id, is_open));
    }

    let reduce_motion = crate::theme::is_reduce_motion(ui.ctx());
    let open_t = collapse_t(ui.ctx(), section_id.with("rot"), is_open);
    let hov_t = crate::theme::anim_bool(ui.ctx(), section_id.with("hov"), resp.hovered(), 0.10, reduce_motion);

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        // Hairline top divider
        painter.line_segment(
            [Pos2::new(rect.left(), rect.top() + 0.5), Pos2::new(rect.right(), rect.top() + 0.5)],
            Stroke::new(1.0, p.hairline),
        );

        let header_bg_rect = Rect::from_min_max(Pos2::new(rect.left(), rect.top() + 1.0), rect.max);
        if hov_t > 0.01 {
            let hov_bg = lerp_color(Color32::TRANSPARENT, p.hover, hov_t);
            painter.rect_filled(header_bg_rect, CornerRadius::same(5), hov_bg);
        }

        // Animated chevron rotating smoothly from right (0) to down (FRAC_PI_2)
        let center = Pos2::new(rect.left() + 9.0, rect.center().y + 0.5);
        let chev_color = lerp_color(p.secondary, p.text, hov_t);
        paint_rotated_chevron(painter, center, open_t * FRAC_PI_2, 1.8, 3.2, chev_color);

        // Semibold title
        let title_pos = Pos2::new(rect.left() + 20.0, rect.center().y + 0.5);
        painter.text(
            title_pos,
            Align2::LEFT_CENTER,
            title,
            FontId::new(11.5, semibold()),
            lerp_color(p.text.gamma_multiply(0.92), p.text, hov_t),
            );

        // Optional right-side pill badge
        if let Some(badge_text) = badge
            && !badge_text.is_empty()
        {
            let badge_galley = painter.layout_no_wrap(
                badge_text.to_owned(),
                FontId::new(10.5, FontFamily::Monospace),
                p.secondary,
            );
            let bw = badge_galley.size().x + 10.0;
            let bh = 16.0;
            let badge_rect = Rect::from_min_size(
                Pos2::new(rect.right() - bw - 4.0, rect.center().y - bh * 0.5 + 0.5),
                Vec2::new(bw, bh),
            );
            painter.rect_filled(badge_rect, CornerRadius::same(8), p.surface_elevated);
            painter.rect_stroke(badge_rect, CornerRadius::same(8), Stroke::new(1.0, p.hairline), StrokeKind::Inside);
            painter.galley(
                Pos2::new(badge_rect.center().x - badge_galley.size().x * 0.5, badge_rect.center().y - badge_galley.size().y * 0.5),
                badge_galley,
                p.secondary,
            );
        }
    }

    let body_t = collapse_t(ui.ctx(), section_id.with("body"), is_open);
    animated_body(ui, section_id, body_t, |ui| {
        ui.add_space(2.0);
        egui::Frame::NONE
            .inner_margin(egui::Margin { left: 4, right: 4, top: 2, bottom: 8 })
            .show(ui, |ui| add_body(ui))
            .inner
    })
}

/// Collapsible inspector section with an active-modification 5 pt accent dot
/// beside the title and a trailing `Icon::Reset` micro-button when `modified`
/// is true. Returns `true` when the reset micro-button is clicked.
pub fn collapsible_section_reset(
    ui: &mut Ui,
    p: &Palette,
    id: impl Hash,
    title: &str,
    default_open: bool,
    modified: bool,
    add_body: impl FnOnce(&mut Ui),
) -> bool {
    let section_id = ui.make_persistent_id(hash_salt(id));
    let mut is_open = ui
        .ctx()
        .data_mut(|d| *d.get_persisted_mut_or(section_id, default_open));

    let width = ui.available_width().max(40.0);
    let header_h = 26.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, header_h), Sense::hover());

    let reset_rect = Rect::from_min_size(
        Pos2::new(rect.right() - 24.0, rect.center().y - 9.5 + 0.5),
        Vec2::new(22.0, 19.0),
    );
    let toggle_rect = if modified {
        Rect::from_min_max(rect.min, Pos2::new((reset_rect.left() - 2.0).max(rect.left()), rect.max.y))
    } else {
        rect
    };

    let toggle_resp = ui.interact(toggle_rect, section_id.with("toggle"), Sense::click());
    if toggle_resp.clicked() {
        is_open = !is_open;
        ui.ctx().data_mut(|d| d.insert_persisted(section_id, is_open));
    }

    let mut reset_clicked = false;
    let mut reset_hovered = false;
    if modified {
        let reset_resp = ui.interact(reset_rect, section_id.with("reset"), Sense::click());
        reset_hovered = reset_resp.hovered();
        if reset_resp.clicked() {
            reset_clicked = true;
        }
    }

    let reduce_motion = crate::theme::is_reduce_motion(ui.ctx());
    let open_t = collapse_t(ui.ctx(), section_id.with("rot"), is_open);
    let hov_t = crate::theme::anim_bool(ui.ctx(), section_id.with("hov"), toggle_resp.hovered(), 0.10, reduce_motion);
    let reset_hov_t = crate::theme::anim_bool(
        ui.ctx(),
        section_id.with("reset_hov"),
        modified && reset_hovered,
        0.10,
        reduce_motion,
    );

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.line_segment(
            [Pos2::new(rect.left(), rect.top() + 0.5), Pos2::new(rect.right(), rect.top() + 0.5)],
            Stroke::new(1.0, p.hairline),
        );

        let header_bg_rect = Rect::from_min_max(Pos2::new(rect.left(), rect.top() + 1.0), rect.max);
        if hov_t > 0.01 {
            let hov_bg = lerp_color(Color32::TRANSPARENT, p.hover, hov_t);
            painter.rect_filled(header_bg_rect, CornerRadius::same(5), hov_bg);
        }

        // Animated rotating disclosure chevron
        let center = Pos2::new(rect.left() + 9.0, rect.center().y + 0.5);
        let chev_color = lerp_color(p.secondary, p.text, hov_t);
        paint_rotated_chevron(painter, center, open_t * FRAC_PI_2, 1.8, 3.2, chev_color);

        // Semibold title
        let title_galley = painter.layout_no_wrap(title.to_owned(), FontId::new(12.0, semibold()), p.text);
        let title_x = rect.left() + 20.0;
        let title_y = rect.center().y + 0.5 - title_galley.size().y * 0.5;
        let title_w = title_galley.size().x;
        painter.galley(Pos2::new(title_x, title_y), title_galley, p.text);

        if modified {
            // 5 pt accent dot beside the title
            let dot_x = (title_x + title_w + 7.5).min(reset_rect.left() - 6.0);
            painter.circle_filled(Pos2::new(dot_x, rect.center().y + 0.5), 2.5, p.accent);

            // Subtle trailing Reset micro-button
            if reset_hov_t > 0.01 {
                let reset_bg = lerp_color(Color32::TRANSPARENT, p.hover, reset_hov_t);
                painter.rect_filled(reset_rect, CornerRadius::same(4), reset_bg);
            }
            let fg = lerp_color(p.secondary, p.text, reset_hov_t);
            icons::paint(
                painter,
                Rect::from_center_size(reset_rect.center(), Vec2::splat(11.5)),
                Icon::Reset,
                fg,
            );
        }
    }

    let body_t = collapse_t(ui.ctx(), section_id.with("body"), is_open);
    animated_body(ui, section_id, body_t, |ui| {
        ui.add_space(2.0);
        egui::Frame::NONE
            .inner_margin(egui::Margin { left: 4, right: 4, top: 2, bottom: 8 })
            .show(ui, |ui| add_body(ui));
    });

    reset_clicked
}

fn smooth_bins(raw: &[u32; 256]) -> [f32; 256] {
    let mut out = [0.0f32; 256];
    out[0] = raw[0] as f32 * 0.75 + raw[1] as f32 * 0.25;
    for i in 1..255 {
        out[i] = raw[i - 1] as f32 * 0.25 + raw[i] as f32 * 0.50 + raw[i + 1] as f32 * 0.25;
    }
    out[255] = raw[254] as f32 * 0.25 + raw[255] as f32 * 0.75;
    out
}

fn paint_histogram_channel(
    painter: &egui::Painter,
    plot: Rect,
    bins: &[f32; 256],
    peak: f32,
    fill: Color32,
    stroke: Color32,
) {
    let mut mesh = Mesh::default();
    let mut crest = Vec::with_capacity(256);
    let w = plot.width().max(1.0);
    let h = plot.height().max(1.0);
    let base_y = plot.bottom();

    for (i, &v) in bins.iter().enumerate() {
        let t = i as f32 / 255.0;
        let x = plot.left() + t * w;
        let norm = (v / peak).clamp(0.0, 1.0);
        let y = base_y - norm * h;
        crest.push(Pos2::new(x, y));
        mesh.vertices.push(Vertex { pos: Pos2::new(x, y), uv: egui::epaint::WHITE_UV, color: fill });
        mesh.vertices.push(Vertex { pos: Pos2::new(x, base_y), uv: egui::epaint::WHITE_UV, color: fill });
    }
    for i in 0..255u32 {
        let a = i * 2;
        let b = a + 1;
        let c = a + 2;
        let d = a + 3;
        mesh.indices.extend_from_slice(&[a, b, c, b, d, c]);
    }
    painter.add(Shape::mesh(mesh));
    painter.add(Shape::Path(PathShape::line(crest, Stroke::new(1.1, stroke))));
}

/// Dark-backed overlapping filled-area RGB + Luma histogram widget.
///
/// Renders 256 lightly smoothed bins with translucent additive-feel R/G/B/Luma
/// curves, subtle 25% / 50% / 75% vertical quartile guides, and shadow/highlight
/// clipping indicator dots when bin 0 or bin 255 exceeds 1% of pixels.
pub fn histogram_widget(ui: &mut Ui, p: &Palette, hist: Option<&Histogram>, height: f32) {
    let h = height.max(48.0);
    let w = ui.available_width().max(80.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());

    if !ui.is_rect_visible(rect) {
        return;
    }

    let painter = ui.painter();
    let radius = CornerRadius::same(6);
    let bg = if p.dark { Color32::from_rgb(0x13, 0x13, 0x15) } else { Color32::from_rgb(0x1c, 0x1c, 0x1f) };
    painter.rect_filled(rect, radius, bg);

    let plot = rect.shrink2(Vec2::new(4.0, 5.0));

    // Vertical quartile guide lines at 25%, 50%, 75%
    let guide_stroke = Stroke::new(1.0, Color32::from_white_alpha(18));
    for frac in [0.25f32, 0.50, 0.75] {
        let gx = plot.left() + plot.width() * frac;
        painter.line_segment([Pos2::new(gx, rect.top() + 2.0), Pos2::new(gx, rect.bottom() - 2.0)], guide_stroke);
    }

    if let Some(hist) = hist {
        let r = smooth_bins(&hist.r);
        let g = smooth_bins(&hist.g);
        let b = smooth_bins(&hist.b);
        let luma = smooth_bins(&hist.luma);

        let interior_peak = (2..254)
            .map(|i| r[i].max(g[i]).max(b[i]).max(luma[i]))
            .fold(0.0f32, f32::max);
        let full_peak = (0..256)
            .map(|i| r[i].max(g[i]).max(b[i]).max(luma[i]))
            .fold(0.0f32, f32::max);
        let peak = if interior_peak > 0.0 { interior_peak } else { full_peak };

        if peak > 0.0 {
            paint_histogram_channel(
                painter,
                plot,
                &r,
                peak,
                Color32::from_rgba_unmultiplied(235, 66, 61, 108),
                Color32::from_rgba_unmultiplied(245, 96, 90, 210),
            );
            paint_histogram_channel(
                painter,
                plot,
                &g,
                peak,
                Color32::from_rgba_unmultiplied(61, 198, 98, 108),
                Color32::from_rgba_unmultiplied(96, 224, 130, 210),
            );
            paint_histogram_channel(
                painter,
                plot,
                &b,
                peak,
                Color32::from_rgba_unmultiplied(64, 146, 248, 114),
                Color32::from_rgba_unmultiplied(104, 174, 255, 215),
            );
            paint_histogram_channel(
                painter,
                plot,
                &luma,
                peak,
                Color32::from_rgba_unmultiplied(235, 235, 242, 58),
                Color32::from_rgba_unmultiplied(245, 245, 250, 185),
            );

            // Clipping indicators when bin 0 or bin 255 exceeds 1% of total pixels
            let total: u64 = hist.luma.iter().map(|&v| v as u64).sum();
            if total > 0 {
                let threshold = (total as f64) * 0.01;
                let shadow_clip = (hist.r[0].max(hist.g[0]).max(hist.b[0]).max(hist.luma[0]) as f64) > threshold;
                let highlight_clip =
                    (hist.r[255].max(hist.g[255]).max(hist.b[255]).max(hist.luma[255]) as f64) > threshold;

                if shadow_clip {
                    painter.circle_filled(
                        Pos2::new(rect.left() + 7.5, rect.top() + 7.5),
                        2.6,
                        Color32::from_rgb(0x5a, 0xa8, 0xff),
                    );
                }
                if highlight_clip {
                    painter.circle_filled(
                        Pos2::new(rect.right() - 7.5, rect.top() + 7.5),
                        2.6,
                        Color32::from_rgb(0xff, 0x5c, 0x52),
                    );
                }
            }
        }
    } else {
        // Calm subtle empty baseline when no histogram is loaded yet
        painter.line_segment(
            [Pos2::new(plot.left(), plot.bottom() - 1.0), Pos2::new(plot.right(), plot.bottom() - 1.0)],
            Stroke::new(1.0, Color32::from_white_alpha(26)),
        );
    }

    painter.rect_stroke(rect, radius, Stroke::new(1.0, p.pill_stroke), StrokeKind::Inside);
}

/// 11-segment Ansel Adams Zone System tonal reference strip (`Zone 0` black
/// through `Zone X` pure white) drawn directly beneath the histogram.
pub fn zone_strip(ui: &mut Ui, p: &Palette, height: f32) {
    let _ = interactive_zone_strip_with_height(ui, p, height.max(6.0), None, None);
}

/// Clickable 11-Zone Ansel Adams strip (`0, I..X`, `14 pt` height, `3 pt` gap,
/// chip grey `(z + 0.5) / 11.0`). Clicking zone `z` returns `Some(next_active_zone)`
/// toggling `active_zone`, and highlights `hovered_zone` with a crisp indicator border.
pub fn interactive_zone_strip(
    ui: &mut Ui,
    p: &Palette,
    active_zone: Option<u8>,
    hovered_zone: Option<u8>,
) -> Option<Option<u8>> {
    interactive_zone_strip_with_height(ui, p, 14.0, active_zone, hovered_zone)
}

fn interactive_zone_strip_with_height(
    ui: &mut Ui,
    p: &Palette,
    height: f32,
    active_zone: Option<u8>,
    hovered_zone: Option<u8>,
) -> Option<Option<u8>> {
    const ZONES: [&str; 11] = ["0", "I", "II", "III", "IV", "V", "VI", "VII", "VIII", "IX", "X"];
    const ZONE_NAMES: [&str; 11] = [
        "Zone 0", "Zone I", "Zone II", "Zone III", "Zone IV", "Zone V", "Zone VI", "Zone VII", "Zone VIII",
        "Zone IX", "Zone X",
    ];
    let h = height.max(8.0);
    let w = ui.available_width().max(80.0);
    let gap = 3.0f32;
    let (rect, outer_resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());

    let chip_w = ((rect.width() - gap * 10.0) / 11.0).max(4.0);
    let mut toggled = None;

    for (i, (&short, &tip)) in ZONES.iter().zip(ZONE_NAMES.iter()).enumerate() {
        let z = i as u8;
        let x0 = rect.left() + (i as f32) * (chip_w + gap);
        let x1 = if i == 10 { rect.right() } else { (x0 + chip_w).min(rect.right()) };
        let chip = Rect::from_min_max(Pos2::new(x0, rect.top()), Pos2::new(x1, rect.bottom()));
        let resp = ui
            .interact(chip, outer_resp.id.with(("zone-chip", i)), Sense::click())
            .on_hover_text(tip);
        if resp.clicked() {
            toggled = Some(if active_zone == Some(z) { None } else { Some(z) });
        }

        if ui.is_rect_visible(chip) {
            let painter = ui.painter();
            let luma = (((z as f32 + 0.5) / 11.0) * 255.0).round().clamp(0.0, 255.0) as u8;
            let fill = Color32::from_gray(luma);
            let cr = CornerRadius::same(2);
            painter.rect_filled(chip, cr, fill);

            let is_active = active_zone == Some(z);
            let is_hovered = hovered_zone == Some(z) || resp.hovered();
            if is_active {
                painter.rect_stroke(chip, cr, Stroke::new(1.8, p.accent), StrokeKind::Inside);
            } else if is_hovered {
                let border = if z <= 5 { Color32::WHITE } else { p.accent };
                painter.rect_stroke(chip, cr, Stroke::new(1.3, border), StrokeKind::Inside);
            } else {
                let subtle = if z <= 5 { Color32::from_white_alpha(28) } else { Color32::from_black_alpha(48) };
                painter.rect_stroke(chip, cr, Stroke::new(0.75, subtle), StrokeKind::Inside);
            }

            if h >= 12.0 && chip.width() >= 11.0 {
                let label_color = if z <= 5 {
                    Color32::from_rgba_unmultiplied(0xf0, 0xf0, 0xf5, if is_active { 245 } else { 175 })
                } else {
                    Color32::from_rgba_unmultiplied(0x18, 0x18, 0x1c, if is_active { 245 } else { 185 })
                };
                painter.text(
                    chip.center(),
                    Align2::CENTER_CENTER,
                    short,
                    FontId::new(8.0, if is_active { semibold() } else { FontFamily::Proportional }),
                    label_color,
                );
            }
        }
    }

    toggled
}

/// Compact removable filter pill chip (`label ×`). Returns `true` when dismissed.
pub fn filter_chip(ui: &mut Ui, p: &Palette, label: &str) -> bool {
    let font = FontId::new(11.5, FontFamily::Proportional);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, p.accent);
    let close_size = 9.0;
    let h_pad = 8.0;
    let gap = 5.0;
    let width = h_pad + galley.size().x + gap + close_size + h_pad;
    let height = 21.0;

    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let radius = CornerRadius::same(11);
        let bg = p.accent.gamma_multiply(if hovered {
            if p.dark { 0.30 } else { 0.22 }
        } else if p.dark {
            0.20
        } else {
            0.13
        });
        let stroke = Stroke::new(1.0, p.accent.gamma_multiply(if p.dark { 0.48 } else { 0.38 }));
        ui.painter().rect_filled(rect, radius, bg);
        ui.painter().rect_stroke(rect, radius, stroke, StrokeKind::Inside);

        let text_pos = Pos2::new(rect.left() + h_pad, rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(text_pos, galley, p.accent);

        let close_center = Pos2::new(rect.right() - h_pad - close_size * 0.5, rect.center().y);
        let close_rect = Rect::from_center_size(close_center, Vec2::splat(close_size));
        icons::paint(ui.painter(), close_rect, Icon::Close, if hovered { p.text } else { p.accent });
    }
    resp.clicked()
}

/// Interactive 5-star rating bar with gold filled stars and subtle outline stars.
///
/// Clicking the currently active star clears the rating to `0`.
pub fn star_rating_bar(ui: &mut Ui, p: &Palette, rating: u8, size: f32) -> Option<u8> {
    let star_size = size.max(10.0);
    let gap = (star_size * 0.22).max(2.0);
    let hit_pad = 2.0;
    let total_w = star_size * 5.0 + gap * 4.0 + hit_pad * 2.0;
    let total_h = star_size + hit_pad * 2.0;

    let (outer_rect, outer_resp) = ui.allocate_exact_size(Vec2::new(total_w, total_h), Sense::hover());

    let mut hovered_star: Option<u8> = None;
    let mut clicked_star: Option<u8> = None;
    let mut rects = [Rect::NOTHING; 5];

    for (i, slot) in rects.iter_mut().enumerate() {
        let star_num = (i + 1) as u8;
        let x = outer_rect.left() + hit_pad + (i as f32) * (star_size + gap);
        let r = Rect::from_min_size(Pos2::new(x, outer_rect.top() + hit_pad), Vec2::splat(star_size));
        *slot = r;
        let resp = ui.interact(r.expand(gap * 0.45), outer_resp.id.with(("star", i)), Sense::click());
        if resp.hovered() {
            hovered_star = Some(star_num);
        }
        if resp.clicked() {
            clicked_star = Some(star_num);
        }
    }

    if ui.is_rect_visible(outer_rect) {
        let preview = hovered_star.unwrap_or(rating);
        for (i, &r) in rects.iter().enumerate() {
            let star_num = (i + 1) as u8;
            let filled = star_num <= preview;
            let icon = if filled { Icon::StarFilled } else { Icon::StarOutline };
            let color = if filled {
                if hovered_star.is_some() && star_num > rating {
                    p.star_gold.gamma_multiply(0.72)
                } else {
                    p.star_gold
                }
            } else {
                p.tertiary
            };
            icons::paint(ui.painter(), r, icon, color);
        }
    }

    clicked_star.map(|k| if k == rating { 0 } else { k })
}

pub const COLOR_LABELS: [&str; 7] = ["red", "orange", "yellow", "green", "blue", "purple", "pink"];

/// Seven macOS Finder / Mirume colour-label dots (Red, Orange, Yellow, Green,
/// Blue, Purple, Pink). Clicking the active dot clears the label (`Some(None)`).
pub fn color_label_picker(ui: &mut Ui, p: &Palette, current: Option<&str>) -> Option<Option<&'static str>> {
    let dot_d = 12.5;
    let cell = 19.0;
    let gap = 2.5;
    let total_w = cell * (COLOR_LABELS.len() as f32) + gap * ((COLOR_LABELS.len() - 1) as f32);
    let (outer_rect, outer_resp) = ui.allocate_exact_size(Vec2::new(total_w, cell), Sense::hover());

    let mut result = None;

    for (i, &name) in COLOR_LABELS.iter().enumerate() {
        let x = outer_rect.left() + (i as f32) * (cell + gap);
        let cell_rect = Rect::from_min_size(Pos2::new(x, outer_rect.top()), Vec2::splat(cell));
        let resp = ui.interact(cell_rect, outer_resp.id.with(("color_label", i)), Sense::click());
        let is_active = current.is_some_and(|c| c.eq_ignore_ascii_case(name));

        if resp.clicked() {
            result = Some(if is_active { None } else { Some(name) });
        }

        if ui.is_rect_visible(cell_rect) {
            let fill = color_label_rgb(name).unwrap_or(p.accent);
            let hovered = resp.hovered();
            let radius = if hovered { dot_d * 0.5 + 0.7 } else { dot_d * 0.5 };
            let center = cell_rect.center();

            if is_active {
                ui.painter().circle_stroke(center, radius + 2.3, Stroke::new(1.5, fill));
            } else if hovered {
                ui.painter().circle_stroke(center, radius + 2.0, Stroke::new(1.0, p.pill_stroke));
            }
            ui.painter().circle_filled(center, radius, fill);
            ui.painter().circle_stroke(
                center,
                radius,
                Stroke::new(0.8, Color32::from_black_alpha(if p.dark { 75 } else { 45 })),
            );
            if is_active {
                let ck_rect = Rect::from_center_size(center, Vec2::splat(8.0));
                icons::paint(ui.painter(), ck_rect, Icon::Check, Color32::WHITE);
            }
        }
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Palette, SystemLook};

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Face {
        Info,
        Edit,
    }

    #[test]
    fn all_widgets_render_without_panicking_in_dark_and_light() {
        for dark in [true, false] {
            let p = Palette::new(SystemLook { dark, accent: None });
            let ctx = egui::Context::default();
            crate::theme::apply(&ctx, &p);

            let mut face = Face::Info;
            let mut exposure = 0.25f32;
            let mut hist = Histogram::default();
            hist.r[64] = 120;
            hist.g[128] = 240;
            hist.b[192] = 180;
            hist.luma[128] = 300;
            hist.luma[0] = 20;
            hist.luma[255] = 25;

            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let _ = chrome_icon_button(ui, &p, Icon::Sidebar, true, "Sidebar");
                let _ = chrome_icon_button(ui, &p, Icon::Inspector, false, "Inspector");
                let _ = toolbar_pill_button(ui, &p, Some(Icon::Filter), "Rating", false);
                let _ = toolbar_pill_button(ui, &p, Some(Icon::Sort), "Date", true);
                let _ = mode_pill(
                    ui,
                    &p,
                    &mut face,
                    &[(Face::Info, Icon::Info, "Info"), (Face::Edit, Icon::Sliders, "Edit")],
                );
                let row = sidebar_row(ui, &p, Icon::Folder, "2026 Trips — Very Long Folder Name", Some(42), true, 12.0, Some(true));
                assert!(!row.clicked);
                let s = precision_slider(ui, &p, "exp", "Exposure", &mut exposure, -5.0..=5.0, 0.0, 2, " EV");
                assert!(!s.changed);
                let mut kelvin = 5500.0f32;
                let sk = precision_slider_gradient(
                    ui,
                    &p,
                    "temp",
                    "Temp",
                    &mut kelvin,
                    2500.0..=12000.0,
                    5500.0,
                    0,
                    " K",
                    SliderGradient::Kelvin,
                );
                assert!(!sk.changed);
                let mut tint = 0.0f32;
                let st = precision_slider_gradient(
                    ui,
                    &p,
                    "tint",
                    "Tint",
                    &mut tint,
                    -150.0..=150.0,
                    0.0,
                    0,
                    "",
                    SliderGradient::Tint,
                );
                assert!(!st.changed);
                let body = collapsible_section(ui, &p, "sec_light", "Light", true, Some("2"), |ui| {
                    histogram_widget(ui, &p, Some(&hist), 76.0);
                    zone_strip(ui, &p, 8.0);
                    histogram_widget(ui, &p, None, 60.0);
                    42
                });
                assert_eq!(body, Some(42));
                let reset = collapsible_section_reset(ui, &p, "sec_color", "Color", true, true, |ui| {
                    ui.label("color body");
                });
                assert!(!reset);
                assert!(!filter_chip(ui, &p, "5★"));
                assert_eq!(star_rating_bar(ui, &p, 3, 14.0), None);
                assert_eq!(color_label_picker(ui, &p, Some("blue")), None);
            });
            out.textures_delta.clear();
        }
    }

    #[test]
    fn slider_formatting_avoids_negative_zero() {
        assert_eq!(format_slider_value(-0.0, 2, " EV", true), "0.00 EV");
        assert_eq!(format_slider_value(1.25, 2, " EV", true), "+1.25 EV");
        assert_eq!(format_slider_value(-0.5, 2, " EV", true), "-0.50 EV");
        assert_eq!(format_slider_value(5500.0, 0, " K", false), "5500 K");
        assert_eq!(parse_slider_input("+1.25 EV", " EV"), Some(1.25));
        assert_eq!(parse_slider_input("-0,50", ""), Some(-0.5));
        assert_eq!(parse_slider_input("5500 K", " K"), Some(5500.0));
        assert_eq!(parse_slider_input("abc", ""), None);
    }

    #[test]
    fn lerp_color_blends_opaque_and_translucent_cleanly() {
        let hover = Color32::from_white_alpha(15);
        assert_eq!(lerp_color(Color32::TRANSPARENT, hover, 0.0), Color32::TRANSPARENT);
        assert_eq!(lerp_color(Color32::TRANSPARENT, hover, 1.0), hover);
        let mid = lerp_color(Color32::from_rgb(0, 100, 200), Color32::from_rgb(100, 200, 0), 0.5);
        assert_eq!(mid, Color32::from_rgb(50, 150, 100));
    }
}

#[cfg(test)]
mod slider_layout_tests {
    use super::*;

    #[test]
    fn slider_row_is_compact_and_columns_leave_a_usable_track() {
        const { assert!(SLIDER_ROW_H <= 24.0) }; // single-row slider must be ~22 pt
        for width in [180.0_f32, 240.0, 292.0, 340.0, 480.0] {
            for need in [0.0_f32, 60.0, 200.0] {
                let (label, readout) = slider_columns(width, need);
                let track = width - label - readout - 2.0 * SLIDER_GAP;
                assert!(track >= 40.0, "track {track} too short at width {width}");
                assert!(readout >= 56.0);
                assert!((40.0..=96.0).contains(&label));
            }
        }
        // Normal inspector width (292 pt) with short labels ("Saturation" ≈ 60 pt):
        // the column follows the labels, leaving the track ≥ 140 pt.
        let (label, readout) = slider_columns(292.0, 62.0);
        assert!((label - 62.0).abs() < 0.01);
        assert!(292.0 - label - readout - 2.0 * SLIDER_GAP >= 140.0);
        // A long label never takes more than 30 % of the row; it is truncated instead.
        assert!(slider_columns(292.0, 200.0).0 <= 292.0 * 0.30 + 0.01);
    }

    #[test]
    fn animated_body_clips_to_open_fraction_and_skips_when_closed() {
        let ctx = egui::Context::default();
        let mut heights = Vec::new();
        for t in [0.0_f32, 0.5, 1.0] {
            let mut ran = false;
            let mut h = 0.0;
            // Several frames so the natural height is remembered by the clip.
            for _ in 0..3 {
                let mut full = ctx.run_ui(Default::default(), |ui| {
                    let id = ui.make_persistent_id("body");
                    let before = ui.cursor().min.y;
                    ran |= animated_body(ui, id, t, |ui| {
                        ui.allocate_space(Vec2::new(10.0, 100.0));
                    })
                    .is_some();
                    h = ui.cursor().min.y - before;
                });
                full.textures_delta.clear();
            }
            heights.push((ran, h));
        }
        assert!(!heights[0].0);
        assert!(heights[1].0 && heights[1].1 > 40.0 && heights[1].1 < 70.0, "{heights:?}");
        assert!(heights[2].0 && heights[2].1 >= 100.0 && heights[2].1 < 108.0, "{heights:?}");
    }

    #[test]
    fn slider_label_column_resets_on_locale_switch_and_inspector_narrowing() {
        use crate::i18n::Language;
        use crate::theme::SystemLook;

        let ctx = egui::Context::default();
        let p = Palette::new(SystemLook { dark: true, accent: None });

        // Frame 1 (German, wide 320 pt inspector): wide German label grows column.
        crate::theme::set_ui_language(&ctx, Language::German);
        let mut de_need = 0.0_f32;
        let mut full = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 200.0))),
                ..Default::default()
            },
            |ui| {
                de_need = slider_label_need(ui, 92.0, 300.0);
                let mut v = 0.0_f32;
                let _ = precision_slider(ui, &p, "s1", "Dynamische Helligkeit", &mut v, -1.0..=1.0, 0.0, 2, "");
            },
        );
        full.textures_delta.clear();
        assert!(de_need >= 92.0);

        // Frame 2 (switch DE -> EN at same width): cached width must immediately reset to short English label.
        crate::theme::set_ui_language(&ctx, Language::English);
        let mut en_need = 0.0_f32;
        let mut full2 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 200.0))),
                ..Default::default()
            },
            |ui| {
                en_need = slider_label_need(ui, 44.0, 300.0);
            },
        );
        full2.textures_delta.clear();
        assert!(
            (en_need - 44.0).abs() < 0.01,
            "SliderLabelColumn must reset immediately on DE -> EN locale switch, got {en_need}"
        );

        // Frame 3 (same EN locale, wide width with a 90 pt label, then Frame 4 narrowed to 210 pt):
        // narrowing the inspector must reset the bucket so column doesn't stay stuck at 90 pt.
        let mut full3 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 200.0))),
                ..Default::default()
            },
            |ui| {
                let _ = slider_label_need(ui, 90.0, 300.0);
            },
        );
        full3.textures_delta.clear();

        let mut narrow_need = 0.0_f32;
        let mut full4 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(210.0, 200.0))),
                ..Default::default()
            },
            |ui| {
                narrow_need = slider_label_need(ui, 46.0, 200.0);
            },
        );
        full4.textures_delta.clear();
        assert!(
            (narrow_need - 46.0).abs() < 0.01,
            "SliderLabelColumn must reset when inspector width bucket shrinks, got {narrow_need}"
        );
    }

    #[test]
    fn collapsible_section_snaps_immediately_when_reduce_motion_is_enabled() {
        use crate::theme::SystemLook;

        let ctx = egui::Context::default();
        let p = Palette::new(SystemLook { dark: true, accent: None });
        crate::theme::set_reduce_motion(&ctx, true);

        let id = egui::Id::unique("reduce-motion-snap-test");
        assert_eq!(collapse_t(&ctx, id, false), 0.0);
        assert_eq!(collapse_t(&ctx, id, true), 1.0);
        assert_eq!(collapse_t(&ctx, id, false), 0.0);

        // Toggle a `collapsible_section` open by clicking its header: body must reach full height
        // on the very same frame without intermediate animation frames.
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(280.0, 400.0));
        let mut header_center = Pos2::ZERO;
        let mut ran_closed = false;
        let mut full1 = ctx.run_ui(
            egui::RawInput { screen_rect: Some(screen), ..Default::default() },
            |ui| {
                let before = ui.cursor().min;
                let res = collapsible_section(ui, &p, "rm_sec", "Tone", false, None, |ui| {
                    ui.allocate_space(Vec2::new(100.0, 80.0));
                    true
                });
                ran_closed = res.is_some();
                header_center = Pos2::new(before.x + 40.0, before.y + 13.0);
            },
        );
        full1.textures_delta.clear();
        assert!(!ran_closed);

        // Click header to open
        let mut body_h = 0.0_f32;
        let mut ran_open = false;
        let mut full2 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![
                    egui::Event::PointerMoved(header_center),
                    egui::Event::PointerButton {
                        pos: header_center,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                    egui::Event::PointerButton {
                        pos: header_center,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ui| {
                let start_y = ui.cursor().min.y;
                let res = collapsible_section(ui, &p, "rm_sec", "Tone", false, None, |ui| {
                    ui.allocate_space(Vec2::new(100.0, 80.0));
                    true
                });
                ran_open = res.is_some();
                body_h = ui.cursor().min.y - start_y;
            },
        );
        full2.textures_delta.clear();
        assert!(ran_open, "collapsible_section must open immediately on click with reduce_motion");
        assert!(
            body_h >= 26.0 + 80.0,
            "collapsible_section must snap to full height with zero animation under reduce_motion, got {body_h}"
        );
    }
}
