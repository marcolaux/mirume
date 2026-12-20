use egui::{
    Align2, Color32, CornerRadius, CursorIcon, FontId, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, Vec2,
};
use mirume_session::Item as SessionItem;

use crate::icons::{self, Icon};
use crate::state::{Action, CompareChoice, Frame, Output, WindowUi};
use crate::theme::{Palette, color_label_rgb, semibold};

use super::hud_pills::paint_compare_glass_badge;
use super::*;

// ---- Multi-Image Locked Full View Overlay -----------------------------------

/// Renders tile borders, compact caption pills, mouse-wheel scroll, and click
/// hit-testing for locked multi-image full-view mode (`multi_items.len() >= 2`).
/// Uses the exact same `multi_grid_rects` geometry as `mirume_viewer` so UI
/// tile borders and hit targets align 1:1 with the GPU tiles underneath.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_multi_viewer_overlay(
    ui: &mut Ui,
    photo: Rect,
    pane_id: u64,
    multi_items: &[SessionItem],
    pointer_in_filmstrip: bool,
    st: &mut WindowUi,
    p: &Palette,
    f: &Frame<'_>,
) -> Option<Action> {
    let viewport = [photo.min.x, photo.min.y, photo.width(), photo.height()];
    let mut scroll_pts = st.viewer_multi_scroll_pts.get(&pane_id).copied().unwrap_or(0.0);
    let mut layout = multi_grid_rects(
        multi_items.len(),
        viewport,
        MULTI_PAD_TOP_PTS,
        MULTI_PAD_BOTTOM_PTS,
        MULTI_PAD_SIDE_PTS,
        MULTI_GAP_PTS,
        MULTI_MIN_CELL_PTS,
        scroll_pts,
    );

    if layout.max_scroll > 0.0 {
        let pointer_in_photo = !pointer_in_filmstrip
            && ui.ctx().input(|i| i.pointer.hover_pos()).is_some_and(|pos| photo.contains(pos));
        if pointer_in_photo {
            let scroll_y = ui.ctx().input(|i| {
                let mut raw_y = 0.0_f32;
                for ev in &i.raw.events {
                    if let egui::Event::MouseWheel { unit, delta, .. } = ev {
                        let scale = match unit {
                            egui::MouseWheelUnit::Point => 1.0,
                            egui::MouseWheelUnit::Line => 24.0,
                            egui::MouseWheelUnit::Page => 200.0,
                        };
                        raw_y += delta.y * scale;
                    }
                }
                if raw_y.abs() > 0.01 { raw_y } else { i.smooth_scroll_delta.y }
            });
            if scroll_y.abs() > 0.05 {
                let next_scroll = (scroll_pts - scroll_y).clamp(0.0, layout.max_scroll);
                if (next_scroll - scroll_pts).abs() > 0.01 {
                    scroll_pts = next_scroll;
                    layout = multi_grid_rects(
                        multi_items.len(),
                        viewport,
                        MULTI_PAD_TOP_PTS,
                        MULTI_PAD_BOTTOM_PTS,
                        MULTI_PAD_SIDE_PTS,
                        MULTI_GAP_PTS,
                        MULTI_MIN_CELL_PTS,
                        scroll_pts,
                    );
                }
            }
        }
        st.viewer_multi_scroll_pts.insert(pane_id, scroll_pts.clamp(0.0, layout.max_scroll));
    } else {
        st.viewer_multi_scroll_pts.remove(&pane_id);
    }

    let primary_key = f.selected_item.map(|i| i.key);
    let is_light_surround = f.surround_bg.is_light();
    let painter = ui.painter().with_clip_rect(photo);
    let radius = CornerRadius::same(6);
    let mut pending_click: Option<Action> = None;

    // Suppress Survey View tile `double_clicked()` for ~300 ms right after clicking
    // a hover `×` remove button so fast double-clicking `×` never accidentally opens
    // whichever tile reflows under the cursor.
    let remove_cooldown_key = ui.make_persistent_id(("viewer-multi-remove-cooldown", pane_id));
    let now_s = ui.ctx().input(|i| i.time);
    let last_remove_s: Option<f64> = ui.ctx().data(|d| d.get_temp(remove_cooldown_key));
    let suppress_double_click = last_remove_s.is_some_and(|t| now_s >= t && (now_s - t) < 0.30);
    let remove_tip = f.tr.t("viewer-survey-remove");

    for (idx, (item, cell)) in multi_items.iter().zip(layout.cells.iter()).enumerate() {
        let cell_rect = Rect::from_min_size(Pos2::new(cell[0], cell[1]), Vec2::new(cell[2], cell[3]));
        if !cell_rect.intersects(photo) {
            continue;
        }
        let hit_rect = cell_rect.intersect(photo);
        let id = ui.make_persistent_id(("viewer-multi-cell", pane_id, item.key, idx));
        let resp = ui.interact(hit_rect, id, Sense::click());
        let is_primary = primary_key == Some(item.key);

        // Subtle hover `×` "Remove from selection" corner button when >1 tile is selected.
        let remove_rect = if multi_items.len() > 1 && cell_rect.width() >= 48.0 && cell_rect.height() >= 48.0 {
            let candidate = Rect::from_center_size(
                Pos2::new(cell_rect.max.x - 16.0, cell_rect.min.y + 16.0),
                Vec2::splat(20.0),
            );
            photo.contains_rect(candidate).then_some(candidate)
        } else {
            None
        };
        let remove_resp = remove_rect.map(|rr| {
            ui.interact(rr, id.with("survey-remove"), Sense::click())
                .on_hover_text(remove_tip.as_str())
        });
        let remove_hovered = remove_resp.as_ref().is_some_and(Response::hovered);
        let remove_clicked = remove_resp.as_ref().is_some_and(Response::clicked);
        let hovered = resp.hovered() || remove_hovered || ui.rect_contains_pointer(hit_rect);

        if remove_clicked {
            ui.ctx().data_mut(|d| d.insert_temp(remove_cooldown_key, now_s));
            pending_click = Some(Action::ViewerMultiClick {
                pane_id,
                file_key: item.key,
                double: false,
                toggle: true,
            });
        } else if resp.double_clicked() {
            if !suppress_double_click {
                let toggle = ui.ctx().input(|i| i.modifiers.command || i.modifiers.mac_cmd || i.modifiers.ctrl);
                pending_click = Some(Action::ViewerMultiClick {
                    pane_id,
                    file_key: item.key,
                    double: true,
                    toggle,
                });
            }
        } else if resp.clicked() {
            let toggle = ui.ctx().input(|i| i.modifiers.command || i.modifiers.mac_cmd || i.modifiers.ctrl);
            pending_click = Some(Action::ViewerMultiClick {
                pane_id,
                file_key: item.key,
                double: false,
                toggle,
            });
        }

        // Rejected dim veil + crisp top-left `✕` badge matching Grid rejection craft.
        if item.is_rejected {
            painter.rect_filled(cell_rect, radius, Color32::from_black_alpha(if p.dark { 104 } else { 68 }));
            if cell_rect.width() >= 36.0 && cell_rect.height() >= 36.0 {
                let rej_pill = Rect::from_min_size(
                    Pos2::new(cell_rect.min.x + 7.0, cell_rect.min.y + 7.0),
                    Vec2::splat(20.0),
                );
                let rej_r = CornerRadius::same(6);
                painter.rect_filled(rej_pill, rej_r, Color32::from_rgba_unmultiplied(0x14, 0x14, 0x18, 212));
                painter.rect_stroke(
                    rej_pill,
                    rej_r,
                    Stroke::new(1.0, p.danger.gamma_multiply(0.75)),
                    StrokeKind::Inside,
                );
                icons::paint(
                    &painter,
                    Rect::from_center_size(rej_pill.center(), Vec2::splat(11.0)),
                    Icon::Reject,
                    p.danger,
                );
            }
        }

        // Subtle rounded tile border (brighter / accent ring for primary or hovered tile).
        if is_primary {
            painter.rect_stroke(cell_rect, radius, Stroke::new(2.0, p.accent), StrokeKind::Outside);
        } else if hovered {
            let hover_col = if is_light_surround {
                Color32::from_black_alpha(128)
            } else {
                Color32::from_white_alpha(165)
            };
            painter.rect_stroke(cell_rect, radius, Stroke::new(1.5, hover_col), StrokeKind::Inside);
        } else {
            let idle_col = if is_light_surround {
                Color32::from_black_alpha(40)
            } else {
                Color32::from_white_alpha(36)
            };
            painter.rect_stroke(cell_rect, radius, Stroke::new(1.0, idle_col), StrokeKind::Inside);
        }

        // Paint hover `×` corner button smoothly on tile hover.
        if let Some(rr) = remove_rect {
            let vis_t = crate::theme::anim_bool(
                ui.ctx(),
                id.with("survey-remove-vis"),
                hovered,
                0.12,
                st.extra.reduce_motion,
            );
            if vis_t > 0.02 {
                let btn_hov_t = crate::theme::anim_bool(
                    ui.ctx(),
                    id.with("survey-remove-hov"),
                    remove_hovered,
                    0.09,
                    st.extra.reduce_motion,
                );
                let bg_alpha = ((176.0 + 48.0 * btn_hov_t) * vis_t).round().clamp(0.0, 255.0) as u8;
                let bg = Color32::from_rgba_unmultiplied(0x14, 0x14, 0x18, bg_alpha);
                let rim = Color32::from_white_alpha(((52.0 + 44.0 * btn_hov_t) * vis_t).round().clamp(0.0, 255.0) as u8);
                let fg = Color32::from_white_alpha(((205.0 + 50.0 * btn_hov_t) * vis_t).round().clamp(0.0, 255.0) as u8);
                painter.circle_filled(rr.center(), 9.5, bg);
                painter.circle_stroke(rr.center(), 9.5, Stroke::new(1.0, rim));
                icons::paint(
                    &painter,
                    Rect::from_center_size(rr.center(), Vec2::splat(8.5)),
                    Icon::Close,
                    fg,
                );
            }
        }

        // Compact bottom scrim/caption pill when cell is wide enough (`>= 100 pt`).
        if cell_rect.width() >= 100.0 && cell_rect.height() >= 48.0 {
            let pill_h = 20.0;
            let pill_rect = Rect::from_min_max(
                Pos2::new(cell_rect.min.x + 6.0, cell_rect.max.y - pill_h - 6.0),
                Pos2::new(cell_rect.max.x - 6.0, cell_rect.max.y - 6.0),
            );
            let pill_r = CornerRadius::same(10);
            painter.rect_filled(pill_rect, pill_r, Color32::from_rgba_unmultiplied(0x14, 0x14, 0x18, 192));
            painter.rect_stroke(
                pill_rect,
                pill_r,
                Stroke::new(0.8, Color32::from_white_alpha(32)),
                StrokeKind::Inside,
            );

            let cy = pill_rect.center().y;
            let mut right_x = pill_rect.max.x - 7.0;

            if item.kind == MediaKind::Video && pill_rect.width() >= 96.0 {
                let badge_w = 24.0;
                let badge_rect = Rect::from_min_size(
                    Pos2::new(right_x - badge_w, cy - 6.5),
                    Vec2::new(badge_w, 13.0),
                );
                painter.rect_filled(badge_rect, CornerRadius::same(3), Color32::from_white_alpha(28));
                painter.text(
                    badge_rect.center(),
                    Align2::CENTER_CENTER,
                    "VID",
                    FontId::new(8.5, semibold()),
                    Color32::from_rgb(0xf0, 0xf0, 0xf4),
                );
                right_x = badge_rect.min.x - 5.0;
            }

            if let Some(rgb) = item.label.as_deref().and_then(color_label_rgb) {
                let dot_c = Pos2::new(right_x - 3.5, cy);
                painter.circle_filled(dot_c, 3.5, rgb);
                painter.circle_stroke(dot_c, 3.5, Stroke::new(0.8, Color32::from_black_alpha(120)));
                right_x -= 11.0;
            }

            let rating = item.rating.unwrap_or(0).min(5);
            if rating > 0 {
                let star_s = 7.5;
                let star_step = star_s + 1.5;
                let stars_w = f32::from(rating) * star_step - 1.5;
                if right_x - stars_w > pill_rect.min.x + 36.0 {
                    let mut sx = right_x - stars_w;
                    for _ in 0..rating {
                        let sr = Rect::from_min_size(Pos2::new(sx, cy - star_s * 0.5), Vec2::splat(star_s));
                        icons::paint(&painter, sr, Icon::StarFilled, p.star_gold);
                        sx += star_step;
                    }
                    right_x -= stars_w + 6.0;
                }
            }

            let name = item.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let text_left = pill_rect.min.x + 8.0;
            let text_w = (right_x - text_left).max(0.0);
            if text_w > 14.0 && !name.is_empty() {
                paint_truncated_text(
                    &painter,
                    Pos2::new(text_left, cy),
                    text_w,
                    &name,
                    FontId::new(10.5, if is_primary { semibold() } else { FontFamily::Proportional }),
                    Color32::from_rgb(0xf2, 0xf2, 0xf6),
                );
            }
        }
    }

    pending_click
}

// ---- Compare Split Overlay, Photo Gestures & Floating Top StatusStrip ------

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_compare_overlay(
    ui: &mut Ui,
    photo: Rect,
    pane_id: u64,
    pan_override: bool,
    st: &WindowUi,
    p: &Palette,
    f: &Frame<'_>,
    out: &mut Output,
) -> bool {
    let mut blocked = false;
    let image_rect = st
        .extra
        .viewer_image_rect
        .unwrap_or_else(|| crate::overlays::active_image_rect(photo, st, f));
    let badge_bounds = image_rect.intersect(photo);
    let badge_box = if badge_bounds.width() > 24.0 && badge_bounds.height() > 24.0 {
        badge_bounds
    } else {
        photo
    };
    let compare_pill_y = if st.focus_mode {
        badge_box.min.y.max(photo.min.y + 12.0) + 12.0
    } else {
        badge_box.min.y.max(photo.min.y + 36.0) + 10.0
    };

    if let CompareChoice::Split(pos) = f.compare {
        let clamped = pos.clamp(0.0, 1.0);
        let div_x = (image_rect.min.x + image_rect.width() * clamped).clamp(photo.min.x, photo.max.x);
        let hit_top = image_rect.min.y.max(photo.min.y);
        let hit_bottom = image_rect.max.y.min(photo.max.y);
        let hit_rect = Rect::from_min_max(
            Pos2::new((div_x - 12.0).max(photo.min.x), hit_top),
            Pos2::new((div_x + 12.0).min(photo.max.x), hit_bottom.max(hit_top + 1.0)),
        );
        let handle_resp = ui.interact(
            hit_rect,
            ui.make_persistent_id(("viewer-split-divider", pane_id)),
            if pan_override { Sense::hover() } else { Sense::click_and_drag() },
        );
        if !pan_override && (handle_resp.hovered() || handle_resp.dragged()) {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
            blocked = true;
        }
        if !pan_override && handle_resp.double_clicked() {
            out.actions.push(Action::SetCompare(CompareChoice::Split(0.5)));
            blocked = true;
        } else if !pan_override
            && handle_resp.dragged()
            && let Some(ptr) = handle_resp.interact_pointer_pos()
        {
            let raw_pos = ((ptr.x - image_rect.min.x) / image_rect.width().max(1.0)).clamp(0.0, 1.0);
            let next_pos = if (raw_pos - 0.5).abs() <= 0.015 { 0.5 } else { raw_pos };
            out.actions.push(Action::SetCompare(CompareChoice::Split(next_pos)));
        }

        let painter = ui.painter().with_clip_rect(photo);
        let line_range = hit_top..=hit_bottom.max(hit_top);
        painter.vline(div_x - 1.5, line_range.clone(), Stroke::new(1.0, Color32::from_black_alpha(120)));
        painter.vline(div_x + 1.5, line_range.clone(), Stroke::new(1.0, Color32::from_black_alpha(120)));
        painter.vline(div_x, line_range, Stroke::new(2.0, Color32::from_white_alpha(235)));

        let center = Pos2::new(div_x, ((hit_top + hit_bottom) * 0.5).clamp(photo.min.y + 16.0, photo.max.y - 16.0));
        let hot = crate::theme::anim_bool(
            ui.ctx(),
            handle_resp.id.with("split-hot"),
            handle_resp.hovered() || handle_resp.dragged(),
            0.10,
            st.extra.reduce_motion,
        );
        let radius = 13.0 + 1.6 * hot;
        let light_sur = f.surround_bg.is_light();
        let knob_fill = if light_sur {
            Color32::from_rgba_unmultiplied(0xf4, 0xf4, 0xf7, 232)
        } else {
            Color32::from_rgba_unmultiplied(0x18, 0x18, 0x1c, 210)
        };
        let ring = if handle_resp.dragged() {
            p.accent
        } else if light_sur {
            Color32::from_black_alpha(150)
        } else {
            Color32::from_white_alpha(230)
        };
        let arrow_col = if light_sur { Color32::from_rgb(0x1c, 0x1c, 0x20) } else { Color32::WHITE };
        painter.circle_filled(Pos2::new(center.x, center.y + 1.0), radius, Color32::from_black_alpha(if light_sur { 54 } else { 110 }));
        painter.circle_filled(center, radius, knob_fill);
        painter.circle_stroke(center, radius, Stroke::new(1.5, ring));

        let arrow_stroke = Stroke::new(1.5, arrow_col);
        let left_arrow = vec![
            Pos2::new(center.x - 3.0, center.y - 3.5),
            Pos2::new(center.x - 6.8, center.y),
            Pos2::new(center.x - 3.0, center.y + 3.5),
        ];
        let right_arrow = vec![
            Pos2::new(center.x + 3.0, center.y - 3.5),
            Pos2::new(center.x + 6.8, center.y),
            Pos2::new(center.x + 3.0, center.y + 3.5),
        ];
        painter.add(Shape::line(left_arrow, arrow_stroke));
        painter.add(Shape::line(right_arrow, arrow_stroke));

        paint_compare_glass_badge(ui, &painter, Pos2::new(badge_box.min.x + 12.0, compare_pill_y), Align2::LEFT_TOP, &f.tr.t("viewer-before"), f.surround_bg, out);
        paint_compare_glass_badge(ui, &painter, Pos2::new(badge_box.max.x - 12.0, compare_pill_y), Align2::RIGHT_TOP, &f.tr.t("viewer-after"), f.surround_bg, out);
    } else if f.compare == CompareChoice::SideBySide {
        let painter = ui.painter().with_clip_rect(photo);
        let mid_x = photo.center().x;
        let divider_col = if crate::theme::surround_is_light(f.surround_bg) {
            Color32::from_black_alpha(120)
        } else {
            Color32::from_white_alpha(120)
        };
        painter.vline(mid_x, photo.y_range(), Stroke::new(1.0, divider_col));
        paint_compare_glass_badge(ui, &painter, Pos2::new(photo.min.x + 12.0, compare_pill_y), Align2::LEFT_TOP, &f.tr.t("viewer-before"), f.surround_bg, out);
        paint_compare_glass_badge(ui, &painter, Pos2::new(photo.max.x - 12.0, compare_pill_y), Align2::RIGHT_TOP, &f.tr.t("viewer-after"), f.surround_bg, out);
    } else if f.compare == CompareChoice::Before {
        let painter = ui.painter().with_clip_rect(photo);
        paint_compare_glass_badge(ui, &painter, Pos2::new(badge_box.min.x + 12.0, compare_pill_y), Align2::LEFT_TOP, &f.tr.t("viewer-before"), f.surround_bg, out);
    }

    blocked
}

