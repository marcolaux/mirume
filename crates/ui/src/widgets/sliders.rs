use std::hash::Hash;
use std::ops::RangeInclusive;
use std::time::{Duration, Instant};

use egui::epaint::{Mesh, Vertex};
use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    Align, Align2, Color32, CornerRadius, FontFamily, FontId, Key, Layout, Pos2, Rect, Sense, Shape, Stroke,
    StrokeKind, Ui, UiBuilder, Vec2,
};

use super::hash_salt;
use crate::theme::{Palette, lerp_color};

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
pub(super) const SLIDER_GAP: f32 = 6.0;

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
pub(super) const SLIDER_GROUP_TAG: &str = "mirume-slider-group";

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
pub(super) fn slider_label_need(ui: &Ui, label_width: f32, row_width: f32) -> f32 {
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
