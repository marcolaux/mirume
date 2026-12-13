//! Refined macOS photography UI widgets: chrome buttons, floating segmented
//! pills, sidebar rows, Capture One–style precision sliders, collapsible
//! sections, RGB+Luma histogram, filter chips, star rating bar, and colour
//! label picker.

use std::collections::hash_map::DefaultHasher;
use std::f32::consts::FRAC_PI_2;
use std::hash::{Hash, Hasher};
use std::ops::RangeInclusive;

use egui::epaint::{Mesh, PathShape, Vertex};
use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    Align2, Color32, CornerRadius, FontFamily, FontId, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind, Ui,
    Vec2,
};
use mirume_develop::Histogram;

use crate::icons::{self, Icon};
use crate::theme::{Palette, color_label_rgb, semibold};

fn hash_salt(id: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    id.hash(&mut h);
    h.finish()
}

/// A 28×22 subtle rounded macOS corner chrome button with vector iconography.
pub fn chrome_icon_button(ui: &mut Ui, p: &Palette, icon: Icon, active: bool, tooltip: &str) -> Response {
    let size = Vec2::new(28.0, 22.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let pressed = resp.is_pointer_button_down_on();
        let bg = if active {
            if pressed {
                p.accent.gamma_multiply(if p.dark { 0.34 } else { 0.24 })
            } else if hovered {
                p.accent.gamma_multiply(if p.dark { 0.28 } else { 0.20 })
            } else {
                p.accent.gamma_multiply(if p.dark { 0.22 } else { 0.14 })
            }
        } else if pressed {
            if p.dark { Color32::from_white_alpha(26) } else { Color32::from_black_alpha(22) }
        } else if hovered {
            p.hover
        } else {
            Color32::TRANSPARENT
        };
        let radius = CornerRadius::same(6);
        if bg != Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, radius, bg);
        }
        if active {
            ui.painter().rect_stroke(
                rect,
                radius,
                Stroke::new(1.0, p.accent.gamma_multiply(if p.dark { 0.45 } else { 0.35 })),
                StrokeKind::Inside,
            );
        }
        let fg = if active {
            p.accent
        } else if hovered {
            p.text
        } else {
            p.secondary
        };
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
    let text_color = if active { p.accent } else { p.text };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, text_color);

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
        let radius = CornerRadius::same(12);

        let bg = if active {
            if pressed {
                p.accent.gamma_multiply(if p.dark { 0.32 } else { 0.22 })
            } else if hovered {
                p.accent.gamma_multiply(if p.dark { 0.26 } else { 0.18 })
            } else {
                p.accent.gamma_multiply(if p.dark { 0.20 } else { 0.13 })
            }
        } else if pressed {
            p.pill_active
        } else if hovered {
            if p.dark { Color32::from_rgb(0x42, 0x42, 0x47) } else { Color32::from_rgb(0xe3, 0xe3, 0xe8) }
        } else {
            p.pill_bg
        };

        let stroke = if active {
            Stroke::new(1.0, p.accent.gamma_multiply(if p.dark { 0.55 } else { 0.45 }))
        } else {
            Stroke::new(1.0, p.pill_stroke)
        };

        ui.painter().rect_filled(rect, radius, bg);
        ui.painter().rect_stroke(rect, radius, stroke, StrokeKind::Inside);

        let mut x = rect.left() + h_pad;
        if let Some(ic) = icon {
            let fg = if active { p.accent } else if hovered { p.text } else { p.secondary };
            let icon_rect = Rect::from_center_size(Pos2::new(x + icon_size * 0.5, rect.center().y), Vec2::splat(icon_size));
            icons::paint(ui.painter(), icon_rect, ic, fg);
            x += icon_size + icon_gap;
        }
        if !label.is_empty() {
            let text_pos = Pos2::new(x, rect.center().y - galley.size().y * 0.5);
            ui.painter().galley(text_pos, galley, text_color);
        }
    }
    resp
}

/// Floating macOS capsule segmented pill matching Swift Mirume's `ModePill`.
///
/// Renders a translucent capsule with a 1 px rim stroke and an elevated active
/// segment. Returns `true` when `*current` changes.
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

    let mut seg_widths = Vec::with_capacity(items.len());
    let mut galleys = Vec::with_capacity(items.len());
    for &(val, _icon, label) in items {
        let is_selected = *current == val;
        let font = if is_selected {
            FontId::new(12.0, semibold())
        } else {
            FontId::new(12.0, FontFamily::Proportional)
        };
        let color = if is_selected { p.text } else { p.secondary };
        if label.is_empty() {
            seg_widths.push(34.0);
            galleys.push(None);
        } else {
            let galley = ui.painter().layout_no_wrap(label.to_owned(), font, color);
            let w = 9.0 + icon_size + 5.0 + galley.size().x + 10.0;
            seg_widths.push(w);
            galleys.push(Some(galley));
        }
    }

    let total_width = outer_pad * 2.0
        + seg_widths.iter().sum::<f32>()
        + seg_gap * (items.len().saturating_sub(1) as f32);

    let (outer_rect, outer_resp) = ui.allocate_exact_size(Vec2::new(total_width, total_height), Sense::hover());
    let outer_radius = CornerRadius::same((total_height * 0.5).round() as u8);
    if ui.is_rect_visible(outer_rect) {
        ui.painter().rect_filled(outer_rect, outer_radius, p.pill_bg);
        ui.painter().rect_stroke(outer_rect, outer_radius, Stroke::new(1.0, p.pill_stroke), StrokeKind::Inside);
    }

    let mut changed = false;
    let mut x = outer_rect.left() + outer_pad;
    let seg_radius = CornerRadius::same((seg_height * 0.5).round() as u8);

    for (idx, (&(val, icon, label), &w)) in items.iter().zip(seg_widths.iter()).enumerate() {
        let seg_rect = Rect::from_min_size(Pos2::new(x, outer_rect.top() + outer_pad), Vec2::new(w, seg_height));
        let seg_id = outer_resp.id.with(("mode_pill_seg", idx));
        let resp = ui.interact(seg_rect, seg_id, Sense::click());
        let is_selected = *current == val;
        let hovered = resp.hovered();

        if resp.clicked() && !is_selected {
            *current = val;
            changed = true;
        }

        if ui.is_rect_visible(seg_rect) {
            if is_selected {
                ui.painter().rect_filled(seg_rect, seg_radius, p.pill_active);
                let rim = if p.dark { Color32::from_white_alpha(24) } else { Color32::from_black_alpha(18) };
                ui.painter().rect_stroke(seg_rect, seg_radius, Stroke::new(1.0, rim), StrokeKind::Inside);
            } else if hovered {
                ui.painter().rect_filled(seg_rect, seg_radius, p.hover);
            }

            let fg = if is_selected || hovered { p.text } else { p.secondary };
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
        if label.is_empty() {
            let _ = resp;
        }
        x += w + seg_gap;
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
    let height = 26.0;
    let width = ui.available_width().max(40.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());

    let chevron_rect = disclosure.map(|_| {
        Rect::from_min_size(Pos2::new(rect.left() + 4.0 + indent, rect.top()), Vec2::new(16.0, height))
    });

    let pointer_in_chevron = chevron_rect.is_some_and(|cr| {
        resp.interact_pointer_pos().is_some_and(|pos| cr.contains(pos))
    });

    let toggle_expanded = resp.clicked() && pointer_in_chevron;
    let clicked = resp.clicked() && !pointer_in_chevron;
    let middle_clicked = resp.middle_clicked();

    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let radius = CornerRadius::same(6);
        let bg = if selected {
            p.accent.gamma_multiply(if p.dark { 0.28 } else { 0.16 })
        } else if hovered {
            p.hover
        } else {
            Color32::TRANSPARENT
        };
        if bg != Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, radius, bg);
        }

        let mut x = rect.left() + 8.0 + indent;

        if let (Some(expanded), Some(cr)) = (disclosure, chevron_rect) {
            let chev_icon = if expanded { Icon::ChevronDown } else { Icon::ChevronRight };
            let chev_color = if selected {
                p.accent
            } else if hovered {
                p.text
            } else {
                p.tertiary
            };
            let ic_rect = Rect::from_center_size(cr.center(), Vec2::splat(11.0));
            icons::paint(ui.painter(), ic_rect, chev_icon, chev_color);
            x = cr.right() + 2.0;
        }

        let icon_size = 14.0;
        let icon_color = if selected { p.accent } else { p.secondary };
        let icon_rect = Rect::from_center_size(Pos2::new(x + icon_size * 0.5, rect.center().y), Vec2::splat(icon_size));
        icons::paint(ui.painter(), icon_rect, icon, icon_color);
        x += icon_size + 7.0;

        // Right-aligned tabular count badge
        let mut right_limit = rect.right() - 8.0;
        if let Some(n) = count {
            let count_text = n.to_string();
            let count_font = FontId::new(11.0, FontFamily::Monospace);
            let count_color = if selected { p.text.gamma_multiply(0.85) } else { p.tertiary };
            let count_galley = ui.painter().layout_no_wrap(count_text, count_font, count_color);
            let count_w = count_galley.size().x;
            let count_pos = Pos2::new(right_limit - count_w, rect.center().y - count_galley.size().y * 0.5);
            ui.painter().galley(count_pos, count_galley, count_color);
            right_limit = count_pos.x - 6.0;
        }

        // Single-line truncated label
        let label_w = (right_limit - x).max(0.0);
        if label_w > 4.0 {
            let text_color = if selected { p.text } else { p.text.gamma_multiply(0.92) };
            let font = if selected {
                FontId::new(12.5, semibold())
            } else {
                FontId::new(12.5, FontFamily::Proportional)
            };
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

/// Interaction output of [`precision_slider`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PrecisionSliderOut {
    pub changed: bool,
    pub dragging: bool,
    pub stopped: bool,
}

fn format_slider_value(v: f32, decimals: usize, suffix: &str, signed: bool) -> String {
    let clean = if v.abs() < 0.5 * 10f32.powi(-(decimals as i32)).min(1e-5) { 0.0 } else { v };
    let sign = if signed && clean > 0.0 { "+" } else { "" };
    if suffix.is_empty() {
        format!("{sign}{clean:.decimals$}")
    } else {
        format!("{sign}{clean:.decimals$}{suffix}")
    }
}

/// Capture One / Swift Mirume precision slider.
///
/// Features a crisp label + tabular numeric readout on top (click or double-click
/// the readout, or double-click the label/track, to reset to `default_value`),
/// a 3 px groove with a default tick mark, an accent bar from `default_value`
/// to `value`, an 11 px circular thumb, and Option/Alt fine-adjustment dragging.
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
    let min = *range.start();
    let max = *range.end();
    let span = (max - min).max(1e-6);
    let signed = min < 0.0 && max > 0.0;

    let base_id = ui.make_persistent_id(hash_salt(id));
    let width = ui.available_width().max(80.0);
    let header_h = 16.0;
    let track_h = 16.0;
    let total_h = header_h + track_h;

    let (full_rect, _) = ui.allocate_exact_size(Vec2::new(width, total_h), Sense::hover());
    let header_rect = Rect::from_min_size(full_rect.min, Vec2::new(width, header_h));
    let track_rect = Rect::from_min_size(Pos2::new(full_rect.left(), full_rect.top() + header_h), Vec2::new(width, track_h));

    let is_modified = (*value - default_value).abs() > span * 1e-4;
    let readout_text = format_slider_value(*value, decimals, suffix, signed);
    let readout_font = FontId::new(11.0, FontFamily::Monospace);
    let readout_color = if is_modified { p.text } else { p.secondary };
    let readout_galley = ui.painter().layout_no_wrap(readout_text, readout_font, readout_color);
    let readout_w = (readout_galley.size().x + 8.0).max(36.0);

    let readout_rect = Rect::from_min_max(
        Pos2::new(header_rect.right() - readout_w, header_rect.top()),
        header_rect.max,
    );
    let label_rect = Rect::from_min_max(
        header_rect.min,
        Pos2::new(readout_rect.left() - 4.0, header_rect.bottom()),
    );

    let label_resp = ui.interact(label_rect, base_id.with("label"), Sense::click());
    let readout_resp = ui.interact(readout_rect, base_id.with("readout"), Sense::click());
    let track_resp = ui.interact(track_rect, base_id.with("track"), Sense::click_and_drag());

    let mut out = PrecisionSliderOut::default();

    let thumb_r = 5.5;
    let track_left = track_rect.left() + thumb_r;
    let track_right = (track_rect.right() - thumb_r).max(track_left + 1.0);
    let track_w = (track_right - track_left).max(1.0);

    // Reset on readout click/double-click, label double-click, or track double-click
    let reset_requested = readout_resp.clicked()
        || readout_resp.double_clicked()
        || label_resp.double_clicked()
        || track_resp.double_clicked();

    if reset_requested {
        let clamped_def = default_value.clamp(min, max);
        if (*value - clamped_def).abs() > 1e-7 {
            *value = clamped_def;
            out.changed = true;
            out.stopped = true;
        }
    } else if track_resp.dragged() {
        out.dragging = true;
        let alt = ui.input(|i| i.modifiers.alt);
        let next = if alt {
            let dx = track_resp.drag_delta().x;
            (*value + (dx / track_w) * span * 0.12).clamp(min, max)
        } else if let Some(pos) = track_resp.interact_pointer_pos() {
            let t = ((pos.x - track_left) / track_w).clamp(0.0, 1.0);
            (min + t * span).clamp(min, max)
        } else {
            *value
        };
        if (next - *value).abs() > 1e-7 {
            *value = next;
            out.changed = true;
        }
    } else if track_resp.clicked()
        && let Some(pos) = track_resp.interact_pointer_pos()
    {
        let t = ((pos.x - track_left) / track_w).clamp(0.0, 1.0);
        let next = (min + t * span).clamp(min, max);
        if (next - *value).abs() > 1e-7 {
            *value = next;
            out.changed = true;
            out.stopped = true;
        }
    }

    if track_resp.drag_stopped() {
        out.stopped = true;
    }

    // Paint
    if ui.is_rect_visible(full_rect) {
        let painter = ui.painter();

        // Label on left (truncated if narrow)
        let label_color = if is_modified || track_resp.hovered() || track_resp.dragged() {
            p.text
        } else {
            p.secondary
        };
        let label_w = label_rect.width().max(0.0);
        if label_w > 4.0 {
            let mut job = LayoutJob::single_section(
                label.to_owned(),
                TextFormat {
                    font_id: FontId::new(12.0, FontFamily::Proportional),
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

        // Value readout pill on right
        if readout_resp.hovered() {
            painter.rect_filled(readout_rect, CornerRadius::same(4), p.hover);
        }
        let readout_pos = Pos2::new(
            readout_rect.right() - 4.0 - readout_galley.size().x,
            readout_rect.center().y - readout_galley.size().y * 0.5,
        );
        painter.galley(readout_pos, readout_galley, readout_color);

        // Track groove (3 px tall capsule)
        let cy = track_rect.center().y;
        let groove = Rect::from_min_max(Pos2::new(track_left, cy - 1.5), Pos2::new(track_right, cy + 1.5));
        painter.rect_filled(groove, CornerRadius::same(2), p.slider_track);

        let val_t = ((*value - min) / span).clamp(0.0, 1.0);
        let def_t = ((default_value - min) / span).clamp(0.0, 1.0);
        let val_x = track_left + val_t * track_w;
        let def_x = track_left + def_t * track_w;

        // Default center tick mark
        painter.line_segment(
            [Pos2::new(def_x, cy - 3.5), Pos2::new(def_x, cy + 3.5)],
            Stroke::new(1.0, p.tertiary),
        );

        // Active accent bar from default_value to current value
        if (val_x - def_x).abs() > 0.75 {
            let fill_rect = Rect::from_min_max(
                Pos2::new(val_x.min(def_x), cy - 1.5),
                Pos2::new(val_x.max(def_x), cy + 1.5),
            );
            painter.rect_filled(fill_rect, CornerRadius::same(2), p.accent);
        }

        // Crisp 11 px circular thumb with subtle shadow & border
        let active_thumb = track_resp.hovered() || track_resp.dragged();
        let r = if active_thumb { 6.0 } else { thumb_r };
        let thumb_center = Pos2::new(val_x, cy);
        painter.circle_filled(
            Pos2::new(thumb_center.x, thumb_center.y + 0.9),
            r,
            Color32::from_black_alpha(if p.dark { 105 } else { 52 }),
        );
        let thumb_fill = if p.dark { Color32::from_rgb(0xf2, 0xf2, 0xf5) } else { Color32::WHITE };
        let thumb_stroke = if track_resp.dragged() {
            Stroke::new(1.25, p.accent)
        } else {
            Stroke::new(1.0, Color32::from_black_alpha(if p.dark { 120 } else { 64 }))
        };
        painter.circle_filled(thumb_center, r, thumb_fill);
        painter.circle_stroke(thumb_center, r, thumb_stroke);
    }

    out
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

    let openness = ui.ctx().animate_bool(section_id.with("anim"), is_open);

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        // Hairline top divider
        painter.line_segment(
            [Pos2::new(rect.left(), rect.top() + 0.5), Pos2::new(rect.right(), rect.top() + 0.5)],
            Stroke::new(1.0, p.hairline),
        );

        let header_bg_rect = Rect::from_min_max(Pos2::new(rect.left(), rect.top() + 1.0), rect.max);
        if resp.hovered() {
            painter.rect_filled(header_bg_rect, CornerRadius::same(5), p.hover);
        }

        // Animated chevron rotating cleanly from right (0) to down (FRAC_PI_2)
        let angle = openness * FRAC_PI_2;
        let center = Pos2::new(rect.left() + 9.0, rect.center().y + 0.5);
        let rot = |dx: f32, dy: f32| -> Pos2 {
            let (s, c) = angle.sin_cos();
            Pos2::new(center.x + dx * c - dy * s, center.y + dx * s + dy * c)
        };
        let chev_pts = vec![rot(-1.8, -3.2), rot(1.8, 0.0), rot(-1.8, 3.2)];
        let chev_color = if resp.hovered() { p.text } else { p.secondary };
        painter.add(Shape::Path(PathShape::line(chev_pts, Stroke::new(1.35, chev_color))));

        // Semibold title
        let title_pos = Pos2::new(rect.left() + 20.0, rect.center().y + 0.5);
        painter.text(
            title_pos,
            Align2::LEFT_CENTER,
            title,
            FontId::new(12.0, semibold()),
            p.text,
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

    if is_open {
        let res = ui
            .scope(|ui| {
                ui.add_space(2.0);
                let inner = egui::Frame::NONE
                    .inner_margin(egui::Margin { left: 4, right: 4, top: 2, bottom: 8 })
                    .show(ui, |ui| add_body(ui));
                inner.inner
            })
            .inner;
        Some(res)
    } else {
        None
    }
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

const COLOR_LABELS: [&str; 6] = ["red", "orange", "yellow", "green", "blue", "purple"];

/// Six macOS Finder / Mirume colour-label dots (Red, Orange, Yellow, Green,
/// Blue, Purple). Clicking the active dot clears the label (`Some(None)`).
pub fn color_label_picker(ui: &mut Ui, p: &Palette, current: Option<&str>) -> Option<Option<&'static str>> {
    let dot_d = 13.0;
    let cell = 20.0;
    let gap = 3.0;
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
                let body = collapsible_section(ui, &p, "sec_light", "Light", true, Some("2"), |ui| {
                    histogram_widget(ui, &p, Some(&hist), 76.0);
                    histogram_widget(ui, &p, None, 60.0);
                    42
                });
                assert_eq!(body, Some(42));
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
    }
}
