use egui::{
    Align2, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2,
};

use crate::i18n::Language;
use crate::state::{Action, Frame, Output};
use crate::theme::{self, semibold};

use super::*;

/// Returns the width reserved for the Swift-style `DateTimelineScroller` (`52 pt`),
/// or `0.0` when hidden (non-date sort, fewer than 2 day bands, or narrow pane).
pub fn scrubber_inset(f: &Frame<'_>, width: f32) -> f32 {
    if f.filter.sort.groups_by_day() && f.day_bands.len() >= 2 && width > 260.0 {
        SCRUBBER_WIDTH
    } else {
        0.0
    }
}


/// Renders the `52 pt` left-edge flat `.bar` `DateTimelineScroller` (`DateTimelineScroller.swift` parity).
pub fn paint_date_timeline(ui: &mut Ui, scrubber_rect: Rect, f: &Frame<'_>, out: &mut Output) {
    paint_date_timeline_with_spans(ui, scrubber_rect, &[], false, f, out);
}

/// Renders the `52 pt` left-edge flat `.bar` `DateTimelineScroller` using exact laid-out
/// `day_spans` (`(day, start_frac, end_frac)`) when non-empty and falling back to
/// `f.day_bands` cumulative counts otherwise. Never emits a floating 3D `GlassCard`.
pub fn paint_date_timeline_with_spans(
    ui: &mut Ui,
    scrubber_rect: Rect,
    day_spans: &[(i32, f32, f32)],
    reduce_motion: bool,
    f: &Frame<'_>,
    out: &mut Output,
) {
    if scrubber_rect.width() < 8.0
        || scrubber_rect.height() < 24.0
        || (day_spans.is_empty() && f.day_bands.is_empty())
    {
        return;
    }

    let p = f.palette;
    let lang = f.tr.language();
    let resp = ui
        .interact(
            scrubber_rect,
            ui.make_persistent_id("date-timeline-scrubber"),
            Sense::click_and_drag(),
        )
        .on_hover_cursor(CursorIcon::Grab);
    if resp.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    }

    // Flat `.bar` / `p.panel` left track + crisp 1 pt right vertical hairline divider.
    if ui.is_rect_visible(scrubber_rect) {
        ui.painter().rect_filled(scrubber_rect, CornerRadius::ZERO, p.panel);
        ui.painter().vline(
            scrubber_rect.max.x - 0.5,
            scrubber_rect.y_range(),
            Stroke::new(1.0, p.hairline),
        );
    }

    let track_h = scrubber_rect.height().max(1.0);
    let vis = f.grid_visible_fraction.clamp(0.0, 1.0);
    let thumb_h = (vis * track_h).clamp(22.0, track_h);
    let travel = (track_h - thumb_h).max(0.0);

    let mut frac = f.grid_scroll_fraction.clamp(0.0, 1.0);
    // Scrub from the moment the button goes down (Swift `DragGesture(minimumDistance: 0)`),
    // not after egui's 6 pt drag threshold or on release:
    // - Initial press-to-jump emits `GridScrollFractionEased` (~140 ms cubic ease-out).
    // - Once the pointer drags (> 1 pt), continuous scrubbing emits 1:1 `GridScrollFraction`
    //   with zero rubber-band lag.
    let scrub_state_key = ui.make_persistent_id("date-timeline-scrubber-drag-state");
    if resp.is_pointer_button_down_on()
        && let Some(pos) = resp.interact_pointer_pos().or_else(|| ui.ctx().input(|i| i.pointer.latest_pos()))
    {
        let ptr_frac = ((pos.y - scrubber_rect.top()) / track_h).clamp(0.0, 1.0);
        let next = if vis < 0.9999 {
            ((ptr_frac - vis * 0.5) / (1.0 - vis)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let just_pressed = ui.ctx().input(|i| i.pointer.primary_pressed());
        if just_pressed {
            ui.ctx().data_mut(|d| d.insert_temp(scrub_state_key, (pos.y, false)));
            frac = next;
            out.actions.push(Action::GridScrollFractionEased(next));
        } else if let Some((start_y, mut dragging)) = ui.ctx().data(|d| d.get_temp::<(f32, bool)>(scrub_state_key)) {
            if !dragging && (pos.y - start_y).abs() > 1.0 {
                dragging = true;
                ui.ctx().data_mut(|d| d.insert_temp(scrub_state_key, (start_y, true)));
            }
            if dragging {
                frac = next;
                out.actions.push(Action::GridScrollFraction(next));
            }
        } else {
            frac = next;
            out.actions.push(Action::GridScrollFraction(next));
        }
    } else {
        ui.ctx().data_mut(|d| d.remove_temp::<(f32, bool)>(scrub_state_key));
    }

    let painter = ui.painter().with_clip_rect(scrubber_rect);

    // Proportional day-density bands from `st.extra.day_spans` (or fallback `f.day_bands`).
    let even_fill = if p.dark { Color32::from_white_alpha(16) } else { Color32::from_black_alpha(13) };
    let odd_fill = if p.dark { Color32::from_white_alpha(7) } else { Color32::from_black_alpha(5) };

    let mut band_spans: Vec<(f32, f32, i32)> = Vec::new();
    let mut last_painted_y = f32::NEG_INFINITY;
    let mut band_parity = 0usize;
    if !day_spans.is_empty() {
        band_spans.reserve(day_spans.len());
        for &(day, s, e) in day_spans {
            let start_f = s.clamp(0.0, 1.0);
            let end_f = e.clamp(start_f, 1.0);
            let y0 = scrubber_rect.top() + start_f * track_h;
            let y1 = (scrubber_rect.top() + end_f * track_h).max(y0 + 1.0);
            // Coalesce sub-pixel bands on multi-year libraries so we never emit
            // thousands of overlapping 1 px rects per frame.
            if y1 - last_painted_y >= 1.5 {
                let draw_y0 = y0.max(last_painted_y);
                let fill = if band_parity.is_multiple_of(2) { even_fill } else { odd_fill };
                painter.rect_filled(
                    Rect::from_min_max(Pos2::new(scrubber_rect.left(), draw_y0), Pos2::new(scrubber_rect.right() - 1.0, y1)),
                    CornerRadius::ZERO,
                    fill,
                );
                last_painted_y = y1;
                band_parity += 1;
            }
            band_spans.push((start_f, end_f, day));
        }
    } else {
        let total_weight: f32 = f.day_bands.iter().map(|b| b.count.max(1) as f32).sum::<f32>().max(1.0);
        band_spans.reserve(f.day_bands.len());
        let mut acc = 0.0f32;
        for band in f.day_bands {
            let start_f = acc / total_weight;
            acc += band.count.max(1) as f32;
            let end_f = (acc / total_weight).min(1.0);
            let y0 = scrubber_rect.top() + start_f * track_h;
            let y1 = (scrubber_rect.top() + end_f * track_h).max(y0 + 1.0);
            if y1 - last_painted_y >= 1.5 {
                let draw_y0 = y0.max(last_painted_y);
                let fill = if band_parity.is_multiple_of(2) { even_fill } else { odd_fill };
                painter.rect_filled(
                    Rect::from_min_max(Pos2::new(scrubber_rect.left(), draw_y0), Pos2::new(scrubber_rect.right() - 1.0, y1)),
                    CornerRadius::ZERO,
                    fill,
                );
                last_painted_y = y1;
                band_parity += 1;
            }
            band_spans.push((start_f, end_f, band.day));
        }
    }

    // Horizontal month-turn rules + clean localized month & year labels (`p.secondary` / `p.muted`,
    // proper dark-mode AND light-mode contrast — never hardcoded white ink!).
    const MIN_LABEL_GAP: f32 = 30.0;
    const LABEL_INSET: f32 = 6.0;
    let mut prev_ym: Option<(i64, u32)> = None;
    let mut last_drawn_y: Option<f32> = None;
    let mut last_shown_year: Option<i64> = None;

    for &(start_f, _end_f, day) in &band_spans {
        let (year, month, _) = civil_from_days(day);
        if prev_ym == Some((year, month)) {
            continue;
        }
        prev_ym = Some((year, month));

        let y = scrubber_rect.top() + start_f * track_h;
        if last_drawn_y.is_some_and(|ly| y - ly < MIN_LABEL_GAP) {
            continue;
        }
        last_drawn_y = Some(y);

        painter.hline(
            (scrubber_rect.left() + LABEL_INSET)..=(scrubber_rect.right() - 2.0),
            y + 0.5,
            Stroke::new(1.0, p.muted.gamma_multiply(0.60)),
        );
        painter.text(
            Pos2::new(scrubber_rect.left() + LABEL_INSET, y + 2.0),
            Align2::LEFT_TOP,
            short_month(month, lang),
            FontId::new(10.0, semibold()),
            p.secondary,
        );
        if last_shown_year != Some(year) {
            last_shown_year = Some(year);
            painter.text(
                Pos2::new(scrubber_rect.left() + LABEL_INSET, y + 14.0),
                Align2::LEFT_TOP,
                year.to_string(),
                FontId::new(10.0, FontFamily::Proportional),
                p.muted,
            );
        }
    }

    // Active viewport-span thumb
    let thumb_y = scrubber_rect.top() + frac * travel;
    let thumb_rect = Rect::from_min_size(
        Pos2::new(scrubber_rect.left() + 2.0, thumb_y),
        Vec2::new((scrubber_rect.width() - 5.0).max(8.0), thumb_h),
    );
    let is_dragging = resp.dragged();
    let drag_t = theme::anim_bool(ui.ctx(), resp.id.with("drag"), is_dragging, 0.10, reduce_motion);
    painter.rect_filled(
        thumb_rect,
        CornerRadius::same(4),
        p.accent.gamma_multiply(0.20 + 0.10 * drag_t),
    );
    painter.rect_stroke(
        thumb_rect,
        CornerRadius::same(4),
        Stroke::new(1.5, p.accent.gamma_multiply(0.85)),
        StrokeKind::Inside,
    );

    // Date callout pill positioned just to the RIGHT of the 52 pt left track,
    // visible continuously on hover AND while actively dragging/scrubbing.
    let is_scrubbing = is_dragging || resp.is_pointer_button_down_on();
    let show_callout = resp.hovered() || is_scrubbing;
    let pill_alpha = theme::anim_bool(
        ui.ctx(),
        resp.id.with("date_pill"),
        show_callout,
        ChromeTiming::QUICK_FADE,
        reduce_motion,
    );
    let last_y_id = resp.id.with("date_pill_y");
    let active_ptr_y = if is_scrubbing {
        resp.interact_pointer_pos()
            .or_else(|| ui.ctx().input(|i| i.pointer.latest_pos()))
            .map(|pos| pos.y)
    } else {
        resp.hover_pos().map(|pos| pos.y)
    };
    if let Some(y) = active_ptr_y {
        ui.ctx().data_mut(|d| d.insert_temp(last_y_id, y));
    }
    if pill_alpha > 0.01 {
        let pointer_y = active_ptr_y
            .or_else(|| ui.ctx().data(|d| d.get_temp::<f32>(last_y_id)))
            .unwrap_or_else(|| thumb_rect.center().y);
        let hover_frac = ((pointer_y - scrubber_rect.top()) / track_h).clamp(0.0, 1.0);
        let hovered_day = band_spans
            .iter()
            .find(|&&(s, e, _)| hover_frac >= s && hover_frac < e)
            .or_else(|| band_spans.iter().find(|&&(s, e, _)| hover_frac >= s && hover_frac <= e))
            .or_else(|| band_spans.last())
            .map(|&(_, _, d)| d);
        if let Some(day) = hovered_day {
            let (year, month, dom) = civil_from_days(day);
            let label = format!("{dom} {} {year}", short_month(month, lang));
            let fg_painter = ui
                .ctx()
                .layer_painter(LayerId::new(Order::Foreground, resp.id.with("hover_callout")));
            let galley = fg_painter.layout_no_wrap(
                label,
                FontId::new(11.0, semibold()),
                p.text.gamma_multiply(pill_alpha),
            );
            let pill_h = 24.0;
            let pill_w = (galley.size().x + 16.0).max(48.0);
            let py = (pointer_y - pill_h * 0.5)
                .clamp(scrubber_rect.top() + 2.0, (scrubber_rect.bottom() - pill_h - 2.0).max(scrubber_rect.top()));
            let pill_rect = Rect::from_min_size(Pos2::new(scrubber_rect.right() + 6.0, py), Vec2::new(pill_w, pill_h));
            fg_painter.rect_filled(
                pill_rect,
                CornerRadius::same(6),
                p.surface_elevated.gamma_multiply(pill_alpha),
            );
            fg_painter.rect_stroke(
                pill_rect,
                CornerRadius::same(6),
                Stroke::new(1.0, p.pill_stroke.gamma_multiply(pill_alpha)),
                StrokeKind::Inside,
            );
            fg_painter.galley(
                Pos2::new(
                    pill_rect.center().x - galley.size().x * 0.5,
                    pill_rect.center().y - galley.size().y * 0.5,
                ),
                galley,
                p.text.gamma_multiply(pill_alpha),
            );
        }
    }
}


pub(super) fn civil_from_days(days: i32) -> (i64, u32, u32) {
    let z = i64::from(days) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

pub(super) fn short_month(month: u32, lang: Language) -> &'static str {
    const EN: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    const DE: [&str; 12] = ["Jan", "Feb", "Mär", "Apr", "Mai", "Jun", "Jul", "Aug", "Sep", "Okt", "Nov", "Dez"];
    let idx = month.saturating_sub(1).min(11) as usize;
    match lang {
        Language::English => EN[idx],
        Language::German => DE[idx],
    }
}

pub(super) fn full_month(month: u32, lang: Language) -> &'static str {
    const EN: [&str; 12] = [
        "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November",
        "December",
    ];
    const DE: [&str; 12] = [
        "Januar", "Februar", "März", "April", "Mai", "Juni", "Juli", "August", "September", "Oktober", "November",
        "Dezember",
    ];
    let idx = month.saturating_sub(1).min(11) as usize;
    match lang {
        Language::English => EN[idx],
        Language::German => DE[idx],
    }
}

pub(super) fn weekday_name(days: i32, lang: Language) -> &'static str {
    const EN: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    const DE: [&str; 7] = ["Sonntag", "Montag", "Dienstag", "Mittwoch", "Donnerstag", "Freitag", "Samstag"];
    let idx = (i64::from(days) + 4).rem_euclid(7) as usize;
    match lang {
        Language::English => EN[idx],
        Language::German => DE[idx],
    }
}

pub(crate) fn format_day_localized(days: i32, lang: Language) -> String {
    let (y, m, d) = civil_from_days(days);
    let wd = weekday_name(days, lang);
    let mo = full_month(m, lang);
    match lang {
        Language::English => format!("{wd}, {mo} {d}, {y}"),
        Language::German => format!("{wd}, {d}. {mo} {y}"),
    }
}

#[cfg(test)]
pub(crate) fn format_day(days: i32) -> String {
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

