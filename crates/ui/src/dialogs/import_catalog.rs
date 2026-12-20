use std::path::PathBuf;

use egui::{Align, Color32, FontFamily, FontId, Layout, Rect, RichText, Sense, Stroke, Ui, Vec2};
use mirume_core::smart_album::{
    ColorLabel, MatchKind, SmartAlbumField, SmartAlbumOperator, SmartAlbumPredicate, SmartAlbumRule, SmartAlbumValue,
    format_iso8601_utc, parse_iso8601_utc,
};

use crate::design::{self, ButtonVariant, ModalSheetConfig, Space, TextFieldConfig};
use crate::icons::{self, Icon};
use crate::state::{Action, Frame, Output, WindowUi};
use crate::theme::{Palette, color_label_rgb, semibold};

use super::{enter_pressed_outside_multiline, format_bytes};

// ============================================================================
// 1. SmartAlbumEditorSheet
// ============================================================================

/// Dynamic rule builder for Smart Albums across all 14 `SmartAlbumField`s and
/// 12 `SmartAlbumOperator`s.
pub fn smart_album_editor_sheet(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    if !st.smart_album_sheet.open {
        return;
    }

    let p = f.palette;
    let mut open = st.smart_album_sheet.open;
    let mut cancel_clicked = false;
    let mut save_requested = false;

    // Ensure root is always a Group with at least 1 editable rule.
    if !matches!(st.smart_album_sheet.predicate, SmartAlbumPredicate::Group { .. }) {
        let existing = st.smart_album_sheet.predicate.clone();
        st.smart_album_sheet.predicate = SmartAlbumPredicate::Group {
            match_kind: MatchKind::All,
            children: vec![existing],
        };
    }

    let title = if st.smart_album_sheet.editing_key.is_some() {
        "Edit Smart Album"
    } else {
        "New Smart Album"
    };

    let outcome = design::modal_sheet_frame(
        ctx,
        p,
        ModalSheetConfig::resizable("mirume-smart-album-editor", Some(title), 560.0, 360.0),
        |ui, handle| {
            // Album name + All/Any match selector
            ui.horizontal(|ui| {
                ui.label(RichText::new("Name").color(p.secondary));
                let name_id = egui::Id::unique("smart-album-name");
                handle.focus_first(ui, name_id);
                design::text_field_with_config(
                    ui,
                    p,
                    "smart-album-name-field",
                    &mut st.smart_album_sheet.name,
                    TextFieldConfig::new("e.g. 5-Star RAW Selects", 240.0).id(name_id),
                );
                ui.add_space(12.0);
                if let SmartAlbumPredicate::Group { match_kind, .. } = &mut st.smart_album_sheet.predicate {
                    ui.label(RichText::new("Match").color(p.secondary));
                    egui::ComboBox::from_id_salt("smart-album-match-kind")
                        .popup_style(design::macos_menu_style(p))
                        .selected_text(match *match_kind {
                            MatchKind::All => "All of the following",
                            MatchKind::Any => "Any of the following",
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(match_kind, MatchKind::All, "All of the following");
                            ui.selectable_value(match_kind, MatchKind::Any, "Any of the following");
                        });
                }
            });

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(6.0);

            if let SmartAlbumPredicate::Group { children, .. } = &mut st.smart_album_sheet.predicate {
                if children.is_empty() {
                    children.push(SmartAlbumPredicate::Rule(SmartAlbumRule::new(
                        SmartAlbumField::Rating,
                        SmartAlbumOperator::GreaterThanOrEqual,
                        SmartAlbumValue::Int(4),
                    )));
                }

                let mut remove_idx: Option<usize> = None;
                let mut add_after: Option<usize> = None;

                egui::ScrollArea::vertical()
                    .id_salt("smart-album-rules-scroll")
                    .max_height(220.0)
                    .show(ui, |ui| {
                        let count = children.len();
                        for (idx, child) in children.iter_mut().enumerate() {
                            if let SmartAlbumPredicate::Rule(rule) = child {
                                ui.push_id(idx, |ui| {
                                    ui.horizontal(|ui| {
                                        // Field combo (all 14 SmartAlbumFields)
                                        let prev_field = rule.field;
                                        egui::ComboBox::from_id_salt(("sa-field", idx))
                                            .popup_style(design::macos_menu_style(p))
                                            .width(122.0)
                                            .selected_text(smart_field_label(rule.field))
                                            .show_ui(ui, |ui| {
                                                for field in SmartAlbumField::ALL {
                                                    ui.selectable_value(
                                                        &mut rule.field,
                                                        field,
                                                        smart_field_label(field),
                                                    );
                                                }
                                            });
                                        if rule.field != prev_field {
                                            let ops = SmartAlbumRule::supported_operators(rule.field);
                                            rule.op = ops.first().copied().unwrap_or(SmartAlbumOperator::Equals);
                                            rule.value = default_value_for_rule(rule.field, rule.op);
                                        }

                                        // Operator combo (field-appropriate operators across all 12)
                                        let ops = SmartAlbumRule::supported_operators(rule.field);
                                        if !ops.contains(&rule.op) {
                                            rule.op = ops.first().copied().unwrap_or(SmartAlbumOperator::Equals);
                                        }
                                        let prev_op = rule.op;
                                        egui::ComboBox::from_id_salt(("sa-op", idx))
                                            .popup_style(design::macos_menu_style(p))
                                            .width(116.0)
                                            .selected_text(smart_op_label(rule.op))
                                            .show_ui(ui, |ui| {
                                                for &op in ops {
                                                    ui.selectable_value(&mut rule.op, op, smart_op_label(op));
                                                }
                                            });
                                        if rule.op != prev_op {
                                            rule.value = normalize_value_for_rule(rule.field, rule.op, &rule.value);
                                        }

                                        // Typed value editor
                                        render_smart_value_editor(ui, p, f, idx, rule);

                                        // Trailing `-` / `+` row buttons
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            if design::button_small(ui, p, "+", ButtonVariant::Secondary)
                                                .on_hover_text("Add rule")
                                                .clicked()
                                            {
                                                add_after = Some(idx);
                                            }
                                            if design::button_small_enabled(
                                                ui,
                                                p,
                                                "-",
                                                ButtonVariant::Secondary,
                                                count > 1,
                                            )
                                            .on_hover_text("Remove rule")
                                            .clicked()
                                            {
                                                remove_idx = Some(idx);
                                            }
                                        });
                                    });
                                });
                            }
                        }
                    });

                if let Some(rm) = remove_idx
                    && children.len() > 1
                {
                    children.remove(rm);
                }
                if let Some(after) = add_after {
                    let pos = (after + 1).min(children.len());
                    children.insert(
                        pos,
                        SmartAlbumPredicate::Rule(SmartAlbumRule::new(
                            SmartAlbumField::Tag,
                            SmartAlbumOperator::Contains,
                            SmartAlbumValue::Text(String::new()),
                        )),
                    );
                }
            }

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(6.0);

            let can_save = !st.smart_album_sheet.name.trim().is_empty();
            ui.horizontal(|ui| {
                if let Some(live_count) = st.smart_album_sheet.live_match_count {
                    ui.label(
                        RichText::new(f.tr.count("smart-album-live-matches", live_count))
                            .font(FontId::new(12.0, semibold()))
                            .color(p.accent),
                    );
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = Space::SM;
                    if design::button_primary_enabled(ui, p, "Save Smart Album", can_save).clicked() {
                        save_requested = true;
                    }
                    if design::button_secondary(ui, p, &f.tr.t("export-cancel")).clicked() {
                        cancel_clicked = true;
                    }
                });
            });
        },
    );

    if outcome.dismissed || cancel_clicked {
        open = false;
    }
    if open && !st.smart_album_sheet.name.trim().is_empty() && enter_pressed_outside_multiline(ctx) {
        save_requested = true;
    }

    if save_requested {
        out.actions.push(Action::SaveSmartAlbum {
            key: st.smart_album_sheet.editing_key,
            name: st.smart_album_sheet.name.trim().to_owned(),
            predicate: st.smart_album_sheet.predicate.clone(),
        });
        open = false;
    }
    st.smart_album_sheet.open = open;
}

fn smart_field_label(field: SmartAlbumField) -> &'static str {
    match field {
        SmartAlbumField::Tag => "Tag",
        SmartAlbumField::Rating => "Rating",
        SmartAlbumField::ColorLabel => "Color Label",
        SmartAlbumField::MediaKind => "Media Kind",
        SmartAlbumField::FileExtension => "File Extension",
        SmartAlbumField::Filename => "Filename",
        SmartAlbumField::CameraModel => "Camera Model",
        SmartAlbumField::LensModel => "Lens Model",
        SmartAlbumField::CaptureDate => "Capture Date",
        SmartAlbumField::Iso => "ISO",
        SmartAlbumField::FNumber => "Aperture (f/)",
        SmartAlbumField::FocalLengthMm => "Focal Length (mm)",
        SmartAlbumField::IsEdited => "Edited",
        SmartAlbumField::AnyText => "Any Text",
    }
}

fn smart_op_label(op: SmartAlbumOperator) -> &'static str {
    match op {
        SmartAlbumOperator::Equals => "is",
        SmartAlbumOperator::NotEquals => "is not",
        SmartAlbumOperator::Contains => "contains",
        SmartAlbumOperator::NotContains => "does not contain",
        SmartAlbumOperator::StartsWith => "starts with",
        SmartAlbumOperator::GreaterThan => ">",
        SmartAlbumOperator::GreaterThanOrEqual => "≥",
        SmartAlbumOperator::LessThan => "<",
        SmartAlbumOperator::LessThanOrEqual => "≤",
        SmartAlbumOperator::IsEmpty => "is empty",
        SmartAlbumOperator::IsNotEmpty => "is not empty",
        SmartAlbumOperator::InLastDays => "in the last (days)",
    }
}

fn default_value_for_rule(field: SmartAlbumField, op: SmartAlbumOperator) -> SmartAlbumValue {
    if matches!(op, SmartAlbumOperator::IsEmpty | SmartAlbumOperator::IsNotEmpty) {
        return SmartAlbumValue::None;
    }
    match field {
        SmartAlbumField::Rating => SmartAlbumValue::Int(4),
        SmartAlbumField::ColorLabel => SmartAlbumValue::Text("Red".to_owned()),
        SmartAlbumField::MediaKind => SmartAlbumValue::Text("raw".to_owned()),
        SmartAlbumField::Iso => SmartAlbumValue::Int(800),
        SmartAlbumField::FNumber => SmartAlbumValue::Double(2.8),
        SmartAlbumField::FocalLengthMm => SmartAlbumValue::Double(50.0),
        SmartAlbumField::CaptureDate => {
            if op == SmartAlbumOperator::InLastDays {
                SmartAlbumValue::Int(30)
            } else {
                SmartAlbumValue::Date(1_735_689_600.0) // 2025-01-01
            }
        }
        SmartAlbumField::IsEdited => SmartAlbumValue::Bool(true),
        _ => SmartAlbumValue::Text(String::new()),
    }
}

fn normalize_value_for_rule(field: SmartAlbumField, op: SmartAlbumOperator, prev: &SmartAlbumValue) -> SmartAlbumValue {
    if matches!(op, SmartAlbumOperator::IsEmpty | SmartAlbumOperator::IsNotEmpty) {
        return SmartAlbumValue::None;
    }
    if field == SmartAlbumField::CaptureDate {
        return match (op, prev) {
            (SmartAlbumOperator::InLastDays, SmartAlbumValue::Int(n)) => SmartAlbumValue::Int(*n),
            (SmartAlbumOperator::InLastDays, _) => SmartAlbumValue::Int(30),
            (_, SmartAlbumValue::Date(d)) => SmartAlbumValue::Date(*d),
            _ => SmartAlbumValue::Date(1_735_689_600.0),
        };
    }
    if matches!(prev, SmartAlbumValue::None) {
        default_value_for_rule(field, op)
    } else {
        prev.clone()
    }
}

fn render_smart_value_editor(ui: &mut Ui, p: &Palette, f: &Frame<'_>, idx: usize, rule: &mut SmartAlbumRule) {
    if matches!(rule.op, SmartAlbumOperator::IsEmpty | SmartAlbumOperator::IsNotEmpty) {
        rule.value = SmartAlbumValue::None;
        return;
    }

    match rule.field {
        SmartAlbumField::Rating => {
            // Preserve `-1` for `"Rating is Rejected"` (matching `SmartAlbumEditorSheet.swift` & `crates/db/src/smart_album.rs`)!
            let mut rating_val: i64 = match rule.value {
                SmartAlbumValue::Int(v) => v.clamp(-1, 5),
                _ => 3,
            };
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for n in 1i64..=5 {
                    let filled = rating_val > 0 && n <= rating_val;
                    let (r, resp) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::click());
                    icons::paint(
                        ui.painter(),
                        Rect::from_center_size(r.center(), Vec2::splat(13.0)),
                        if filled { Icon::StarFilled } else { Icon::StarOutline },
                        if filled { p.star_gold } else { p.tertiary },
                    );
                    if resp.clicked() {
                        rating_val = if rating_val == n { 0 } else { n };
                    }
                }
                ui.add_space(4.0);
                if ui
                    .selectable_label(rating_val == 0, f.tr.t("filter-rating-unrated"))
                    .clicked()
                {
                    rating_val = 0;
                }
                if ui
                    .selectable_label(rating_val == -1, f.tr.t("smart-album-rejected"))
                    .on_hover_text("Rating is Rejected")
                    .clicked()
                {
                    rating_val = -1;
                    if !matches!(rule.op, SmartAlbumOperator::Equals | SmartAlbumOperator::NotEquals) {
                        rule.op = SmartAlbumOperator::Equals;
                    }
                }
            });
            rule.value = SmartAlbumValue::Int(rating_val);
        }
        SmartAlbumField::ColorLabel => {
            let mut cur = match &rule.value {
                SmartAlbumValue::Text(s) => ColorLabel::from_xmp_label(s)
                    .map_or_else(|| s.clone(), |lbl| lbl.xmp_name().to_owned()),
                _ => ColorLabel::Red.xmp_name().to_owned(),
            };
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for lbl in ColorLabel::ALL {
                    let name = lbl.xmp_name();
                    let selected = cur.eq_ignore_ascii_case(name);
                    let rgb = color_label_rgb(name).unwrap_or(Color32::from_rgb(0xe8, 0x5d, 0x9e));
                    let (r, resp) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::click());
                    if selected {
                        ui.painter().circle_stroke(r.center(), 8.0, Stroke::new(1.5, p.text));
                    }
                    ui.painter().circle_filled(r.center(), 5.8, rgb);
                    if resp.on_hover_text(name).clicked() {
                        cur = name.to_owned();
                    }
                }
                ui.add_space(4.0);
                egui::ComboBox::from_id_salt(("sa-color-label", idx))
                    .popup_style(design::macos_menu_style(p))
                    .width(86.0)
                    .selected_text(&cur)
                    .show_ui(ui, |ui| {
                        for lbl in ColorLabel::ALL {
                            let name = lbl.xmp_name();
                            ui.selectable_value(&mut cur, name.to_owned(), name);
                        }
                    });
            });
            rule.value = SmartAlbumValue::Text(cur);
        }
        SmartAlbumField::MediaKind => {
            let mut cur = match &rule.value {
                SmartAlbumValue::Text(s) => s.clone(),
                _ => "raw".to_owned(),
            };
            egui::ComboBox::from_id_salt(("sa-media-kind", idx))
                .popup_style(design::macos_menu_style(p))
                .width(104.0)
                .selected_text(&cur)
                .show_ui(ui, |ui| {
                    for opt in ["photo", "raw", "video"] {
                        ui.selectable_value(&mut cur, opt.to_owned(), opt);
                    }
                });
            rule.value = SmartAlbumValue::Text(cur);
        }
        SmartAlbumField::Iso => {
            let mut iso = match rule.value {
                SmartAlbumValue::Int(v) => v.clamp(25, 409_600),
                _ => 800,
            };
            ui.add(egui::DragValue::new(&mut iso).range(25..=409_600).speed(25).prefix("ISO "));
            rule.value = SmartAlbumValue::Int(iso);
        }
        SmartAlbumField::FNumber => {
            let mut fnum = match rule.value {
                SmartAlbumValue::Double(v) => v.clamp(0.7, 64.0),
                _ => 2.8,
            };
            ui.add(egui::DragValue::new(&mut fnum).range(0.7..=64.0).speed(0.1).prefix("f/"));
            rule.value = SmartAlbumValue::Double(fnum);
        }
        SmartAlbumField::FocalLengthMm => {
            let mut mm = match rule.value {
                SmartAlbumValue::Double(v) => v.clamp(4.0, 2000.0),
                _ => 50.0,
            };
            ui.add(egui::DragValue::new(&mut mm).range(4.0..=2000.0).speed(1.0).suffix(" mm"));
            rule.value = SmartAlbumValue::Double(mm);
        }
        SmartAlbumField::CaptureDate => {
            if rule.op == SmartAlbumOperator::InLastDays {
                let mut days = match rule.value {
                    SmartAlbumValue::Int(v) => v.clamp(1, 36_500),
                    _ => 30,
                };
                ui.add(egui::DragValue::new(&mut days).range(1..=36_500).suffix(" days"));
                rule.value = SmartAlbumValue::Int(days);
            } else {
                let ts = match rule.value {
                    SmartAlbumValue::Date(d) => d,
                    _ => 1_735_689_600.0,
                };
                let draft_id = ui.make_persistent_id(("sa-date-draft", idx));
                let mut text = ui
                    .ctx()
                    .data(|d| d.get_temp::<String>(draft_id))
                    .unwrap_or_else(|| format_iso8601_utc(ts).chars().take(10).collect());
                if design::text_field(ui, p, ("sa-date-field", idx), &mut text, "YYYY-MM-DD", 110.0).changed {
                    if let Some(parsed) = parse_iso8601_utc(&text) {
                        rule.value = SmartAlbumValue::Date(parsed);
                    }
                    ui.ctx().data_mut(|d| d.insert_temp(draft_id, text));
                }
            }
        }
        SmartAlbumField::IsEdited => {
            let mut flag = match rule.value {
                SmartAlbumValue::Bool(b) => b,
                _ => true,
            };
            let lbl = if flag { "Yes" } else { "No" };
            ui.checkbox(&mut flag, lbl);
            rule.value = SmartAlbumValue::Bool(flag);
        }
        SmartAlbumField::Tag
        | SmartAlbumField::FileExtension
        | SmartAlbumField::Filename
        | SmartAlbumField::CameraModel
        | SmartAlbumField::LensModel
        | SmartAlbumField::AnyText => {
            let mut text = match &rule.value {
                SmartAlbumValue::Text(s) => s.clone(),
                other => other.text_value(),
            };
            design::text_field(ui, p, ("sa-text-field", idx), &mut text, "", 150.0);
            rule.value = SmartAlbumValue::Text(text);
        }
    }
}


// ============================================================================
// 3. ImportSheet
// ============================================================================

/// Card / Folder Import sheet with `{YYYY}/{YYYY}-{MM}-{DD}` subfolder preview,
/// companion grouping, date-prefix naming, duplicate skipping, auto-eject,
/// live verified SHA-256 progress bar, and cancellation.
pub fn import_sheet(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    if !st.import_sheet.open {
        return;
    }

    let p = f.palette;
    let mut open = st.import_sheet.open;
    let mut cancel_clicked = false;
    let mut run_import = false;

    let s = &mut st.import_sheet;
    let sheet_title = f.tr.t("import-title");
    let outcome = design::modal_sheet_frame(
        ctx,
        p,
        ModalSheetConfig::fixed("mirume-import-sheet", Some(&sheet_title), 500.0).with_allow_escape(!s.running),
        |ui, _handle| {
            egui::Grid::new("import-sheet-grid").num_columns(2).spacing([14.0, 10.0]).show(ui, |ui| {
                ui.label(RichText::new(f.tr.t("import-source")).color(p.secondary));
                ui.horizontal(|ui| {
                    let src_text = s
                        .source
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "No card or folder selected".to_owned());
                    ui.label(RichText::new(src_text).size(12.0).color(p.text));
                    if design::button_small_enabled(ui, p, "Choose…", ButtonVariant::Secondary, !s.running).clicked() {
                        out.actions.push(Action::PickImportSource);
                    }
                });
                ui.end_row();

                ui.label(RichText::new(f.tr.t("import-destination")).color(p.secondary));
                ui.horizontal(|ui| {
                    let dst_text = s
                        .destination
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "Choose destination folder…".to_owned());
                    ui.label(RichText::new(dst_text).size(12.0).color(p.text));
                    if design::button_small_enabled(ui, p, "Choose…", ButtonVariant::Secondary, !s.running).clicked() {
                        out.actions.push(Action::PickImportDestination);
                    }
                });
                ui.end_row();

                ui.label(RichText::new(f.tr.t("import-subfolder")).color(p.secondary));
                ui.vertical(|ui| {
                    design::text_field_with_config(
                        ui,
                        p,
                        "import-subfolder-tpl",
                        &mut s.subfolder_template,
                        TextFieldConfig::new("{YYYY}/{YYYY}-{MM}-{DD}", 280.0).enabled(!s.running),
                    );
                    let preview_sub = s
                        .subfolder_template
                        .trim()
                        .replace("{YYYY}", "2026")
                        .replace("{MM}", "12")
                        .replace("{DD}", "13")
                        .replace("{year}", "2026")
                        .replace("{month}", "12")
                        .replace("{day}", "2026-12-13");
                    let sample_name = if s.date_prefix_names { "20261213_DSC00042.ARW" } else { "DSC00042.ARW" };
                    let preview_path = if preview_sub.is_empty() {
                        sample_name.to_owned()
                    } else {
                        format!("{preview_sub}/{sample_name}")
                    };
                    ui.label(
                        RichText::new(format!("Preview: {preview_path}"))
                            .font(FontId::new(11.0, FontFamily::Monospace))
                            .color(p.accent),
                    );
                });
                ui.end_row();

                ui.label("");
                ui.add_enabled_ui(!s.running, |ui| {
                    ui.vertical(|ui| {
                        ui.checkbox(&mut s.copy_companions, f.tr.t("import-companions"));
                        ui.checkbox(&mut s.date_prefix_names, f.tr.t("import-date-prefix"));
                        ui.checkbox(&mut s.skip_duplicates, f.tr.t("import-skip-duplicates"));
                        ui.checkbox(&mut s.eject_after, f.tr.t("import-eject-after"));
                    });
                });
                ui.end_row();
            });

            if s.discovered_count > 0 || s.running {
                ui.add_space(8.0);
                let total = if s.total_files > 0 { s.total_files } else { s.discovered_count }.max(1);
                let frac = if s.running {
                    (s.completed as f32 / total as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let bar_text = if s.running {
                    format!("Verifying SHA-256: {} / {}", s.completed, total)
                } else if s.already_imported_count > 0 {
                    format!(
                        "{} files discovered ({} already in library)",
                        s.discovered_count, s.already_imported_count
                    )
                } else {
                    format!("{} files discovered", s.discovered_count)
                };
                ui.add(egui::ProgressBar::new(frac).text(bar_text));
            }

            if let Some(status) = &s.status {
                ui.add_space(6.0);
                let color = if s.status_is_error { p.danger } else { p.secondary };
                ui.label(RichText::new(status).size(11.5).color(color));
            }

            ui.add_space(12.0);
            let can_run = s.source.is_some() && s.destination.is_some() && !s.running;
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = Space::SM;
                if design::button_primary_enabled(ui, p, &f.tr.t("import-run"), can_run).clicked() {
                    run_import = true;
                }
                let cancel_label = if s.running {
                    f.tr.t("import-cancel-running")
                } else {
                    f.tr.t("export-cancel")
                };
                if design::button_secondary(ui, p, &cancel_label).clicked() {
                    cancel_clicked = true;
                }
            });
        },
    );

    if outcome.dismissed {
        open = false;
    }

    if cancel_clicked {
        if st.import_sheet.running {
            if let Some(act_id) = st.import_sheet.activity_id {
                out.actions.push(Action::CancelActivity(act_id));
            }
            st.import_sheet.status = Some("Cancelling…".to_owned());
            st.import_sheet.status_is_error = false;
        } else {
            open = false;
        }
    }
    if open
        && st.import_sheet.source.is_some()
        && st.import_sheet.destination.is_some()
        && !st.import_sheet.running
        && enter_pressed_outside_multiline(ctx)
    {
        run_import = true;
    }

    if run_import
        && let (Some(source), Some(destination)) = (st.import_sheet.source.clone(), st.import_sheet.destination.clone())
    {
        out.actions.push(Action::RunImport {
            source,
            destination,
            subfolder_template: st.import_sheet.subfolder_template.clone(),
            copy_companions: st.import_sheet.copy_companions,
            date_prefix_names: st.import_sheet.date_prefix_names,
            skip_duplicates: st.import_sheet.skip_duplicates,
            eject_after: st.import_sheet.eject_after,
        });
    }
    st.import_sheet.open = open;
}

// ============================================================================
// 4. RelinkSheet
// ============================================================================

/// Missing-files relink sheet (`st.relink_sheet`).
pub fn relink_sheet(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    if !st.relink_sheet.open {
        return;
    }

    let p = f.palette;
    let mut open = st.relink_sheet.open;
    let mut cancel_clicked = false;
    let mut run_relink = false;

    let s = &mut st.relink_sheet;
    let outcome = design::modal_sheet_frame(
        ctx,
        p,
        ModalSheetConfig::fixed("mirume-relink-sheet", Some("Locate Missing Files"), 440.0),
        |ui, _handle| {
            ui.horizontal(|ui| {
                let (ic_r, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                icons::paint(ui.painter(), ic_r, Icon::Warning, p.warning);
                ui.label(
                    RichText::new(format!("{} missing files in library", s.missing_count))
                        .font(FontId::new(13.0, semibold()))
                        .color(p.text),
                );
            });

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let folder_lbl = s
                    .search_folder
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "No search folder chosen".to_owned());
                ui.label(RichText::new(folder_lbl).size(12.0).color(p.secondary));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if design::button_secondary(ui, p, "Choose Search Folder…").clicked() {
                        out.actions.push(Action::PickRelinkFolder);
                    }
                });
            });

            if s.matched_count > 0 || s.ambiguous_count > 0 {
                ui.add_space(8.0);
                ui.label(
                    RichText::new(format!(
                        "Matched: {}  ·  Ambiguous: {}",
                        s.matched_count, s.ambiguous_count
                    ))
                    .size(12.0)
                    .color(p.text),
                );
            }

            if let Some(status) = &s.status {
                ui.add_space(6.0);
                ui.label(RichText::new(status).size(11.5).color(p.secondary));
            }

            ui.add_space(12.0);
            let can_run = s.search_folder.is_some();
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = Space::SM;
                if design::button_primary_enabled(ui, p, "Relink Files", can_run).clicked() {
                    run_relink = true;
                }
                if design::button_secondary(ui, p, &f.tr.t("export-cancel")).clicked() {
                    cancel_clicked = true;
                }
            });
        },
    );

    if outcome.dismissed || cancel_clicked {
        open = false;
    }
    if open && st.relink_sheet.search_folder.is_some() && enter_pressed_outside_multiline(ctx) {
        run_relink = true;
    }

    if run_relink
        && let Some(folder) = st.relink_sheet.search_folder.clone()
    {
        out.actions.push(Action::RunRelink(folder));
    }
    st.relink_sheet.open = open;
}

// ============================================================================
// 5. DuplicatesSheet
// ============================================================================

/// SHA-256 duplicate finder & safe OS Trash removal sheet (`st.duplicates_sheet`).
pub fn duplicates_sheet(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    if !st.duplicates_sheet.open {
        return;
    }

    let p = f.palette;
    let mut open = st.duplicates_sheet.open;
    let mut cancel_clicked = false;

    let s = &mut st.duplicates_sheet;
    let outcome = design::modal_sheet_frame(
        ctx,
        p,
        ModalSheetConfig::resizable("mirume-duplicates-sheet", Some("Duplicate Files"), 540.0, 380.0),
        |ui, _handle| {
            ui.horizontal(|ui| {
                if s.scanning {
                    ui.add(egui::Spinner::new().size(13.0).color(p.accent));
                    ui.label(RichText::new("Computing SHA-256 digests…").color(p.secondary));
                } else {
                    ui.label(
                        RichText::new(format!("{} duplicate groups found", s.groups.len()))
                            .font(FontId::new(13.0, semibold()))
                            .color(p.text),
                    );
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if design::button_secondary_enabled(ui, p, "Scan Library", !s.scanning).clicked() {
                        out.actions.push(Action::ScanDuplicates);
                    }
                });
            });

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(6.0);

            let mut set_keeper_req: Option<(usize, i64)> = None;
            egui::ScrollArea::vertical()
                .id_salt("duplicates-groups-scroll")
                .max_height(240.0)
                .show(ui, |ui| {
                    if s.groups.is_empty() && !s.scanning {
                        ui.label(RichText::new("No exact SHA-256 duplicates detected.").color(p.secondary));
                    }
                    for (group_idx, group) in s.groups.iter().enumerate() {
                        let short_hash: String = group.hash_hex.chars().take(12).collect();
                        ui.label(
                            RichText::new(format!("SHA-256 {short_hash}…"))
                                .font(FontId::new(10.5, FontFamily::Monospace))
                                .color(p.tertiary),
                        );
                        for member in &group.members {
                            ui.push_id((group_idx, member.key), |ui| {
                                ui.horizontal(|ui| {
                                    if member.keeper {
                                        ui.label(
                                            RichText::new("KEEPER")
                                                .font(FontId::new(9.5, semibold()))
                                                .color(p.success),
                                        );
                                    } else {
                                        let mut checked = s.selected_trash_keys.contains(&member.key);
                                        if ui.checkbox(&mut checked, "").changed() {
                                            if checked {
                                                s.selected_trash_keys.insert(member.key);
                                            } else {
                                                s.selected_trash_keys.remove(&member.key);
                                            }
                                        }
                                        if design::button_small(
                                            ui,
                                            p,
                                            &f.tr.t("duplicates-keep"),
                                            ButtonVariant::Secondary,
                                        )
                                        .clicked()
                                        {
                                            set_keeper_req = Some((group_idx, member.key));
                                        }
                                    }
                                    ui.label(RichText::new(&member.filename).color(p.text));
                                    ui.label(
                                        RichText::new(format_bytes(member.bytes))
                                            .font(FontId::new(11.0, FontFamily::Monospace))
                                            .color(p.secondary),
                                    );
                                    ui.label(
                                        RichText::new(member.path.display().to_string())
                                            .size(10.5)
                                            .color(p.tertiary),
                                    );
                                });
                            });
                        }
                        ui.add_space(6.0);
                    }
                });

            if let Some((group_idx, keeper_key)) = set_keeper_req {
                if let Some(group) = s.groups.get_mut(group_idx) {
                    for member in &mut group.members {
                        member.keeper = member.key == keeper_key;
                        if member.keeper {
                            s.selected_trash_keys.remove(&member.key);
                        } else {
                            s.selected_trash_keys.insert(member.key);
                        }
                    }
                }
                out.actions.push(Action::SetDuplicateKeeper { group_idx, key: keeper_key });
            }

            if let Some(status) = &s.status {
                ui.add_space(4.0);
                ui.label(RichText::new(status).size(11.5).color(p.secondary));
            }

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Removing duplicates affects the library list only — original files stay untouched on disk.")
                        .size(11.0)
                        .color(p.secondary),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = Space::SM;
                    let count = s.selected_trash_keys.len();
                    let mut sorted_keys: Vec<i64> = s.selected_trash_keys.iter().copied().collect();
                    sorted_keys.sort_unstable();

                    let rm_label = format!("{} ({count})", f.tr.t("duplicates-remove-library"));
                    if design::button_primary_enabled(ui, p, &rm_label, count > 0).clicked() {
                        out.actions.push(Action::RemoveDuplicatesFromLibrary(sorted_keys));
                    }

                    if design::button_secondary(ui, p, &f.tr.t("export-cancel")).clicked() {
                        cancel_clicked = true;
                    }
                });
            });
        },
    );

    if outcome.dismissed || cancel_clicked {
        open = false;
    }
    st.duplicates_sheet.open = open;
}

// ============================================================================
// 6. CaptureOneImportSheet
// ============================================================================

/// Non-destructive Capture One `.cocatalogdb` importer sheet (`st.capture_one_sheet`).
pub fn capture_one_import_sheet(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    if !st.capture_one_sheet.open {
        return;
    }

    let p = f.palette;
    let mut open = st.capture_one_sheet.open;
    let mut cancel_clicked = false;
    let mut run_c1 = false;

    let s = &mut st.capture_one_sheet;
    let sheet_title = f.tr.t("capture-one-title");
    let outcome = design::modal_sheet_frame(
        ctx,
        p,
        ModalSheetConfig::fixed("mirume-capture-one-sheet", Some(&sheet_title), 496.0),
        |ui, _handle| {
            ui.label(
                RichText::new(f.tr.t("capture-one-desc"))
                    .size(12.0)
                    .color(p.secondary),
            );
            ui.add_space(10.0);

            ui.horizontal(|ui| {
                let path_lbl = s
                    .catalog_path
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "No .cocatalogdb selected".to_owned());
                ui.label(RichText::new(path_lbl).size(12.0).color(p.text));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if design::button_secondary(ui, p, &f.tr.t("capture-one-choose")).clicked() {
                        out.actions.push(Action::PickCaptureOneCatalog);
                    }
                });
            });

            ui.add_space(10.0);
            ui.label(
                RichText::new(f.tr.t("capture-one-options"))
                    .font(FontId::new(12.0, semibold()))
                    .color(p.secondary),
            );
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                ui.checkbox(&mut s.import_ratings, f.tr.t("capture-one-ratings"));
                ui.checkbox(&mut s.import_labels, f.tr.t("capture-one-labels"));
                ui.checkbox(&mut s.import_albums, f.tr.t("capture-one-albums"));
                ui.checkbox(&mut s.import_keywords, f.tr.t("capture-one-keywords"));
            });

            // Folder Mappings list (`Action::PickCaptureOneFolderMapping { index }`).
            if !s.folder_mappings.is_empty() {
                ui.add_space(10.0);
                ui.separator();
                ui.add_space(6.0);
                ui.label(
                    RichText::new(f.tr.t("capture-one-folder-mappings"))
                        .font(FontId::new(12.0, semibold()))
                        .color(p.text),
                );
                ui.add_space(4.0);
                egui::ScrollArea::vertical()
                    .id_salt("capture-one-folder-mappings-scroll")
                    .max_height(132.0)
                    .show(ui, |ui| {
                        for (index, (c1_root, local_opt)) in s.folder_mappings.iter().enumerate() {
                            ui.push_id(index, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(c1_root).size(11.5).color(p.text));
                                    ui.label(RichText::new("→").color(p.tertiary));
                                    match local_opt {
                                        Some(local) => {
                                            ui.label(
                                                RichText::new(local.display().to_string())
                                                    .size(11.5)
                                                    .color(p.secondary),
                                            );
                                        }
                                        None => {
                                            ui.label(
                                                RichText::new(f.tr.t("team-root-missing"))
                                                    .size(11.5)
                                                    .color(p.warning),
                                            );
                                        }
                                    }
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if design::button_small(
                                            ui,
                                            p,
                                            &f.tr.t("team-locate-root"),
                                            ButtonVariant::Secondary,
                                        )
                                        .clicked()
                                        {
                                            out.actions.push(Action::PickCaptureOneFolderMapping { index });
                                        }
                                    });
                                });
                            });
                        }
                    });
            }

            if s.imported_items > 0 || s.imported_recipes > 0 {
                ui.add_space(8.0);
                ui.label(
                    RichText::new(format!(
                        "{} items matched · {}: {}",
                        s.imported_items,
                        f.tr.t("capture-one-applied"),
                        s.imported_recipes
                    ))
                    .size(12.0)
                    .color(p.accent),
                );
            }

            if let Some(status) = &s.status {
                ui.add_space(6.0);
                ui.label(RichText::new(status).size(11.5).color(p.secondary));
            }

            ui.add_space(12.0);
            let any_opt = s.import_ratings || s.import_labels || s.import_albums || s.import_keywords;
            let can_run = s.catalog_path.is_some() && any_opt;
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = Space::SM;
                if design::button_primary_enabled(ui, p, &f.tr.t("capture-one-run"), can_run).clicked() {
                    run_c1 = true;
                }
                if design::button_secondary(ui, p, &f.tr.t("export-cancel")).clicked() {
                    cancel_clicked = true;
                }
            });
        },
    );

    if outcome.dismissed || cancel_clicked {
        open = false;
    }
    let any_c1_opt = st.capture_one_sheet.import_ratings
        || st.capture_one_sheet.import_labels
        || st.capture_one_sheet.import_albums
        || st.capture_one_sheet.import_keywords;
    if open && st.capture_one_sheet.catalog_path.is_some() && any_c1_opt && enter_pressed_outside_multiline(ctx) {
        run_c1 = true;
    }

    if run_c1
        && let Some(catalog_path) = st.capture_one_sheet.catalog_path.clone()
    {
        let folder_mappings: Vec<(String, PathBuf)> = st
            .capture_one_sheet
            .folder_mappings
            .iter()
            .filter_map(|(c1, local)| local.as_ref().map(|p| (c1.clone(), p.clone())))
            .collect();
        out.actions.push(Action::RunCaptureOneImportWithOptions {
            catalog_path,
            import_ratings: st.capture_one_sheet.import_ratings,
            import_labels: st.capture_one_sheet.import_labels,
            import_albums: st.capture_one_sheet.import_albums,
            import_keywords: st.capture_one_sheet.import_keywords,
            folder_mappings,
        });
    }
    st.capture_one_sheet.open = open;
}

