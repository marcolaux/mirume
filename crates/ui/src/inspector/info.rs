use egui::{
    Align, Color32, CornerRadius, FontFamily, FontId, Layout, Margin, Pos2, Response, RichText, Sense, Shape, Stroke,
    StrokeKind, Ui, Vec2,
};
use mirume_core::{FileMetadata, MediaKind};
use mirume_session::Item as SessionItem;

use super::overview::diag_micro_pill;
use super::{
    compact_action_button, compact_icon_button, inline_badge, inline_text_submit_row, opaque_tint,
    reject_icon_button, selectable_list_row, show_empty_state,
};
use crate::ctx_menu;
use crate::icons::Icon;
use crate::inspector_tabs;
use crate::lucide::Lucide;
use crate::state::{Action, CopyEntry, Frame, Output, WindowUi};
use crate::theme::{Palette, semibold};
use crate::widgets;

// ============================================================================
// INFO FACE
// ============================================================================

pub(super) fn show_info_face(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output, bottom_pad: f32) {
    let p = f.palette;
    if *f.scope == crate::state::SidebarScope::OsTrash {
        show_trashed_selection_info(ui, st, f, out, bottom_pad);
        return;
    }
    if f.selected_count <= 1 && f.selected_item.is_none() {
        show_empty_state(ui, p, Icon::Info, &f.tr.t("inspector-no-selection"), bottom_pad);
        return;
    }

    egui::ScrollArea::vertical()
        .id_salt("inspector-info-scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            if f.selected_count > 1 {
                inspector_tabs::show_multi_selection_inspector(ui, st, f, out);
            } else if let Some(item) = f.selected_item {
                show_single_item_info(ui, st, f, item, out);
            }
            ui.add_space(bottom_pad);
        });
}

fn show_trashed_selection_info(ui: &mut Ui, st: &WindowUi, f: &Frame<'_>, out: &mut Output, bottom_pad: f32) {
    let p = f.palette;
    let selected: Vec<&crate::state::TrashedItemUi> = st
        .extra
        .trashed_items
        .iter()
        .filter(|it| st.trash_selected_ids.contains(&it.id))
        .collect();
    if selected.is_empty() {
        show_empty_state(ui, p, Icon::Trash, &f.tr.t("inspector-no-selection"), bottom_pad);
        return;
    }

    egui::ScrollArea::vertical()
        .id_salt("inspector-trash-scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            if selected.len() == 1 {
                let it = selected[0];
                ui.label(RichText::new(&it.filename).font(FontId::new(14.0, semibold())).color(p.text));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let online = !it.is_offline;
                    if crate::design::button_with_icon(
                        ui,
                        p,
                        Some(Icon::Undo),
                        &f.tr.t("ctx-put-back"),
                        crate::design::ButtonVariant::Primary,
                        crate::design::ButtonSize::Small,
                        online,
                    )
                    .clicked()
                    {
                        out.actions.push(Action::PutBackFromTrash(vec![it.id]));
                    }
                    if crate::design::button_small(
                        ui,
                        p,
                        &f.tr.t("inspector-show-in-finder"),
                        crate::design::ButtonVariant::Secondary,
                    )
                    .clicked()
                    {
                        out.actions.push(Action::Reveal(it.trashed_path.clone()));
                    }
                });
                ui.add_space(10.0);
                if it.is_offline {
                    ui.label(
                        RichText::new(f.tr.t("trash-inspector-offline"))
                            .size(11.5)
                            .color(p.warning),
                    );
                    ui.add_space(6.0);
                }
                let size_s = crate::trash_ui::format_byte_size(it.size_bytes);
                let rel_time = crate::trash_ui::format_relative_time(it.trashed_at, f.tr.language());
                for (k, v) in [
                    (f.tr.t("trash-inspector-original"), it.original_path.parent().map_or_else(String::new, |p| p.display().to_string())),
                    (f.tr.t("column-size"), size_s),
                    (f.tr.t("trash-inspector-trashed-at"), rel_time),
                ] {
                    ui.label(RichText::new(k).size(10.5).color(p.secondary));
                    ui.label(RichText::new(v).size(11.5).color(p.text));
                    ui.add_space(6.0);
                }
            } else {
                let total_bytes: u64 = selected.iter().map(|it| it.size_bytes).sum();
                let online_ids: Vec<i64> = selected.iter().filter(|it| !it.is_offline).map(|it| it.id).collect();
                let header = format!(
                    "{} · {}",
                    f.tr.count("viewer-multi-selected", selected.len()),
                    crate::trash_ui::format_byte_size(total_bytes)
                );
                ui.label(RichText::new(header).font(FontId::new(13.5, semibold())).color(p.text));
                ui.add_space(8.0);
                if crate::design::button_with_icon(
                    ui,
                    p,
                    Some(Icon::Undo),
                    &f.tr.count("trash-bar-put-back-selected", online_ids.len().max(selected.len())),
                    crate::design::ButtonVariant::Primary,
                    crate::design::ButtonSize::Small,
                    !online_ids.is_empty(),
                )
                .clicked()
                {
                    out.actions.push(Action::PutBackFromTrash(online_ids));
                }
            }
            ui.add_space(bottom_pad);
        });
}


// ---- Single-Item Info ------------------------------------------------------------

fn show_single_item_info(
    ui: &mut Ui,
    st: &mut WindowUi,
    f: &Frame<'_>,
    item: &SessionItem,
    out: &mut Output,
) {
    let p = f.palette;

    // ── Filename + Quick Actions (Show in Finder & Copy Path/Filename) ───────
    let filename = item
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| item.rel_path.clone());
    let full_path = item.path.to_string_lossy().into_owned();

    let name_resp = ui.add(
        egui::Label::new(
            RichText::new(&filename)
                .font(FontId::new(14.0, semibold()))
                .color(p.text),
        )
        .wrap()
        .sense(Sense::click()),
    );
    ctx_menu::context_menu(&name_resp, p, |ui| {
        let copy_name_lbl = format!("{} ({})", f.tr.t("cmd-edit-copy"), f.tr.t("column-name"));
        if ctx_menu::item(ui, Lucide::Type, copy_name_lbl).clicked() {
            out.actions.push(Action::CopyText(filename.clone()));
            ui.close();
        }
        if ctx_menu::item(ui, Lucide::Link, f.tr.t("inspector-copy-path")).clicked() {
            out.actions.push(Action::CopyText(full_path.clone()));
            ui.close();
        }
        if ctx_menu::item(ui, Lucide::FolderSearch, f.tr.t("inspector-show-in-finder")).clicked() {
            out.actions.push(Action::Reveal(item.path.clone()));
            ui.close();
        }
    });

    ui.add_space(4.0);

    // Kind badge + optional Virtual Copy / Rejected / Binned pills + right-aligned quick actions
    ui.horizontal(|ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
            inline_badge(ui, &kind_label(f.tr, item.kind), None, p.surface_elevated, p.secondary, p.hairline);

            if let Some(copy_id) = f.active_copy_id {
                let copy_lbl = f
                    .selected_copies
                    .iter()
                    .find(|c| c.id == copy_id)
                    .map(|c| format!("{} {}", f.tr.t("inspector-virtual-copy"), c.number))
                    .unwrap_or_else(|| f.tr.t("inspector-virtual-copy"));
                inline_badge(
                    ui,
                    &copy_lbl,
                    Some(Icon::VirtualCopy),
                    opaque_tint(p, p.accent, if p.dark { 0.22 } else { 0.14 }),
                    p.accent,
                    opaque_tint(p, p.accent, 0.45),
                );
            }

            if item.is_rejected {
                inline_badge(
                    ui,
                    &f.tr.t("inspector-rejected"),
                    None,
                    opaque_tint(p, p.danger, if p.dark { 0.24 } else { 0.14 }),
                    p.danger,
                    opaque_tint(p, p.danger, 0.45),
                );
            }

            if item.is_binned {
                inline_badge(
                    ui,
                    &f.tr.t("sidebar-bin"),
                    Some(Icon::Trash),
                    opaque_tint(p, p.warning, if p.dark { 0.22 } else { 0.14 }),
                    p.warning,
                    opaque_tint(p, p.warning, 0.45),
                );
            }
        });

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            if compact_icon_button(ui, p, Icon::Copy, false, &f.tr.t("inspector-copy-path")).clicked() {
                out.actions.push(Action::CopyText(full_path));
            }
            if compact_icon_button(ui, p, Icon::Folder, false, &f.tr.t("inspector-show-in-finder")).clicked() {
                out.actions.push(Action::Reveal(item.path.clone()));
            }
        });
    });

    ui.add_space(8.0);

    // When the Inspector header already hosts the Viewer's StatusStrip, avoid
    // duplicating the 5-star row here (matching Swift `MetadataInspectorView.showsRating`);
    // keep the Reject toggle neatly paired beside the color label picker.
    let header_shows_rating = crate::status_strip::inspector_hosts_viewer_status_strip(st, f);
    if !header_shows_rating {
        // Interactive star rating + Reject toggle button
        ui.horizontal(|ui| {
            if let Some(new_rating) = widgets::star_rating_bar(ui, p, item.rating.unwrap_or(0), 14.5) {
                out.actions.push(Action::SetRating(new_rating));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let tip = f.tr.t("ctx-reject");
                if reject_icon_button(ui, p, item.is_rejected, &tip).clicked() {
                    out.actions.push(Action::ToggleReject);
                }
            });
        });

        ui.add_space(4.0);

        // Color label picker
        if let Some(lbl) = widgets::color_label_picker(ui, p, item.label.as_deref()) {
            out.actions.push(Action::SetColorLabel(lbl.map(str::to_owned)));
        }
    } else {
        ui.horizontal(|ui| {
            if let Some(lbl) = widgets::color_label_picker(ui, p, item.label.as_deref()) {
                out.actions.push(Action::SetColorLabel(lbl.map(str::to_owned)));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let tip = f.tr.t("ctx-reject");
                if reject_icon_button(ui, p, item.is_rejected, &tip).clicked() {
                    out.actions.push(Action::ToggleReject);
                }
            });
        });
    }

    ui.add_space(8.0);

    // ── Collapsible Notes (Swift NoteEditor feel) ────────────────────────────
    show_notes_section(ui, st, f, item, out);

    // ── Tags with Autocomplete ───────────────────────────────────────────────
    show_tags_section(ui, st, f, out);

    // ── Rich Localized EXIF ──────────────────────────────────────────────────
    show_exif_section(ui, f, item);

    // ── Virtual Copies ───────────────────────────────────────────────────────
    show_virtual_copies_section(ui, f, out);
}

fn notes_baseline_id() -> egui::Id {
    egui::Id::unique("inspector-notes-loaded-baseline")
}

/// Safely synchronizes `st.notes_item_key` and `st.notes_draft` with the active selection,
/// emitting [`Action::SaveNoteForItem`] for the previous item whenever an unsaved draft exists
/// **before** overwriting `st.notes_draft` with the newly selected item's note.
pub fn sync_or_flush_notes_for_selection(
    ctx: &egui::Context,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) {
    let baseline_id = notes_baseline_id();
    let current_single_key: Option<i64> = if f.selected_count <= 1 {
        f.selected_item.map(|it| it.key)
    } else {
        None
    };

    if st.notes_item_key != current_single_key {
        if let Some(prev_key) = st.notes_item_key {
            let stored: Option<(i64, String)> = ctx.data(|d| d.get_temp(baseline_id));
            let was_dirty = match stored {
                Some((k, ref base)) if k == prev_key => st.notes_draft != *base,
                _ => st.notes_expanded || !st.notes_draft.is_empty(),
            };
            if was_dirty {
                out.actions.push(Action::SaveNoteForItem {
                    item_key: prev_key,
                    text: st.notes_draft.clone(),
                });
            }
        }

        if let Some(new_key) = current_single_key {
            let loaded = f.selected_note.unwrap_or("").to_owned();
            st.notes_item_key = Some(new_key);
            st.notes_draft = loaded.clone();
            st.notes_expanded = !loaded.is_empty();
            ctx.data_mut(|d| d.insert_temp(baseline_id, (new_key, loaded)));
        } else {
            st.notes_item_key = None;
            st.notes_draft.clear();
            st.notes_expanded = false;
            ctx.data_mut(|d| d.remove_temp::<(i64, String)>(baseline_id));
        }
    } else if let Some(cur_key) = current_single_key {
        let has_baseline = ctx
            .data(|d| d.get_temp::<(i64, String)>(baseline_id))
            .is_some_and(|(k, _)| k == cur_key);
        if !has_baseline {
            let persisted = f.selected_note.unwrap_or("").to_owned();
            ctx.data_mut(|d| d.insert_temp(baseline_id, (cur_key, persisted)));
        }
    }
}

fn render_basic_markdown_note(ui: &mut Ui, p: &Palette, text: &str) {
    if text.trim().is_empty() {
        ui.label(RichText::new("Nothing to preview").size(11.5).color(p.tertiary));
        return;
    }
    ui.spacing_mut().item_spacing.y = 3.0;
    for raw_line in text.lines() {
        let trimmed_end = raw_line.trim_end();
        if trimmed_end.trim().is_empty() {
            ui.add_space(3.0);
            continue;
        }
        let trimmed_start = trimmed_end.trim_start();
        let (prefix, content, base_size, force_bold) = if let Some(h1) = trimmed_start.strip_prefix("# ") {
            ("", h1, 14.0, true)
        } else if let Some(h2) = trimmed_start.strip_prefix("## ") {
            ("", h2, 13.0, true)
        } else if let Some(h3) = trimmed_start.strip_prefix("### ") {
            ("", h3, 12.2, true)
        } else if let Some(b) = trimmed_start.strip_prefix("- ").or_else(|| trimmed_start.strip_prefix("* ")) {
            ("• ", b, 12.0, false)
        } else {
            ("", trimmed_end, 12.0, false)
        };

        let mut job = egui::text::LayoutJob::default();
        if !prefix.is_empty() {
            job.append(
                prefix,
                0.0,
                egui::text::TextFormat {
                    font_id: FontId::new(base_size, semibold()),
                    color: p.accent,
                    ..Default::default()
                },
            );
        }

        // Parse inline `**bold**` spans cleanly
        let mut rest = content;
        while let Some(open_idx) = rest.find("**") {
            let before = &rest[..open_idx];
            if !before.is_empty() {
                job.append(
                    before,
                    0.0,
                    egui::text::TextFormat {
                        font_id: FontId::new(
                            base_size,
                            if force_bold { semibold() } else { FontFamily::Proportional },
                        ),
                        color: p.text,
                        ..Default::default()
                    },
                );
            }
            let after_open = &rest[open_idx + 2..];
            if let Some(close_idx) = after_open.find("**") {
                let bold_span = &after_open[..close_idx];
                if !bold_span.is_empty() {
                    job.append(
                        bold_span,
                        0.0,
                        egui::text::TextFormat {
                            font_id: FontId::new(base_size, semibold()),
                            color: p.text,
                            ..Default::default()
                        },
                    );
                }
                rest = &after_open[close_idx + 2..];
            } else {
                // Unmatched `**`: emit remainder literally
                rest = &rest[open_idx..];
                break;
            }
        }
        if !rest.is_empty() {
            job.append(
                rest,
                0.0,
                egui::text::TextFormat {
                    font_id: FontId::new(
                        base_size,
                        if force_bold { semibold() } else { FontFamily::Proportional },
                    ),
                    color: p.text,
                    ..Default::default()
                },
            );
        }

        ui.add(egui::Label::new(job).wrap());
    }
}

fn show_notes_section(
    ui: &mut Ui,
    st: &mut WindowUi,
    f: &Frame<'_>,
    item: &SessionItem,
    out: &mut Output,
) {
    let p = f.palette;
    sync_or_flush_notes_for_selection(ui.ctx(), st, f, out);

    let persisted = f.selected_note.unwrap_or("");
    let dirty = st.notes_draft != persisted;

    // Swift NoteEditor feel: when empty & collapsed, show a sleek compact "+ Add Note" button.
    if st.notes_draft.is_empty() && !st.notes_expanded {
        ui.add_space(2.0);
        if compact_action_button(ui, p, Some(Icon::Plus), &f.tr.t("inspector-add-note"), false).clicked() {
            st.notes_expanded = true;
            st.notes_preview_markdown = false;
        }
        ui.add_space(6.0);
        return;
    }

    let badge = if dirty { Some("•") } else { None };
    let baseline_id = notes_baseline_id();
    widgets::collapsible_section(ui, p, "inspector-notes-sec", &f.tr.t("inspector-notes"), true, badge, |ui| {
        // Write | Preview Markdown toggle
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if diag_micro_pill(ui, p, "Write", !st.notes_preview_markdown).clicked() {
                st.notes_preview_markdown = false;
            }
            if diag_micro_pill(ui, p, "Preview", st.notes_preview_markdown).clicked() {
                st.notes_preview_markdown = true;
            }
        });
        ui.add_space(4.0);

        let fill = if p.dark { Color32::from_rgb(0x1b, 0x1b, 0x1e) } else { Color32::WHITE };

        if st.notes_preview_markdown {
            egui::Frame::NONE
                .fill(fill)
                .stroke(Stroke::new(1.0, p.hairline))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::same(8))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    render_basic_markdown_note(ui, p, &st.notes_draft);
                });
        } else {
            let bg_idx = ui.painter().add(Shape::Noop);
            let stroke_idx = ui.painter().add(Shape::Noop);

            let frame_out = egui::Frame::NONE
                .inner_margin(Margin::same(6))
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut st.notes_draft)
                            .id_salt(("inspector-notes-edit", item.key))
                            .frame(egui::Frame::NONE)
                            .font(FontId::new(12.0, FontFamily::Proportional))
                            .hint_text(RichText::new(f.tr.t("inspector-notes-hint")).size(12.0).color(p.tertiary))
                            .desired_rows(3)
                            .desired_width(f32::INFINITY),
                    )
                });

            let edit_resp = frame_out.inner;
            let rect = frame_out.response.rect;
            let radius = CornerRadius::same(6);
            let stroke = if edit_resp.has_focus() {
                Stroke::new(1.2, p.accent.gamma_multiply(0.85))
            } else {
                Stroke::new(1.0, p.hairline)
            };
            ui.painter().set(bg_idx, Shape::rect_filled(rect, radius, fill));
            ui.painter()
                .set(stroke_idx, Shape::rect_stroke(rect, radius, stroke, StrokeKind::Inside));

            let is_dirty_now = st.notes_draft != persisted;
            if edit_resp.lost_focus() {
                if is_dirty_now {
                    out.actions.push(Action::SaveNote(st.notes_draft.clone()));
                    ui.ctx()
                        .data_mut(|d| d.insert_temp(baseline_id, (item.key, st.notes_draft.clone())));
                }
                if st.notes_draft.trim().is_empty() {
                    st.notes_expanded = false;
                }
            }
        }

        if st.notes_draft != persisted {
            ui.add_space(4.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if compact_action_button(ui, p, None, &f.tr.t("inspector-save"), true).clicked() {
                    out.actions.push(Action::SaveNote(st.notes_draft.clone()));
                    ui.ctx()
                        .data_mut(|d| d.insert_temp(baseline_id, (item.key, st.notes_draft.clone())));
                }
            });
        }
    });
}

fn show_tags_section(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;
    let count_badge = (!f.selected_tags.is_empty()).then(|| f.selected_tags.len().to_string());

    widgets::collapsible_section(
        ui,
        p,
        "inspector-tags-sec",
        &f.tr.t("inspector-tags"),
        true,
        count_badge.as_deref(),
        |ui| {
            if !f.selected_tags.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
                    for tag in f.selected_tags {
                        if widgets::filter_chip(ui, p, tag) {
                            out.actions.push(Action::RemoveTag(tag.clone()));
                        }
                    }
                });
                ui.add_space(6.0);
            }

            let submitted = inline_text_submit_row(
                ui,
                p,
                "inspector-add-tag-input",
                &mut st.new_tag_text,
                &f.tr.t("inspector-tags-hint"),
                Icon::Plus,
                &f.tr.t("cmd-item-tag-add"),
            );
            let comma_commit = st.new_tag_text.contains(',');
            if submitted || comma_commit {
                for raw in st.new_tag_text.split(',') {
                    let trimmed = raw.trim();
                    if !trimmed.is_empty() {
                        out.actions.push(Action::AddTag(trimmed.to_owned()));
                    }
                }
                st.new_tag_text.clear();
            }

            // Prefix autocomplete suggestions from library tags not already on the item
            let prefix = st.new_tag_text.trim().to_ascii_lowercase();
            if !prefix.is_empty() {
                let suggestions = matching_tag_suggestions(&prefix, &f.sidebar_data.tags, f.selected_tags);
                if !suggestions.is_empty() {
                    ui.add_space(5.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        for suggestion in suggestions {
                            if tag_suggestion_pill(ui, p, suggestion).clicked() {
                                out.actions.push(Action::AddTag(suggestion.to_owned()));
                                st.new_tag_text.clear();
                            }
                        }
                    });
                }
            }
        },
    );
}

pub(super) fn matching_tag_suggestions<'a>(
    prefix_lower: &str,
    all_tags: &'a [(String, usize)],
    existing: &[String],
) -> Vec<&'a str> {
    all_tags
        .iter()
        .map(|(name, _)| name.as_str())
        .filter(|name| {
            let lower = name.to_ascii_lowercase();
            lower.starts_with(prefix_lower) && !existing.iter().any(|e| e.eq_ignore_ascii_case(name))
        })
        .take(6)
        .collect()
}

fn tag_suggestion_pill(ui: &mut Ui, p: &Palette, tag: &str) -> Response {
    let font = FontId::new(11.0, FontFamily::Proportional);
    let galley = ui.painter().layout_no_wrap(tag.to_owned(), font, p.text);
    let w = 8.0 + galley.size().x + 8.0;
    let h = 20.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let radius = CornerRadius::same(10);
        let bg = if hovered {
            opaque_tint(p, p.accent, if p.dark { 0.24 } else { 0.14 })
        } else {
            p.surface_elevated
        };
        let stroke = if hovered {
            Stroke::new(1.0, opaque_tint(p, p.accent, 0.55))
        } else {
            Stroke::new(1.0, p.hairline)
        };
        ui.painter().rect_filled(rect, radius, bg);
        ui.painter().rect_stroke(rect, radius, stroke, StrokeKind::Inside);
        let fg = if hovered { p.accent } else { p.secondary };
        ui.painter()
            .galley(Pos2::new(rect.left() + 8.0, rect.center().y - galley.size().y * 0.5), galley, fg);
    }
    resp
}

fn show_exif_section(ui: &mut Ui, f: &Frame<'_>, item: &SessionItem) {
    let p = f.palette;
    widgets::collapsible_section(ui, p, "inspector-exif-sec", &f.tr.t("inspector-exif"), true, None, |ui| {
        let exif = f.selected_exif;
        let camera = format_camera(
            exif.and_then(|e| e.camera_make.as_deref()).or(item.camera_make.as_deref()),
            exif.and_then(|e| e.camera_model.as_deref()).or(item.camera_model.as_deref()),
        );
        let lens = exif
            .and_then(|e| e.lens_model.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let exposure_line = exif.and_then(format_exposure_summary);
        let captured = exif
            .and_then(|e| e.capture_date.map(|secs| format_epoch_secs(secs, e.utc_offset_seconds)))
            .filter(|s| !s.is_empty());
        let dims = exif
            .and_then(|e| e.pixel_width.zip(e.pixel_height))
            .or(item.pixel_size)
            .map(|(w, h)| format_dimensions_mp(w, h));
        let file_size = crate::chrome::format_size(item.size);
        let modified = item
            .modified
            .map(crate::chrome::format_time)
            .or_else(|| item.modified_secs.map(|s| format_epoch_secs(s, None)))
            .filter(|s| !s.is_empty());
        let folder = parent_folder_name(&item.path);
        let orientation = exif
            .and_then(|e| e.orientation)
            .or(item.orientation)
            .and_then(format_orientation);
        let video_info = if item.kind == MediaKind::Video || exif.and_then(|e| e.duration_seconds).is_some() {
            format_video_info(
                exif.and_then(|e| e.duration_seconds).or(item.duration_seconds),
                exif.and_then(|e| e.codec_four_cc.as_deref()),
            )
        } else {
            None
        };

        egui::Grid::new("inspector-exif-grid")
            .num_columns(2)
            .spacing([10.0, 4.0])
            .min_col_width(66.0)
            .show(ui, |ui| {
                if let Some(cam) = camera {
                    exif_row(ui, p, &f.tr.t("inspector-camera"), &cam, false);
                }
                if let Some(lens_str) = lens {
                    exif_row(ui, p, &f.tr.t("inspector-lens"), lens_str, false);
                }
                if let Some(exp) = exposure_line {
                    exif_row(ui, p, &f.tr.t("inspector-exposure-info"), &exp, true);
                }
                if let Some(cap) = captured {
                    exif_row(ui, p, &f.tr.t("inspector-captured"), &cap, true);
                }
                if let Some(dim) = dims {
                    exif_row(ui, p, &f.tr.t("inspector-dimensions"), &dim, true);
                }
                exif_row(ui, p, &f.tr.t("column-size"), &file_size, true);
                if let Some(mod_str) = modified {
                    exif_row(ui, p, &f.tr.t("column-date"), &mod_str, true);
                }
                if let Some(folder_name) = folder {
                    exif_row(ui, p, &f.tr.t("inspector-folder"), &folder_name, false);
                }
                if let Some(ori) = orientation {
                    exif_row(ui, p, &f.tr.t("inspector-orientation"), ori, true);
                }
                if let Some(log_lbl) = f.log_label {
                    exif_row(ui, p, "LOG", log_lbl, false);
                }
                if let Some(vid) = video_info {
                    exif_row(ui, p, &f.tr.t("inspector-duration"), &vid, true);
                }
            });
    });
}

fn exif_row(ui: &mut Ui, p: &Palette, key: &str, value: &str, mono: bool) {
    ui.label(RichText::new(key).size(11.5).color(p.secondary));
    let font = if mono {
        FontId::new(11.5, FontFamily::Monospace)
    } else {
        FontId::new(11.5, FontFamily::Proportional)
    };
    ui.add(egui::Label::new(RichText::new(value).font(font).color(p.text)).wrap());
    ui.end_row();
}

fn show_virtual_copies_section(ui: &mut Ui, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;
    let has_copies = !f.selected_copies.is_empty();
    let badge = has_copies.then(|| f.selected_copies.len().to_string());

    widgets::collapsible_section(
        ui,
        p,
        ("inspector-virtual-copies-sec", has_copies),
        &f.tr.t("inspector-virtual-copy"),
        has_copies,
        badge.as_deref(),
        |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            // Master / Original row
            if selectable_list_row(
                ui,
                p,
                "vcopy-master",
                Some(Icon::Camera),
                &f.tr.t("edit-original"),
                None,
                f.active_copy_id.is_none(),
                false,
                false,
            )
            .0
            {
                out.actions.push(Action::SelectVirtualCopy(None));
            }

            // Virtual Copy entries
            for copy in f.selected_copies {
                let selected = f.active_copy_id == Some(copy.id.as_str());
                let (clicked, deleted) = show_copy_row(ui, p, f, copy, selected);
                if deleted {
                    out.actions.push(Action::DeleteVirtualCopy(copy.id.clone()));
                } else if clicked {
                    out.actions.push(Action::SelectVirtualCopy(Some(copy.id.clone())));
                }
            }

            ui.add_space(4.0);
            if compact_action_button(ui, p, Some(Icon::Plus), &f.tr.t("ctx-create-copy"), false).clicked() {
                out.actions.push(Action::CreateVirtualCopy);
            }
        },
    );
}

fn show_copy_row(ui: &mut Ui, p: &Palette, f: &Frame<'_>, copy: &CopyEntry, selected: bool) -> (bool, bool) {
    let title = format!("{} {}", f.tr.t("inspector-virtual-copy"), copy.number);
    let badge = if copy.has_edit { Some("•") } else { None };
    selectable_list_row(
        ui,
        p,
        ("vcopy-row", copy.id.as_str()),
        Some(Icon::VirtualCopy),
        &title,
        badge,
        selected,
        true,
        false,
    )
}


// ============================================================================
// Formatting Helpers
// ============================================================================

pub(super) fn tr_or(tr: &crate::i18n::Tr, id: &str, fallback: &str) -> String {
    let s = tr.t(id);
    if s == id { fallback.to_owned() } else { s }
}

pub(super) fn kind_label(tr: &crate::i18n::Tr, kind: MediaKind) -> String {
    tr.t(match kind {
        MediaKind::Image => "kind-image",
        MediaKind::Raw => "kind-raw",
        MediaKind::Video => "kind-video",
        MediaKind::Sidecar => "kind-sidecar",
    })
}

pub(super) fn parent_folder_name(path: &std::path::Path) -> Option<String> {
    path.parent()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
}

pub(super) fn format_dimensions_mp(w: u32, h: u32) -> String {
    let mp = (f64::from(w) * f64::from(h)) / 1_000_000.0;
    format!("{w} × {h} ({mp:.1} MP)")
}

pub(super) fn format_orientation(ori: u16) -> Option<&'static str> {
    match ori {
        1 => None,
        2 => Some("Flip H"),
        3 => Some("180°"),
        4 => Some("Flip V"),
        5 => Some("90° CW + Flip"),
        6 => Some("90° CW"),
        7 => Some("90° CCW + Flip"),
        8 => Some("90° CCW"),
        _ => None,
    }
}

pub(super) fn format_camera(make: Option<&str>, model: Option<&str>) -> Option<String> {
    let make = make.map(str::trim).filter(|s| !s.is_empty());
    let model = model.map(str::trim).filter(|s| !s.is_empty());
    match (make, model) {
        (Some(mk), Some(md)) => {
            if md.to_ascii_lowercase().starts_with(&mk.to_ascii_lowercase()) {
                Some(md.to_owned())
            } else {
                Some(format!("{mk} {md}"))
            }
        }
        (None, Some(md)) => Some(md.to_owned()),
        (Some(mk), None) => Some(mk.to_owned()),
        (None, None) => None,
    }
}

pub(super) fn format_shutter(secs: f64) -> Option<String> {
    if !secs.is_finite() || secs <= 0.0 {
        return None;
    }
    if secs < 1.0 {
        let denom = (1.0 / secs).round().max(1.0) as u64;
        Some(format!("1/{denom} s"))
    } else if (secs - secs.round()).abs() < 0.05 {
        Some(format!("{:.0} s", secs.round()))
    } else {
        Some(format!("{secs:.1} s"))
    }
}

pub(super) fn format_exposure_summary(exif: &FileMetadata) -> Option<String> {
    let mut parts = Vec::with_capacity(4);
    if let Some(focal) = exif.focal_length_mm.filter(|v| v.is_finite() && *v > 0.0) {
        parts.push(format!("{focal:.0} mm"));
    }
    if let Some(f_num) = exif.f_number.filter(|v| v.is_finite() && *v > 0.0) {
        parts.push(format!("f/{f_num:.1}"));
    }
    if let Some(shutter) = exif.exposure_time_seconds.and_then(format_shutter) {
        parts.push(shutter);
    }
    if let Some(iso) = exif.iso.filter(|&v| v > 0) {
        parts.push(format!("ISO {iso}"));
    }
    if parts.is_empty() { None } else { Some(parts.join(" · ")) }
}

pub(super) fn format_epoch_secs(secs: f64, utc_offset_secs: Option<i32>) -> String {
    if !secs.is_finite() {
        return String::new();
    }
    let total = secs.round() as i64 + i64::from(utc_offset_secs.unwrap_or(0));
    let days = total.div_euclid(86_400) as i32;
    let rem = total.rem_euclid(86_400);
    format!("{} {:02}:{:02}", crate::chrome::format_day(days), rem / 3600, (rem % 3600) / 60)
}

pub(super) fn format_video_info(duration: Option<f64>, codec: Option<&str>) -> Option<String> {
    let mut parts = Vec::with_capacity(2);
    if let Some(dur) = duration.filter(|d| d.is_finite() && *d >= 0.0) {
        let total = dur.round() as u64;
        let hrs = total / 3600;
        let mins = (total % 3600) / 60;
        let secs = total % 60;
        if hrs > 0 {
            parts.push(format!("{hrs}:{mins:02}:{secs:02}"));
        } else {
            parts.push(format!("{mins}:{secs:02}"));
        }
    }
    if let Some(c) = codec.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(c.to_owned());
    }
    if parts.is_empty() { None } else { Some(parts.join(" · ")) }
}

