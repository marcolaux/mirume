use std::time::{SystemTime, UNIX_EPOCH};

use egui::{
    Align, Color32, CornerRadius, FontFamily, FontId, Key, Layout, Margin, Pos2, Rect, RichText, Sense, Shape, Stroke,
    StrokeKind, Ui, UiBuilder, Vec2,
};

use super::info::{format_epoch_secs, tr_or};
use super::overview::paint_pencil_glyph;
use super::{
    PINNED_HEADER_H, opaque_tint, paint_animated_chevron, paint_full_hairline, pinned_list_height,
};
use crate::ctx_menu;
use crate::icons::{self, Icon};
use crate::lucide::Lucide;
use crate::state::{Action, Frame, Output, SnapshotEntry, WindowUi};
use crate::theme::{Palette, semibold};

// ---- Pinned Snapshots & History Footer (Outside Tool Scroll!) --------------------

pub(super) fn pinned_footer_height(st: &WindowUi, snap_creating: bool, n_snap: usize, n_hist: usize, cap: f32) -> f32 {
    let mut h = 0.0;
    // Snapshots header + hairline
    h += 1.0 + PINNED_HEADER_H;
    if st.snapshots_open {
        if snap_creating {
            h += 28.0;
        }
        h += 4.0 + pinned_list_height(n_snap, cap) + 6.0;
    }
    // History header + hairline
    h += 1.0 + PINNED_HEADER_H;
    if st.history_open {
        h += 4.0 + pinned_list_height(n_hist, cap) + 6.0;
    }
    h
}

fn default_snapshot_name(existing_count: usize) -> String {
    if let Ok(dur) = SystemTime::now().duration_since(UNIX_EPOCH) {
        let s = format_epoch_secs(dur.as_secs_f64(), None);
        if !s.is_empty() {
            return s;
        }
    }
    format!("Snapshot {}", existing_count + 1)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn show_pinned_history_footer(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
    snap_creating_id: egui::Id,
    mut snap_creating: bool,
    list_cap: f32,
) {
    ui.spacing_mut().item_spacing.y = 0.0;
    let x_range = ui.max_rect().x_range();
    let well_bg = if p.dark { Color32::from_white_alpha(10) } else { Color32::from_black_alpha(9) };

    // ── 1. Snapshots Section ────────────────────────────────────────────────
    paint_full_hairline(ui, p, x_range);

    let snap_focus_id = egui::Id::unique("inspector-pinned-snap-focus");
    let snap_badge = (!f.selected_snapshots.is_empty()).then(|| format!("({})", f.selected_snapshots.len()));

    let mut snap_plus_clicked = false;
    egui::Frame::NONE
        .inner_margin(Margin { left: 10, right: 10, top: 0, bottom: 0 })
        .show(ui, |ui| {
            let w = ui.available_width().max(80.0);
            let (rect, _) = ui.allocate_exact_size(Vec2::new(w, PINNED_HEADER_H), Sense::hover());
            let hdr_id = ui.make_persistent_id("pinned-snapshots-hdr");

            let plus_rect = Rect::from_center_size(Pos2::new(rect.right() - 10.0, rect.center().y), Vec2::new(20.0, 18.0));
            let toggle_rect = Rect::from_min_max(rect.min, Pos2::new((plus_rect.left() - 4.0).max(rect.left()), rect.max.y));

            let toggle_resp = ui.interact(toggle_rect, hdr_id.with("toggle"), Sense::click());
            let plus_resp = ui
                .interact(plus_rect, hdr_id.with("plus"), Sense::click())
                .on_hover_text(f.tr.t("cmd-develop-snapshot-create"));

            if toggle_resp.clicked() {
                st.snapshots_open = !st.snapshots_open;
                if !st.snapshots_open {
                    snap_creating = false;
                }
            }
            if plus_resp.clicked() {
                snap_plus_clicked = true;
            }

            let openness = if st.extra.reduce_motion {
                if st.snapshots_open { 1.0 } else { 0.0 }
            } else {
                ui.ctx().animate_bool_with_time(hdr_id.with("anim"), st.snapshots_open, 0.16)
            };

            if ui.is_rect_visible(rect) {
                let painter = ui.painter();
                if toggle_resp.hovered() {
                    painter.rect_filled(toggle_rect, CornerRadius::same(4), p.hover);
                }
                let chev_fg = if toggle_resp.hovered() || st.snapshots_open { p.text } else { p.secondary };
                paint_animated_chevron(painter, Pos2::new(rect.left() + 6.5, rect.center().y), openness, chev_fg);

                let title = f.tr.t("inspector-snapshots");
                let title_galley = painter.layout_no_wrap(title, FontId::new(12.0, semibold()), p.text);
                let title_x = rect.left() + 17.0;
                let title_w = title_galley.size().x;
                painter.galley(Pos2::new(title_x, rect.center().y - title_galley.size().y * 0.5), title_galley, p.text);

                if let Some(ref b) = snap_badge {
                    let b_galley = painter.layout_no_wrap(b.clone(), FontId::new(10.5, FontFamily::Monospace), p.secondary);
                    painter.galley(
                        Pos2::new(title_x + title_w + 5.0, rect.center().y - b_galley.size().y * 0.5),
                        b_galley,
                        p.secondary,
                    );
                }

                if plus_resp.hovered() {
                    painter.rect_filled(plus_rect, CornerRadius::same(4), p.hover);
                }
                let plus_fg = if plus_resp.hovered() { p.text } else { p.secondary };
                icons::paint(painter, Rect::from_center_size(plus_rect.center(), Vec2::splat(11.0)), Icon::Plus, plus_fg);
            }
        });

    if snap_plus_clicked {
        if snap_creating {
            let trimmed = st.new_snapshot_name.trim().to_owned();
            let name = if trimmed.is_empty() {
                default_snapshot_name(f.selected_snapshots.len())
            } else {
                trimmed
            };
            out.actions.push(Action::CreateSnapshot(name));
            st.new_snapshot_name.clear();
            snap_creating = false;
        } else {
            st.snapshots_open = true;
            st.new_snapshot_name.clear();
            snap_creating = true;
            ui.ctx().data_mut(|d| d.insert_temp(snap_focus_id, true));
        }
    }

    if st.snapshots_open {
        egui::Frame::NONE
            .inner_margin(Margin { left: 10, right: 10, top: 0, bottom: 6 })
            .show(ui, |ui| {
                if snap_creating {
                    let submitted = show_pinned_snapshot_inline_input(ui, p, st, f, snap_focus_id, &mut snap_creating);
                    if submitted {
                        let trimmed = st.new_snapshot_name.trim().to_owned();
                        let name = if trimmed.is_empty() {
                            default_snapshot_name(f.selected_snapshots.len())
                        } else {
                            trimmed
                        };
                        out.actions.push(Action::CreateSnapshot(name));
                        st.new_snapshot_name.clear();
                        snap_creating = false;
                    }
                    ui.add_space(4.0);
                } else {
                    ui.add_space(4.0);
                }

                let avail_w = ui.available_width().max(80.0);
                let (box_rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, pinned_list_height(f.selected_snapshots.len(), list_cap)), Sense::hover());
                if ui.is_rect_visible(box_rect) {
                    let radius = CornerRadius::same(6);
                    ui.painter().rect_filled(box_rect, radius, well_bg);
                    ui.painter()
                        .rect_stroke(box_rect, radius, Stroke::new(1.0, p.hairline), StrokeKind::Inside);
                }

                let inner = box_rect.shrink(3.0);
                ui.scope_builder(UiBuilder::new().max_rect(inner), |ui| {
                    ui.set_clip_rect(inner.intersect(ui.clip_rect()));
                    if f.selected_snapshots.is_empty() {
                        show_pinned_empty_hint(
                            ui,
                            p,
                            &tr_or(
                                f.tr,
                                "edit-snapshots-empty",
                                "No snapshots yet. Click + to save the current edits.",
                            ),
                        );
                    } else {
                        egui::ScrollArea::vertical()
                            .id_salt("pinned-snapshots-scroll")
                            .min_scrolled_height(0.0)
                            .max_height(inner.height().max(24.0))
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                ui.spacing_mut().item_spacing.y = 2.0;
                                for snap in f.selected_snapshots.iter().rev() {
                                    show_pinned_snapshot_row(ui, p, f.tr, st, snap, out);
                                }
                            });
                    }
                });
            });
    }

    ui.ctx().data_mut(|d| {
        if snap_creating {
            d.insert_temp(snap_creating_id, true);
        } else {
            d.remove_temp::<bool>(snap_creating_id);
        }
    });

    // ── 2. History Section ──────────────────────────────────────────────────
    paint_full_hairline(ui, p, x_range);

    let hist_badge = (!f.history_entries.is_empty()).then(|| format!("({})", f.history_entries.len()));

    egui::Frame::NONE
        .inner_margin(Margin { left: 10, right: 10, top: 0, bottom: 0 })
        .show(ui, |ui| {
            let w = ui.available_width().max(80.0);
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, PINNED_HEADER_H), Sense::click());
            let hdr_id = ui.make_persistent_id("pinned-history-hdr");
            if resp.clicked() {
                st.history_open = !st.history_open;
            }
            let openness = if st.extra.reduce_motion {
                if st.history_open { 1.0 } else { 0.0 }
            } else {
                ui.ctx().animate_bool_with_time(hdr_id.with("anim"), st.history_open, 0.16)
            };

            if ui.is_rect_visible(rect) {
                let painter = ui.painter();
                if resp.hovered() {
                    painter.rect_filled(rect, CornerRadius::same(4), p.hover);
                }
                let chev_fg = if resp.hovered() || st.history_open { p.text } else { p.secondary };
                paint_animated_chevron(painter, Pos2::new(rect.left() + 6.5, rect.center().y), openness, chev_fg);

                let title = f.tr.t("edit-history");
                let title_galley = painter.layout_no_wrap(title, FontId::new(12.0, semibold()), p.text);
                let title_x = rect.left() + 17.0;
                let title_w = title_galley.size().x;
                painter.galley(Pos2::new(title_x, rect.center().y - title_galley.size().y * 0.5), title_galley, p.text);

                if let Some(ref b) = hist_badge {
                    let b_galley = painter.layout_no_wrap(b.clone(), FontId::new(10.5, FontFamily::Monospace), p.secondary);
                    painter.galley(
                        Pos2::new(title_x + title_w + 5.0, rect.center().y - b_galley.size().y * 0.5),
                        b_galley,
                        p.secondary,
                    );
                }
            }
        });

    if st.history_open {
        egui::Frame::NONE
            .inner_margin(Margin { left: 10, right: 10, top: 4, bottom: 6 })
            .show(ui, |ui| {
                let avail_w = ui.available_width().max(80.0);
                let (box_rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, pinned_list_height(f.history_entries.len(), list_cap)), Sense::hover());
                if ui.is_rect_visible(box_rect) {
                    let radius = CornerRadius::same(6);
                    ui.painter().rect_filled(box_rect, radius, well_bg);
                    ui.painter()
                        .rect_stroke(box_rect, radius, Stroke::new(1.0, p.hairline), StrokeKind::Inside);
                }

                let inner = box_rect.shrink(3.0);
                ui.scope_builder(UiBuilder::new().max_rect(inner), |ui| {
                    ui.set_clip_rect(inner.intersect(ui.clip_rect()));
                    if f.history_entries.is_empty() {
                        show_pinned_empty_hint(
                            ui,
                            p,
                            &tr_or(
                                f.tr,
                                "edit-history-empty",
                                "Edits you make appear here. Click any step to jump back.",
                            ),
                        );
                    } else {
                        egui::ScrollArea::vertical()
                            .id_salt("pinned-history-scroll")
                            .min_scrolled_height(0.0)
                            .max_height(inner.height().max(24.0))
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                ui.spacing_mut().item_spacing.y = 2.0;
                                for (idx, entry) in f.history_entries.iter().enumerate().rev() {
                                    let is_current = idx == f.history_cursor;
                                    let is_future = idx > f.history_cursor;
                                    show_pinned_history_row(ui, p, f.tr, st, idx, entry, is_current, is_future, out);
                                }
                            });
                    }
                });
            });
    }
}

fn show_pinned_snapshot_inline_input(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    focus_id: egui::Id,
    snap_creating: &mut bool,
) -> bool {
    let w = ui.available_width().max(80.0);
    let h = 24.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    let radius = CornerRadius::same(5);
    let fill = if p.dark { Color32::from_rgb(0x1b, 0x1b, 0x1e) } else { Color32::WHITE };

    let btn_rect = Rect::from_min_size(Pos2::new(rect.right() - 22.0, rect.top() + 2.0), Vec2::new(20.0, 20.0));
    let input_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 6.0, rect.top() + 2.0),
        Pos2::new((btn_rect.left() - 3.0).max(rect.left() + 20.0), rect.bottom() - 2.0),
    );

    let bg_idx = ui.painter().add(Shape::Noop);
    let stroke_idx = ui.painter().add(Shape::Noop);

    let edit_resp = ui
        .scope_builder(
            UiBuilder::new()
                .max_rect(input_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut st.new_snapshot_name)
                        .id_salt("pinned-new-snapshot-input")
                        .frame(egui::Frame::NONE)
                        .font(FontId::new(11.5, FontFamily::Proportional))
                        .hint_text(RichText::new(f.tr.t("inspector-new-snapshot")).size(11.5).color(p.tertiary))
                        .desired_width(input_rect.width()),
                )
            },
        )
        .inner;

    let need_focus = ui.ctx().data(|d| d.get_temp::<bool>(focus_id)).unwrap_or(false);
    if need_focus {
        edit_resp.request_focus();
        ui.ctx().data_mut(|d| d.remove_temp::<bool>(focus_id));
    }

    let stroke = if edit_resp.has_focus() {
        Stroke::new(1.1, p.accent.gamma_multiply(0.85))
    } else {
        Stroke::new(1.0, p.hairline)
    };
    ui.painter().set(bg_idx, Shape::rect_filled(rect, radius, fill));
    ui.painter()
        .set(stroke_idx, Shape::rect_stroke(rect, radius, stroke, StrokeKind::Inside));

    let btn_resp = ui
        .interact(btn_rect, ui.make_persistent_id("pinned-new-snapshot-submit"), Sense::click())
        .on_hover_text(f.tr.t("cmd-develop-snapshot-create"));
    if ui.is_rect_visible(btn_rect) {
        if btn_resp.hovered() {
            ui.painter().rect_filled(btn_rect, CornerRadius::same(4), p.hover);
        }
        let fg = if btn_resp.hovered() { p.text } else { p.accent };
        icons::paint(ui.painter(), Rect::from_center_size(btn_rect.center(), Vec2::splat(10.5)), Icon::Check, fg);
    }

    if ui.input(|i| i.key_pressed(Key::Escape)) {
        *snap_creating = false;
        st.new_snapshot_name.clear();
        return false;
    }

    let enter = ui.input(|i| i.key_pressed(Key::Enter)) && (edit_resp.has_focus() || edit_resp.lost_focus());
    enter || btn_resp.clicked()
}

fn show_pinned_empty_hint(ui: &mut Ui, p: &Palette, text: &str) {
    let rect = ui.max_rect();
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(rect.shrink2(Vec2::new(8.0, 2.0)))
            .layout(Layout::centered_and_justified(egui::Direction::TopDown)),
        |ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(text)
                        .font(FontId::new(10.5, FontFamily::Proportional))
                        .color(p.tertiary),
                )
                .wrap(),
            );
        },
    );
}

fn show_pinned_snapshot_row(
    ui: &mut Ui,
    p: &Palette,
    tr: &crate::i18n::Tr,
    st: &mut WindowUi,
    snap: &SnapshotEntry,
    out: &mut Output,
) {
    let w = ui.available_width().max(60.0);
    let h = 20.0;
    let rename_focus_id = egui::Id::unique("inspector-snapshot-rename-focus");

    let is_renaming = st
        .renaming_snapshot
        .as_ref()
        .is_some_and(|(id, _)| id == &snap.id);

    if is_renaming {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
        let edit_box = rect.shrink2(Vec2::new(2.0, 1.0));
        let fill = if p.dark { Color32::from_rgb(0x1b, 0x1b, 0x1e) } else { Color32::WHITE };
        ui.painter().rect_filled(edit_box, CornerRadius::same(4), fill);
        ui.painter().rect_stroke(
            edit_box,
            CornerRadius::same(4),
            Stroke::new(1.1, p.accent.gamma_multiply(0.85)),
            StrokeKind::Inside,
        );

        let mut draft = st
            .renaming_snapshot
            .as_ref()
            .map_or_else(|| snap.name.clone(), |(_, d)| d.clone());
        let edit_resp = ui
            .scope_builder(
                UiBuilder::new()
                    .max_rect(edit_box.shrink2(Vec2::new(4.0, 0.0)))
                    .layout(Layout::left_to_right(Align::Center)),
                |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut draft)
                            .id_salt(("snapshot-rename-input", snap.id.as_str()))
                            .frame(egui::Frame::NONE)
                            .font(FontId::new(11.5, FontFamily::Proportional))
                            .desired_width(edit_box.width().max(24.0)),
                    )
                },
            )
            .inner;

        if let Some((_, ref mut stored_draft)) = st.renaming_snapshot {
            *stored_draft = draft.clone();
        }

        let need_focus: Option<String> = ui.ctx().data(|d| d.get_temp(rename_focus_id));
        if need_focus.as_deref() == Some(snap.id.as_str()) {
            edit_resp.request_focus();
            ui.ctx().data_mut(|d| d.remove_temp::<String>(rename_focus_id));
        } else {
            let enter = ui.input(|i| i.key_pressed(Key::Enter));
            let esc = ui.input(|i| i.key_pressed(Key::Escape));
            if esc {
                st.renaming_snapshot = None;
            } else if enter || edit_resp.lost_focus() {
                let trimmed = draft.trim().to_owned();
                if !trimmed.is_empty() && trimmed != snap.name {
                    out.actions.push(Action::RenameSnapshot {
                        id: snap.id.clone(),
                        name: trimmed,
                    });
                }
                st.renaming_snapshot = None;
            }
        }
        return;
    }

    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    let row_id = ui.make_persistent_id(("pinned-snapshot-row", snap.id.as_str()));

    if snap.created_at > 0.0 {
        let ts = format_epoch_secs(snap.created_at, None);
        if !ts.is_empty() {
            resp = resp.on_hover_text(format!("{} · {ts}", snap.name));
        }
    }

    let del_rect = Rect::from_center_size(Pos2::new(rect.right() - 9.0, rect.center().y), Vec2::splat(15.0));
    let ren_rect = Rect::from_center_size(Pos2::new(del_rect.left() - 9.0, rect.center().y), Vec2::splat(15.0));
    let upd_rect = Rect::from_center_size(Pos2::new(ren_rect.left() - 9.0, rect.center().y), Vec2::splat(15.0));

    let del_resp = ui.interact(del_rect, row_id.with("del"), Sense::click()).on_hover_text("Delete Snapshot");
    let ren_resp = ui.interact(ren_rect, row_id.with("ren"), Sense::click()).on_hover_text("Rename Snapshot");
    let upd_resp = ui
        .interact(upd_rect, row_id.with("upd"), Sense::click())
        .on_hover_text("Update with Current Edits");

    let hovered = resp.hovered() || del_resp.hovered() || ren_resp.hovered() || upd_resp.hovered();

    if del_resp.clicked() {
        out.actions.push(Action::DeleteSnapshot(snap.id.clone()));
    } else if ren_resp.clicked() || resp.double_clicked() {
        st.renaming_snapshot = Some((snap.id.clone(), snap.name.clone()));
        ui.ctx().data_mut(|d| d.insert_temp(rename_focus_id, snap.id.clone()));
    } else if upd_resp.clicked() {
        out.actions.push(Action::UpdateSnapshot(snap.id.clone()));
    } else if resp.clicked() {
        out.actions.push(Action::ApplySnapshot(snap.id.clone()));
    }

    ctx_menu::context_menu(&resp, p, |ui| {
        if ctx_menu::item(ui, Lucide::Check, tr.t("ctx-apply")).clicked() {
            out.actions.push(Action::ApplySnapshot(snap.id.clone()));
            ui.close();
        }
        if ctx_menu::item(ui, Lucide::RefreshCw, tr.t("ctx-update-snapshot")).clicked() {
            out.actions.push(Action::UpdateSnapshot(snap.id.clone()));
            ui.close();
        }
        if ctx_menu::item(ui, Lucide::Pencil, tr.t("ctx-rename")).clicked() {
            st.renaming_snapshot = Some((snap.id.clone(), snap.name.clone()));
            ui.ctx().data_mut(|d| d.insert_temp(rename_focus_id, snap.id.clone()));
            ui.close();
        }
        ctx_menu::separator(ui);
        if ctx_menu::item(ui, Lucide::Trash, tr.t("ctx-delete")).clicked() {
            out.actions.push(Action::DeleteSnapshot(snap.id.clone()));
            ui.close();
        }
    });

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if hovered {
            painter.rect_filled(rect, CornerRadius::same(4), p.hover);
        }
        let ic_rect = Rect::from_center_size(Pos2::new(rect.left() + 10.0, rect.center().y), Vec2::splat(10.5));
        icons::paint(painter, ic_rect, Icon::Pin, p.secondary);

        let text_x = rect.left() + 20.0;
        let text_right = if hovered { upd_rect.left() - 3.0 } else { rect.right() - 5.0 };
        let text_w = (text_right - text_x).max(0.0);
        if text_w > 4.0 {
            let fg = p.text.gamma_multiply(0.92);
            let mut job = egui::text::LayoutJob::single_section(
                snap.name.clone(),
                egui::text::TextFormat {
                    font_id: FontId::new(11.5, FontFamily::Proportional),
                    color: fg,
                    ..Default::default()
                },
            );
            job.wrap = egui::text::TextWrapping {
                max_width: text_w,
                max_rows: 1,
                break_anywhere: true,
                overflow_character: Some('…'),
            };
            let galley = painter.layout_job(job);
            painter.galley(Pos2::new(text_x, rect.center().y - galley.size().y * 0.5), galley, fg);
        }

        if hovered {
            let upd_fg = if upd_resp.hovered() { p.accent } else { p.secondary };
            icons::paint(painter, Rect::from_center_size(upd_rect.center(), Vec2::splat(9.5)), Icon::Reset, upd_fg);

            let ren_fg = if ren_resp.hovered() { p.text } else { p.secondary };
            paint_pencil_glyph(painter, Rect::from_center_size(ren_rect.center(), Vec2::splat(9.5)), ren_fg);

            let del_fg = if del_resp.hovered() { p.danger } else { p.secondary };
            icons::paint(painter, Rect::from_center_size(del_rect.center(), Vec2::splat(8.5)), Icon::Close, del_fg);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn show_pinned_history_row(
    ui: &mut Ui,
    p: &Palette,
    tr: &crate::i18n::Tr,
    st: &mut WindowUi,
    idx: usize,
    entry: &str,
    is_current: bool,
    is_future: bool,
    out: &mut Output,
) {
    let w = ui.available_width().max(60.0);
    let h = 20.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    let row_id = ui.make_persistent_id(("pinned-history-row", idx));

    let snap_btn_rect = Rect::from_center_size(Pos2::new(rect.right() - 10.0, rect.center().y), Vec2::splat(15.0));
    let snap_btn_resp = ui
        .interact(snap_btn_rect, row_id.with("snap-from-step"), Sense::click())
        .on_hover_text("Snapshot from Step");
    let hovered = resp.hovered() || snap_btn_resp.hovered();

    let snap_name_for_step = || -> String {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            format!("Step #{}", idx + 1)
        } else {
            format!("{trimmed} (#{})", idx + 1)
        }
    };

    if snap_btn_resp.clicked() {
        st.snapshots_open = true;
        out.actions.push(Action::CreateSnapshotFromHistory {
            index: idx,
            name: snap_name_for_step(),
        });
    } else if resp.clicked() && !is_current {
        out.actions.push(Action::DevelopJumpHistory(idx));
    }

    ctx_menu::context_menu(&resp, p, |ui| {
        if !is_current && ctx_menu::item(ui, Lucide::RotateCcw, tr.t("ctx-jump-to-step")).clicked() {
            out.actions.push(Action::DevelopJumpHistory(idx));
            ui.close();
        }
        if ctx_menu::item(ui, Lucide::Pin, tr.t("ctx-snapshot-from-step")).clicked() {
            st.snapshots_open = true;
            out.actions.push(Action::CreateSnapshotFromHistory {
                index: idx,
                name: snap_name_for_step(),
            });
            ui.close();
        }
    });

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let radius = CornerRadius::same(4);
        if is_current {
            painter.rect_filled(rect, radius, opaque_tint(p, p.accent, if p.dark { 0.24 } else { 0.16 }));
        } else if hovered {
            painter.rect_filled(rect, radius, p.hover);
        }

        let right_edge = if hovered {
            let pin_fg = if snap_btn_resp.hovered() { p.accent } else { p.secondary };
            icons::paint(
                painter,
                Rect::from_center_size(snap_btn_rect.center(), Vec2::splat(9.5)),
                Icon::Pin,
                pin_fg,
            );
            snap_btn_rect.left() - 3.0
        } else {
            rect.right() - 5.0
        };

        let step_txt = format!("#{}", idx + 1);
        let step_galley = painter.layout_no_wrap(step_txt, FontId::new(10.0, FontFamily::Monospace), p.tertiary);
        let step_x = right_edge - step_galley.size().x;
        painter.galley(Pos2::new(step_x, rect.center().y - step_galley.size().y * 0.5), step_galley, p.tertiary);

        let text_x = rect.left() + 6.0;
        let text_w = (step_x - 6.0 - text_x).max(0.0);
        if text_w > 4.0 {
            let fg = if is_current {
                p.text
            } else if is_future {
                p.tertiary
            } else {
                p.text.gamma_multiply(0.92)
            };
            let font = FontId::new(11.5, if is_current { semibold() } else { FontFamily::Proportional });
            let mut job = egui::text::LayoutJob::single_section(
                entry.to_owned(),
                egui::text::TextFormat { font_id: font, color: fg, ..Default::default() },
            );
            job.wrap = egui::text::TextWrapping {
                max_width: text_w,
                max_rows: 1,
                break_anywhere: true,
                overflow_character: Some('…'),
            };
            let galley = painter.layout_job(job);
            painter.galley(Pos2::new(text_x, rect.center().y - galley.size().y * 0.5), galley, fg);
        }
    }
}

