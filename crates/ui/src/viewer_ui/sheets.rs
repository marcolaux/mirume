use egui::{
    Align, Align2, Color32, CornerRadius, FontFamily, FontId, Key, Layout, Margin, Modifiers, Pos2, Rect, Response,
    RichText, Sense, Stroke, StrokeKind, Ui, Vec2,
};

use crate::design::{self, ModalSheetConfig};
use crate::icons::{self, Icon};
use crate::state::{
    Action, ExportFormatChoice, ExportResizeChoice, Frame, Output, PasteToolGroup, WindowUi,
};
use crate::theme::{Palette, semibold};
use crate::widgets;

use super::*;

// ============================================================================
// 3. Quick Note Popover (`T`)
// ============================================================================

/// Floating Quick Note card centered near the bottom of the window (`T`).
///
/// Opens when `st.note_popover_open` is true and an item is selected.
/// Auto-focuses the multiline editor; `Return`, `Esc`, clicking `×`, or
/// clicking outside the popover all autosave (`Action::SaveNote(trimmed)`,
/// where empty clears the note) and dismiss the popover (`NotePopover.swift` parity).
pub fn note_popover(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    if !st.note_popover_open {
        return;
    }
    let Some(item) = f.selected_item else {
        st.note_popover_open = false;
        st.notes_item_key = None;
        return;
    };

    let mut just_opened = false;
    if st.notes_item_key != Some(item.key) {
        if let Some(prev_key) = st.notes_item_key {
            out.actions.push(Action::SaveNoteForItem {
                item_key: prev_key,
                text: st.notes_draft.trim().to_owned(),
            });
        }
        st.notes_item_key = Some(item.key);
        st.notes_draft = f.selected_note.unwrap_or_default().to_owned();
        just_opened = true;
    }

    // Intercept Esc and bare Return before TextEdit sees them; Shift+Return passes
    // straight through to insert `\n`. Both autosave the trimmed draft and close.
    let dismiss_by_esc = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
    let commit_by_enter = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
    if dismiss_by_esc || commit_by_enter {
        out.actions.push(Action::SaveNote(st.notes_draft.trim().to_owned()));
        st.note_popover_open = false;
        st.notes_item_key = None;
        return;
    }

    let p = f.palette;
    let mut close_and_save = false;
    let filename = item.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();

    let win_resp = egui::Window::new(f.tr.t("note-popover-title"))
        .id(egui::Id::unique("quick-note-popover"))
        .collapsible(false)
        .resizable(false)
        .title_bar(false)
        .anchor(Align2::CENTER_BOTTOM, [0.0, -52.0])
        .fixed_size([368.0, 0.0])
        .frame(sheet_frame(p))
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(f.tr.t("note-popover-title"))
                        .font(FontId::new(13.5, semibold()))
                        .color(p.text),
                );
                if !filename.is_empty() {
                    paint_truncated_inline_label(ui, &filename, 170.0, FontId::new(11.5, FontFamily::Proportional), p.tertiary);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::chrome_icon_button(ui, p, Icon::Close, false, &f.tr.t("inspector-save")).clicked() {
                        close_and_save = true;
                    }
                });
            });

            ui.add_space(6.0);

            let edit_resp = ui.add(
                egui::TextEdit::multiline(&mut st.notes_draft)
                    .id_salt("quick-note-text-edit")
                    .hint_text(f.tr.t("inspector-notes-hint"))
                    .desired_width(f32::INFINITY)
                    .desired_rows(4)
                    .margin(Margin::symmetric(8, 6)),
            );
            if just_opened || !edit_resp.has_focus() {
                edit_resp.request_focus();
            }

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(f.tr.t("note-popover-hint")).size(10.5).color(p.secondary));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if design::button_primary(ui, p, &f.tr.t("inspector-save")).clicked() {
                        close_and_save = true;
                    }
                });
            });
        });

    if !just_opened
        && let Some(win_resp) = win_resp
        && ctx.input(|i| {
            i.pointer.any_pressed()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|pos| !win_resp.response.rect.expand(4.0).contains(pos))
        })
    {
        close_and_save = true;
    }

    if close_and_save {
        out.actions.push(Action::SaveNote(st.notes_draft.trim().to_owned()));
        st.note_popover_open = false;
        st.notes_item_key = None;
    }
}

// ============================================================================
// 4. Export Sheet Modal (`⌘E`)
// ============================================================================

/// Centered macOS Export modal sheet (`st.export_sheet.open`) supporting
/// single & batch export, format, JPEG quality, and Resize (`Original`,
/// `Long Edge`, `Short Edge`, `Percent`).
pub fn export_sheet(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    if !st.export_sheet.open {
        return;
    }

    let p = f.palette;
    let mut close = false;

    let is_batch = st.export_sheet.batch_count > 1;
    let header_title = if is_batch {
        f.tr.count("export-batch-title", st.export_sheet.batch_count)
    } else {
        f.tr.t("export-title")
    };

    let outcome = design::modal_sheet_frame(
        ctx,
        p,
        ModalSheetConfig::fixed("export-sheet-window", None, 444.0),
        |ui, _handle| {
            // Sheet header.
            ui.horizontal(|ui| {
                let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                icons::paint(ui.painter(), icon_rect, Icon::Export, p.accent);
                ui.add_space(2.0);
                ui.label(RichText::new(&header_title).font(FontId::new(15.0, semibold())).color(p.text));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::chrome_icon_button(ui, p, Icon::Close, false, &f.tr.t("export-cancel")).clicked() {
                        close = true;
                    }
                });
            });

            sheet_hairline(ui, p);

            // Format selector.
            ui.label(RichText::new(f.tr.t("export-format")).font(FontId::new(12.0, semibold())).color(p.secondary));
            ui.add_space(4.0);
            let prev_format = st.export_sheet.format;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                for fmt in [
                    ExportFormatChoice::Jpeg,
                    ExportFormatChoice::Png8,
                    ExportFormatChoice::Png16,
                    ExportFormatChoice::Tiff16,
                ] {
                    let active = st.export_sheet.format == fmt;
                    if widgets::toolbar_pill_button(ui, p, None, fmt.label(), active).clicked() {
                        st.export_sheet.format = fmt;
                    }
                }
            });
            if st.export_sheet.format != prev_format && !st.export_sheet.filename.trim().is_empty() {
                st.export_sheet.filename = replace_extension(&st.export_sheet.filename, st.export_sheet.format.extension());
            }

            // JPEG quality slider.
            if st.export_sheet.format == ExportFormatChoice::Jpeg {
                ui.add_space(10.0);
                let mut q = f32::from(st.export_sheet.quality);
                let _ = widgets::precision_slider(
                    ui,
                    p,
                    "export-jpeg-quality",
                    &f.tr.t("export-quality"),
                    &mut q,
                    10.0..=100.0,
                    92.0,
                    0,
                    "%",
                );
                st.export_sheet.quality = q.round().clamp(10.0, 100.0) as u8;
            }

            // Resize row (`Original`, `Long Edge`, `Short Edge`, `Percent`).
            ui.add_space(12.0);
            ui.label(RichText::new(f.tr.t("export-resize")).font(FontId::new(12.0, semibold())).color(p.secondary));
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                let choices = [
                    (ExportResizeChoice::Original, f.tr.t("export-resize-original")),
                    (ExportResizeChoice::LongEdge, f.tr.t("export-resize-long")),
                    (ExportResizeChoice::ShortEdge, f.tr.t("export-resize-short")),
                    (ExportResizeChoice::Percent, f.tr.t("export-resize-percent")),
                ];
                for (choice, lbl) in choices {
                    let active = st.export_sheet.resize == choice;
                    if widgets::toolbar_pill_button(ui, p, None, &lbl, active).clicked() {
                        st.export_sheet.resize = choice;
                    }
                }
            });

            match st.export_sheet.resize {
                ExportResizeChoice::Original => {}
                ExportResizeChoice::LongEdge | ExportResizeChoice::ShortEdge => {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.add(
                            egui::DragValue::new(&mut st.export_sheet.resize_px)
                                .range(128..=16384)
                                .speed(16)
                                .suffix(" px"),
                        );
                        for preset in [1080u32, 2048, 3840, 4096] {
                            let active = st.export_sheet.resize_px == preset;
                            if widgets::toolbar_pill_button(ui, p, None, &format!("{preset}"), active).clicked() {
                                st.export_sheet.resize_px = preset;
                            }
                        }
                    });
                }
                ExportResizeChoice::Percent => {
                    ui.add_space(6.0);
                    let mut pct = f32::from(st.export_sheet.resize_percent);
                    let _ = widgets::precision_slider(
                        ui,
                        p,
                        "export-resize-percent",
                        &f.tr.t("export-resize-percent"),
                        &mut pct,
                        10.0..=100.0,
                        100.0,
                        0,
                        "%",
                    );
                    st.export_sheet.resize_percent = pct.round().clamp(10.0, 100.0) as u8;
                }
            }

            // Filename input (single-photo export).
            if !is_batch {
                ui.add_space(12.0);
                ui.label(RichText::new(f.tr.t("export-filename")).font(FontId::new(12.0, semibold())).color(p.secondary));
                ui.add_space(4.0);
                ui.add(
                    egui::TextEdit::singleline(&mut st.export_sheet.filename)
                        .hint_text(format!("export.{}", st.export_sheet.format.extension()))
                        .desired_width(f32::INFINITY)
                        .margin(Margin::symmetric(10, 6)),
                );
            }

            // Destination folder picker.
            ui.add_space(12.0);
            ui.label(RichText::new(f.tr.t("export-destination")).font(FontId::new(12.0, semibold())).color(p.secondary));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let dest_text = st
                    .export_sheet
                    .destination
                    .as_ref()
                    .map(|d| d.display().to_string())
                    .unwrap_or_else(|| f.tr.t("export-no-folder"));
                let has_dest = st.export_sheet.destination.is_some();
                let btn_reserve = 128.0;
                let path_w = (ui.available_width() - btn_reserve - 8.0).max(100.0);

                let (path_rect, _) = ui.allocate_exact_size(Vec2::new(path_w, 28.0), Sense::hover());
                if ui.is_rect_visible(path_rect) {
                    let fill = if p.dark { Color32::from_rgb(0x1f, 0x1f, 0x22) } else { Color32::WHITE };
                    ui.painter().rect_filled(path_rect, CornerRadius::same(6), fill);
                    ui.painter().rect_stroke(path_rect, CornerRadius::same(6), Stroke::new(1.0, p.hairline), StrokeKind::Inside);
                    let ic_rect = Rect::from_center_size(Pos2::new(path_rect.min.x + 13.0, path_rect.center().y), Vec2::splat(13.0));
                    icons::paint(ui.painter(), ic_rect, Icon::Folder, if has_dest { p.accent } else { p.tertiary });
                    paint_truncated_text(
                        ui.painter(),
                        Pos2::new(path_rect.min.x + 25.0, path_rect.center().y),
                        (path_rect.width() - 32.0).max(12.0),
                        &dest_text,
                        FontId::new(12.0, FontFamily::Proportional),
                        if has_dest { p.text } else { p.tertiary },
                    );
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if design::button_secondary(ui, p, &f.tr.t("export-choose-folder")).clicked() {
                        out.actions.push(Action::PickExportDestination);
                    }
                });
            });

            // Optional status feedback line.
            if let Some(status) = st.export_sheet.status.as_deref()
                && !status.is_empty()
            {
                ui.add_space(10.0);
                let is_err = status.to_ascii_lowercase().contains("error") || status.to_ascii_lowercase().contains("fail");
                let status_color = if is_err { p.danger } else { p.secondary };
                ui.label(RichText::new(status).size(11.5).color(status_color));
            }

            sheet_hairline(ui, p);

            // Footer: Cancel + primary Export button.
            let can_export =
                st.export_sheet.destination.is_some() && (is_batch || !st.export_sheet.filename.trim().is_empty());
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if design::button_primary_enabled(ui, p, &f.tr.t("export-run"), can_export).clicked()
                        && let Some(destination) = st.export_sheet.destination.clone()
                    {
                        out.actions.push(Action::RunExport {
                            format: st.export_sheet.format,
                            quality: st.export_sheet.quality,
                            resize: st.export_sheet.resize,
                            resize_px: st.export_sheet.resize_px,
                            resize_percent: st.export_sheet.resize_percent,
                            destination,
                            filename: st.export_sheet.filename.trim().to_owned(),
                        });
                    }
                    if design::button_secondary(ui, p, &f.tr.t("export-cancel")).clicked() {
                        close = true;
                    }
                });
            });
        },
    );

    if close || outcome.dismissed {
        st.export_sheet.open = false;
    }
}

// ============================================================================
// 5. Selective Paste Adjustments Sheet (`⌥⇧⌘V`)
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PasteCatCheckState {
    None,
    Some,
    All,
}

fn paste_tri_state_checkbox(ui: &mut Ui, p: &Palette, state: PasteCatCheckState) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(14.5), Sense::click());
    if ui.is_rect_visible(rect) {
        let radius = CornerRadius::same(4);
        match state {
            PasteCatCheckState::None => {
                let fill = if p.dark { Color32::from_rgb(0x22, 0x22, 0x26) } else { Color32::WHITE };
                ui.painter().rect_filled(rect, radius, fill);
                ui.painter()
                    .rect_stroke(rect, radius, Stroke::new(1.0, p.pill_stroke), StrokeKind::Inside);
            }
            PasteCatCheckState::Some => {
                ui.painter().rect_filled(rect, radius, p.accent);
                ui.painter().line_segment(
                    [Pos2::new(rect.left() + 3.5, rect.center().y), Pos2::new(rect.right() - 3.5, rect.center().y)],
                    Stroke::new(1.8, p.on_accent),
                );
            }
            PasteCatCheckState::All => {
                ui.painter().rect_filled(rect, radius, p.accent);
                icons::paint(ui.painter(), rect.shrink(2.5), Icon::Check, p.on_accent);
            }
        }
    }
    resp
}

/// Centered macOS modal sheet for selectively pasting copied adjustments
/// (`st.paste_sheet.open`) across all 28 `PasteToolGroup`s grouped by category.
pub fn paste_edits_sheet(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    if !st.paste_sheet.open {
        return;
    }

    const CATEGORIES: [&str; 7] = [
        "Base",
        "Geometry & Optics",
        "Tone & Presence",
        "Color & Looks",
        "Effects",
        "Detail",
        "Local Adjustments",
    ];

    // Upgrade into 28-tool mask granularity immediately when opened.
    if !st.paste_sheet.use_tool_mask {
        let all_legacy_on = st.paste_sheet.include_wb
            && st.paste_sheet.include_tone
            && st.paste_sheet.include_hdr
            && st.paste_sheet.include_clarity
            && st.paste_sheet.include_color_bw
            && st.paste_sheet.include_effects
            && st.paste_sheet.include_masks;
        if all_legacy_on {
            st.paste_sheet.tool_mask = if st.paste_sheet.modified_mask != 0 {
                st.paste_sheet.modified_mask & PasteToolGroup::ALL_MASK
            } else {
                PasteToolGroup::ALL_MASK
            };
        } else {
            let mut migrated = 0u32;
            for g in PasteToolGroup::ALL {
                if st.paste_sheet.is_checked(g) {
                    migrated |= g.bit();
                }
            }
            st.paste_sheet.tool_mask = migrated;
        }
        st.paste_sheet.use_tool_mask = true;
    }

    let p = f.palette;
    let mut close = false;

    let outcome = design::modal_sheet_frame(
        ctx,
        p,
        ModalSheetConfig::fixed("paste-edits-sheet-window", None, 388.0),
        |ui, _handle| {
            // Sheet header.
            ui.horizontal(|ui| {
                let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                icons::paint(ui.painter(), icon_rect, Icon::Paste, p.accent);
                ui.add_space(2.0);
                ui.label(
                    RichText::new(f.tr.t("inspector-paste-edits"))
                        .font(FontId::new(15.0, semibold()))
                        .color(p.text),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::chrome_icon_button(ui, p, Icon::Close, false, &f.tr.t("export-cancel")).clicked() {
                        close = true;
                    }
                });
            });

            ui.add_space(6.0);
            // Quick selection bar: Modified Only / All / None.
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                if subtle_link_button(ui, p, &f.tr.t("paste-modified-only")).clicked() {
                    st.paste_sheet.use_tool_mask = true;
                    st.paste_sheet.tool_mask = st.paste_sheet.modified_mask & PasteToolGroup::ALL_MASK;
                }
                if subtle_link_button(ui, p, &f.tr.t("paste-select-all")).clicked() {
                    st.paste_sheet.use_tool_mask = true;
                    st.paste_sheet.tool_mask = PasteToolGroup::ALL_MASK;
                }
                if subtle_link_button(ui, p, &f.tr.t("filter-none")).clicked() {
                    st.paste_sheet.use_tool_mask = true;
                    st.paste_sheet.tool_mask = 0;
                }
                let selected_count = (st.paste_sheet.tool_mask & PasteToolGroup::ALL_MASK).count_ones();
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{selected_count} / 28"))
                            .font(FontId::new(11.0, FontFamily::Monospace))
                            .color(p.tertiary),
                    );
                });
            });

            sheet_hairline(ui, p);

            // Scrollable 28-tool checklist grouped by `PasteToolGroup::category()`.
            let partial_modified = (st.paste_sheet.modified_mask & PasteToolGroup::ALL_MASK) != PasteToolGroup::ALL_MASK;
            egui::ScrollArea::vertical()
                .id_salt("paste-edits-28-tools-scroll")
                .max_height(356.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for (cat_idx, &cat) in CATEGORIES.iter().enumerate() {
                        if cat_idx > 0 {
                            ui.add_space(8.0);
                        }
                        let cat_groups: Vec<PasteToolGroup> = PasteToolGroup::ALL
                            .into_iter()
                            .filter(|g| g.category() == cat)
                            .collect();
                        let cat_mask: u32 = cat_groups.iter().fold(0u32, |m, g| m | g.bit());
                        let checked_in_cat = (st.paste_sheet.tool_mask & cat_mask).count_ones() as usize;
                        let all_checked = checked_in_cat == cat_groups.len();
                        let check_state = if all_checked {
                            PasteCatCheckState::All
                        } else if checked_in_cat > 0 {
                            PasteCatCheckState::Some
                        } else {
                            PasteCatCheckState::None
                        };
                        let mut toggled_cat = false;
                        let toggle_cat_tip = f.tr.t("paste-toggle-category");
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 7.0;
                            if paste_tri_state_checkbox(ui, p, check_state)
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text(toggle_cat_tip.as_str())
                                .clicked()
                            {
                                toggled_cat = true;
                            }
                            let lbl_resp = ui
                                .add(
                                    egui::Label::new(
                                        RichText::new(cat)
                                            .font(FontId::new(11.5, semibold()))
                                            .color(if check_state != PasteCatCheckState::None { p.text } else { p.secondary }),
                                    )
                                    .sense(Sense::click()),
                                )
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text(toggle_cat_tip.as_str());
                            if lbl_resp.clicked() {
                                toggled_cat = true;
                            }
                        });
                        if toggled_cat {
                            st.paste_sheet.use_tool_mask = true;
                            if all_checked {
                                st.paste_sheet.tool_mask &= !cat_mask;
                            } else {
                                st.paste_sheet.tool_mask |= cat_mask;
                            }
                        }
                        ui.add_space(2.0);
                        for group in cat_groups {
                            let mut checked = st.paste_sheet.is_checked(group);
                            let is_modified = (st.paste_sheet.modified_mask & group.bit()) != 0;
                            let prev = checked;
                            mac_paste_tool_row(ui, p, group.label(), &mut checked, !is_modified, partial_modified && is_modified);
                            if checked != prev {
                                st.paste_sheet.set_checked(group, checked);
                            }
                        }
                    }
                });

            sheet_hairline(ui, p);

            let any_selected = (st.paste_sheet.tool_mask & PasteToolGroup::ALL_MASK) != 0;
            let enter_apply = any_selected && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
            let apply_label = if f.selected_count > 1 {
                format!("{} ({})", f.tr.t("paste-apply"), f.selected_count)
            } else {
                f.tr.t("paste-apply")
            };
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if design::button_primary_enabled(ui, p, &apply_label, any_selected).clicked() || enter_apply {
                        st.paste_sheet.use_tool_mask = true;
                        out.actions.push(Action::PasteEditsSelective(st.paste_sheet.clone()));
                        close = true;
                    }
                    if design::button_secondary(ui, p, &f.tr.t("export-cancel")).clicked() {
                        close = true;
                    }
                });
            });
        },
    );

    if close || outcome.dismissed {
        st.paste_sheet.open = false;
    }
}

// ============================================================================
// Shared macOS Sheet & Typography Helpers
// ============================================================================

fn sheet_frame(p: &Palette) -> egui::Frame {
    egui::Frame::window(&egui::Style::default())
        .fill(p.surface_elevated)
        .stroke(Stroke::new(1.0, p.pill_stroke))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(18))
}

fn sheet_hairline(ui: &mut Ui, p: &Palette) {
    ui.add_space(10.0);
    let w = ui.available_width().max(20.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 1.0), Sense::hover());
    ui.painter().hline(rect.x_range(), rect.center().y, Stroke::new(1.0, p.hairline));
    ui.add_space(10.0);
}

fn mac_paste_tool_row(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    checked: &mut bool,
    dimmed: bool,
    show_modified_dot: bool,
) {
    let w = (ui.available_width() - 6.0).max(80.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 24.0), Sense::click());
    if resp.clicked() {
        *checked = !*checked;
    }

    if !ui.is_rect_visible(rect) {
        return;
    }

    let painter = ui.painter();
    if resp.hovered() {
        painter.rect_filled(rect, CornerRadius::same(6), p.hover);
    }

    let box_rect = Rect::from_center_size(Pos2::new(rect.left() + 13.0, rect.center().y), Vec2::splat(14.5));
    let box_r = CornerRadius::same(4);
    let alpha = if dimmed { 0.45 } else { 1.0 };
    if *checked {
        painter.rect_filled(box_rect, box_r, p.accent.gamma_multiply(alpha));
        icons::paint(painter, box_rect.shrink(2.5), Icon::Check, p.on_accent.gamma_multiply(alpha));
    } else {
        let fill = if p.dark { Color32::from_rgb(0x22, 0x22, 0x26) } else { Color32::WHITE };
        painter.rect_filled(box_rect, box_r, fill.gamma_multiply(alpha));
        painter.rect_stroke(box_rect, box_r, Stroke::new(1.0, p.pill_stroke.gamma_multiply(alpha)), StrokeKind::Inside);
    }

    let text_color = if dimmed { p.tertiary } else { p.text };
    painter.text(
        Pos2::new(box_rect.right() + 9.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::new(12.5, FontFamily::Proportional),
        text_color,
    );

    if show_modified_dot {
        painter.circle_filled(Pos2::new(rect.right() - 8.0, rect.center().y), 2.8, p.accent);
    }
}

fn subtle_link_button(ui: &mut Ui, p: &Palette, label: &str) -> Response {
    let font = FontId::new(12.0, FontFamily::Proportional);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, p.accent);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(galley.size().x + 4.0, 20.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let color = if resp.hovered() { p.accent.gamma_multiply(1.15) } else { p.accent };
        let pos = Pos2::new(rect.left() + 2.0, rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(pos, galley, color);
        if resp.hovered() {
            ui.painter().hline(rect.x_range(), rect.bottom() - 2.0, Stroke::new(1.0, color));
        }
    }
    resp
}

