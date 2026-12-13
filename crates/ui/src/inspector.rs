//! Authentic macOS Mirume Inspector (`InspectorView.swift` parity).
//!
//! Renders the resizable right panel with a floating bottom segmented pill bar
//! switching between:
//! - **Info Face**: Multi-selection batch summary or single-item header,
//!   star rating, colour labels, reject toggle, persisted notes & tags editors,
//!   2-column Camera & Exposure EXIF card, Virtual Copies manager, and Display
//!   telemetry.
//! - **Edit Face**: Pinned RGB+Luma histogram + develop action bar, followed by
//!   either **Easy Mode** (Light / Color / Effects precision sliders) or
//!   **Advanced Mode** (Capture One–style 5-icon tab bar, Layers & Masks with
//!   per-layer sliders, Levels, Clarity operator & radius, Vignette & Grain,
//!   6-hue Monochrome mixer + Toning, and Snapshots & Styles).

use egui::epaint::{Mesh, Vertex};
use egui::{
    Align, Color32, CornerRadius, FontFamily, FontId, Key, Layout, Margin, Popup, PopupCloseBehavior, Pos2, Rect,
    Response, RichText, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2,
};
use mirume_core::{FileMetadata, MediaKind};
use mirume_develop::{
    BlackAndWhite, Clarity, ClarityMode, Dehaze, EditRecipe, Exposure, Grain, HighDynamicRange, Layer,
    LayerAdjustments, Levels, Mask, Vignette, WhiteBalance,
};
use mirume_session::Item as SessionItem;

use crate::icons::{self, Icon};
use crate::state::{
    Action, CopyEntry, EditMode, EditTab, Frame, InspectorFace, Output, SnapshotEntry, StyleEntry, WindowUi,
};
use crate::theme::{Palette, semibold};
use crate::widgets::{self, PrecisionSliderOut};

const INSPECTOR_DEFAULT_W: f32 = 296.0;
const INSPECTOR_MIN_W: f32 = 264.0;
const INSPECTOR_MAX_W: f32 = 400.0;
const FOOTER_SINGLE_ROW_H: f32 = 44.0;
const FOOTER_STACKED_H: f32 = 76.0;

#[derive(Default)]
struct EditDelta {
    preview: bool,
    commit: bool,
    wb_dragging: bool,
}

impl EditDelta {
    fn record(&mut self, out: PrecisionSliderOut, is_wb: bool) {
        if out.changed {
            self.preview = true;
        }
        if is_wb && out.dragging {
            self.wb_dragging = true;
        }
        if out.stopped {
            self.commit = true;
        }
    }
}

/// Renders the resizable macOS Inspector panel on the right edge of the window.
pub fn show(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;
    egui::Panel::right("inspector")
        .resizable(true)
        .default_size(INSPECTOR_DEFAULT_W)
        .min_size(INSPECTOR_MIN_W)
        .max_size(INSPECTOR_MAX_W)
        .show_separator_line(false)
        .frame(egui::Frame::new().fill(p.sidebar))
        .show(ui, |ui| {
            let panel_rect = ui.max_rect();
            // Crisp 1 px left hairline matching macOS split view divider.
            ui.painter().vline(panel_rect.min.x + 0.5, panel_rect.y_range(), Stroke::new(1.0, p.hairline));

            let info_lbl = f.tr.t("inspector-tab-info");
            let edit_lbl = f.tr.t("inspector-tab-edit");
            let easy_lbl = f.tr.t("inspector-mode-easy");
            let adv_lbl = f.tr.t("inspector-mode-advanced");

            let primary_w = estimate_mode_pill_width(ui, &[info_lbl.as_str(), edit_lbl.as_str()]);
            let secondary_w = estimate_mode_pill_width(ui, &[easy_lbl.as_str(), adv_lbl.as_str()]);
            let stacked_footer = st.inspector_face == InspectorFace::Edit
                && (primary_w + 6.0 + secondary_w) > (panel_rect.width() - 12.0);
            let footer_h = if stacked_footer { FOOTER_STACKED_H } else { FOOTER_SINGLE_ROW_H };
            let scroll_bottom_pad = footer_h + 10.0;

            let content_rect = Rect::from_min_max(
                Pos2::new(panel_rect.min.x + 1.0, panel_rect.min.y),
                panel_rect.max,
            );

            ui.scope_builder(UiBuilder::new().max_rect(content_rect), |ui| {
                egui::Frame::NONE
                    .inner_margin(Margin { left: 10, right: 10, top: 8, bottom: 0 })
                    .show(ui, |ui| match st.inspector_face {
                        InspectorFace::Info => show_info_face(ui, st, f, out, scroll_bottom_pad),
                        InspectorFace::Edit => show_edit_face(ui, st, f, out, scroll_bottom_pad),
                    });
            });

            // Floating Foot Pill Bar pinned at the bottom of the inspector column.
            show_footer_pills(
                ui,
                p,
                panel_rect,
                footer_h,
                stacked_footer,
                st,
                (&info_lbl, &edit_lbl),
                (&easy_lbl, &adv_lbl),
                primary_w,
                secondary_w,
            );
        });
}

// ============================================================================
// Floating Foot Pill Bar
// ============================================================================

fn estimate_mode_pill_width(ui: &Ui, labels: &[&str]) -> f32 {
    if labels.is_empty() {
        return 0.0;
    }
    let font = FontId::new(12.0, semibold());
    let mut sum = 6.0 + 2.0 * (labels.len().saturating_sub(1) as f32);
    for &lbl in labels {
        if lbl.is_empty() {
            sum += 34.0;
        } else {
            let galley = ui.painter().layout_no_wrap(lbl.to_owned(), font.clone(), Color32::WHITE);
            sum += 9.0 + 13.0 + 5.0 + galley.size().x + 10.0;
        }
    }
    sum
}

#[allow(clippy::too_many_arguments)]
fn show_footer_pills(
    ui: &mut Ui,
    p: &Palette,
    panel_rect: Rect,
    footer_h: f32,
    stacked: bool,
    st: &mut WindowUi,
    face_labels: (&str, &str),
    mode_labels: (&str, &str),
    primary_w: f32,
    secondary_w: f32,
) {
    let footer_rect = Rect::from_min_max(
        Pos2::new(panel_rect.min.x + 1.0, (panel_rect.max.y - footer_h).max(panel_rect.min.y)),
        panel_rect.max,
    );

    // Smooth vertical gradient backdrop so scrolled controls dissolve cleanly behind the pills.
    paint_footer_fade(ui.painter(), footer_rect, p.sidebar);

    // Prevent clicks on empty footer space from falling through to scrolled controls beneath.
    let _ = ui.interact(footer_rect, ui.make_persistent_id("inspector-footer-blocker"), Sense::click());

    let pill_h = 28.0;
    let face_items = [
        (InspectorFace::Info, Icon::Info, face_labels.0),
        (InspectorFace::Edit, Icon::Sliders, face_labels.1),
    ];
    let mode_items = [
        (EditMode::Easy, Icon::Sparkles, mode_labels.0),
        (EditMode::Advanced, Icon::Wrench, mode_labels.1),
    ];

    if st.inspector_face == InspectorFace::Edit && stacked {
        let top_y = footer_rect.top() + 8.0;
        let row1 = Rect::from_min_size(
            Pos2::new(footer_rect.center().x - secondary_w * 0.5, top_y),
            Vec2::new(secondary_w, pill_h),
        );
        let row2 = Rect::from_min_size(
            Pos2::new(footer_rect.center().x - primary_w * 0.5, top_y + pill_h + 6.0),
            Vec2::new(primary_w, pill_h),
        );
        ui.scope_builder(UiBuilder::new().max_rect(row1), |ui| {
            widgets::mode_pill(ui, p, &mut st.edit_mode, &mode_items);
        });
        ui.scope_builder(UiBuilder::new().max_rect(row2), |ui| {
            widgets::mode_pill(ui, p, &mut st.inspector_face, &face_items);
        });
    } else if st.inspector_face == InspectorFace::Edit {
        let gap = 6.0;
        let total_w = primary_w + gap + secondary_w;
        let row_rect = Rect::from_center_size(footer_rect.center(), Vec2::new(total_w, pill_h));
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(row_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = gap;
                widgets::mode_pill(ui, p, &mut st.inspector_face, &face_items);
                widgets::mode_pill(ui, p, &mut st.edit_mode, &mode_items);
            },
        );
    } else {
        let row_rect = Rect::from_center_size(footer_rect.center(), Vec2::new(primary_w, pill_h));
        ui.scope_builder(UiBuilder::new().max_rect(row_rect), |ui| {
            widgets::mode_pill(ui, p, &mut st.inspector_face, &face_items);
        });
    }
}

fn paint_footer_fade(painter: &egui::Painter, rect: Rect, base: Color32) {
    let fade_top = (rect.top() - 12.0).max(0.0);
    let fade_mid = (rect.top() + 10.0).min(rect.bottom());
    let transparent = Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), 0);
    let solid = Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), 242);

    let mut mesh = Mesh::default();
    let uv = egui::epaint::WHITE_UV;
    mesh.vertices.push(Vertex { pos: Pos2::new(rect.left(), fade_top), uv, color: transparent });
    mesh.vertices.push(Vertex { pos: Pos2::new(rect.right(), fade_top), uv, color: transparent });
    mesh.vertices.push(Vertex { pos: Pos2::new(rect.left(), fade_mid), uv, color: solid });
    mesh.vertices.push(Vertex { pos: Pos2::new(rect.right(), fade_mid), uv, color: solid });
    mesh.vertices.push(Vertex { pos: Pos2::new(rect.left(), rect.bottom()), uv, color: solid });
    mesh.vertices.push(Vertex { pos: Pos2::new(rect.right(), rect.bottom()), uv, color: solid });
    mesh.indices.extend_from_slice(&[0, 1, 2, 1, 3, 2, 2, 3, 4, 3, 5, 4]);
    painter.add(egui::Shape::mesh(mesh));
}

// ============================================================================
// INFO FACE
// ============================================================================

fn show_info_face(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output, bottom_pad: f32) {
    let p = f.palette;
    egui::ScrollArea::vertical()
        .id_salt("inspector-info-scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            if f.selected_count > 1 {
                show_multi_selection_summary(ui, f, out);
                ui.add_space(6.0);
                show_display_section(ui, f);
            } else if let Some(item) = f.selected_item {
                show_single_item_info(ui, st, f, item, out);
            } else {
                show_empty_placeholder(ui, p, Icon::Info, &f.tr.t("inspector-tab-info"), "No item selected");
                ui.add_space(12.0);
                show_display_section(ui, f);
            }
            ui.add_space(bottom_pad);
        });
}

fn show_multi_selection_summary(ui: &mut Ui, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;

    // Headline + formatted total size
    ui.add_space(2.0);
    ui.label(
        RichText::new(f.tr.count("inspector-multi-selected", f.selected_count))
            .font(FontId::new(14.0, semibold()))
            .color(p.text),
    );
    ui.label(
        RichText::new(crate::chrome::format_size(f.selected_total_bytes))
            .font(FontId::new(12.0, FontFamily::Monospace))
            .color(p.secondary),
    );

    ui.add_space(10.0);

    // Batch Rating
    ui.label(RichText::new(f.tr.t("inspector-rating")).size(11.5).color(p.secondary));
    ui.add_space(2.0);
    let current_rating = f.selected_item.and_then(|it| it.rating).unwrap_or(0);
    if let Some(new_rating) = widgets::star_rating_bar(ui, p, current_rating, 15.0) {
        out.actions.push(Action::SetRating(new_rating));
    }

    ui.add_space(8.0);

    // Batch Color Label
    ui.label(RichText::new(f.tr.t("inspector-label")).size(11.5).color(p.secondary));
    ui.add_space(2.0);
    let current_label = f.selected_item.and_then(|it| it.label.as_deref());
    if let Some(lbl) = widgets::color_label_picker(ui, p, current_label) {
        out.actions.push(Action::SetColorLabel(lbl.map(str::to_owned)));
    }

    ui.add_space(10.0);

    // Batch Reject & Batch Bin
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
        let any_rejected = f.selected_item.is_some_and(|it| it.is_rejected);
        if danger_pill_button(ui, p, Icon::Reject, &f.tr.t("ctx-reject"), any_rejected).clicked() {
            out.actions.push(Action::ToggleReject);
        }
        let any_binned = f.selected_item.is_some_and(|it| it.is_binned);
        let bin_lbl = if any_binned {
            f.tr.t("ctx-restore-from-bin")
        } else {
            f.tr.t("ctx-move-to-bin")
        };
        if danger_pill_button(ui, p, Icon::Trash, &bin_lbl, any_binned).clicked() {
            out.actions.push(Action::ToggleBin);
        }
    });

    ui.add_space(8.0);

    // Add to Album picker
    let add_album_btn =
        widgets::toolbar_pill_button(ui, p, Some(Icon::Album), &f.tr.t("ctx-add-to-album"), false);
    Popup::menu(&add_album_btn)
        .id(ui.make_persistent_id("inspector-multi-add-album-menu"))
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_min_width(168.0);
            if f.sidebar_data.albums.is_empty() {
                ui.label(RichText::new("No albums yet").size(12.0).color(p.tertiary));
            } else {
                for album in &f.sidebar_data.albums {
                    let row_lbl = format!("{} ({})", album.name, album.count);
                    if ui.button(row_lbl).clicked() {
                        out.actions.push(Action::AddSelectedToAlbum(album.key));
                        ui.close();
                    }
                }
            }
        });
}

fn show_single_item_info(
    ui: &mut Ui,
    st: &mut WindowUi,
    f: &Frame<'_>,
    item: &SessionItem,
    out: &mut Output,
) {
    let p = f.palette;

    // ── Header ───────────────────────────────────────────────────────────────
    let filename = item
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| item.rel_path.clone());
    ui.add(
        egui::Label::new(
            RichText::new(filename)
                .font(FontId::new(14.0, semibold()))
                .color(p.text),
        )
        .wrap(),
    );

    ui.add_space(3.0);

    // Kind badge + optional Virtual Copy badge + Rejected/Bin pills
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
                p.accent.gamma_multiply(if p.dark { 0.22 } else { 0.14 }),
                p.accent,
                p.accent.gamma_multiply(0.45),
            );
        }

        if item.is_rejected {
            inline_badge(
                ui,
                &f.tr.t("inspector-rejected"),
                None,
                p.danger.gamma_multiply(if p.dark { 0.24 } else { 0.14 }),
                p.danger,
                p.danger.gamma_multiply(0.45),
            );
        }
    });

    ui.add_space(8.0);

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

    ui.add_space(8.0);

    // ── Persisted Notes Editor ───────────────────────────────────────────────
    show_notes_section(ui, st, f, item, out);

    // ── Persisted Tags Editor ────────────────────────────────────────────────
    show_tags_section(ui, st, f, out);

    // ── Camera & Exposure EXIF Card ──────────────────────────────────────────
    show_exif_section(ui, f, item);

    // ── Virtual Copies ───────────────────────────────────────────────────────
    show_virtual_copies_section(ui, f, out);

    // ── Display (collapsed by default) ───────────────────────────────────────
    show_display_section(ui, f);
}

fn show_notes_section(
    ui: &mut Ui,
    st: &mut WindowUi,
    f: &Frame<'_>,
    item: &SessionItem,
    out: &mut Output,
) {
    let p = f.palette;
    if st.notes_item_key != Some(item.key) {
        st.notes_item_key = Some(item.key);
        st.notes_draft = f.selected_note.unwrap_or("").to_owned();
    }

    let persisted = f.selected_note.unwrap_or("");
    let dirty = st.notes_draft != persisted;
    let badge = if dirty { Some("•") } else { None };

    widgets::collapsible_section(ui, p, "inspector-notes-sec", &f.tr.t("inspector-notes"), true, badge, |ui| {
        let fill = if p.dark { Color32::from_rgb(0x1b, 0x1b, 0x1e) } else { Color32::WHITE };
        let bg_idx = ui.painter().add(egui::Shape::Noop);
        let stroke_idx = ui.painter().add(egui::Shape::Noop);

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
        ui.painter().set(bg_idx, egui::Shape::rect_filled(rect, radius, fill));
        ui.painter()
            .set(stroke_idx, egui::Shape::rect_stroke(rect, radius, stroke, StrokeKind::Inside));

        let is_dirty_now = st.notes_draft != persisted;
        if edit_resp.lost_focus() && is_dirty_now {
            out.actions.push(Action::SaveNote(st.notes_draft.clone()));
        }

        if is_dirty_now {
            ui.add_space(4.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if compact_action_button(ui, p, None, "Save", true).clicked() {
                    out.actions.push(Action::SaveNote(st.notes_draft.clone()));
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

            if inline_text_submit_row(
                ui,
                p,
                "inspector-add-tag-input",
                &mut st.new_tag_text,
                &f.tr.t("inspector-tags-hint"),
                Icon::Plus,
                &f.tr.t("cmd-item-tag-add"),
            ) {
                let trimmed = st.new_tag_text.trim().to_owned();
                if !trimmed.is_empty() {
                    out.actions.push(Action::AddTag(trimmed));
                    st.new_tag_text.clear();
                }
            }
        },
    );
}

fn show_exif_section(ui: &mut Ui, f: &Frame<'_>, item: &SessionItem) {
    let p = f.palette;
    widgets::collapsible_section(ui, p, "inspector-exif-sec", &f.tr.t("inspector-exif"), true, None, |ui| {
        let exif = f.selected_exif;
        let camera = format_camera(
            exif.and_then(|e| e.camera_make.as_deref()).or(item.camera_make.as_deref()),
            exif.and_then(|e| e.camera_model.as_deref()).or(item.camera_model.as_deref()),
        );
        let lens = exif.and_then(|e| e.lens_model.as_deref()).filter(|s| !s.trim().is_empty());
        let exposure_line = exif.and_then(format_exposure_summary);
        let captured = exif
            .and_then(|e| e.capture_date.map(|secs| format_epoch_secs(secs, e.utc_offset_seconds)))
            .filter(|s| !s.is_empty());
        let dims = exif
            .and_then(|e| e.pixel_width.zip(e.pixel_height))
            .or(item.pixel_size)
            .map(|(w, h)| format!("{w} × {h}"));
        let file_size = crate::chrome::format_size(item.size);
        let modified = item
            .modified
            .map(crate::chrome::format_time)
            .or_else(|| item.modified_secs.map(|s| format_epoch_secs(s, None)))
            .filter(|s| !s.is_empty());
        let video_info = format_video_info(
            exif.and_then(|e| e.duration_seconds).or(item.duration_seconds),
            exif.and_then(|e| e.codec_four_cc.as_deref()),
        );

        egui::Grid::new("inspector-exif-grid")
            .num_columns(2)
            .spacing([10.0, 4.0])
            .min_col_width(64.0)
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
                    exif_row(ui, p, "Dimensions", &dim, true);
                }
                exif_row(ui, p, &f.tr.t("column-size"), &file_size, true);
                if let Some(mod_str) = modified {
                    exif_row(ui, p, &f.tr.t("column-date"), &mod_str, true);
                }
                if let Some(log_lbl) = f.log_label {
                    exif_row(ui, p, "LOG", log_lbl, false);
                }
                if let Some(vid) = video_info {
                    exif_row(ui, p, &f.tr.t("kind-video"), &vid, true);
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
            // Original row
            if selectable_list_row(
                ui,
                p,
                "vcopy-original",
                Some(Icon::Camera),
                "Original",
                None,
                f.active_copy_id.is_none(),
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
            let add_lbl = format!("+ {}", f.tr.t("inspector-virtual-copy"));
            if compact_action_button(ui, p, Some(Icon::VirtualCopy), &add_lbl, false).clicked() {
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
    )
}

fn show_display_section(ui: &mut Ui, f: &Frame<'_>) {
    let p = f.palette;
    widgets::collapsible_section(ui, p, "inspector-display-sec", &f.tr.t("inspector-display"), false, None, |ui| {
        egui::Grid::new("inspector-display-grid")
            .num_columns(2)
            .spacing([10.0, 4.0])
            .min_col_width(84.0)
            .show(ui, |ui| {
                exif_row(ui, p, &f.tr.t("inspector-surface"), f.surface, true);
                let headroom = f.headroom.map(|h| format!("{h:.2}×")).unwrap_or_else(|| "—".into());
                exif_row(ui, p, &f.tr.t("inspector-headroom"), &headroom, true);
                let fps = f.fps.map(|v| format!("{v:.0} fps")).unwrap_or_else(|| "—".into());
                exif_row(ui, p, &f.tr.t("inspector-frames"), &fps, true);
            });
    });
}

// ============================================================================
// EDIT FACE
// ============================================================================

fn show_edit_face(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output, bottom_pad: f32) {
    let p = f.palette;
    let (Some(recipe_ref), Some(_item)) = (f.recipe, f.selected_item) else {
        show_empty_placeholder(ui, p, Icon::Sliders, &f.tr.t("inspector-tab-edit"), "Select a photo to edit");
        return;
    };

    let mut recipe = recipe_ref.clone();
    let mut delta = EditDelta::default();

    // ── Pinned Top Overview (above scroll) ───────────────────────────────────
    widgets::collapsible_section(
        ui,
        p,
        "inspector-edit-histogram",
        &f.tr.t("inspector-histogram"),
        true,
        None,
        |ui| {
            widgets::histogram_widget(ui, p, f.histogram.map(|h| h.as_ref()), 76.0);
        },
    );

    // Compact Develop Action Row
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.add_enabled_ui(f.can_undo_edit, |ui| {
            if widgets::chrome_icon_button(ui, p, Icon::Undo, false, &f.tr.t("cmd-develop-undo")).clicked() {
                out.actions.push(Action::DevelopUndo);
            }
        });
        ui.add_enabled_ui(f.can_redo_edit, |ui| {
            if widgets::chrome_icon_button(ui, p, Icon::Redo, false, &f.tr.t("cmd-develop-redo")).clicked() {
                out.actions.push(Action::DevelopRedo);
            }
        });
        let can_reset = !recipe.is_visually_neutral();
        ui.add_enabled_ui(can_reset, |ui| {
            if widgets::chrome_icon_button(ui, p, Icon::Reset, false, &f.tr.t("cmd-develop-reset")).clicked() {
                out.actions.push(Action::DevelopReset);
            }
        });

        ui.add_space(4.0);

        if widgets::chrome_icon_button(ui, p, Icon::Copy, false, &f.tr.t("inspector-copy-edits")).clicked() {
            out.actions.push(Action::CopyEdits);
        }
        ui.add_enabled_ui(f.has_copied_recipe, |ui| {
            if widgets::chrome_icon_button(ui, p, Icon::Paste, false, &f.tr.t("inspector-paste-edits")).clicked() {
                st.paste_sheet.open = true;
            }
        });

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if widgets::chrome_icon_button(ui, p, Icon::Export, false, &f.tr.t("cmd-develop-export-sheet")).clicked() {
                out.actions.push(Action::OpenExportSheet);
            }
        });
    });

    ui.add_space(6.0);

    // Capture One–style 5-icon tab bar (pinned in Advanced Mode)
    if st.edit_mode == EditMode::Advanced {
        show_advanced_tab_bar(ui, p, f, &mut st.edit_tab);
        ui.add_space(4.0);
    }

    // ── Scrollable Edit Tools ────────────────────────────────────────────────
    egui::ScrollArea::vertical()
        .id_salt(("inspector-edit-scroll", st.edit_mode as u8))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            match st.edit_mode {
                EditMode::Easy => show_easy_mode(ui, p, f, &mut recipe, &mut delta),
                EditMode::Advanced => show_advanced_mode(ui, p, st, f, &mut recipe, &mut delta, out),
            }
            ui.add_space(bottom_pad);
        });

    if delta.commit {
        out.actions.push(Action::DevelopCommit(recipe));
    } else if delta.preview {
        out.actions.push(Action::DevelopPreview { recipe, wb_dragging: delta.wb_dragging });
    }
}

// ---- Easy Mode -------------------------------------------------------------------

fn show_easy_mode(ui: &mut Ui, p: &Palette, f: &Frame<'_>, recipe: &mut EditRecipe, delta: &mut EditDelta) {
    // 1. Light
    widgets::collapsible_section(ui, p, "easy-light", &f.tr.t("inspector-section-light"), true, None, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        slider_exposure(ui, p, f, recipe, delta, "easy-exp");
        slider_contrast(ui, p, f, recipe, delta, "easy-con");
        slider_highlights(ui, p, f, recipe, delta, "easy-hl");
        slider_shadows(ui, p, f, recipe, delta, "easy-sh");
        slider_whites(ui, p, f, recipe, delta, "easy-wh");
        slider_blacks(ui, p, f, recipe, delta, "easy-bl");
    });

    // 2. Color
    widgets::collapsible_section(ui, p, "easy-color", &f.tr.t("inspector-section-color"), true, None, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        slider_temperature(ui, p, f, recipe, delta, "easy-temp");
        slider_tint(ui, p, f, recipe, delta, "easy-tint");
        slider_saturation(ui, p, f, recipe, delta, "easy-sat");
        ui.add_space(2.0);
        let mut bw = recipe.black_and_white.is_some_and(|b| b.enabled);
        if ui.checkbox(&mut bw, f.tr.t("inspector-mono")).changed() {
            recipe.black_and_white.get_or_insert_with(BlackAndWhite::default).enabled = bw;
            delta.commit = true;
        }
    });

    // 3. Effects
    widgets::collapsible_section(ui, p, "easy-effects", &f.tr.t("inspector-section-effects"), true, None, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        slider_clarity(ui, p, f, recipe, delta, "easy-clarity");
        slider_dehaze(ui, p, f, recipe, delta, "easy-dehaze");
        slider_vignette_amount(ui, p, f, recipe, delta, "easy-vignette");
        slider_grain_amount(ui, p, f, recipe, delta, "easy-grain");
    });
}

// ---- Advanced Mode ---------------------------------------------------------------

fn show_advanced_tab_bar(ui: &mut Ui, p: &Palette, f: &Frame<'_>, tab: &mut EditTab) {
    let tabs = [
        (EditTab::Adjust, Icon::Sun, f.tr.t("inspector-adjust")),
        (EditTab::Color, Icon::Palette, f.tr.t("inspector-section-color")),
        (EditTab::Detail, Icon::Sliders, f.tr.t("inspector-section-detail")),
        (EditTab::Effects, Icon::Sparkles, f.tr.t("inspector-section-effects")),
        (EditTab::Monochrome, Icon::Eye, f.tr.t("inspector-section-bw")),
    ];

    let w = ui.available_width().max(120.0);
    let h = 28.0;
    let (bar_rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    let radius = CornerRadius::same(7);
    if ui.is_rect_visible(bar_rect) {
        ui.painter().rect_filled(bar_rect, radius, p.surface_elevated);
        ui.painter()
            .rect_stroke(bar_rect, radius, Stroke::new(1.0, p.hairline), StrokeKind::Inside);
    }

    let cell_w = bar_rect.width() / (tabs.len() as f32);
    for (idx, (t, icon, tip)) in tabs.into_iter().enumerate() {
        let cell = Rect::from_min_size(
            Pos2::new(bar_rect.left() + (idx as f32) * cell_w, bar_rect.top()),
            Vec2::new(cell_w, h),
        );
        let resp = ui
            .interact(cell, ui.make_persistent_id(("adv-edit-tab", idx)), Sense::click())
            .on_hover_text(tip);
        let active = *tab == t;
        if resp.clicked() {
            *tab = t;
        }
        if ui.is_rect_visible(cell) {
            let inner = cell.shrink(2.0);
            if active {
                ui.painter().rect_filled(
                    inner,
                    CornerRadius::same(5),
                    p.accent.gamma_multiply(if p.dark { 0.24 } else { 0.16 }),
                );
                let line_y = cell.bottom() - 1.5;
                ui.painter().line_segment(
                    [Pos2::new(inner.left() + 6.0, line_y), Pos2::new(inner.right() - 6.0, line_y)],
                    Stroke::new(2.0, p.accent),
                );
            } else if resp.hovered() {
                ui.painter().rect_filled(inner, CornerRadius::same(5), p.hover);
            }
            let fg = if active {
                p.accent
            } else if resp.hovered() {
                p.text
            } else {
                p.secondary
            };
            let icon_rect = Rect::from_center_size(cell.center(), Vec2::splat(14.5));
            icons::paint(ui.painter(), icon_rect, icon, fg);
        }
    }
}

fn show_advanced_mode(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    out: &mut Output,
) {
    // ── Layers & Masks ───────────────────────────────────────────────────────
    show_layers_section(ui, p, st, f, recipe, delta);

    // ── Active Tab Sections ──────────────────────────────────────────────────
    match st.edit_tab {
        EditTab::Adjust => show_adv_adjust_tab(ui, p, f, recipe, delta),
        EditTab::Color => show_adv_color_tab(ui, p, f, recipe, delta),
        EditTab::Detail => show_adv_detail_tab(ui, p, f, recipe, delta),
        EditTab::Effects => show_adv_effects_tab(ui, p, f, recipe, delta),
        EditTab::Monochrome => show_adv_monochrome_tab(ui, p, f, recipe, delta),
    }

    // ── Snapshots & Styles at foot of Edit scroll ────────────────────────────
    show_snapshots_and_styles_section(ui, p, st, f, out);
}

fn show_layers_section(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
) {
    let layer_count = recipe.layers.as_ref().map_or(0, Vec::len);
    if st.active_layer_idx.is_some_and(|i| i >= layer_count) {
        st.active_layer_idx = None;
    }

    let has_layers = layer_count > 0;
    let badge = has_layers.then(|| layer_count.to_string());

    widgets::collapsible_section(
        ui,
        p,
        ("adv-layers-sec", has_layers),
        &f.tr.t("inspector-layers"),
        has_layers,
        badge.as_deref(),
        |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;

            // Base Image row
            if selectable_list_row(
                ui,
                p,
                "layer-base-image",
                Some(Icon::Layers),
                "Base Image",
                None,
                st.active_layer_idx.is_none(),
                false,
            )
            .0
            {
                st.active_layer_idx = None;
            }

            // Layer list
            let mut remove_idx: Option<usize> = None;
            let mut toggle_vis_idx: Option<usize> = None;
            if let Some(layers) = recipe.layers.as_ref() {
                for (i, layer) in layers.iter().enumerate() {
                    let selected = st.active_layer_idx == Some(i);
                    let mask_icon = match layer.mask {
                        Mask::LinearGradient { .. } => Icon::MaskLinear,
                        Mask::RadialGradient { .. } => Icon::MaskRadial,
                        Mask::LuminanceRange { .. } => Icon::MaskLuma,
                    };
                    let (clicked, toggle_vis, delete) =
                        layer_list_row(ui, p, i, mask_icon, &layer.name, layer.enabled, selected);
                    if delete {
                        remove_idx = Some(i);
                    } else if toggle_vis {
                        toggle_vis_idx = Some(i);
                    } else if clicked {
                        st.active_layer_idx = Some(i);
                    }
                }
            }

            if let Some(idx) = toggle_vis_idx
                && let Some(layers) = recipe.layers.as_mut()
                && let Some(layer) = layers.get_mut(idx)
            {
                layer.enabled = !layer.enabled;
                delta.commit = true;
            }

            if let Some(idx) = remove_idx
                && let Some(layers) = recipe.layers.as_mut()
                && idx < layers.len()
            {
                layers.remove(idx);
                st.active_layer_idx = match st.active_layer_idx {
                    Some(a) if a == idx => None,
                    Some(a) if a > idx => Some(a - 1),
                    other => other,
                };
                if layers.is_empty() {
                    recipe.layers = None;
                }
                delta.commit = true;
            }

            ui.add_space(4.0);

            // Mask creation & Clear buttons
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                if compact_action_button(ui, p, Some(Icon::MaskLinear), &f.tr.t("inspector-mask-linear"), false)
                    .clicked()
                {
                    let layers = recipe.layers.get_or_insert_with(Vec::new);
                    let n = layers.len() + 1;
                    layers.push(Layer {
                        id: format!("m-{n}"),
                        name: format!("Linear {n}"),
                        enabled: true,
                        opacity: 1.0,
                        mask: Mask::LinearGradient { start: [0.5, 0.0], end: [0.5, 0.55], invert: false },
                        adjustments: LayerAdjustments { exposure: -0.6, ..Default::default() },
                    });
                    st.active_layer_idx = Some(layers.len() - 1);
                    delta.commit = true;
                }
                if compact_action_button(ui, p, Some(Icon::MaskRadial), &f.tr.t("inspector-mask-radial"), false)
                    .clicked()
                {
                    let layers = recipe.layers.get_or_insert_with(Vec::new);
                    let n = layers.len() + 1;
                    layers.push(Layer {
                        id: format!("m-{n}"),
                        name: format!("Radial {n}"),
                        enabled: true,
                        opacity: 1.0,
                        mask: Mask::RadialGradient {
                            center: [0.5, 0.5],
                            radius: [0.35, 0.35],
                            feather: 0.5,
                            invert: false,
                        },
                        adjustments: LayerAdjustments { exposure: 0.5, ..Default::default() },
                    });
                    st.active_layer_idx = Some(layers.len() - 1);
                    delta.commit = true;
                }
                if compact_action_button(ui, p, Some(Icon::MaskLuma), &f.tr.t("inspector-mask-luma"), false).clicked() {
                    let layers = recipe.layers.get_or_insert_with(Vec::new);
                    let n = layers.len() + 1;
                    layers.push(Layer {
                        id: format!("m-{n}"),
                        name: format!("Luma {n}"),
                        enabled: true,
                        opacity: 1.0,
                        mask: Mask::LuminanceRange { low: 0.55, high: 1.0, feather: 0.15, invert: false },
                        adjustments: LayerAdjustments { exposure: -0.5, ..Default::default() },
                    });
                    st.active_layer_idx = Some(layers.len() - 1);
                    delta.commit = true;
                }
                if recipe.layers.as_ref().is_some_and(|l| !l.is_empty())
                    && compact_action_button(ui, p, None, &f.tr.t("inspector-mask-clear"), false).clicked()
                {
                    recipe.layers = None;
                    st.active_layer_idx = None;
                    delta.commit = true;
                }
            });

            // Per-layer adjustment sliders when a layer is selected
            if let Some(idx) = st.active_layer_idx
                && let Some(layers) = recipe.layers.as_mut()
                && let Some(layer) = layers.get_mut(idx)
            {
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(4.0);

                ui.spacing_mut().item_spacing.y = 4.0;

                let mut opacity_pct = (layer.opacity * 100.0) as f32;
                let r = widgets::precision_slider(
                    ui,
                    p,
                    ("layer-opacity", idx),
                    "Opacity",
                    &mut opacity_pct,
                    0.0..=100.0,
                    100.0,
                    0,
                    "%",
                );
                if r.changed {
                    layer.opacity = f64::from(opacity_pct) / 100.0;
                }
                delta.record(r, false);

                let mut l_exp = layer.adjustments.exposure as f32;
                let r = widgets::precision_slider(
                    ui,
                    p,
                    ("layer-exp", idx),
                    &f.tr.t("inspector-exposure"),
                    &mut l_exp,
                    -4.0..=4.0,
                    0.0,
                    2,
                    " EV",
                );
                if r.changed {
                    layer.adjustments.exposure = f64::from(l_exp);
                }
                delta.record(r, false);

                let mut l_con = layer.adjustments.contrast as f32;
                let r = widgets::precision_slider(
                    ui,
                    p,
                    ("layer-con", idx),
                    &f.tr.t("inspector-contrast"),
                    &mut l_con,
                    -100.0..=100.0,
                    0.0,
                    0,
                    "",
                );
                if r.changed {
                    layer.adjustments.contrast = f64::from(l_con);
                }
                delta.record(r, false);

                let mut l_sat = layer.adjustments.saturation as f32;
                let r = widgets::precision_slider(
                    ui,
                    p,
                    ("layer-sat", idx),
                    &f.tr.t("inspector-saturation"),
                    &mut l_sat,
                    -100.0..=100.0,
                    0.0,
                    0,
                    "",
                );
                if r.changed {
                    layer.adjustments.saturation = f64::from(l_sat);
                }
                delta.record(r, false);

                let mut l_cla = layer.adjustments.clarity as f32;
                let r = widgets::precision_slider(
                    ui,
                    p,
                    ("layer-cla", idx),
                    &f.tr.t("inspector-clarity"),
                    &mut l_cla,
                    -100.0..=100.0,
                    0.0,
                    0,
                    "",
                );
                if r.changed {
                    layer.adjustments.clarity = f64::from(l_cla);
                }
                delta.record(r, false);

                let mut l_warmth = layer.adjustments.warmth as f32;
                let r = widgets::precision_slider(
                    ui,
                    p,
                    ("layer-warmth", idx),
                    "Warmth",
                    &mut l_warmth,
                    -100.0..=100.0,
                    0.0,
                    0,
                    "",
                );
                if r.changed {
                    layer.adjustments.warmth = f64::from(l_warmth);
                }
                delta.record(r, false);

                let mut l_tint = layer.adjustments.tint as f32;
                let r = widgets::precision_slider(
                    ui,
                    p,
                    ("layer-tint", idx),
                    &f.tr.t("inspector-tint"),
                    &mut l_tint,
                    -100.0..=100.0,
                    0.0,
                    0,
                    "",
                );
                if r.changed {
                    layer.adjustments.tint = f64::from(l_tint);
                }
                delta.record(r, false);

                let mut inverted = match layer.mask {
                    Mask::LinearGradient { invert, .. }
                    | Mask::RadialGradient { invert, .. }
                    | Mask::LuminanceRange { invert, .. } => invert,
                };
                if ui.checkbox(&mut inverted, "Invert Mask").changed() {
                    match &mut layer.mask {
                        Mask::LinearGradient { invert, .. }
                        | Mask::RadialGradient { invert, .. }
                        | Mask::LuminanceRange { invert, .. } => *invert = inverted,
                    }
                    delta.commit = true;
                }
            }
        },
    );
}

fn show_adv_adjust_tab(ui: &mut Ui, p: &Palette, f: &Frame<'_>, recipe: &mut EditRecipe, delta: &mut EditDelta) {
    widgets::collapsible_section(ui, p, "adv-light", &f.tr.t("inspector-section-light"), true, None, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        slider_exposure(ui, p, f, recipe, delta, "adv-exp");
        slider_contrast(ui, p, f, recipe, delta, "adv-con");
        slider_brightness(ui, p, f, recipe, delta, "adv-bri");
    });

    widgets::collapsible_section(ui, p, "adv-hdr", &f.tr.t("inspector-section-hdr"), true, None, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        slider_highlights(ui, p, f, recipe, delta, "adv-hl");
        slider_shadows(ui, p, f, recipe, delta, "adv-sh");
        slider_whites(ui, p, f, recipe, delta, "adv-wh");
        slider_blacks(ui, p, f, recipe, delta, "adv-bl");
    });

    widgets::collapsible_section(ui, p, "adv-levels", &f.tr.t("inspector-section-levels"), true, None, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        let mut ib = recipe.levels.map_or(0.0, |l| l.input_black) as f32;
        let r = widgets::precision_slider(
            ui,
            p,
            "adv-lvl-black",
            &f.tr.t("inspector-levels-black"),
            &mut ib,
            0.0..=0.95,
            0.0,
            2,
            "",
        );
        if r.changed {
            let lv = recipe.levels.get_or_insert_with(Levels::default);
            lv.input_black = f64::from(ib).min((lv.input_white - 0.01).max(0.0));
        }
        delta.record(r, false);

        let mut iw = recipe.levels.map_or(1.0, |l| l.input_white) as f32;
        let r = widgets::precision_slider(
            ui,
            p,
            "adv-lvl-white",
            &f.tr.t("inspector-levels-white"),
            &mut iw,
            0.05..=1.0,
            1.0,
            2,
            "",
        );
        if r.changed {
            let lv = recipe.levels.get_or_insert_with(Levels::default);
            lv.input_white = f64::from(iw).max((lv.input_black + 0.01).min(1.0));
        }
        delta.record(r, false);

        let mut mid = recipe.levels.map_or(1.0, |l| l.midtone) as f32;
        let r = widgets::precision_slider(
            ui,
            p,
            "adv-lvl-mid",
            &f.tr.t("inspector-levels-midtone"),
            &mut mid,
            0.1..=4.0,
            1.0,
            2,
            "",
        );
        if r.changed {
            recipe.levels.get_or_insert_with(Levels::default).midtone = f64::from(mid);
        }
        delta.record(r, false);
    });
}

fn show_adv_color_tab(ui: &mut Ui, p: &Palette, f: &Frame<'_>, recipe: &mut EditRecipe, delta: &mut EditDelta) {
    widgets::collapsible_section(ui, p, "adv-color", &f.tr.t("inspector-section-color"), true, None, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        slider_temperature(ui, p, f, recipe, delta, "adv-temp");
        slider_tint(ui, p, f, recipe, delta, "adv-tint");
        slider_saturation(ui, p, f, recipe, delta, "adv-sat");
        slider_dehaze(ui, p, f, recipe, delta, "adv-dehaze");
    });
}

fn show_adv_detail_tab(ui: &mut Ui, p: &Palette, f: &Frame<'_>, recipe: &mut EditRecipe, delta: &mut EditDelta) {
    widgets::collapsible_section(ui, p, "adv-detail", &f.tr.t("inspector-section-detail"), true, None, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        slider_clarity(ui, p, f, recipe, delta, "adv-clarity");

        // Operator selector (Local Laplacian / Guided)
        let mut mode = recipe.clarity.map_or(ClarityMode::LocalLaplacian, |c| c.mode);
        let prev_mode = mode;
        let mode_label = |m: ClarityMode| match m {
            ClarityMode::LocalLaplacian => f.tr.t("inspector-mode-llap"),
            ClarityMode::Guided => f.tr.t("inspector-mode-guided"),
            ClarityMode::Blur => "Blur".to_owned(),
        };
        ui.horizontal(|ui| {
            ui.label(RichText::new(f.tr.t("inspector-clarity-mode")).size(12.0).color(p.secondary));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                egui::ComboBox::from_id_salt("adv-clarity-operator")
                    .selected_text(mode_label(mode))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut mode,
                            ClarityMode::LocalLaplacian,
                            mode_label(ClarityMode::LocalLaplacian),
                        );
                        ui.selectable_value(&mut mode, ClarityMode::Guided, mode_label(ClarityMode::Guided));
                    });
            });
        });
        if mode != prev_mode {
            recipe.clarity.get_or_insert_with(Clarity::default).mode = mode;
            delta.commit = true;
        }

        let mut structure = recipe.clarity.map_or(0.0, |c| c.structure) as f32;
        let r = widgets::precision_slider(
            ui,
            p,
            "adv-structure",
            &f.tr.t("inspector-structure"),
            &mut structure,
            -100.0..=100.0,
            0.0,
            0,
            "",
        );
        if r.changed {
            recipe.clarity.get_or_insert_with(Clarity::default).structure = f64::from(structure);
        }
        delta.record(r, false);

        let mut compress = recipe.clarity.map_or(0.0, |c| c.compress) as f32;
        let r = widgets::precision_slider(
            ui,
            p,
            "adv-compress",
            &f.tr.t("inspector-compress"),
            &mut compress,
            0.0..=100.0,
            0.0,
            0,
            "",
        );
        if r.changed {
            recipe.clarity.get_or_insert_with(Clarity::default).compress = f64::from(compress);
        }
        delta.record(r, false);

        let mut radius = recipe.clarity.map_or(256.0, |c| c.radius) as f32;
        let r = widgets::precision_slider(
            ui,
            p,
            "adv-radius",
            &f.tr.t("inspector-radius"),
            &mut radius,
            16.0..=512.0,
            256.0,
            0,
            " px",
        );
        if r.changed {
            recipe.clarity.get_or_insert_with(Clarity::default).radius = f64::from(radius);
        }
        delta.record(r, false);
    });
}

fn show_adv_effects_tab(ui: &mut Ui, p: &Palette, f: &Frame<'_>, recipe: &mut EditRecipe, delta: &mut EditDelta) {
    widgets::collapsible_section(ui, p, "adv-vignette-sec", &f.tr.t("inspector-vignette"), true, None, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        slider_vignette_amount(ui, p, f, recipe, delta, "adv-vig-amt");

        let mut midpoint = recipe.vignette.map_or(50.0, |v| v.midpoint) as f32;
        let r = widgets::precision_slider(
            ui,
            p,
            "adv-vig-mid",
            "Midpoint",
            &mut midpoint,
            0.0..=100.0,
            50.0,
            0,
            "",
        );
        if r.changed {
            recipe.vignette.get_or_insert_with(Vignette::default).midpoint = f64::from(midpoint);
        }
        delta.record(r, false);

        let mut feather = recipe.vignette.map_or(50.0, |v| v.feather) as f32;
        let r = widgets::precision_slider(
            ui,
            p,
            "adv-vig-feather",
            "Feather",
            &mut feather,
            0.0..=100.0,
            50.0,
            0,
            "",
        );
        if r.changed {
            recipe.vignette.get_or_insert_with(Vignette::default).feather = f64::from(feather);
        }
        delta.record(r, false);
    });

    widgets::collapsible_section(ui, p, "adv-grain-sec", &f.tr.t("inspector-grain"), true, None, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        slider_grain_amount(ui, p, f, recipe, delta, "adv-grain-amt");

        let mut size = recipe.grain.map_or(25.0, |g| g.size) as f32;
        let r = widgets::precision_slider(
            ui,
            p,
            "adv-grain-size",
            "Size",
            &mut size,
            0.0..=100.0,
            25.0,
            0,
            "",
        );
        if r.changed {
            recipe.grain.get_or_insert_with(Grain::default).size = f64::from(size);
        }
        delta.record(r, false);
    });
}

fn show_adv_monochrome_tab(ui: &mut Ui, p: &Palette, f: &Frame<'_>, recipe: &mut EditRecipe, delta: &mut EditDelta) {
    widgets::collapsible_section(ui, p, "adv-bw-sec", &f.tr.t("inspector-section-bw"), true, None, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;

        let mut enabled = recipe.black_and_white.is_some_and(|b| b.enabled);
        if ui.checkbox(&mut enabled, f.tr.t("inspector-mono")).changed() {
            recipe.black_and_white.get_or_insert_with(BlackAndWhite::default).enabled = enabled;
            delta.commit = true;
        }

        ui.add_space(4.0);

        let bw = recipe.black_and_white.unwrap_or_default();
        let mut channels = [
            ("adv-bw-red", f.tr.t("inspector-bw-red"), bw.red as f32),
            ("adv-bw-yellow", "Yellow".to_owned(), bw.yellow as f32),
            ("adv-bw-green", f.tr.t("inspector-bw-green"), bw.green as f32),
            ("adv-bw-cyan", "Cyan".to_owned(), bw.cyan as f32),
            ("adv-bw-blue", f.tr.t("inspector-bw-blue"), bw.blue as f32),
            ("adv-bw-magenta", "Magenta".to_owned(), bw.magenta as f32),
        ];

        for (idx, (id, lbl, val)) in channels.iter_mut().enumerate() {
            let r = widgets::precision_slider(ui, p, *id, lbl, val, -100.0..=100.0, 0.0, 0, "");
            if r.changed {
                let target = recipe.black_and_white.get_or_insert_with(BlackAndWhite::default);
                match idx {
                    0 => target.red = f64::from(*val),
                    1 => target.yellow = f64::from(*val),
                    2 => target.green = f64::from(*val),
                    3 => target.cyan = f64::from(*val),
                    4 => target.blue = f64::from(*val),
                    _ => target.magenta = f64::from(*val),
                }
            }
            delta.record(r, false);
        }

        ui.add_space(6.0);
        ui.separator();
        ui.add_space(4.0);

        let mut tone_hue = bw.tone_hue as f32;
        let r = widgets::precision_slider(
            ui,
            p,
            "adv-bw-tone-hue",
            &f.tr.t("inspector-bw-tone"),
            &mut tone_hue,
            0.0..=360.0,
            0.0,
            0,
            "°",
        );
        if r.changed {
            recipe.black_and_white.get_or_insert_with(BlackAndWhite::default).tone_hue = f64::from(tone_hue);
        }
        delta.record(r, false);

        let mut tone_strength = bw.tone_strength as f32;
        let r = widgets::precision_slider(
            ui,
            p,
            "adv-bw-tone-strength",
            &f.tr.t("inspector-bw-strength"),
            &mut tone_strength,
            0.0..=100.0,
            0.0,
            0,
            "",
        );
        if r.changed {
            recipe.black_and_white.get_or_insert_with(BlackAndWhite::default).tone_strength = f64::from(tone_strength);
        }
        delta.record(r, false);
    });
}

fn show_snapshots_and_styles_section(ui: &mut Ui, p: &Palette, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let total = f.selected_snapshots.len() + f.styles.len();
    let badge = (total > 0).then(|| total.to_string());
    let title = format!("{} & {}", f.tr.t("inspector-snapshots"), f.tr.t("inspector-styles"));

    widgets::collapsible_section(ui, p, "adv-snapshots-styles", &title, false, badge.as_deref(), |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;

        // ── Snapshots ────────────────────────────────────────────────────────
        ui.label(
            RichText::new(f.tr.t("inspector-snapshots").to_uppercase())
                .font(FontId::new(10.5, semibold()))
                .color(p.secondary),
        );

        for snap in f.selected_snapshots {
            let (clicked, deleted) = show_snapshot_row(ui, p, snap);
            if deleted {
                out.actions.push(Action::DeleteSnapshot(snap.id.clone()));
            } else if clicked {
                out.actions.push(Action::ApplySnapshot(snap.id.clone()));
            }
        }

        if inline_text_submit_row(
            ui,
            p,
            "inspector-new-snapshot-input",
            &mut st.new_snapshot_name,
            &f.tr.t("inspector-new-snapshot"),
            Icon::Plus,
            &f.tr.t("cmd-develop-snapshot-create"),
        ) {
            let trimmed = st.new_snapshot_name.trim().to_owned();
            if !trimmed.is_empty() {
                out.actions.push(Action::CreateSnapshot(trimmed));
                st.new_snapshot_name.clear();
            }
        }

        ui.add_space(8.0);

        // ── Styles ───────────────────────────────────────────────────────────
        ui.label(
            RichText::new(f.tr.t("inspector-styles").to_uppercase())
                .font(FontId::new(10.5, semibold()))
                .color(p.secondary),
        );

        for style in f.styles {
            let (clicked, deleted) = show_style_row(ui, p, style);
            if deleted {
                out.actions.push(Action::DeleteStyle(style.id.clone()));
            } else if clicked {
                out.actions.push(Action::ApplyStyle(style.id.clone()));
            }
        }

        if inline_text_submit_row(
            ui,
            p,
            "inspector-new-style-input",
            &mut st.new_style_name,
            &f.tr.t("inspector-save-style"),
            Icon::Plus,
            &f.tr.t("cmd-develop-style-save"),
        ) {
            let trimmed = st.new_style_name.trim().to_owned();
            if !trimmed.is_empty() {
                out.actions.push(Action::SaveStyle(trimmed));
                st.new_style_name.clear();
            }
        }
    });
}

fn show_snapshot_row(ui: &mut Ui, p: &Palette, snap: &SnapshotEntry) -> (bool, bool) {
    let time_hint = if snap.created_at > 0.0 {
        Some(format_epoch_secs(snap.created_at, None))
    } else {
        None
    };
    selectable_list_row(
        ui,
        p,
        ("snapshot-row", snap.id.as_str()),
        Some(Icon::Pin),
        &snap.name,
        time_hint.as_deref(),
        false,
        true,
    )
}

fn show_style_row(ui: &mut Ui, p: &Palette, style: &StyleEntry) -> (bool, bool) {
    let kind_badge = (!style.kind.is_empty()).then_some(style.kind.as_str());
    selectable_list_row(
        ui,
        p,
        ("style-row", style.id.as_str()),
        Some(Icon::Sparkles),
        &style.name,
        kind_badge,
        false,
        true,
    )
}

// ============================================================================
// Shared Slider Helpers
// ============================================================================

fn slider_exposure(ui: &mut Ui, p: &Palette, f: &Frame<'_>, recipe: &mut EditRecipe, delta: &mut EditDelta, id: &str) {
    let mut v = recipe.exposure.map_or(0.0, |e| e.exposure) as f32;
    let r = widgets::precision_slider(ui, p, id, &f.tr.t("inspector-exposure"), &mut v, -4.0..=4.0, 0.0, 2, " EV");
    if r.changed {
        recipe.exposure.get_or_insert_with(Exposure::default).exposure = f64::from(v);
    }
    delta.record(r, false);
}

fn slider_contrast(ui: &mut Ui, p: &Palette, f: &Frame<'_>, recipe: &mut EditRecipe, delta: &mut EditDelta, id: &str) {
    let mut v = recipe.exposure.map_or(0.0, |e| e.contrast) as f32;
    let r = widgets::precision_slider(ui, p, id, &f.tr.t("inspector-contrast"), &mut v, -100.0..=100.0, 0.0, 0, "");
    if r.changed {
        recipe.exposure.get_or_insert_with(Exposure::default).contrast = f64::from(v);
    }
    delta.record(r, false);
}

fn slider_brightness(
    ui: &mut Ui,
    p: &Palette,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    id: &str,
) {
    let mut v = recipe.exposure.map_or(0.0, |e| e.brightness) as f32;
    let r = widgets::precision_slider(ui, p, id, &f.tr.t("inspector-brightness"), &mut v, -100.0..=100.0, 0.0, 0, "");
    if r.changed {
        recipe.exposure.get_or_insert_with(Exposure::default).brightness = f64::from(v);
    }
    delta.record(r, false);
}

fn slider_saturation(
    ui: &mut Ui,
    p: &Palette,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    id: &str,
) {
    let mut v = recipe.exposure.map_or(0.0, |e| e.saturation) as f32;
    let r = widgets::precision_slider(ui, p, id, &f.tr.t("inspector-saturation"), &mut v, -100.0..=100.0, 0.0, 0, "");
    if r.changed {
        recipe.exposure.get_or_insert_with(Exposure::default).saturation = f64::from(v);
    }
    delta.record(r, false);
}

fn slider_highlights(
    ui: &mut Ui,
    p: &Palette,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    id: &str,
) {
    let mut v = recipe.high_dynamic_range.map_or(0.0, |h| h.highlights) as f32;
    let r = widgets::precision_slider(ui, p, id, &f.tr.t("inspector-highlights"), &mut v, -100.0..=100.0, 0.0, 0, "");
    if r.changed {
        recipe.high_dynamic_range.get_or_insert_with(HighDynamicRange::default).highlights = f64::from(v);
    }
    delta.record(r, false);
}

fn slider_shadows(ui: &mut Ui, p: &Palette, f: &Frame<'_>, recipe: &mut EditRecipe, delta: &mut EditDelta, id: &str) {
    let mut v = recipe.high_dynamic_range.map_or(0.0, |h| h.shadows) as f32;
    let r = widgets::precision_slider(ui, p, id, &f.tr.t("inspector-shadows"), &mut v, -100.0..=100.0, 0.0, 0, "");
    if r.changed {
        recipe.high_dynamic_range.get_or_insert_with(HighDynamicRange::default).shadows = f64::from(v);
    }
    delta.record(r, false);
}

fn slider_whites(ui: &mut Ui, p: &Palette, f: &Frame<'_>, recipe: &mut EditRecipe, delta: &mut EditDelta, id: &str) {
    let mut v = recipe.high_dynamic_range.map_or(0.0, |h| h.whites) as f32;
    let r = widgets::precision_slider(ui, p, id, &f.tr.t("inspector-whites"), &mut v, -100.0..=100.0, 0.0, 0, "");
    if r.changed {
        recipe.high_dynamic_range.get_or_insert_with(HighDynamicRange::default).whites = f64::from(v);
    }
    delta.record(r, false);
}

fn slider_blacks(ui: &mut Ui, p: &Palette, f: &Frame<'_>, recipe: &mut EditRecipe, delta: &mut EditDelta, id: &str) {
    let mut v = recipe.high_dynamic_range.map_or(0.0, |h| h.blacks) as f32;
    let r = widgets::precision_slider(ui, p, id, &f.tr.t("inspector-blacks"), &mut v, -100.0..=100.0, 0.0, 0, "");
    if r.changed {
        recipe.high_dynamic_range.get_or_insert_with(HighDynamicRange::default).blacks = f64::from(v);
    }
    delta.record(r, false);
}

fn slider_temperature(
    ui: &mut Ui,
    p: &Palette,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    id: &str,
) {
    let mut v = recipe
        .white_balance
        .and_then(|w| w.temperature)
        .unwrap_or(WhiteBalance::NEUTRAL_TEMP) as f32;
    let r = widgets::precision_slider(
        ui,
        p,
        id,
        &f.tr.t("inspector-temp"),
        &mut v,
        2500.0..=12000.0,
        WhiteBalance::NEUTRAL_TEMP as f32,
        0,
        " K",
    );
    if r.changed {
        recipe.white_balance.get_or_insert_with(WhiteBalance::default).temperature = Some(f64::from(v));
    }
    delta.record(r, true);
}

fn slider_tint(ui: &mut Ui, p: &Palette, f: &Frame<'_>, recipe: &mut EditRecipe, delta: &mut EditDelta, id: &str) {
    let mut v = recipe.white_balance.and_then(|w| w.tint).unwrap_or(0.0) as f32;
    let r = widgets::precision_slider(ui, p, id, &f.tr.t("inspector-tint"), &mut v, -150.0..=150.0, 0.0, 0, "");
    if r.changed {
        recipe.white_balance.get_or_insert_with(WhiteBalance::default).tint = Some(f64::from(v));
    }
    delta.record(r, true);
}

fn slider_clarity(ui: &mut Ui, p: &Palette, f: &Frame<'_>, recipe: &mut EditRecipe, delta: &mut EditDelta, id: &str) {
    let mut v = recipe.clarity.map_or(0.0, |c| c.amount) as f32;
    let r = widgets::precision_slider(ui, p, id, &f.tr.t("inspector-clarity"), &mut v, -100.0..=100.0, 0.0, 0, "");
    if r.changed {
        recipe.clarity.get_or_insert_with(Clarity::default).amount = f64::from(v);
    }
    delta.record(r, false);
}

fn slider_dehaze(ui: &mut Ui, p: &Palette, f: &Frame<'_>, recipe: &mut EditRecipe, delta: &mut EditDelta, id: &str) {
    let mut v = recipe.dehaze.map_or(0.0, |d| d.amount) as f32;
    let r = widgets::precision_slider(ui, p, id, &f.tr.t("inspector-dehaze"), &mut v, -100.0..=100.0, 0.0, 0, "");
    if r.changed {
        recipe.dehaze.get_or_insert_with(Dehaze::default).amount = f64::from(v);
    }
    delta.record(r, false);
}

fn slider_vignette_amount(
    ui: &mut Ui,
    p: &Palette,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    id: &str,
) {
    let mut v = recipe.vignette.map_or(0.0, |v| v.amount) as f32;
    let r = widgets::precision_slider(ui, p, id, &f.tr.t("inspector-vignette"), &mut v, -100.0..=100.0, 0.0, 0, "");
    if r.changed {
        recipe.vignette.get_or_insert_with(Vignette::default).amount = f64::from(v);
    }
    delta.record(r, false);
}

fn slider_grain_amount(
    ui: &mut Ui,
    p: &Palette,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    id: &str,
) {
    let mut v = recipe.grain.map_or(0.0, |g| g.amount) as f32;
    let r = widgets::precision_slider(ui, p, id, &f.tr.t("inspector-grain"), &mut v, 0.0..=100.0, 0.0, 0, "");
    if r.changed {
        recipe.grain.get_or_insert_with(Grain::default).amount = f64::from(v);
    }
    delta.record(r, false);
}

// ============================================================================
// Compact Custom Inspector Controls
// ============================================================================

fn show_empty_placeholder(ui: &mut Ui, p: &Palette, icon: Icon, title: &str, subtitle: &str) {
    ui.add_space(36.0);
    ui.vertical_centered(|ui| {
        let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::hover());
        if ui.is_rect_visible(icon_rect) {
            icons::paint(ui.painter(), icon_rect, icon, p.tertiary);
        }
        ui.add_space(6.0);
        ui.label(RichText::new(title).font(FontId::new(13.0, semibold())).color(p.secondary));
        ui.label(RichText::new(subtitle).size(11.5).color(p.tertiary));
    });
}

fn inline_badge(
    ui: &mut Ui,
    text: &str,
    icon: Option<Icon>,
    bg: Color32,
    fg: Color32,
    stroke: Color32,
) {
    let font = FontId::new(11.0, semibold());
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, fg);
    let icon_w = if icon.is_some() { 11.0 + 4.0 } else { 0.0 };
    let w = 7.0 + icon_w + galley.size().x + 7.0;
    let h = 18.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    if ui.is_rect_visible(rect) {
        let r = CornerRadius::same(9);
        ui.painter().rect_filled(rect, r, bg);
        ui.painter().rect_stroke(rect, r, Stroke::new(1.0, stroke), StrokeKind::Inside);
        let mut x = rect.left() + 7.0;
        if let Some(ic) = icon {
            let ic_rect = Rect::from_center_size(Pos2::new(x + 5.5, rect.center().y), Vec2::splat(11.0));
            icons::paint(ui.painter(), ic_rect, ic, fg);
            x += 15.0;
        }
        ui.painter()
            .galley(Pos2::new(x, rect.center().y - galley.size().y * 0.5), galley, fg);
    }
}

fn reject_icon_button(ui: &mut Ui, p: &Palette, rejected: bool, tooltip: &str) -> Response {
    let size = Vec2::new(26.0, 22.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let radius = CornerRadius::same(6);
        let bg = if rejected {
            p.danger.gamma_multiply(if hovered { 0.30 } else { 0.22 })
        } else if hovered {
            p.hover
        } else {
            Color32::TRANSPARENT
        };
        if bg != Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, radius, bg);
        }
        if rejected {
            ui.painter()
                .rect_stroke(rect, radius, Stroke::new(1.0, p.danger.gamma_multiply(0.5)), StrokeKind::Inside);
        }
        let fg = if rejected {
            p.danger
        } else if hovered {
            p.text
        } else {
            p.secondary
        };
        let ic_rect = Rect::from_center_size(rect.center(), Vec2::splat(13.5));
        icons::paint(ui.painter(), ic_rect, Icon::Reject, fg);
    }
    if !tooltip.is_empty() {
        resp = resp.on_hover_text(tooltip);
    }
    resp
}

fn danger_pill_button(ui: &mut Ui, p: &Palette, icon: Icon, label: &str, active: bool) -> Response {
    let font = FontId::new(11.5, if active { semibold() } else { FontFamily::Proportional });
    let fg = if active { p.danger } else { p.text };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, fg);
    let w = 8.0 + 12.0 + 5.0 + galley.size().x + 9.0;
    let h = 23.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let radius = CornerRadius::same(11);
        let bg = if active {
            p.danger.gamma_multiply(if hovered { 0.28 } else { 0.18 })
        } else if hovered {
            p.hover
        } else {
            p.pill_bg
        };
        let stroke = if active {
            Stroke::new(1.0, p.danger.gamma_multiply(0.5))
        } else {
            Stroke::new(1.0, p.pill_stroke)
        };
        ui.painter().rect_filled(rect, radius, bg);
        ui.painter().rect_stroke(rect, radius, stroke, StrokeKind::Inside);
        let ic_color = if active { p.danger } else { p.secondary };
        let ic_rect = Rect::from_center_size(Pos2::new(rect.left() + 14.0, rect.center().y), Vec2::splat(12.0));
        icons::paint(ui.painter(), ic_rect, icon, ic_color);
        ui.painter()
            .galley(Pos2::new(rect.left() + 25.0, rect.center().y - galley.size().y * 0.5), galley, fg);
    }
    resp
}

fn compact_action_button(ui: &mut Ui, p: &Palette, icon: Option<Icon>, label: &str, primary: bool) -> Response {
    let font = FontId::new(11.5, if primary { semibold() } else { FontFamily::Proportional });
    let fg = if primary { p.on_accent } else { p.text };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, fg);
    let icon_w = if icon.is_some() { 11.5 + 4.0 } else { 0.0 };
    let w = 8.0 + icon_w + galley.size().x + 8.0;
    let h = 22.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let radius = CornerRadius::same(6);
        let bg = if primary {
            if hovered { p.accent.gamma_multiply(0.92) } else { p.accent }
        } else if hovered {
            p.hover
        } else {
            p.surface_elevated
        };
        ui.painter().rect_filled(rect, radius, bg);
        if !primary {
            ui.painter()
                .rect_stroke(rect, radius, Stroke::new(1.0, p.hairline), StrokeKind::Inside);
        }
        let mut x = rect.left() + 8.0;
        if let Some(ic) = icon {
            let ic_fg = if primary { p.on_accent } else { p.secondary };
            let ic_rect = Rect::from_center_size(Pos2::new(x + 5.75, rect.center().y), Vec2::splat(11.5));
            icons::paint(ui.painter(), ic_rect, ic, ic_fg);
            x += 15.5;
        }
        ui.painter()
            .galley(Pos2::new(x, rect.center().y - galley.size().y * 0.5), galley, fg);
    }
    resp
}

fn inline_text_submit_row(
    ui: &mut Ui,
    p: &Palette,
    id_salt: &str,
    text: &mut String,
    hint: &str,
    btn_icon: Icon,
    btn_tip: &str,
) -> bool {
    let w = ui.available_width().max(80.0);
    let h = 25.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    let radius = CornerRadius::same(6);
    let fill = if p.dark { Color32::from_rgb(0x1b, 0x1b, 0x1e) } else { Color32::WHITE };

    let btn_rect = Rect::from_min_size(Pos2::new(rect.right() - 24.0, rect.top() + 1.5), Vec2::new(22.0, 22.0));
    let input_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 7.0, rect.top() + 2.0),
        Pos2::new((btn_rect.left() - 3.0).max(rect.left() + 20.0), rect.bottom() - 2.0),
    );

    let bg_idx = ui.painter().add(egui::Shape::Noop);
    let stroke_idx = ui.painter().add(egui::Shape::Noop);

    let edit_resp = ui
        .scope_builder(
            UiBuilder::new()
                .max_rect(input_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.add(
                    egui::TextEdit::singleline(text)
                        .id_salt(id_salt)
                        .frame(egui::Frame::NONE)
                        .font(FontId::new(12.0, FontFamily::Proportional))
                        .hint_text(RichText::new(hint).size(12.0).color(p.tertiary))
                        .desired_width(input_rect.width()),
                )
            },
        )
        .inner;

    let stroke = if edit_resp.has_focus() {
        Stroke::new(1.2, p.accent.gamma_multiply(0.85))
    } else {
        Stroke::new(1.0, p.hairline)
    };
    ui.painter().set(bg_idx, egui::Shape::rect_filled(rect, radius, fill));
    ui.painter()
        .set(stroke_idx, egui::Shape::rect_stroke(rect, radius, stroke, StrokeKind::Inside));

    let btn_resp = ui
        .interact(btn_rect, ui.make_persistent_id((id_salt, "submit")), Sense::click())
        .on_hover_text(btn_tip);
    if ui.is_rect_visible(btn_rect) {
        if btn_resp.hovered() {
            ui.painter().rect_filled(btn_rect, CornerRadius::same(5), p.hover);
        }
        let fg = if !text.trim().is_empty() {
            p.accent
        } else if btn_resp.hovered() {
            p.text
        } else {
            p.tertiary
        };
        icons::paint(
            ui.painter(),
            Rect::from_center_size(btn_rect.center(), Vec2::splat(11.5)),
            btn_icon,
            fg,
        );
    }

    let enter = edit_resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    enter || btn_resp.clicked()
}

/// Compact selectable list row with optional icon, trailing subtitle/badge, and optional delete `×`.
/// Returns `(row_clicked, delete_clicked)`.
#[allow(clippy::too_many_arguments)]
fn selectable_list_row(
    ui: &mut Ui,
    p: &Palette,
    id: impl std::hash::Hash + std::fmt::Debug,
    icon: Option<Icon>,
    label: &str,
    badge: Option<&str>,
    selected: bool,
    deletable: bool,
) -> (bool, bool) {
    let w = ui.available_width().max(80.0);
    let h = 24.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    let row_id = ui.make_persistent_id(("inspector-list-row", id));

    let del_rect = deletable.then(|| {
        Rect::from_center_size(Pos2::new(rect.right() - 12.0, rect.center().y), Vec2::splat(16.0))
    });
    let del_resp = del_rect.map(|r| ui.interact(r, row_id.with("del"), Sense::click()));
    let deleted = del_resp.as_ref().is_some_and(Response::clicked);
    let clicked = resp.clicked() && !deleted;

    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered() || del_resp.as_ref().is_some_and(Response::hovered);
        let radius = CornerRadius::same(6);
        let bg = if selected {
            p.accent.gamma_multiply(if p.dark { 0.25 } else { 0.15 })
        } else if hovered {
            p.hover
        } else {
            Color32::TRANSPARENT
        };
        if bg != Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, radius, bg);
        }

        let mut x = rect.left() + 7.0;
        if let Some(ic) = icon {
            let ic_fg = if selected { p.accent } else { p.secondary };
            let ic_rect = Rect::from_center_size(Pos2::new(x + 6.0, rect.center().y), Vec2::splat(12.0));
            icons::paint(ui.painter(), ic_rect, ic, ic_fg);
            x += 18.0;
        }

        let mut right_limit = del_rect.map_or(rect.right() - 7.0, |dr| dr.left() - 4.0);
        if let Some(b) = badge
            && !b.is_empty()
        {
            let bg_galley = ui.painter().layout_no_wrap(
                b.to_owned(),
                FontId::new(10.5, FontFamily::Monospace),
                p.tertiary,
            );
            let bx = (right_limit - bg_galley.size().x).max(x + 8.0);
            ui.painter()
                .galley(Pos2::new(bx, rect.center().y - bg_galley.size().y * 0.5), bg_galley, p.tertiary);
            right_limit = bx - 6.0;
        }

        let text_w = (right_limit - x).max(0.0);
        if text_w > 4.0 {
            let font = FontId::new(12.0, if selected { semibold() } else { FontFamily::Proportional });
            let fg = if selected { p.text } else { p.text.gamma_multiply(0.92) };
            let mut job = egui::text::LayoutJob::single_section(
                label.to_owned(),
                egui::text::TextFormat { font_id: font, color: fg, ..Default::default() },
            );
            job.wrap = egui::text::TextWrapping {
                max_width: text_w,
                max_rows: 1,
                break_anywhere: true,
                overflow_character: Some('…'),
            };
            let galley = ui.painter().layout_job(job);
            ui.painter()
                .galley(Pos2::new(x, rect.center().y - galley.size().y * 0.5), galley, fg);
        }

        if let (Some(dr), Some(dresp)) = (del_rect, del_resp.as_ref()) {
            let del_fg = if dresp.hovered() {
                p.danger
            } else if hovered {
                p.secondary
            } else {
                p.tertiary
            };
            if dresp.hovered() {
                ui.painter().circle_filled(dr.center(), 7.5, p.hover);
            }
            icons::paint(
                ui.painter(),
                Rect::from_center_size(dr.center(), Vec2::splat(9.0)),
                Icon::Close,
                del_fg,
            );
        }
    }

    (clicked, deleted)
}

/// Layer row with mask icon, name, eye visibility toggle, and delete `×`.
/// Returns `(row_clicked, toggle_visibility_clicked, delete_clicked)`.
fn layer_list_row(
    ui: &mut Ui,
    p: &Palette,
    idx: usize,
    mask_icon: Icon,
    name: &str,
    enabled: bool,
    selected: bool,
) -> (bool, bool, bool) {
    let w = ui.available_width().max(80.0);
    let h = 25.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    let row_id = ui.make_persistent_id(("inspector-layer-row", idx));

    let del_rect = Rect::from_center_size(Pos2::new(rect.right() - 12.0, rect.center().y), Vec2::splat(16.0));
    let eye_rect = Rect::from_center_size(Pos2::new(del_rect.left() - 12.0, rect.center().y), Vec2::splat(18.0));

    let eye_resp = ui.interact(eye_rect, row_id.with("eye"), Sense::click());
    let del_resp = ui.interact(del_rect, row_id.with("del"), Sense::click());

    let toggle_vis = eye_resp.clicked();
    let delete = del_resp.clicked();
    let clicked = resp.clicked() && !toggle_vis && !delete;

    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered() || eye_resp.hovered() || del_resp.hovered();
        let radius = CornerRadius::same(6);
        let bg = if selected {
            p.accent.gamma_multiply(if p.dark { 0.26 } else { 0.16 })
        } else if hovered {
            p.hover
        } else {
            Color32::TRANSPARENT
        };
        if bg != Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, radius, bg);
        }

        let ic_fg = if !enabled {
            p.tertiary
        } else if selected {
            p.accent
        } else {
            p.secondary
        };
        let ic_rect = Rect::from_center_size(Pos2::new(rect.left() + 13.0, rect.center().y), Vec2::splat(12.5));
        icons::paint(ui.painter(), ic_rect, mask_icon, ic_fg);

        let text_x = rect.left() + 25.0;
        let text_w = (eye_rect.left() - 4.0 - text_x).max(0.0);
        if text_w > 4.0 {
            let fg = if !enabled {
                p.tertiary
            } else if selected {
                p.text
            } else {
                p.text.gamma_multiply(0.92)
            };
            let font = FontId::new(12.0, if selected { semibold() } else { FontFamily::Proportional });
            let mut job = egui::text::LayoutJob::single_section(
                name.to_owned(),
                egui::text::TextFormat { font_id: font, color: fg, ..Default::default() },
            );
            job.wrap = egui::text::TextWrapping {
                max_width: text_w,
                max_rows: 1,
                break_anywhere: true,
                overflow_character: Some('…'),
            };
            let galley = ui.painter().layout_job(job);
            ui.painter()
                .galley(Pos2::new(text_x, rect.center().y - galley.size().y * 0.5), galley, fg);
        }

        // Visibility eye toggle
        if eye_resp.hovered() {
            ui.painter().circle_filled(eye_rect.center(), 8.0, p.hover);
        }
        let eye_icon = if enabled { Icon::Eye } else { Icon::EyeOff };
        let eye_fg = if eye_resp.hovered() {
            p.text
        } else if enabled {
            p.secondary
        } else {
            p.tertiary
        };
        icons::paint(
            ui.painter(),
            Rect::from_center_size(eye_rect.center(), Vec2::splat(12.0)),
            eye_icon,
            eye_fg,
        );

        // Delete button
        if del_resp.hovered() {
            ui.painter().circle_filled(del_rect.center(), 7.5, p.hover);
        }
        let del_fg = if del_resp.hovered() {
            p.danger
        } else if hovered {
            p.secondary
        } else {
            p.tertiary
        };
        icons::paint(
            ui.painter(),
            Rect::from_center_size(del_rect.center(), Vec2::splat(9.0)),
            Icon::Close,
            del_fg,
        );
    }

    (clicked, toggle_vis, delete)
}

// ============================================================================
// Formatting Helpers
// ============================================================================

fn kind_label(tr: &crate::i18n::Tr, kind: MediaKind) -> String {
    tr.t(match kind {
        MediaKind::Image => "kind-image",
        MediaKind::Raw => "kind-raw",
        MediaKind::Video => "kind-video",
        MediaKind::Sidecar => "kind-sidecar",
    })
}

fn format_camera(make: Option<&str>, model: Option<&str>) -> Option<String> {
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

fn format_shutter(secs: f64) -> Option<String> {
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

fn format_exposure_summary(exif: &FileMetadata) -> Option<String> {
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

fn format_epoch_secs(secs: f64, utc_offset_secs: Option<i32>) -> String {
    if !secs.is_finite() {
        return String::new();
    }
    let total = secs.round() as i64 + i64::from(utc_offset_secs.unwrap_or(0));
    let days = total.div_euclid(86_400) as i32;
    let rem = total.rem_euclid(86_400);
    format!("{} {:02}:{:02}", crate::chrome::format_day(days), rem / 3600, (rem % 3600) / 60)
}

fn format_video_info(duration: Option<f64>, codec: Option<&str>) -> Option<String> {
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

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, UNIX_EPOCH};

    use mirume_develop::Histogram;

    use super::*;
    use crate::i18n::{Language, Tr};
    use crate::state::{
        AlbumEntry, CompareChoice, GridFilter, Settings, SidebarData, SidebarScope, SurroundBg,
    };
    use crate::theme::{Palette, SystemLook};

    fn sample_item() -> SessionItem {
        SessionItem {
            key: 42,
            root_key: 1,
            path: PathBuf::from("/Photos/2026/IMG_0042.ARW"),
            rel_path: "2026/IMG_0042.ARW".into(),
            kind: MediaKind::Raw,
            size: 48_500_000,
            modified: Some(UNIX_EPOCH + Duration::from_secs(1_765_548_000)),
            modified_secs: Some(1_765_548_000.0),
            pixel_size: Some((7008, 4672)),
            orientation: Some(1),
            rating: Some(4),
            is_rejected: false,
            label: Some("blue".into()),
            camera_make: Some("Sony".into()),
            camera_model: Some("ILCE-7M4".into()),
            has_edit: true,
            has_note: true,
            is_binned: false,
            duration_seconds: None,
        }
    }

    fn sample_exif() -> FileMetadata {
        FileMetadata {
            capture_date: Some(1_765_548_000.0),
            capture_date_source: Some(2),
            utc_offset_seconds: Some(3600),
            camera_make: Some("Sony".into()),
            camera_model: Some("ILCE-7M4".into()),
            lens_model: Some("FE 35mm F1.4 GM".into()),
            pixel_width: Some(7008),
            pixel_height: Some(4672),
            orientation: Some(1),
            iso: Some(100),
            exposure_time_seconds: Some(1.0 / 250.0),
            f_number: Some(2.8),
            focal_length_mm: Some(35.0),
            duration_seconds: Some(92.0),
            codec_four_cc: Some("hvc1".into()),
        }
    }

    fn sample_recipe() -> EditRecipe {
        EditRecipe {
            white_balance: Some(WhiteBalance { temperature: Some(5800.0), tint: Some(6.0) }),
            exposure: Some(Exposure { exposure: 0.35, contrast: 12.0, brightness: 4.0, saturation: 8.0 }),
            high_dynamic_range: Some(HighDynamicRange {
                highlights: -20.0,
                shadows: 30.0,
                whites: 10.0,
                blacks: -5.0,
            }),
            clarity: Some(Clarity { amount: 15.0, structure: 10.0, compress: 5.0, ..Default::default() }),
            levels: Some(Levels { input_black: 0.02, input_white: 0.98, midtone: 1.05, ..Default::default() }),
            black_and_white: Some(BlackAndWhite { enabled: false, red: 10.0, tone_hue: 42.0, tone_strength: 15.0, ..Default::default() }),
            dehaze: Some(Dehaze { amount: 8.0 }),
            vignette: Some(Vignette { amount: -18.0, midpoint: 45.0, feather: 55.0 }),
            grain: Some(Grain { amount: 12.0, size: 30.0, seed: 7 }),
            layers: Some(vec![Layer {
                id: "m-1".into(),
                name: "Sky Grad".into(),
                enabled: true,
                opacity: 0.85,
                mask: Mask::LinearGradient { start: [0.5, 0.0], end: [0.5, 0.5], invert: false },
                adjustments: LayerAdjustments { exposure: -0.75, contrast: 8.0, ..Default::default() },
            }]),
            ..Default::default()
        }
    }

    #[test]
    fn exif_and_exposure_formatting() {
        let exif = sample_exif();
        assert_eq!(format_camera(Some("Sony"), Some("ILCE-7M4")).as_deref(), Some("Sony ILCE-7M4"));
        assert_eq!(format_camera(Some("Canon"), Some("Canon EOS R5")).as_deref(), Some("Canon EOS R5"));
        assert_eq!(
            format_exposure_summary(&exif).as_deref(),
            Some("35 mm · f/2.8 · 1/250 s · ISO 100")
        );
        assert_eq!(format_shutter(2.0).as_deref(), Some("2 s"));
        assert_eq!(format_shutter(1.5).as_deref(), Some("1.5 s"));
        assert_eq!(format_epoch_secs(1_765_548_000.0, Some(0)), "2025-12-12 14:00");
        assert_eq!(format_video_info(Some(92.0), Some("hvc1")).as_deref(), Some("1:32 · hvc1"));
    }

    #[test]
    fn renders_info_single_multi_and_edit_easy_advanced_without_panicking() {
        let tr = Tr::new(Language::English);
        let p = Palette::new(SystemLook { dark: true, accent: None });
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx, &p);

        let item = sample_item();
        let exif = sample_exif();
        let recipe = sample_recipe();
        let mut hist = Histogram::default();
        hist.luma[128] = 200;
        let hist = Arc::new(hist);

        let sidebar_data = SidebarData {
            all_count: 10,
            albums: vec![AlbumEntry { key: 7, name: "Selects".into(), count: 3 }],
            ..Default::default()
        };
        let scope = SidebarScope::AllMedia;
        let filter = GridFilter::default();
        let tags = vec!["portrait".to_owned(), "tokyo".to_owned()];
        let snapshots = vec![SnapshotEntry {
            id: "snap-1".into(),
            name: "Warm Look".into(),
            created_at: 1_765_548_000.0,
        }];
        let copies = vec![CopyEntry { id: "copy-1".into(), number: 1, has_edit: true }];
        let styles = vec![StyleEntry { id: "sty-1".into(), name: "Portra".into(), kind: "User".into() }];
        let settings = Settings { language: None, cap_60: false, animate: false, auto_check_updates: false };

        let base_frame = Frame {
            tr: &tr,
            palette: &p,
            roots: &[],
            sidebar_data: &sidebar_data,
            scope: &scope,
            filter: &filter,
            tabs: &[],
            items: &[],
            total_items: 10,
            selected_index: Some(0),
            selected_count: 1,
            selected_total_bytes: 96_000_000,
            selected_item: Some(&item),
            selected_exif: Some(&exif),
            selected_note: Some("Golden hour test shot"),
            selected_tags: &tags,
            selected_snapshots: &snapshots,
            selected_copies: &copies,
            active_copy_id: Some("copy-1"),
            styles: &styles,
            has_copied_recipe: true,
            viewing: true,
            split_active: false,
            last_scan: None,
            progress: None,
            grid_headers: &[],
            visible_tiles: &[],
            grid_tile: 160.0,
            grid_scroll_fraction: 0.0,
            grid_date_range: None,
            viewer_zoom_pct: Some(100),
            compare: CompareChoice::Off,
            surround_bg: SurroundBg::Dark,
            histogram: Some(&hist),
            video_playing: None,
            video_time: None,
            video_muted: false,
            log_label: Some("S-Log3"),
            recipe: Some(&recipe),
            can_undo_edit: true,
            can_redo_edit: false,
            full_screen: false,
            mac: true,
            leading_inset: 78.0,
            surface: "Rgba16Float",
            headroom: Some(2.0),
            fps: Some(120.0),
            updates_available: false,
            app_version: "0.4.0",
            settings,
        };

        let run_frame = |st: &mut WindowUi, frame: &Frame<'_>| -> Output {
            let mut out = Output::default();
            let mut full = ctx.run_ui(egui::RawInput::default(), |ui| {
                show(ui, st, frame, &mut out);
            });
            full.textures_delta.clear();
            out
        };

        let mut st = WindowUi { inspector: true, ..Default::default() };

        // 1. Info face — single selection
        st.inspector_face = InspectorFace::Info;
        let f_single = base_frame;
        let _ = run_frame(&mut st, &f_single);
        assert_eq!(st.notes_item_key, Some(42));
        assert_eq!(st.notes_draft, "Golden hour test shot");

        // 2. Info face — multi selection
        let f_multi = Frame { selected_count: 4, ..base_frame };
        let _ = run_frame(&mut st, &f_multi);

        // 3. Info face — empty selection
        let f_none = Frame {
            selected_index: None,
            selected_count: 0,
            selected_item: None,
            selected_exif: None,
            recipe: None,
            ..base_frame
        };
        let _ = run_frame(&mut st, &f_none);

        // 4. Edit face — placeholder when no recipe
        st.inspector_face = InspectorFace::Edit;
        let _ = run_frame(&mut st, &f_none);

        // 5. Edit face — Easy mode
        st.edit_mode = EditMode::Easy;
        let _ = run_frame(&mut st, &f_single);

        // 6. Edit face — Advanced mode across all 5 tabs + active layer
        st.edit_mode = EditMode::Advanced;
        st.active_layer_idx = Some(0);
        for tab in [EditTab::Adjust, EditTab::Color, EditTab::Detail, EditTab::Effects, EditTab::Monochrome] {
            st.edit_tab = tab;
            let _ = run_frame(&mut st, &f_single);
        }

        // 7. Light palette + German locale (tests wider localized pill labels & stacked footer)
        let tr_de = Tr::new(Language::German);
        let p_light = Palette::new(SystemLook { dark: false, accent: Some([0x00, 0x7a, 0xff]) });
        let f_de = Frame { tr: &tr_de, palette: &p_light, ..f_single };
        let _ = run_frame(&mut st, &f_de);
    }
}
