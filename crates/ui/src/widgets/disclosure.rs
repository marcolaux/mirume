use std::f32::consts::FRAC_PI_2;
use std::hash::Hash;

use egui::epaint::PathShape;
use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    Align, Align2, Color32, CornerRadius, FontFamily, FontId, Layout, Pos2, Rect, Response, Sense, Shape, Stroke,
    StrokeKind, Ui, UiBuilder, Vec2,
};

use super::hash_salt;
use super::sliders::SLIDER_GROUP_TAG;
use crate::icons::{self, Icon};
use crate::theme::{Palette, lerp_color, semibold};

/// Paints a crisp 2-segment disclosure chevron rotated by `angle` radians
/// (`0.0` = pointing right, `FRAC_PI_2` = pointing down).
pub(super) fn paint_rotated_chevron(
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
    sidebar_row_tinted(ui, p, icon, label, count, selected, indent, disclosure, sense, None, None)
}

/// Sidebar row with optional semantic icon tint and right-aligned tinted count pill
/// (used for the pinned `Culled` amber and `Trash` crimson footer rows).
#[allow(clippy::too_many_arguments)]
pub fn sidebar_row_tinted(
    ui: &mut Ui,
    p: &Palette,
    icon: Icon,
    label: &str,
    count: Option<usize>,
    selected: bool,
    indent: f32,
    disclosure: Option<bool>,
    sense: Sense,
    icon_tint: Option<Color32>,
    badge_pill_tint: Option<Color32>,
) -> SidebarRowOut {
    let height = 26.0;
    let width = ui.available_width().max(40.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), sense);

    let chevron_rect = disclosure.map(|_| {
        Rect::from_min_size(Pos2::new(rect.left() + 4.0 + indent, rect.top()), Vec2::new(16.0, height))
    });

    // Rows act as the button goes down, like `NSOutlineView`: no wait for the release, and a
    // little pointer drift during the click can no longer turn it into a drag that selects nothing.
    // Fallback to `interact_pos` handles single-frame trackpad tap-to-click where press+release coalesce.
    let (primary_pressed, press_origin, interact_pos) = ui.ctx().input(|i| {
        (
            i.pointer.primary_pressed(),
            i.pointer.press_origin(),
            i.pointer.interact_pos(),
        )
    });
    let press = (primary_pressed && resp.hovered())
        .then_some(press_origin.or(interact_pos))
        .flatten()
        .filter(|pt| rect.contains(*pt));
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
        let base_icon_tint = icon_tint.unwrap_or(p.accent);
        let icon_color = lerp_color(base_icon_tint.gamma_multiply(0.88), base_icon_tint, sel_t.max(hov_t * 0.6));
        let icon_rect = Rect::from_center_size(Pos2::new(x + icon_size * 0.5, rect.center().y), Vec2::splat(icon_size));
        icons::paint(ui.painter(), icon_rect, icon, icon_color);
        x += icon_size + 7.0;

        // Right-aligned tabular count badge (optionally painted as a semantic pill when > 0)
        let mut right_limit = rect.right() - 8.0;
        if let Some(n) = count {
            let count_text = n.to_string();
            if n > 0 && let Some(pill_tint) = badge_pill_tint {
                let count_font = FontId::new(10.5, FontFamily::Monospace);
                let count_galley = ui.painter().layout_no_wrap(count_text, count_font, pill_tint);
                let pill_w = (count_galley.size().x + 11.0).max(20.0);
                let pill_rect = Rect::from_min_size(
                    Pos2::new(right_limit - pill_w, rect.center().y - 8.0),
                    Vec2::new(pill_w, 16.0),
                );
                ui.painter().rect_filled(pill_rect, CornerRadius::same(8), pill_tint.gamma_multiply(0.18));
                let text_pos = Pos2::new(
                    pill_rect.center().x - count_galley.size().x * 0.5,
                    pill_rect.center().y - count_galley.size().y * 0.5,
                );
                ui.painter().galley(text_pos, count_galley, pill_tint);
                right_limit = pill_rect.left() - 6.0;
            } else {
                let count_font = FontId::new(11.0, FontFamily::Monospace);
                let count_color = lerp_color(p.tertiary, p.secondary, sel_t);
                let count_galley = ui.painter().layout_no_wrap(count_text, count_font, count_color);
                let count_w = count_galley.size().x;
                let count_pos = Pos2::new(right_limit - count_w, rect.center().y - count_galley.size().y * 0.5);
                ui.painter().galley(count_pos, count_galley, count_color);
                right_limit = count_pos.x - 6.0;
            }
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
