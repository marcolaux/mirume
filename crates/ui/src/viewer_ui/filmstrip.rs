use egui::epaint::{Mesh, RectShape, Vertex};
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui,
    UiBuilder, Vec2,
};
use mirume_core::MediaKind;
use mirume_session::Item as SessionItem;

use crate::ctx_menu;
use crate::icons::{self, Icon};
use crate::lucide::Lucide;
use crate::state::{Action, FilmstripEdge, Frame, Output, WindowUi};
use crate::theme::{Palette, color_label_rgb, lerp_color, semibold};

use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_filmstrip(
    ui: &mut Ui,
    fs_rect: Rect,
    clip_rect: Rect,
    pane_id: u64,
    is_overlay: bool,
    slide_t: f32,
    pane_peeked: &mut bool,
    pane_resizing: &mut bool,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) -> bool {
    let p = f.palette;
    let edge = st.filmstrip_edge;
    let visible_rect = fs_rect.intersect(clip_rect);
    let pointer_in_fs = ui.ctx().input(|i| i.pointer.hover_pos()).is_some_and(|pos| visible_rect.contains(pos));

    // Drop shadow behind translucent edge-peek overlay (clipped to viewer area).
    if is_overlay && slide_t > 0.01 {
        let shadow_painter = ui.painter().with_clip_rect(clip_rect);
        let shadow_alpha = (108.0 * slide_t).round().clamp(0.0, 255.0) as u8;
        match edge {
            FilmstripEdge::Left => {
                let sh = Rect::from_min_max(
                    Pos2::new(fs_rect.max.x, fs_rect.min.y),
                    Pos2::new(fs_rect.max.x + 16.0, fs_rect.max.y),
                );
                paint_horizontal_gradient(&shadow_painter, sh, Color32::from_black_alpha(shadow_alpha), Color32::TRANSPARENT);
            }
            FilmstripEdge::Bottom => {
                let sh = Rect::from_min_max(
                    Pos2::new(fs_rect.min.x, fs_rect.min.y - 16.0),
                    Pos2::new(fs_rect.max.x, fs_rect.min.y),
                );
                paint_bottom_gradient(&shadow_painter, sh, Color32::from_black_alpha(shadow_alpha));
            }
        }
    }

    let mut blocked = pointer_in_fs;

    // Clipped scope so sliding off-edge never bleeds outside the viewer area.
    ui.scope_builder(UiBuilder::new().max_rect(clip_rect), |ui| {
        ui.set_clip_rect(clip_rect);

        // Absorb pointer clicks on the filmstrip background so they never reach the photo canvas.
        if visible_rect.width() > 1.0 && visible_rect.height() > 1.0 {
            let bg_resp = ui.interact(visible_rect, ui.make_persistent_id(("filmstrip-bg-blocker", pane_id)), Sense::click());
            if bg_resp.hovered() || bg_resp.is_pointer_button_down_on() {
                blocked = true;
            }
        }

        let surface = if is_overlay {
            if st.extra.reduce_transparency {
                p.panel
            } else if p.dark {
                Color32::from_rgba_unmultiplied(0x1c, 0x1c, 0x20, (228.0 * slide_t.clamp(0.2, 1.0)) as u8)
            } else {
                Color32::from_rgba_unmultiplied(0xf0, 0xf0, 0xf4, (232.0 * slide_t.clamp(0.2, 1.0)) as u8)
            }
        } else {
            p.sidebar
        };
        ui.painter().rect_filled(fs_rect, CornerRadius::ZERO, surface);

        // Leave top clearance when Left filmstrip touches the window's top-left corner
        // (sidebar closed, not in Focus Mode — including Split View) so floating `[Sidebar][+]`
        // never overlaps filmstrip card #1.
        let touches_window_top_left = clip_rect.min.y <= 2.0 && clip_rect.min.x <= 2.0;
        let top_inset = if edge == FilmstripEdge::Left && !st.focus_mode && !st.sidebar && touches_window_top_left {
            34.0
        } else {
            0.0
        };

        // Split filmstrip into scroll run + compact controls bar at the far end.
        let (scroll_rect, controls_rect) = match edge {
            FilmstripEdge::Left => {
                let ctrl_h = 32.0;
                let split_y = (fs_rect.max.y - ctrl_h).max(fs_rect.min.y + top_inset);
                (
                    Rect::from_min_max(
                        Pos2::new(fs_rect.min.x, fs_rect.min.y + top_inset),
                        Pos2::new(fs_rect.max.x - 1.0, split_y),
                    ),
                    Rect::from_min_max(Pos2::new(fs_rect.min.x, split_y), Pos2::new(fs_rect.max.x - 1.0, fs_rect.max.y)),
                )
            }
            FilmstripEdge::Bottom => {
                let ctrl_w = 34.0;
                let split_x = (fs_rect.max.x - ctrl_w).max(fs_rect.min.x);
                (
                    Rect::from_min_max(Pos2::new(fs_rect.min.x, fs_rect.min.y + 1.0), Pos2::new(split_x, fs_rect.max.y)),
                    Rect::from_min_max(Pos2::new(split_x, fs_rect.min.y + 1.0), fs_rect.max),
                )
            }
        };

        let selection_changed = st.last_filmstrip_selected != f.selected_index;
        if selection_changed {
            st.last_filmstrip_selected = f.selected_index;
        }

        // Virtualized 4:3 filmstrip cards (preferring `edited_preview_tex` for the active edited item).
        let edited_preview = st.extra.edited_preview_tex;
        match edge {
            FilmstripEdge::Left => {
                paint_filmstrip_vertical(ui, scroll_rect, pane_id, p, st, f, edited_preview, selection_changed, out);
            }
            FilmstripEdge::Bottom => {
                paint_filmstrip_horizontal(ui, scroll_rect, pane_id, p, st, f, edited_preview, selection_changed, out);
            }
        }

        // Filmstrip Pin/Unpin & Edge-switch controls bar.
        let pin_tip = if st.filmstrip_pinned {
            f.tr.t("viewer-unpin-filmstrip")
        } else {
            f.tr.t("viewer-pin-filmstrip")
        };
        match edge {
            FilmstripEdge::Left => {
                ui.painter().hline(controls_rect.x_range(), controls_rect.min.y + 0.5, Stroke::new(1.0, p.hairline));
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(controls_rect.shrink2(Vec2::new(4.0, 2.0)))
                        .layout(Layout::left_to_right(Align::Center)),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if widgets::chrome_icon_button(ui, p, Icon::Pin, st.filmstrip_pinned, &pin_tip).clicked() {
                            st.filmstrip_pinned = !st.filmstrip_pinned;
                            if !st.filmstrip_pinned {
                                *pane_peeked = false;
                            }
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if widgets::chrome_icon_button(ui, p, Icon::Filmstrip, false, &f.tr.t("viewer-filmstrip-bottom"))
                                .clicked()
                            {
                                st.filmstrip_edge = FilmstripEdge::Bottom;
                            }
                        });
                    },
                );
            }
            FilmstripEdge::Bottom => {
                ui.painter().vline(controls_rect.min.x + 0.5, controls_rect.y_range(), Stroke::new(1.0, p.hairline));
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(controls_rect.shrink2(Vec2::new(2.0, 4.0)))
                        .layout(Layout::top_down(Align::Center)),
                    |ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        if widgets::chrome_icon_button(ui, p, Icon::Pin, st.filmstrip_pinned, &pin_tip).clicked() {
                            st.filmstrip_pinned = !st.filmstrip_pinned;
                            if !st.filmstrip_pinned {
                                *pane_peeked = false;
                            }
                        }
                        if widgets::chrome_icon_button(ui, p, Icon::Filmstrip, false, &f.tr.t("viewer-filmstrip-left"))
                            .clicked()
                        {
                            st.filmstrip_edge = FilmstripEdge::Left;
                        }
                    },
                );
            }
        }

        // Inner 5 px draggable resize handle + separator line.
        let handle_rect = match edge {
            FilmstripEdge::Left => Rect::from_min_max(
                Pos2::new(fs_rect.max.x - 3.0, fs_rect.min.y),
                Pos2::new(fs_rect.max.x + 2.0, fs_rect.max.y),
            ),
            FilmstripEdge::Bottom => Rect::from_min_max(
                Pos2::new(fs_rect.min.x, fs_rect.min.y - 2.0),
                Pos2::new(fs_rect.max.x, fs_rect.min.y + 3.0),
            ),
        };
        let handle_resp = ui.interact(handle_rect, ui.make_persistent_id(("filmstrip-resize", pane_id)), Sense::drag());
        let resize_cursor = match edge {
            FilmstripEdge::Left => CursorIcon::ResizeHorizontal,
            FilmstripEdge::Bottom => CursorIcon::ResizeVertical,
        };
        if handle_resp.hovered() || handle_resp.dragged() {
            ui.ctx().set_cursor_icon(resize_cursor);
            blocked = true;
        }
        *pane_resizing = handle_resp.dragged();
        if handle_resp.dragged() {
            let delta = handle_resp.drag_delta();
            match edge {
                FilmstripEdge::Left => {
                    st.filmstrip_left_width =
                        (st.filmstrip_left_width + delta.x).clamp(FILMSTRIP_LEFT_MIN, FILMSTRIP_LEFT_MAX);
                }
                FilmstripEdge::Bottom => {
                    st.filmstrip_bottom_height =
                        (st.filmstrip_bottom_height - delta.y).clamp(FILMSTRIP_BOTTOM_MIN, FILMSTRIP_BOTTOM_MAX);
                }
            }
        }

        let sep_hot = ui.ctx().animate_bool_with_time(
            ui.make_persistent_id(("filmstrip-sep-hover", pane_id)),
            handle_resp.hovered() || handle_resp.dragged(),
            0.12,
        );
        let base_sep = if is_overlay { p.pill_stroke } else { p.separator };
        let sep_color = lerp_color(base_sep, p.accent.gamma_multiply(0.80), sep_hot);
        let sep_w = 1.0 + 0.6 * sep_hot;
        match edge {
            FilmstripEdge::Left => {
                ui.painter().vline(fs_rect.max.x - 0.5, fs_rect.y_range(), Stroke::new(sep_w, sep_color));
            }
            FilmstripEdge::Bottom => {
                ui.painter().hline(fs_rect.x_range(), fs_rect.min.y + 0.5, Stroke::new(sep_w, sep_color));
            }
        }
    });

    blocked
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_filmstrip_vertical(
    ui: &mut Ui,
    rect: Rect,
    pane_id: u64,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    edited_preview_tex: Option<(i64, egui::TextureId, [u32; 2])>,
    selection_changed: bool,
    out: &mut Output,
) {
    let v_pad = 10.0;
    let gap = 8.0;
    let card_w = (rect.width() - 20.0).max(40.0);
    let card_h = (card_w * 0.75).round().max(30.0);
    let h_pad = ((rect.width() - card_w) * 0.5).max(4.0);
    let stride = card_h + gap;
    let total_h = v_pad * 2.0 + (f.items.len() as f32) * stride - if f.items.is_empty() { 0.0 } else { gap };

    ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
        egui::ScrollArea::vertical()
            .id_salt(("filmstrip-vertical-scroll", pane_id))
            .scroll_source(
                egui::scroll_area::ScrollSource::SCROLL_BAR | egui::scroll_area::ScrollSource::MOUSE_WHEEL,
            )
            .auto_shrink([false, false])
            .show_viewport(ui, |ui, viewport| {
                let (content_rect, _) =
                    ui.allocate_exact_size(Vec2::new(rect.width(), total_h.max(rect.height())), Sense::hover());

                if selection_changed && let Some(sel) = f.selected_index && sel < f.items.len() {
                    let y = content_rect.min.y + v_pad + (sel as f32) * stride;
                    let sel_rect = Rect::from_min_size(Pos2::new(content_rect.min.x + h_pad, y), Vec2::new(card_w, card_h));
                    ui.scroll_to_rect(sel_rect, Some(Align::Center));
                }

                let first = (((viewport.min.y - v_pad) / stride).floor() as isize).max(0) as usize;
                let last = (((viewport.max.y - v_pad) / stride).ceil() as isize)
                    .clamp(0, f.items.len().saturating_sub(1) as isize) as usize;

                for idx in first..=last {
                    let Some(item) = f.items.get(idx) else { break };
                    let y = content_rect.min.y + v_pad + (idx as f32) * stride;
                    let card_rect = Rect::from_min_size(Pos2::new(content_rect.min.x + h_pad, y), Vec2::new(card_w, card_h));
                    paint_filmstrip_card(
                        ui,
                        p,
                        card_rect,
                        idx,
                        item,
                        f.selected_index == Some(idx),
                        edited_preview_tex,
                        &mut st.filmstrip_drag_keys,
                        f,
                        out,
                    );
                }
            });
    });
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_filmstrip_horizontal(
    ui: &mut Ui,
    rect: Rect,
    pane_id: u64,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    edited_preview_tex: Option<(i64, egui::TextureId, [u32; 2])>,
    selection_changed: bool,
    out: &mut Output,
) {
    let h_pad = 10.0;
    let gap = 8.0;
    let card_h = (rect.height() - 20.0).max(34.0);
    let card_w = (card_h * 4.0 / 3.0).round().max(45.0);
    let v_pad = ((rect.height() - card_h) * 0.5).max(4.0);
    let stride = card_w + gap;
    let total_w = h_pad * 2.0 + (f.items.len() as f32) * stride - if f.items.is_empty() { 0.0 } else { gap };

    // Convert vertical mouse wheel into horizontal scrolling while hovering bottom filmstrip.
    let wheel_to_horiz = ui.ctx().input(|i| {
        if i.pointer.hover_pos().is_some_and(|pos| rect.contains(pos))
            && i.smooth_scroll_delta.y.abs() > 0.1
            && i.smooth_scroll_delta.x.abs() < 0.5
        {
            i.smooth_scroll_delta.y
        } else {
            0.0
        }
    });

    ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
        egui::ScrollArea::horizontal()
            .id_salt(("filmstrip-horizontal-scroll", pane_id))
            .scroll_source(
                egui::scroll_area::ScrollSource::SCROLL_BAR | egui::scroll_area::ScrollSource::MOUSE_WHEEL,
            )
            .auto_shrink([false, false])
            .show_viewport(ui, |ui, viewport| {
                let (content_rect, _) =
                    ui.allocate_exact_size(Vec2::new(total_w.max(rect.width()), rect.height()), Sense::hover());

                if wheel_to_horiz.abs() > 0.1 {
                    ui.scroll_with_delta(Vec2::new(wheel_to_horiz, 0.0));
                }

                if selection_changed && let Some(sel) = f.selected_index && sel < f.items.len() {
                    let x = content_rect.min.x + h_pad + (sel as f32) * stride;
                    let sel_rect = Rect::from_min_size(Pos2::new(x, content_rect.min.y + v_pad), Vec2::new(card_w, card_h));
                    ui.scroll_to_rect(sel_rect, Some(Align::Center));
                }

                let first = (((viewport.min.x - h_pad) / stride).floor() as isize).max(0) as usize;
                let last = (((viewport.max.x - h_pad) / stride).ceil() as isize)
                    .clamp(0, f.items.len().saturating_sub(1) as isize) as usize;

                for idx in first..=last {
                    let Some(item) = f.items.get(idx) else { break };
                    let x = content_rect.min.x + h_pad + (idx as f32) * stride;
                    let card_rect = Rect::from_min_size(Pos2::new(x, content_rect.min.y + v_pad), Vec2::new(card_w, card_h));
                    paint_filmstrip_card(
                        ui,
                        p,
                        card_rect,
                        idx,
                        item,
                        f.selected_index == Some(idx),
                        edited_preview_tex,
                        &mut st.filmstrip_drag_keys,
                        f,
                        out,
                    );
                }
            });
    });
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_filmstrip_card(
    ui: &mut Ui,
    p: &Palette,
    rect: Rect,
    idx: usize,
    item: &SessionItem,
    active: bool,
    edited_preview_tex: Option<(i64, egui::TextureId, [u32; 2])>,
    filmstrip_drag_keys: &mut Vec<i64>,
    f: &Frame<'_>,
    out: &mut Output,
) {
    let id = ui.make_persistent_id(("filmstrip-card", item.key, idx));
    let mut resp = ui.interact(rect, id, Sense::click_and_drag());
    let name = item.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();

    if resp.clicked() {
        out.actions.push(Action::SelectFilmstripIndex(idx));
    }

    // Filmstrip tile drag initiation (> 6 pt threshold) for Workspace drop zones & tear-off.
    let drag_origin_id = id.with("drag-origin");
    if resp.drag_started() {
        let origin = ui
            .ctx()
            .input(|i| i.pointer.press_origin())
            .or_else(|| resp.interact_pointer_pos());
        if let Some(pos) = origin {
            ui.ctx().data_mut(|d| d.insert_temp(drag_origin_id, pos));
        }
    }
    if resp.dragged() {
        let origin = ui
            .ctx()
            .data(|d| d.get_temp::<Pos2>(drag_origin_id))
            .or_else(|| ui.ctx().input(|i| i.pointer.press_origin()));
        let cur = resp
            .interact_pointer_pos()
            .or_else(|| ui.ctx().input(|i| i.pointer.latest_pos()));
        if let (Some(start), Some(cur_pos)) = (origin, cur)
            && cur_pos.distance(start) > 6.0
        {
            *filmstrip_drag_keys = vec![item.key];
        }
    } else if !ui.ctx().input(|i| i.pointer.any_down()) {
        ui.ctx().data_mut(|d| d.remove_temp::<Pos2>(drag_origin_id));
    }

    // Full filmstrip card context menu.
    ctx_menu::context_menu(&resp, p, |ui| {
        if ctx_menu::item(ui, Lucide::AppWindowPlus, f.tr.t("sidebar-open-new-tab")).clicked() {
            out.actions.push(Action::OpenItemInNewTab(item.key));
            ui.close();
        }
        if ctx_menu::item(ui, Lucide::Columns2, f.tr.t("sidebar-open-split")).clicked() {
            out.actions.push(Action::OpenItemInSplit(item.key));
            ui.close();
        }
        if ctx_menu::item(ui, Lucide::AppWindowMac, f.tr.t("ctx-open-new-window")).clicked() {
            out.actions.push(Action::OpenItemInNewWindow(item.key));
            ui.close();
        }
        ctx_menu::separator(ui);
        if ctx_menu::item(ui, Lucide::FolderSearch, f.tr.t("sidebar-reveal")).clicked() {
            out.actions.push(Action::Reveal(item.path.clone()));
            ui.close();
        }
        ctx_menu::separator(ui);
        ctx_menu::submenu(ui, Lucide::Star, f.tr.t("cmd-item-rate"), |ui| {
            let cur_rating = item.rating.unwrap_or(0);
            if ctx_menu::check(ui, f.tr.t("filter-rating-unrated"), cur_rating == 0).clicked() {
                if !active {
                    out.actions.push(Action::SelectFilmstripIndex(idx));
                }
                out.actions.push(Action::SetRating(0));
                ui.close();
            }
            for stars in 1u8..=5 {
                let label = "★".repeat(usize::from(stars));
                if ctx_menu::check(ui, label, cur_rating == stars).clicked() {
                    if !active {
                        out.actions.push(Action::SelectFilmstripIndex(idx));
                    }
                    out.actions.push(Action::SetRating(stars));
                    ui.close();
                }
            }
        });
        if ctx_menu::item(ui, Lucide::Ban, f.tr.t("ctx-reject")).clicked() {
            if !active {
                out.actions.push(Action::SelectFilmstripIndex(idx));
            }
            out.actions.push(Action::ToggleReject);
            ui.close();
        }
        let bin_label = if item.is_binned {
            f.tr.t("ctx-restore-from-bin")
        } else {
            f.tr.t("ctx-move-to-bin")
        };
        if ctx_menu::item(ui, if item.is_binned { Lucide::Undo2 } else { Lucide::Trash }, bin_label).clicked() {
            if !active {
                out.actions.push(Action::SelectFilmstripIndex(idx));
            }
            out.actions.push(Action::ToggleBin);
            ui.close();
        }
        ctx_menu::separator(ui);
        if ctx_menu::item(ui, Lucide::CopyPlus, f.tr.t("ctx-create-copy")).clicked() {
            if !active {
                out.actions.push(Action::SelectFilmstripIndex(idx));
            }
            out.actions.push(Action::CreateVirtualCopy);
            ui.close();
        }
    });

    if !name.is_empty() {
        resp = resp.on_hover_text(&name);
    }

    if !ui.is_rect_visible(rect) {
        return;
    }

    let painter = ui.painter();
    let hovered = resp.hovered();
    let hover_t = ui.ctx().animate_bool_with_time(id.with("card-hover"), hovered, 0.11);
    let radius = CornerRadius::same(5);

    // Dark photographic film frame surface.
    let fill = if p.dark {
        if active { Color32::from_rgb(0x25, 0x26, 0x2b) } else { Color32::from_rgb(0x18, 0x18, 0x1b) }
    } else if active {
        Color32::from_rgb(0xd8, 0xdc, 0xe4)
    } else {
        Color32::from_rgb(0xe3, 0xe3, 0xe8)
    };
    painter.rect_filled(rect, radius, fill);

    let rating = item.rating.unwrap_or(0).min(5);
    let label_rgb = item.label.as_deref().and_then(color_label_rgb);

    // Prefer live `st.extra.edited_preview_tex` for the active edited item when matching `item.key`.
    let resolved_thumb: Option<(egui::TextureId, Option<[u32; 2]>)> = match edited_preview_tex {
        Some((ekey, etex, esize)) if ekey == item.key => Some((etex, Some(esize))),
        _ => f
            .filmstrip_thumbs
            .get(&item.key)
            .copied()
            .map(|tex| (tex, f.filmstrip_thumb_sizes.get(&item.key).copied())),
    };

    if let Some((tex_id, tex_size)) = resolved_thumb {
        // Aspect-fit real thumbnail with crisp 4 px corner rounding.
        let inner = rect.shrink(1.5);
        let box_aspect = inner.width() / inner.height().max(1.0);
        let img_aspect = match tex_size {
            Some([tw, th]) if tw > 0 && th > 0 => tw as f32 / th as f32,
            _ => match item.pixel_size {
                Some((w, h)) if w > 0 && h > 0 => {
                    let rotated = matches!(item.orientation, Some(5..=8));
                    if rotated { h as f32 / w as f32 } else { w as f32 / h as f32 }
                }
                _ => box_aspect,
            },
        };
        let (iw, ih) = if img_aspect > box_aspect {
            (inner.width(), (inner.width() / img_aspect.max(0.05)).min(inner.height()))
        } else {
            ((inner.height() * img_aspect).min(inner.width()), inner.height())
        };
        let image_rect = Rect::from_center_size(inner.center(), Vec2::new(iw, ih));
        let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        painter.add(Shape::Rect(
            RectShape::filled(image_rect, CornerRadius::same(4), Color32::WHITE).with_texture(tex_id, uv),
        ));

        // Subtle video indicator badge at top-right if video.
        if item.kind == MediaKind::Video && rect.width() >= 68.0 && !item.is_rejected {
            let badge_rect = Rect::from_min_size(Pos2::new(rect.max.x - 28.0, rect.min.y + 4.0), Vec2::new(23.0, 13.0));
            painter.rect_filled(badge_rect, CornerRadius::same(3), p.badge_bg);
            painter.text(
                badge_rect.center(),
                Align2::CENTER_CENTER,
                "VID",
                FontId::new(8.5, semibold()),
                Color32::from_rgb(0xe8, 0xe8, 0xec),
            );
        }

        // Subtle bottom gradient strip ONLY when small star/color/edit pips exist.
        if rating > 0 || label_rgb.is_some() || item.has_edit {
            let grad_h = 16.0f32.min(rect.height() * 0.45);
            let grad_rect = Rect::from_min_max(
                Pos2::new(rect.min.x + 1.5, rect.max.y - grad_h - 1.0),
                Pos2::new(rect.max.x - 1.5, rect.max.y - 1.0),
            );
            paint_bottom_gradient(painter, grad_rect, Color32::from_black_alpha(155));
        }
    } else {
        // Fallback placeholder frame + filename while thumbnail is loading.
        let mat = rect.shrink(2.0);
        if mat.width() > 8.0 && mat.height() > 8.0 {
            let mat_color = if p.dark { Color32::from_white_alpha(7) } else { Color32::from_black_alpha(7) };
            painter.rect_filled(mat, CornerRadius::same(3), mat_color);
        }

        let top_y = rect.min.y + 5.0;
        let idx_label = format!("#{}", idx + 1);
        let idx_color = if active { p.accent } else { p.tertiary };
        painter.text(
            Pos2::new(rect.min.x + 6.0, top_y),
            Align2::LEFT_TOP,
            idx_label,
            FontId::new(9.5, FontFamily::Monospace),
            idx_color,
        );

        if matches!(item.kind, MediaKind::Raw | MediaKind::Video) && rect.width() >= 68.0 {
            let kind_tag = match item.kind {
                MediaKind::Raw => "RAW",
                MediaKind::Video => "VID",
                _ => "",
            };
            let badge_w = 24.0;
            let badge_rect = Rect::from_min_size(Pos2::new(rect.max.x - badge_w - 5.0, top_y - 1.0), Vec2::new(badge_w, 13.0));
            painter.rect_filled(badge_rect, CornerRadius::same(3), p.badge_bg);
            painter.text(
                badge_rect.center(),
                Align2::CENTER_CENTER,
                kind_tag,
                FontId::new(8.5, semibold()),
                Color32::from_rgb(0xe8, 0xe8, 0xec),
            );
        }

        let label_w = (rect.width() - 12.0).max(0.0);
        if label_w > 12.0 && rect.height() >= 42.0 {
            let short_name = strip_extension(&name);
            let text_color = if item.is_rejected {
                p.tertiary
            } else if active {
                p.text
            } else {
                p.secondary
            };
            paint_truncated_text(
                painter,
                Pos2::new(rect.min.x + 6.0, rect.center().y),
                label_w,
                short_name,
                FontId::new(10.5, if active { semibold() } else { FontFamily::Proportional }),
                text_color,
            );
        }
    }

    // Bottom indicators: gold star pips on left, color label dot + edited dot on right.
    let bottom_y = rect.max.y - 8.5;
    if rating > 0 {
        let star_s = if rect.width() < 76.0 { 6.5 } else { 7.5 };
        let star_step = star_s + 1.5;
        let mut sx = rect.min.x + 6.0;
        for _ in 0..rating {
            if sx + star_s > rect.max.x - 18.0 {
                break;
            }
            let sr = Rect::from_min_size(Pos2::new(sx, bottom_y - star_s * 0.5), Vec2::splat(star_s));
            icons::paint(painter, sr, Icon::StarFilled, p.star_gold);
            sx += star_step;
        }
    }

    let mut rx = rect.max.x - 7.5;
    if let Some(rgb) = label_rgb {
        let center = Pos2::new(rx, bottom_y);
        painter.circle_filled(center, 3.5, rgb);
        painter.circle_stroke(center, 3.5, Stroke::new(0.8, Color32::from_black_alpha(120)));
        rx -= 10.0;
    }
    if item.has_edit {
        let center = Pos2::new(rx, bottom_y);
        painter.circle_filled(center, 2.8, p.accent);
    }

    // Rejected dim veil + top-right reject glyph.
    if item.is_rejected {
        painter.rect_filled(rect, radius, Color32::from_black_alpha(if p.dark { 115 } else { 72 }));
        let rej_rect = Rect::from_center_size(Pos2::new(rect.max.x - 10.0, rect.min.y + 10.0), Vec2::splat(11.0));
        icons::paint(painter, rej_rect, Icon::Reject, p.danger);
    }

    // Border: crisp 2 px accent when active, smoothly animated hover rim otherwise.
    if active {
        painter.rect_stroke(rect, radius, Stroke::new(2.0, p.accent), StrokeKind::Inside);
    } else {
        let rim = lerp_color(p.hairline, p.pill_stroke, hover_t);
        painter.rect_stroke(rect, radius, Stroke::new(1.0 + 0.35 * hover_t, rim), StrokeKind::Inside);
    }
}

pub(super) fn paint_bottom_gradient(painter: &egui::Painter, rect: Rect, bottom_color: Color32) {
    let top_color = Color32::TRANSPARENT;
    let mut mesh = Mesh::default();
    mesh.vertices.push(Vertex { pos: rect.left_top(), uv: egui::epaint::WHITE_UV, color: top_color });
    mesh.vertices.push(Vertex { pos: rect.right_top(), uv: egui::epaint::WHITE_UV, color: top_color });
    mesh.vertices.push(Vertex { pos: rect.right_bottom(), uv: egui::epaint::WHITE_UV, color: bottom_color });
    mesh.vertices.push(Vertex { pos: rect.left_bottom(), uv: egui::epaint::WHITE_UV, color: bottom_color });
    mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
    painter.add(Shape::mesh(mesh));
}

pub(super) fn paint_horizontal_gradient(painter: &egui::Painter, rect: Rect, left_color: Color32, right_color: Color32) {
    let mut mesh = Mesh::default();
    mesh.vertices.push(Vertex { pos: rect.left_top(), uv: egui::epaint::WHITE_UV, color: left_color });
    mesh.vertices.push(Vertex { pos: rect.right_top(), uv: egui::epaint::WHITE_UV, color: right_color });
    mesh.vertices.push(Vertex { pos: rect.right_bottom(), uv: egui::epaint::WHITE_UV, color: right_color });
    mesh.vertices.push(Vertex { pos: rect.left_bottom(), uv: egui::epaint::WHITE_UV, color: left_color });
    mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
    painter.add(Shape::mesh(mesh));
}

