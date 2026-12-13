//! Modal & sheet dialogs: `SmartAlbumEditorSheet`, Capture One–style
//! Multi-Recipe `ExportSheet` & floating Liquid Glass `ExportProgressPill`,
//! `ImportSheet`, `RelinkSheet`, `DuplicatesSheet`, `CaptureOneImportSheet`,
//! `ExportLutSheet` (`#LUMIXPHOTOSTYLE`), 3-tab `SettingsSheet` (`General`,
//! `Immich`, `Team`), and `ActivitySheet` (`⌥⌘0`).

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use egui::{
    Align, Align2, Color32, CornerRadius, FontFamily, FontId, Key, Layout, Margin, Modifiers, Order, Pos2, Rect,
    RichText, Sense, Stroke, StrokeKind, Ui, Vec2,
};
use mirume_core::catalog;
use mirume_core::smart_album::{
    ColorLabel, MatchKind, SmartAlbumField, SmartAlbumOperator, SmartAlbumPredicate, SmartAlbumRule, SmartAlbumValue,
    format_iso8601_utc, parse_iso8601_utc,
};
use mirume_develop::export_plan::{
    BorderUnit, BuiltInExportPreset, ExportColorSpace, ExportLocationBase, ExportMetadataPolicy, ExportPreset,
    ExportRecipeFormat, ExportScale, ExportTemplate, FolderTemplateProblem, GroupCheckState, OutputSharpening,
    ResampleKernel, TemplateValues,
};

use crate::i18n::Language;
use crate::icons::{self, Icon};
use crate::state::{Action, Frame, Output, Settings, SettingsTab, SurroundBg, WindowUi};
use crate::theme::{self, Palette, color_label_rgb, semibold};
use crate::widgets;

static PRESET_UID_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Renders every open modal sheet and floating progress pill for the window.
pub fn show_all_dialogs(ui: &mut egui::Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let ctx = ui.ctx();
    smart_album_editor_sheet(ctx, st, f, out);
    multi_recipe_export_sheet(ctx, st, f, out);
    export_progress_pill(ctx, st, f, out);
    import_sheet(ctx, st, f, out);
    relink_sheet(ctx, st, f, out);
    duplicates_sheet(ctx, st, f, out);
    capture_one_import_sheet(ctx, st, f, out);
    export_lut_sheet(ctx, st, f, out);
    settings_sheet(ctx, st, f, out);
    activity_sheet(ctx, st, f, out);
}

fn consume_escape(ctx: &egui::Context) -> bool {
    ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
}

fn enter_pressed_outside_multiline(ctx: &egui::Context) -> bool {
    ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter))
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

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
    if consume_escape(ctx) {
        open = false;
    }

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

    egui::Window::new(title)
        .id(egui::Id::unique("mirume-smart-album-editor"))
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .anchor(Align2::CENTER_CENTER, [0.0, -24.0])
        .default_size([560.0, 360.0])
        .show(ctx, |ui| {
            // Album name + All/Any match selector
            ui.horizontal(|ui| {
                ui.label(RichText::new("Name").color(p.secondary));
                ui.add(
                    egui::TextEdit::singleline(&mut st.smart_album_sheet.name)
                        .hint_text("e.g. 5-Star RAW Selects")
                        .desired_width(240.0),
                );
                ui.add_space(12.0);
                if let SmartAlbumPredicate::Group { match_kind, .. } = &mut st.smart_album_sheet.predicate {
                    ui.label(RichText::new("Match").color(p.secondary));
                    egui::ComboBox::from_id_salt("smart-album-match-kind")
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
                                        render_smart_value_editor(ui, p, idx, rule);

                                        // Trailing `-` / `+` row buttons
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            if ui.small_button("+").on_hover_text("Add rule").clicked() {
                                                add_after = Some(idx);
                                            }
                                            if ui
                                                .add_enabled(count > 1, egui::Button::new("-").small())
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
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let save_btn = egui::Button::new(
                    RichText::new("Save Smart Album")
                        .font(FontId::new(12.5, semibold()))
                        .color(p.on_accent),
                )
                .fill(p.accent);
                if ui.add_enabled(can_save, save_btn).clicked() {
                    save_requested = true;
                }
                if ui.button(f.tr.t("export-cancel")).clicked() {
                    cancel_clicked = true;
                }
            });
        });

    if cancel_clicked {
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

fn render_smart_value_editor(ui: &mut Ui, p: &Palette, idx: usize, rule: &mut SmartAlbumRule) {
    if matches!(rule.op, SmartAlbumOperator::IsEmpty | SmartAlbumOperator::IsNotEmpty) {
        rule.value = SmartAlbumValue::None;
        return;
    }

    match rule.field {
        SmartAlbumField::Rating => {
            let mut stars = match rule.value {
                SmartAlbumValue::Int(v) => v.clamp(0, 5) as u8,
                _ => 3,
            };
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for n in 1u8..=5 {
                    let filled = n <= stars;
                    let (r, resp) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::click());
                    icons::paint(
                        ui.painter(),
                        Rect::from_center_size(r.center(), Vec2::splat(13.0)),
                        if filled { Icon::StarFilled } else { Icon::StarOutline },
                        if filled { p.star_gold } else { p.tertiary },
                    );
                    if resp.clicked() {
                        stars = if stars == n { 0 } else { n };
                    }
                }
            });
            rule.value = SmartAlbumValue::Int(i64::from(stars));
        }
        SmartAlbumField::ColorLabel => {
            let mut cur = match &rule.value {
                SmartAlbumValue::Text(s) => s.clone(),
                _ => "Red".to_owned(),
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
            });
            rule.value = SmartAlbumValue::Text(cur);
        }
        SmartAlbumField::MediaKind => {
            let mut cur = match &rule.value {
                SmartAlbumValue::Text(s) => s.clone(),
                _ => "raw".to_owned(),
            };
            egui::ComboBox::from_id_salt(("sa-media-kind", idx))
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
                if ui
                    .add(egui::TextEdit::singleline(&mut text).hint_text("YYYY-MM-DD").desired_width(110.0))
                    .changed()
                {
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
            ui.add(egui::TextEdit::singleline(&mut text).desired_width(150.0));
            rule.value = SmartAlbumValue::Text(text);
        }
    }
}

// ============================================================================
// 2. Capture One–Style Multi-Recipe ExportSheet + ExportProgressPill
// ============================================================================

/// Capture One–style Multi-Recipe Export Sheet (`st.multi_export_sheet`).
pub fn multi_recipe_export_sheet(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    if !st.multi_export_sheet.open {
        return;
    }

    let p = f.palette;
    let mut open = st.multi_export_sheet.open;
    let mut cancel_clicked = false;
    let mut run_export = false;
    if consume_escape(ctx) {
        open = false;
    }

    let sheet = &mut st.multi_export_sheet;
    if sheet.library.presets.is_empty() {
        sheet.library = mirume_develop::export_plan::ExportPresetLibrary::seeded();
    }
    if sheet.selected_preset_idx >= sheet.library.presets.len() {
        sheet.selected_preset_idx = 0;
    }

    let checked_count = sheet.library.checked_presets().len();
    let total_outputs = checked_count * sheet.batch_count.max(1);

    egui::Window::new("Export Recipes")
        .id(egui::Id::unique("mirume-multi-recipe-export-sheet"))
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .anchor(Align2::CENTER_CENTER, [0.0, -16.0])
        .default_size([720.0, 500.0])
        .show(ctx, |ui| {
            ui.columns(2, |cols| {
                // ── Left column: Preset Groups (tri-state) & Presets checklist ──
                let left = &mut cols[0];
                left.label(RichText::new("Export Presets & Groups").font(FontId::new(13.0, semibold())).color(p.text));
                left.add_space(6.0);

                egui::ScrollArea::vertical()
                    .id_salt("multi-export-preset-list")
                    .max_height(355.0)
                    .show(left, |ui| {
                        // Preset Groups with tri-state checkboxes
                        if !sheet.library.groups.is_empty() {
                            ui.label(RichText::new("Groups").size(11.0).color(p.secondary));
                            let group_ids: Vec<_> = sheet.library.groups.iter().map(|g| (g.id, g.name.clone(), g.members.len())).collect();
                            for (gid, gname, member_n) in group_ids {
                                let state = sheet.library.check_state_of_group(gid);
                                ui.horizontal(|ui| {
                                    let tri = tri_state_checkbox(ui, p, state);
                                    if tri.clicked() {
                                        sheet.library.toggle_group(gid);
                                    }
                                    ui.label(RichText::new(gname).font(FontId::new(12.0, semibold())).color(p.text));
                                    ui.label(RichText::new(format!("({member_n})")).size(11.0).color(p.tertiary));
                                });
                            }
                            ui.add_space(6.0);
                            ui.separator();
                            ui.add_space(4.0);
                        }

                        // Individual presets checklist
                        ui.label(RichText::new("Presets").size(11.0).color(p.secondary));
                        let preset_rows: Vec<_> = sheet
                            .library
                            .presets
                            .iter()
                            .enumerate()
                            .map(|(i, pr)| (i, pr.id, pr.name.clone(), pr.format.extension().to_ascii_uppercase()))
                            .collect();
                        for (idx, id, name, ext) in preset_rows {
                            let mut checked = sheet.library.checked.contains(&id);
                            let selected = sheet.selected_preset_idx == idx;
                            ui.horizontal(|ui| {
                                if ui.checkbox(&mut checked, "").changed() {
                                    sheet.library.set_checked(id, checked);
                                }
                                let resp = ui.selectable_label(selected, format!("{name}  [{ext}]"));
                                if resp.clicked() {
                                    sheet.selected_preset_idx = idx;
                                }
                            });
                        }
                    });

                left.add_space(6.0);
                left.horizontal(|ui| {
                    if ui.small_button("+ Preset").clicked()
                        && let Some(new_preset) = build_custom_preset(sheet.library.presets.len() + 1)
                    {
                        let id = sheet.library.add_preset(new_preset);
                        sheet.library.set_checked(id, true);
                        sheet.selected_preset_idx = sheet.library.presets.len().saturating_sub(1);
                    }
                    ui.add(
                        egui::TextEdit::singleline(&mut sheet.new_group_name)
                            .hint_text("Group name")
                            .desired_width(110.0),
                    );
                    if ui.small_button("+ Group").clicked() {
                        let name = if sheet.new_group_name.trim().is_empty() {
                            format!("Group {}", sheet.library.groups.len() + 1)
                        } else {
                            sheet.new_group_name.trim().to_owned()
                        };
                        let members: Vec<_> = sheet.library.checked.iter().copied().collect();
                        sheet.library.add_group(name, members);
                        sheet.new_group_name.clear();
                    }
                    if ui.small_button("Restore").on_hover_text("Restore built-in presets").clicked() {
                        sheet.library.restore_built_ins();
                    }
                });

                // ── Right column: Selected Preset Inspector ──
                let right = &mut cols[1];
                let sample_filename = sheet.sample_filename.clone();
                if let Some(preset) = sheet.library.presets.get_mut(sheet.selected_preset_idx) {
                    right.label(RichText::new("Recipe Inspector").font(FontId::new(13.0, semibold())).color(p.text));
                    right.add_space(6.0);

                    egui::ScrollArea::vertical()
                        .id_salt("multi-export-inspector")
                        .max_height(380.0)
                        .show(right, |ui| {
                            render_export_preset_inspector(ui, p, preset, &sample_filename);
                        });
                }
            });

            if let Some(status) = &sheet.status {
                ui.add_space(4.0);
                ui.label(RichText::new(status).size(11.5).color(p.secondary));
            }

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(6.0);

            ui.horizontal(|ui| {
                if ui.button("Save Presets").clicked() {
                    out.actions.push(Action::SaveExportPresetLibrary(sheet.library.clone()));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let btn_label = if total_outputs == 1 {
                        "Export 1 File".to_owned()
                    } else {
                        format!("Export {total_outputs} Files")
                    };
                    let export_btn = egui::Button::new(
                        RichText::new(btn_label)
                            .font(FontId::new(12.5, semibold()))
                            .color(p.on_accent),
                    )
                    .fill(p.accent);
                    if ui.add_enabled(total_outputs > 0 && !sheet.running, export_btn).clicked() {
                        run_export = true;
                    }
                    if ui.button(f.tr.t("export-cancel")).clicked() {
                        cancel_clicked = true;
                    }
                });
            });
        });

    if cancel_clicked {
        open = false;
    }
    if run_export {
        out.actions.push(Action::RunMultiRecipeExport(st.multi_export_sheet.library.clone()));
        open = false;
    }
    st.multi_export_sheet.open = open;
}

fn tri_state_checkbox(ui: &mut Ui, p: &Palette, state: GroupCheckState) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let radius = CornerRadius::same(4);
        let fill = match state {
            GroupCheckState::None => Color32::TRANSPARENT,
            GroupCheckState::Some | GroupCheckState::All => p.accent,
        };
        if fill.a() > 0 {
            ui.painter().rect_filled(rect, radius, fill);
        } else {
            ui.painter()
                .rect_stroke(rect, radius, Stroke::new(1.0, p.secondary), StrokeKind::Inside);
        }
        match state {
            GroupCheckState::All => {
                icons::paint(
                    ui.painter(),
                    Rect::from_center_size(rect.center(), Vec2::splat(10.0)),
                    Icon::Check,
                    Color32::WHITE,
                );
            }
            GroupCheckState::Some => {
                ui.painter().line_segment(
                    [Pos2::new(rect.left() + 4.0, rect.center().y), Pos2::new(rect.right() - 4.0, rect.center().y)],
                    Stroke::new(1.8, Color32::WHITE),
                );
            }
            GroupCheckState::None => {}
        }
    }
    resp
}

fn build_custom_preset(n: usize) -> Option<ExportPreset> {
    let mut base = BuiltInExportPreset::JpegFullSize.preset();
    base.name = format!("Custom Recipe {n}");
    base.file_tag = format!("custom-{n}");
    base.built_in = None;
    let seq = PRESET_UID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut val = serde_json::to_value(&base).ok()?;
    if let Some(obj) = val.as_object_mut() {
        let uid = format!("a1b2c3d4-e5f6-4a7b-8c9d-{seq:012x}");
        obj.insert("id".to_owned(), serde_json::Value::String(uid));
    }
    serde_json::from_value(val).ok()
}

fn render_export_preset_inspector(ui: &mut Ui, p: &Palette, preset: &mut ExportPreset, sample_filename: &str) {
    egui::Grid::new("export-preset-inspector-grid")
        .num_columns(2)
        .spacing([12.0, 8.0])
        .show(ui, |ui| {
            // Name & file tag
            ui.label(RichText::new("Name").color(p.secondary));
            ui.add(egui::TextEdit::singleline(&mut preset.name).desired_width(210.0));
            ui.end_row();

            ui.label(RichText::new("File Tag").color(p.secondary));
            ui.add(egui::TextEdit::singleline(&mut preset.file_tag).desired_width(140.0));
            ui.end_row();

            // Format (all 8 variants incl. Heic8/Heic10/Heic10Hdr)
            ui.label(RichText::new("Format").color(p.secondary));
            let fmt_idx = format_variant_idx(preset.format);
            let mut next_idx = fmt_idx;
            egui::ComboBox::from_id_salt("exp-fmt")
                .width(190.0)
                .selected_text(format_label(preset.format))
                .show_ui(ui, |ui| {
                    for (idx, lbl) in [
                        (0usize, "JPEG (8-bit)"),
                        (1, "HEIC (8-bit)"),
                        (2, "HEIC (10-bit)"),
                        (3, "HEIC (10-bit HDR)"),
                        (4, "PNG (8-bit)"),
                        (5, "PNG (16-bit)"),
                        (6, "TIFF (8-bit)"),
                        (7, "TIFF (16-bit)"),
                    ] {
                        ui.selectable_value(&mut next_idx, idx, lbl);
                    }
                });
            if next_idx != fmt_idx {
                let q = format_quality(preset.format).unwrap_or(90);
                preset.format = match next_idx {
                    0 => ExportRecipeFormat::Jpeg { quality: q },
                    1 => ExportRecipeFormat::Heic8 { quality: q },
                    2 => ExportRecipeFormat::Heic10 { quality: q },
                    3 => ExportRecipeFormat::Heic10Hdr { quality: q },
                    4 => ExportRecipeFormat::Png8,
                    5 => ExportRecipeFormat::Png16,
                    6 => ExportRecipeFormat::Tiff8,
                    _ => ExportRecipeFormat::Tiff16,
                };
            }
            ui.end_row();

            if let Some(mut q) = format_quality(preset.format) {
                ui.label(RichText::new("Quality").color(p.secondary));
                if ui.add(egui::Slider::new(&mut q, 50..=100).suffix("%")).changed() {
                    preset.format = match preset.format {
                        ExportRecipeFormat::Jpeg { .. } => ExportRecipeFormat::Jpeg { quality: q },
                        ExportRecipeFormat::Heic8 { .. } => ExportRecipeFormat::Heic8 { quality: q },
                        ExportRecipeFormat::Heic10 { .. } => ExportRecipeFormat::Heic10 { quality: q },
                        ExportRecipeFormat::Heic10Hdr { .. } => ExportRecipeFormat::Heic10Hdr { quality: q },
                        other => other,
                    };
                }
                ui.end_row();
            }

            // Color Space
            ui.label(RichText::new("Color Space").color(p.secondary));
            egui::ComboBox::from_id_salt("exp-cs")
                .width(190.0)
                .selected_text(color_space_label(preset.color_space))
                .show_ui(ui, |ui| {
                    for cs in [
                        ExportColorSpace::Srgb,
                        ExportColorSpace::DisplayP3,
                        ExportColorSpace::AdobeRgb1998,
                        ExportColorSpace::Rec2020Linear,
                    ] {
                        ui.selectable_value(&mut preset.color_space, cs, color_space_label(cs));
                    }
                });
            ui.end_row();

            // Scale + never_enlarge + ResampleKernel
            ui.label(RichText::new("Scale").color(p.secondary));
            ui.vertical(|ui| {
                let scale_idx = scale_variant_idx(preset.scale);
                let mut next_scale = scale_idx;
                egui::ComboBox::from_id_salt("exp-scale")
                    .width(190.0)
                    .selected_text(scale_label(preset.scale))
                    .show_ui(ui, |ui| {
                        for (idx, lbl) in [
                            (0usize, "Original Size"),
                            (1, "Long Edge (px)"),
                            (2, "Short Edge (px)"),
                            (3, "Width (px)"),
                            (4, "Height (px)"),
                            (5, "Fit Dimensions (px)"),
                            (6, "Percentage (%)"),
                        ] {
                            ui.selectable_value(&mut next_scale, idx, lbl);
                        }
                    });
                if next_scale != scale_idx {
                    preset.scale = match next_scale {
                        0 => ExportScale::Original,
                        1 => ExportScale::LongEdge(2048),
                        2 => ExportScale::ShortEdge(1080),
                        3 => ExportScale::Width(2048),
                        4 => ExportScale::Height(1365),
                        5 => ExportScale::Dimensions { width: 2048, height: 2048 },
                        _ => ExportScale::Percentage(50.0),
                    };
                }
                match &mut preset.scale {
                    ExportScale::Original => {}
                    ExportScale::LongEdge(px)
                    | ExportScale::ShortEdge(px)
                    | ExportScale::Width(px)
                    | ExportScale::Height(px) => {
                        ui.add(egui::DragValue::new(px).range(64..=16_384).suffix(" px"));
                    }
                    ExportScale::Dimensions { width, height } => {
                        ui.horizontal(|ui| {
                            ui.add(egui::DragValue::new(width).range(64..=16_384).suffix(" w"));
                            ui.label("×");
                            ui.add(egui::DragValue::new(height).range(64..=16_384).suffix(" h"));
                        });
                    }
                    ExportScale::Percentage(pct) => {
                        ui.add(egui::Slider::new(pct, 10.0..=200.0).suffix("%"));
                    }
                }
                ui.checkbox(&mut preset.never_enlarge, "Never enlarge");
                ui.horizontal(|ui| {
                    ui.radio_value(&mut preset.kernel, ResampleKernel::Lanczos3, "Lanczos-3");
                    ui.radio_value(&mut preset.kernel, ResampleKernel::CatmullRom, "Catmull-Rom");
                });
            });
            ui.end_row();

            // Output Sharpening
            ui.label(RichText::new("Sharpening").color(p.secondary));
            egui::ComboBox::from_id_salt("exp-sharp")
                .width(190.0)
                .selected_text(sharpening_label(preset.sharpening))
                .show_ui(ui, |ui| {
                    for sh in [
                        OutputSharpening::None,
                        OutputSharpening::Screen,
                        OutputSharpening::MattePrint,
                        OutputSharpening::GlossyPrint,
                    ] {
                        ui.selectable_value(&mut preset.sharpening, sh, sharpening_label(sh));
                    }
                });
            ui.end_row();

            // Border
            ui.label(RichText::new("Border").color(p.secondary));
            ui.vertical(|ui| {
                ui.checkbox(&mut preset.border.enabled, "Add gallery border");
                if preset.border.enabled {
                    ui.horizontal(|ui| {
                        let range = match preset.border.unit {
                            BorderUnit::PercentLongEdge => 0.5..=25.0,
                            BorderUnit::Pixels => 1.0..=500.0,
                        };
                        ui.add(egui::DragValue::new(&mut preset.border.thickness_percent_or_px).range(range).speed(0.5));
                        ui.radio_value(&mut preset.border.unit, BorderUnit::PercentLongEdge, "%");
                        ui.radio_value(&mut preset.border.unit, BorderUnit::Pixels, "px");
                        if ui.small_button("White").clicked() {
                            preset.border.color_srgb = [255, 255, 255];
                        }
                        if ui.small_button("Black").clicked() {
                            preset.border.color_srgb = [0, 0, 0];
                        }
                    });
                }
            });
            ui.end_row();

            // Metadata Policy
            ui.label(RichText::new("Metadata").color(p.secondary));
            egui::ComboBox::from_id_salt("exp-meta")
                .width(190.0)
                .selected_text(metadata_label(preset.metadata))
                .show_ui(ui, |ui| {
                    for m in [
                        ExportMetadataPolicy::All,
                        ExportMetadataPolicy::StripGps,
                        ExportMetadataPolicy::CopyrightAndCameraOnly,
                        ExportMetadataPolicy::None,
                    ] {
                        ui.selectable_value(&mut preset.metadata, m, metadata_label(m));
                    }
                });
            ui.end_row();

            // Token naming_template + live sample preview
            ui.label(RichText::new("Naming").color(p.secondary));
            ui.vertical(|ui| {
                ui.add(egui::TextEdit::singleline(&mut preset.naming_template).desired_width(210.0));
                let stem = std::path::Path::new(sample_filename)
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "DSC00042".to_owned());
                let vals = TemplateValues {
                    filename: stem,
                    capture_date: Some((2026, 12, 13)),
                    today: Some((2026, 12, 13)),
                    camera: Some("X-T5".to_owned()),
                    rating: Some(5),
                    counter: 1,
                    preset: preset.file_tag.clone(),
                    copy_suffix: String::new(),
                };
                let preview = format!(
                    "{}.{}",
                    ExportTemplate::expand_name(&preset.naming_template, &vals),
                    preset.format.extension()
                );
                ui.label(
                    RichText::new(format!("Preview: {preview}"))
                        .font(FontId::new(11.0, FontFamily::Monospace))
                        .color(p.accent),
                );
            });
            ui.end_row();

            // Location + Subfolder template
            ui.label(RichText::new("Location").color(p.secondary));
            ui.vertical(|ui| {
                let loc_idx = match preset.location.base {
                    ExportLocationBase::ChosenWhenExporting => 0usize,
                    ExportLocationBase::NextToOriginal => 1,
                    ExportLocationBase::Folder { .. } => 2,
                };
                let mut next_loc = loc_idx;
                egui::ComboBox::from_id_salt("exp-loc")
                    .width(190.0)
                    .selected_text(match loc_idx {
                        0 => "Choose When Exporting",
                        1 => "Next to Original",
                        _ => "Fixed Folder",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut next_loc, 0, "Choose When Exporting");
                        ui.selectable_value(&mut next_loc, 1, "Next to Original");
                        ui.selectable_value(&mut next_loc, 2, "Fixed Folder");
                    });
                if next_loc != loc_idx {
                    preset.location.base = match next_loc {
                        0 => ExportLocationBase::ChosenWhenExporting,
                        1 => ExportLocationBase::NextToOriginal,
                        _ => ExportLocationBase::Folder { path: String::new() },
                    };
                }
                if let ExportLocationBase::Folder { path } = &mut preset.location.base {
                    ui.add(egui::TextEdit::singleline(path).hint_text("/path/to/export").desired_width(210.0));
                }
                ui.add(
                    egui::TextEdit::singleline(&mut preset.location.subfolder)
                        .hint_text("Subfolder template (e.g. {preset})")
                        .desired_width(210.0),
                );
                if let Some(prob) = ExportTemplate::validate_folder_template(&preset.location.subfolder) {
                    let msg = match prob {
                        FolderTemplateProblem::Absolute => "Subfolder must be relative",
                        FolderTemplateProblem::RelativeStep => "Subfolder cannot contain '.' or '..'",
                        FolderTemplateProblem::EmptyPart => "Subfolder contains empty path segment",
                    };
                    ui.label(RichText::new(msg).size(10.5).color(p.danger));
                }
            });
            ui.end_row();
        });
}

/// Floating bottom-left Liquid Glass `ExportProgressPill` shown while a
/// multi-recipe export is running (`st.multi_export_sheet.running`).
pub fn export_progress_pill(ctx: &egui::Context, st: &WindowUi, f: &Frame<'_>, out: &mut Output) {
    if !st.multi_export_sheet.running {
        return;
    }

    let p = f.palette;
    let content_rect = ctx.content_rect();
    let anchor = Pos2::new(content_rect.min.x + 14.0, (content_rect.max.y - 16.0).max(content_rect.min.y + 44.0));

    egui::Area::new(egui::Id::unique("mirume-export-progress-pill"))
        .order(Order::Foreground)
        .pivot(Align2::LEFT_BOTTOM)
        .fixed_pos(anchor)
        .show(ctx, |ui| {
            let total = st.multi_export_sheet.total_files.max(1);
            let done = st.multi_export_sheet.completed_files.min(total);
            let frac = done as f32 / total as f32;
            let pill_size = Vec2::new(224.0, 32.0);
            let (rect, _) = ui.allocate_exact_size(pill_size, Sense::hover());
            theme::emit_glass_pill(ui, out, rect, !p.dark, 0.0, 0.0, 1.0);

            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(rect.shrink2(Vec2::new(10.0, 4.0)))
                    .layout(Layout::left_to_right(Align::Center)),
                |ui| {
                    ui.add(egui::Spinner::new().size(12.0).color(p.accent));
                    ui.label(
                        RichText::new(format!("Exporting {done} / {total}"))
                            .size(11.5)
                            .color(p.text),
                    );
                    ui.add(egui::ProgressBar::new(frac).desired_width(64.0).desired_height(6.0));
                },
            );
        });
}

fn format_variant_idx(f: ExportRecipeFormat) -> usize {
    match f {
        ExportRecipeFormat::Jpeg { .. } => 0,
        ExportRecipeFormat::Heic8 { .. } => 1,
        ExportRecipeFormat::Heic10 { .. } => 2,
        ExportRecipeFormat::Heic10Hdr { .. } => 3,
        ExportRecipeFormat::Png8 => 4,
        ExportRecipeFormat::Png16 => 5,
        ExportRecipeFormat::Tiff8 => 6,
        ExportRecipeFormat::Tiff16 => 7,
    }
}

fn format_quality(f: ExportRecipeFormat) -> Option<u8> {
    match f {
        ExportRecipeFormat::Jpeg { quality }
        | ExportRecipeFormat::Heic8 { quality }
        | ExportRecipeFormat::Heic10 { quality }
        | ExportRecipeFormat::Heic10Hdr { quality } => Some(quality),
        _ => None,
    }
}

fn format_label(f: ExportRecipeFormat) -> &'static str {
    match f {
        ExportRecipeFormat::Jpeg { .. } => "JPEG (8-bit)",
        ExportRecipeFormat::Heic8 { .. } => "HEIC (8-bit)",
        ExportRecipeFormat::Heic10 { .. } => "HEIC (10-bit)",
        ExportRecipeFormat::Heic10Hdr { .. } => "HEIC (10-bit HDR)",
        ExportRecipeFormat::Png8 => "PNG (8-bit)",
        ExportRecipeFormat::Png16 => "PNG (16-bit)",
        ExportRecipeFormat::Tiff8 => "TIFF (8-bit)",
        ExportRecipeFormat::Tiff16 => "TIFF (16-bit)",
    }
}

fn color_space_label(cs: ExportColorSpace) -> &'static str {
    match cs {
        ExportColorSpace::Srgb => "sRGB",
        ExportColorSpace::DisplayP3 => "Display P3",
        ExportColorSpace::AdobeRgb1998 => "Adobe RGB (1998)",
        ExportColorSpace::Rec2020Linear => "Rec.2020 Linear (HDR)",
    }
}

fn scale_variant_idx(s: ExportScale) -> usize {
    match s {
        ExportScale::Original => 0,
        ExportScale::LongEdge(_) => 1,
        ExportScale::ShortEdge(_) => 2,
        ExportScale::Width(_) => 3,
        ExportScale::Height(_) => 4,
        ExportScale::Dimensions { .. } => 5,
        ExportScale::Percentage(_) => 6,
    }
}

fn scale_label(s: ExportScale) -> &'static str {
    match s {
        ExportScale::Original => "Original Size",
        ExportScale::LongEdge(_) => "Long Edge (px)",
        ExportScale::ShortEdge(_) => "Short Edge (px)",
        ExportScale::Width(_) => "Width (px)",
        ExportScale::Height(_) => "Height (px)",
        ExportScale::Dimensions { .. } => "Fit Dimensions (px)",
        ExportScale::Percentage(_) => "Percentage (%)",
    }
}

fn sharpening_label(s: OutputSharpening) -> &'static str {
    match s {
        OutputSharpening::None => "None",
        OutputSharpening::Screen => "Screen",
        OutputSharpening::MattePrint => "Matte Print",
        OutputSharpening::GlossyPrint => "Glossy Print",
    }
}

fn metadata_label(m: ExportMetadataPolicy) -> &'static str {
    match m {
        ExportMetadataPolicy::All => "Keep All Metadata",
        ExportMetadataPolicy::StripGps => "Strip GPS Location",
        ExportMetadataPolicy::CopyrightAndCameraOnly => "Copyright & Camera Only",
        ExportMetadataPolicy::None => "Strip All Metadata",
    }
}

// ============================================================================
// 3. ImportSheet
// ============================================================================

/// Card / Folder Import sheet with `{YYYY}/{YYYY}-{MM}-{DD}` subfolder preview,
/// companion grouping, auto-eject, and verified SHA-256 progress bar.
pub fn import_sheet(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    if !st.import_sheet.open {
        return;
    }

    let p = f.palette;
    let mut open = st.import_sheet.open;
    let mut cancel_clicked = false;
    let mut run_import = false;
    if consume_escape(ctx) {
        open = false;
    }

    let s = &mut st.import_sheet;
    egui::Window::new("Import Media")
        .id(egui::Id::unique("mirume-import-sheet"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, -24.0])
        .fixed_size([480.0, 0.0])
        .show(ctx, |ui| {
            egui::Grid::new("import-sheet-grid").num_columns(2).spacing([14.0, 10.0]).show(ui, |ui| {
                ui.label(RichText::new("Source").color(p.secondary));
                ui.horizontal(|ui| {
                    let src_text = s
                        .source
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "No card or folder selected".to_owned());
                    ui.label(RichText::new(src_text).size(12.0).color(p.text));
                    if ui.button("Choose…").clicked() {
                        out.actions.push(Action::PickImportSource);
                    }
                });
                ui.end_row();

                ui.label(RichText::new("Destination").color(p.secondary));
                ui.horizontal(|ui| {
                    let dst_text = s
                        .destination
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "Choose destination folder…".to_owned());
                    ui.label(RichText::new(dst_text).size(12.0).color(p.text));
                    if ui.button("Choose…").clicked() {
                        out.actions.push(Action::PickImportDestination);
                    }
                });
                ui.end_row();

                ui.label(RichText::new("Subfolder").color(p.secondary));
                ui.vertical(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut s.subfolder_template).desired_width(260.0));
                    let preview = s
                        .subfolder_template
                        .replace("{YYYY}", "2026")
                        .replace("{MM}", "12")
                        .replace("{DD}", "13");
                    ui.label(
                        RichText::new(format!("Preview: {preview}/DSC00042.ARW"))
                            .font(FontId::new(11.0, FontFamily::Monospace))
                            .color(p.accent),
                    );
                });
                ui.end_row();

                ui.label("");
                ui.vertical(|ui| {
                    ui.checkbox(&mut s.copy_companions, "Group RAW+JPEG+XMP companions");
                    ui.checkbox(&mut s.eject_after, "Eject card when finished");
                });
                ui.end_row();
            });

            if s.discovered_count > 0 || s.running {
                ui.add_space(8.0);
                let total = s.discovered_count.max(1);
                let frac = (s.completed as f32 / total as f32).clamp(0.0, 1.0);
                let bar_text = if s.running {
                    format!("Verifying SHA-256: {} / {}", s.completed, s.discovered_count)
                } else {
                    format!("{} files discovered", s.discovered_count)
                };
                ui.add(egui::ProgressBar::new(frac).text(bar_text));
            }

            if let Some(status) = &s.status {
                ui.add_space(6.0);
                ui.label(RichText::new(status).size(11.5).color(p.secondary));
            }

            ui.add_space(12.0);
            let can_run = s.source.is_some() && s.destination.is_some() && !s.running;
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let btn = egui::Button::new(
                    RichText::new("Import")
                        .font(FontId::new(12.5, semibold()))
                        .color(p.on_accent),
                )
                .fill(p.accent);
                if ui.add_enabled(can_run, btn).clicked() {
                    run_import = true;
                }
                if ui.button(f.tr.t("export-cancel")).clicked() {
                    cancel_clicked = true;
                }
            });
        });

    if cancel_clicked {
        open = false;
    }
    if open && st.import_sheet.source.is_some() && st.import_sheet.destination.is_some() && !st.import_sheet.running && enter_pressed_outside_multiline(ctx) {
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
    if consume_escape(ctx) {
        open = false;
    }

    let s = &mut st.relink_sheet;
    egui::Window::new("Locate Missing Files")
        .id(egui::Id::unique("mirume-relink-sheet"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, -24.0])
        .fixed_size([440.0, 0.0])
        .show(ctx, |ui| {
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
                    if ui.button("Choose Search Folder…").clicked() {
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
                let btn = egui::Button::new(
                    RichText::new("Relink Files")
                        .font(FontId::new(12.5, semibold()))
                        .color(p.on_accent),
                )
                .fill(p.accent);
                if ui.add_enabled(can_run, btn).clicked() {
                    run_relink = true;
                }
                if ui.button(f.tr.t("export-cancel")).clicked() {
                    cancel_clicked = true;
                }
            });
        });

    if cancel_clicked {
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
    if consume_escape(ctx) {
        open = false;
    }

    let s = &mut st.duplicates_sheet;
    egui::Window::new("Duplicate Files")
        .id(egui::Id::unique("mirume-duplicates-sheet"))
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .anchor(Align2::CENTER_CENTER, [0.0, -20.0])
        .default_size([540.0, 380.0])
        .show(ctx, |ui| {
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
                    if ui.add_enabled(!s.scanning, egui::Button::new("Scan Library")).clicked() {
                        out.actions.push(Action::ScanDuplicates);
                    }
                });
            });

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(6.0);

            egui::ScrollArea::vertical()
                .id_salt("duplicates-groups-scroll")
                .max_height(240.0)
                .show(ui, |ui| {
                    if s.groups.is_empty() && !s.scanning {
                        ui.label(RichText::new("No exact SHA-256 duplicates detected.").color(p.secondary));
                    }
                    for group in &s.groups {
                        let short_hash: String = group.hash_hex.chars().take(12).collect();
                        ui.label(
                            RichText::new(format!("SHA-256 {short_hash}…"))
                                .font(FontId::new(10.5, FontFamily::Monospace))
                                .color(p.tertiary),
                        );
                        for member in &group.members {
                            ui.horizontal(|ui| {
                                if member.keeper {
                                    ui.label(
                                        RichText::new("KEEPER")
                                            .font(FontId::new(9.5, semibold()))
                                            .color(Color32::from_rgb(0x30, 0xd1, 0x58)),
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
                        }
                        ui.add_space(6.0);
                    }
                });

            if let Some(status) = &s.status {
                ui.add_space(4.0);
                ui.label(RichText::new(status).size(11.5).color(p.secondary));
            }

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Files are moved safely to macOS Trash (recoverable).")
                        .size(11.0)
                        .color(p.secondary),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let count = s.selected_trash_keys.len();
                    let btn = egui::Button::new(
                        RichText::new(format!("Move Selected Duplicates to Trash ({count})"))
                            .font(FontId::new(12.0, semibold()))
                            .color(Color32::WHITE),
                    )
                    .fill(p.danger);
                    if ui.add_enabled(count > 0, btn).clicked() {
                        let keys: Vec<i64> = s.selected_trash_keys.iter().copied().collect();
                        out.actions.push(Action::TrashDuplicates(keys));
                    }
                    if ui.button(f.tr.t("export-cancel")).clicked() {
                        cancel_clicked = true;
                    }
                });
            });
        });

    if cancel_clicked {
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
    if consume_escape(ctx) {
        open = false;
    }

    let s = &mut st.capture_one_sheet;
    egui::Window::new("Import Capture One Catalog")
        .id(egui::Id::unique("mirume-capture-one-sheet"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, -24.0])
        .fixed_size([460.0, 0.0])
        .show(ctx, |ui| {
            ui.label(
                RichText::new(
                    "Non-destructively import ratings, color tags, albums, and develop recipes from a Capture One catalog (.cocatalogdb). Your original catalog is opened read-only.",
                )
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
                    if ui.button("Choose .cocatalogdb…").clicked() {
                        out.actions.push(Action::PickCaptureOneCatalog);
                    }
                });
            });

            if s.imported_items > 0 || s.imported_recipes > 0 {
                ui.add_space(8.0);
                ui.label(
                    RichText::new(format!(
                        "Imported {} items · {} develop recipes",
                        s.imported_items, s.imported_recipes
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
            let can_run = s.catalog_path.is_some();
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let btn = egui::Button::new(
                    RichText::new("Import Catalog")
                        .font(FontId::new(12.5, semibold()))
                        .color(p.on_accent),
                )
                .fill(p.accent);
                if ui.add_enabled(can_run, btn).clicked() {
                    run_c1 = true;
                }
                if ui.button(f.tr.t("export-cancel")).clicked() {
                    cancel_clicked = true;
                }
            });
        });

    if cancel_clicked {
        open = false;
    }
    if open && st.capture_one_sheet.catalog_path.is_some() && enter_pressed_outside_multiline(ctx) {
        run_c1 = true;
    }

    if run_c1
        && let Some(path) = st.capture_one_sheet.catalog_path.clone()
    {
        out.actions.push(Action::RunCaptureOneImport(path));
    }
    st.capture_one_sheet.open = open;
}

// ============================================================================
// 7. ExportLutSheet (`#LUMIXPHOTOSTYLE` 33³)
// ============================================================================

/// 3D `.cube` LUT & Panasonic Lumix Photo Style (`#LUMIXPHOTOSTYLE`) export sheet.
pub fn export_lut_sheet(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    if !st.export_lut_sheet.open {
        return;
    }

    let p = f.palette;
    let mut open = st.export_lut_sheet.open;
    let mut cancel_clicked = false;
    let mut run_lut = false;
    if consume_escape(ctx) {
        open = false;
    }

    let s = &mut st.export_lut_sheet;
    egui::Window::new("Export 3D LUT (.cube)")
        .id(egui::Id::unique("mirume-export-lut-sheet"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, -24.0])
        .fixed_size([440.0, 0.0])
        .show(ctx, |ui| {
            egui::Grid::new("export-lut-grid").num_columns(2).spacing([14.0, 10.0]).show(ui, |ui| {
                ui.label(RichText::new("Title").color(p.secondary));
                ui.add(egui::TextEdit::singleline(&mut s.title).desired_width(240.0));
                ui.end_row();

                ui.label(RichText::new("Cube Size").color(p.secondary));
                ui.horizontal(|ui| {
                    ui.add_enabled_ui(!s.lumix_photo_style, |ui| {
                        for size in [17u32, 33, 65] {
                            ui.radio_value(&mut s.cube_size, size, format!("{size}³"));
                        }
                    });
                });
                ui.end_row();

                ui.label("");
                if ui
                    .checkbox(&mut s.lumix_photo_style, "Panasonic Lumix Photo Style (#LUMIXPHOTOSTYLE, 33³)")
                    .changed()
                    && s.lumix_photo_style
                {
                    s.cube_size = 33;
                }
                ui.end_row();

                ui.label(RichText::new("Destination").color(p.secondary));
                ui.horizontal(|ui| {
                    let dst = s
                        .destination
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "Choose .cube path…".to_owned());
                    ui.label(RichText::new(dst).size(12.0).color(p.text));
                    if ui.button("Choose…").clicked() {
                        out.actions.push(Action::PickExportDestination);
                    }
                });
                ui.end_row();
            });

            if let Some(status) = &s.status {
                ui.add_space(6.0);
                ui.label(RichText::new(status).size(11.5).color(p.secondary));
            }

            ui.add_space(12.0);
            let can_run = s.destination.is_some() && !s.title.trim().is_empty();
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let btn = egui::Button::new(
                    RichText::new("Export .cube")
                        .font(FontId::new(12.5, semibold()))
                        .color(p.on_accent),
                )
                .fill(p.accent);
                if ui.add_enabled(can_run, btn).clicked() {
                    run_lut = true;
                }
                if ui.button(f.tr.t("export-cancel")).clicked() {
                    cancel_clicked = true;
                }
            });
        });

    if cancel_clicked {
        open = false;
    }
    if open
        && st.export_lut_sheet.destination.is_some()
        && !st.export_lut_sheet.title.trim().is_empty()
        && enter_pressed_outside_multiline(ctx)
    {
        run_lut = true;
    }

    if run_lut
        && let Some(destination) = st.export_lut_sheet.destination.clone()
    {
        out.actions.push(Action::RunExportLut {
            cube_size: if st.export_lut_sheet.lumix_photo_style { 33 } else { st.export_lut_sheet.cube_size },
            lumix_photo_style: st.export_lut_sheet.lumix_photo_style,
            title: st.export_lut_sheet.title.trim().to_owned(),
            destination,
        });
        open = false;
    }
    st.export_lut_sheet.open = open;
}

// ============================================================================
// 8. 3-Tab SettingsSheet (General, Immich, Team)
// ============================================================================

/// Full 3-tab Settings sheet (`General`, `Immich`, `Team`).
pub fn settings_sheet(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    if !st.settings_open {
        return;
    }

    let p = f.palette;
    let mut open = st.settings_open;
    if consume_escape(ctx) {
        open = false;
    }
    let mut s = f.settings;

    egui::Window::new(f.tr.t("settings-title"))
        .id(egui::Id::unique("mirume-settings-sheet"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, -24.0])
        .fixed_size([520.0, 0.0])
        .show(ctx, |ui| {
            let general_lbl = f.tr.t("settings-tab-general");
            let team_lbl = f.tr.t("settings-tab-team");
            ui.vertical_centered(|ui| {
                widgets::mode_pill(
                    ui,
                    p,
                    &mut st.settings_tab,
                    &[
                        (SettingsTab::General, Icon::Wrench, &general_lbl),
                        (SettingsTab::Immich, Icon::Cloud, "Immich"),
                        (SettingsTab::Team, Icon::FolderOpen, &team_lbl),
                    ],
                );
            });
            ui.add_space(10.0);
            ui.separator();
            ui.add_space(8.0);

            match st.settings_tab {
                SettingsTab::General => render_settings_general_tab(ui, p, &mut s, f, out),
                SettingsTab::Immich => render_settings_immich_tab(ui, p, st, out),
                SettingsTab::Team => render_settings_team_tab(ui, p, st, f, out),
            }
        });

    st.settings_open = open;
    if s != f.settings {
        out.actions.push(Action::Settings(s));
    }
}

fn render_settings_general_tab(ui: &mut Ui, p: &Palette, s: &mut Settings, f: &Frame<'_>, out: &mut Output) {
    egui::Grid::new("settings-general-sheet-grid")
        .num_columns(2)
        .spacing([16.0, 10.0])
        .show(ui, |ui| {
            // Language
            ui.label(f.tr.t("settings-language"));
            let label = |l: Option<Language>| match l {
                None => f.tr.t("settings-language-system"),
                Some(Language::English) => "English".to_owned(),
                Some(Language::German) => "Deutsch".to_owned(),
            };
            egui::ComboBox::from_id_salt("settings-sheet-lang")
                .selected_text(label(s.language))
                .show_ui(ui, |ui| {
                    for l in [None, Some(Language::English), Some(Language::German)] {
                        ui.selectable_value(&mut s.language, l, label(l));
                    }
                });
            ui.end_row();

            // 120 Hz / 60 Hz cap
            ui.label(f.tr.t("settings-frame-rate"));
            ui.horizontal(|ui| {
                ui.radio_value(&mut s.cap_60, false, f.tr.t("settings-frame-rate-display"));
                ui.radio_value(&mut s.cap_60, true, f.tr.t("settings-frame-rate-60"));
            });
            ui.end_row();

            // 5 Viewer Surround swatches (0, 51, 128, 204, 255)
            ui.label(f.tr.t("settings-viewer-bg"));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                for bg in SurroundBg::ALL {
                    let v = bg.srgb_u8();
                    let swatch = Color32::from_rgb(v, v, v);
                    let tip = match bg {
                        SurroundBg::Black => "Black (0)",
                        SurroundBg::Dark => "Dark (51)",
                        SurroundBg::MidGrey => "Mid Grey (128)",
                        SurroundBg::LightGrey => "Light Grey (204)",
                        SurroundBg::White => "White (255)",
                    };
                    let selected = s.default_surround_bg == bg;
                    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
                    if resp.clicked() {
                        s.default_surround_bg = bg;
                    }
                    if ui.is_rect_visible(rect) {
                        let c = rect.center();
                        if selected {
                            ui.painter().circle_stroke(c, 9.5, Stroke::new(2.0, p.accent));
                        }
                        ui.painter().circle_filled(c, 6.8, swatch);
                        let rim = if selected || resp.hovered() { p.text } else { p.secondary };
                        ui.painter().circle_stroke(c, 6.8, Stroke::new(1.0, rim));
                    }
                    let _ = resp.on_hover_text(tip);
                }
            });
            ui.end_row();

            // Liquid Glass & Sidebar Transparency + Rating Chime
            ui.label("Appearance");
            ui.vertical(|ui| {
                ui.checkbox(&mut s.liquid_glass_transparency, "Liquid Glass & Sidebar Transparency");
                ui.checkbox(&mut s.rating_chime, "Play subtle chime when rating");
            });
            ui.end_row();

            // 3 XMP Sidecar toggles
            ui.label("XMP Sidecars");
            ui.vertical(|ui| {
                ui.checkbox(&mut s.write_xmp_ratings, f.tr.t("settings-xmp-ratings"));
                ui.checkbox(&mut s.write_xmp_edits, "Write develop edits to .xmp sidecars");
                ui.checkbox(&mut s.read_foreign_xmp, "Detect foreign Lightroom XMP sidecars");
            });
            ui.end_row();

            // Thumbnail Cache
            ui.label(f.tr.t("settings-cache"));
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format_bytes(f.cache_bytes))
                        .font(FontId::new(12.0, FontFamily::Monospace))
                        .color(p.secondary),
                );
                if ui.button(f.tr.t("settings-cache-clear")).clicked() {
                    out.actions.push(Action::ClearThumbnailCache);
                }
            });
            ui.end_row();

            // Sparkle Auto-Updates
            ui.label(f.tr.t("settings-updates"));
            ui.vertical(|ui| {
                ui.label(RichText::new(f.app_version).color(p.secondary));
                ui.checkbox(&mut s.auto_check_updates, f.tr.t("settings-auto-check"));
                if f.updates_available {
                    if ui.button(f.tr.t("settings-check-now")).clicked() {
                        out.actions.push(Action::Command(catalog::APP_CHECK_UPDATES, Vec::new()));
                    }
                } else {
                    ui.label(RichText::new(f.tr.t("settings-updates-unavailable")).size(11.0).color(p.tertiary));
                }
            });
            ui.end_row();
        });

    ui.add_space(8.0);
    ui.separator();
    ui.add_space(4.0);
    ui.label(
        RichText::new("Bundled film emulation LUTs include spektrafilm profiles licensed under CC BY-SA 4.0.")
            .size(10.5)
            .color(p.tertiary),
    );
}

fn render_settings_immich_tab(ui: &mut Ui, p: &Palette, st: &mut WindowUi, out: &mut Output) {
    let im = &mut st.immich_settings;

    egui::Grid::new("settings-immich-grid").num_columns(2).spacing([14.0, 8.0]).show(ui, |ui| {
        ui.label(RichText::new("Server URL").color(p.secondary));
        ui.add(
            egui::TextEdit::singleline(&mut im.server_url)
                .hint_text("https://photos.example.com")
                .desired_width(300.0),
        );
        ui.end_row();

        ui.label(RichText::new("API Key").color(p.secondary));
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut im.api_key_draft)
                    .password(true)
                    .hint_text(if im.has_saved_key { "Saved in macOS Keychain" } else { "Paste Immich API key" })
                    .desired_width(220.0),
            );
            if im.has_saved_key {
                ui.label(RichText::new("Keychain").size(10.5).color(Color32::from_rgb(0x30, 0xd1, 0x58)));
            }
        });
        ui.end_row();

        ui.label(RichText::new("__edit Publisher").color(p.secondary));
        ui.vertical(|ui| {
            ui.checkbox(&mut im.publish_edits, "Publish edited renders into __edit/ subfolder");
            if let Some(root) = &im.edits_root {
                ui.label(RichText::new(root.display().to_string()).size(11.0).color(p.tertiary));
            }
        });
        ui.end_row();
    });

    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if ui.button("Save Immich Settings").clicked() {
            let key = (!im.api_key_draft.trim().is_empty()).then(|| im.api_key_draft.trim().to_owned());
            out.actions.push(Action::ImmichSaveConfig {
                server_url: im.server_url.trim().to_owned(),
                api_key: key,
                publish_edits: im.publish_edits,
                edits_root: im.edits_root.clone(),
                path_mappings: im.path_mappings.clone(),
            });
        }
        if ui.button("Test Connection").clicked() {
            out.actions.push(Action::ImmichTestConnection);
        }
        if ui.add_enabled(!im.syncing, egui::Button::new("Sync Now")).clicked() {
            out.actions.push(Action::ImmichSyncNow);
        }
        if im.connected {
            ui.label(
                RichText::new(format!("Connected · {} assets", im.asset_count))
                    .size(11.5)
                    .color(Color32::from_rgb(0x30, 0xd1, 0x58)),
            );
        }
    });

    ui.add_space(10.0);
    ui.separator();
    ui.add_space(6.0);

    // External Library Path Mappings table + "Find Mine" auto-mapper
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("External Library Path Mappings")
                .font(FontId::new(12.0, semibold()))
                .color(p.text),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.small_button("Find Mine").on_hover_text("Auto-match Immich external paths to local folders").clicked() {
                out.actions.push(Action::ImmichFindMyMappings);
            }
        });
    });

    let mut remove_idx = None;
    egui::ScrollArea::vertical()
        .id_salt("immich-mappings-scroll")
        .max_height(104.0)
        .show(ui, |ui| {
            for (idx, (remote, local)) in im.path_mappings.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(remote).desired_width(160.0));
                    ui.label("→");
                    let mut local_str = local.display().to_string();
                    if ui.add(egui::TextEdit::singleline(&mut local_str).desired_width(190.0)).changed() {
                        *local = PathBuf::from(local_str);
                    }
                    if ui.small_button("×").clicked() {
                        remove_idx = Some(idx);
                    }
                });
            }
        });
    if let Some(rm) = remove_idx {
        im.path_mappings.remove(rm);
    }

    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut im.new_remote_prefix)
                .hint_text("/mnt/nas/photos")
                .desired_width(210.0),
        );
        if ui.small_button("+ Add Mapping").clicked() && !im.new_remote_prefix.trim().is_empty() {
            let prefix = im.new_remote_prefix.trim().to_owned();
            im.path_mappings.push((prefix, PathBuf::new()));
            im.new_remote_prefix.clear();
        }
    });

    if let Some(status) = &im.status {
        ui.add_space(6.0);
        ui.label(RichText::new(status).size(11.5).color(p.secondary));
    }
}

fn render_settings_team_tab(ui: &mut Ui, p: &Palette, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let connected_status = f.team_status.filter(|t| t.connected);

    if let Some(ts) = connected_status {
        ui.horizontal(|ui| {
            let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
            ui.painter().circle_filled(dot_rect.center(), 4.2, Color32::from_rgb(0x30, 0xd1, 0x58));
            ui.label(
                RichText::new(format!("{} · {}", f.tr.t("team-connected"), ts.team_name))
                    .font(FontId::new(13.5, semibold()))
                    .color(p.text),
            );
        });
        ui.add_space(8.0);

        egui::Grid::new("settings-sheet-team-connected")
            .num_columns(2)
            .spacing([16.0, 8.0])
            .show(ui, |ui| {
                ui.label(RichText::new(f.tr.t("team-author")).color(p.secondary));
                ui.label(&ts.author);
                ui.end_row();

                if let Some(folder) = &ts.folder {
                    ui.label(RichText::new(f.tr.t("inspector-folder")).color(p.secondary));
                    ui.label(RichText::new(folder.display().to_string()).size(11.5).color(p.secondary));
                    ui.end_row();
                }

                ui.label(RichText::new(f.tr.t("team-pending")).color(p.secondary));
                ui.label(RichText::new(ts.pending_ops.to_string()).font(FontId::new(12.0, FontFamily::Monospace)));
                ui.end_row();

                ui.label(RichText::new(f.tr.t("sidebar-sources")).color(p.secondary));
                ui.label(RichText::new(ts.synced_roots.to_string()).font(FontId::new(12.0, FontFamily::Monospace)));
                ui.end_row();
            });

        if let Some(msg) = ts.last_message.as_deref()
            && !msg.is_empty()
        {
            ui.add_space(8.0);
            ui.label(RichText::new(msg).size(11.5).color(p.secondary));
        }

        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if ui.button(f.tr.t("team-sync")).clicked() {
                out.actions.push(Action::TeamSync);
            }
            if ui.button(f.tr.t("team-add-root")).clicked() {
                out.actions.push(Action::TeamAddRoot);
            }
            if ui.button("Force Read Again").clicked() {
                out.actions.push(Action::TeamForceReadAgain);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button(RichText::new(f.tr.t("team-leave")).color(p.danger)).clicked() {
                    out.actions.push(Action::TeamLeave);
                }
            });
        });
    } else {
        ui.horizontal(|ui| {
            let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
            ui.painter().circle_filled(dot_rect.center(), 4.2, p.tertiary);
            ui.label(
                RichText::new(f.tr.t("team-not-connected"))
                    .font(FontId::new(13.0, semibold()))
                    .color(p.secondary),
            );
        });
        ui.add_space(10.0);

        egui::Grid::new("settings-sheet-team-disconnected")
            .num_columns(2)
            .spacing([16.0, 10.0])
            .show(ui, |ui| {
                ui.label(f.tr.t("team-name"));
                ui.add(egui::TextEdit::singleline(&mut st.team_name_draft).desired_width(240.0));
                ui.end_row();

                ui.label(f.tr.t("team-author"));
                ui.add(egui::TextEdit::singleline(&mut st.team_author_draft).desired_width(240.0));
                ui.end_row();
            });

        if let Some(msg) = f.team_status.and_then(|t| t.last_message.as_deref())
            && !msg.is_empty()
        {
            ui.add_space(8.0);
            ui.label(RichText::new(msg).size(11.5).color(p.secondary));
        }

        ui.add_space(12.0);
        let has_name = !st.team_name_draft.trim().is_empty();
        let has_author = !st.team_author_draft.trim().is_empty();
        ui.horizontal(|ui| {
            if ui.add_enabled(has_name && has_author, egui::Button::new(f.tr.t("team-create"))).clicked() {
                out.actions.push(Action::TeamCreate {
                    name: st.team_name_draft.trim().to_owned(),
                    author: st.team_author_draft.trim().to_owned(),
                });
            }
            if ui.add_enabled(has_author, egui::Button::new(f.tr.t("team-join"))).clicked() {
                out.actions.push(Action::TeamJoin { author: st.team_author_draft.trim().to_owned() });
            }
        });
    }
}

// ============================================================================
// 9. ActivitySheet (`⌥⌘0`)
// ============================================================================

/// Live background tasks list (`st.activity_sheet`, `⌥⌘0`) with determinate /
/// indeterminate progress and per-task Cancel buttons (`Action::CancelActivity`).
pub fn activity_sheet(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    if !st.activity_sheet.open {
        return;
    }

    let p = f.palette;
    let mut open = st.activity_sheet.open;
    if consume_escape(ctx) {
        open = false;
    }

    egui::Window::new("Activity")
        .id(egui::Id::unique("mirume-activity-sheet"))
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .anchor(Align2::CENTER_CENTER, [0.0, -24.0])
        .default_size([440.0, 280.0])
        .show(ctx, |ui| {
            if st.activity_sheet.entries.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(40.0);
                    let (ic_r, _) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
                    icons::paint(ui.painter(), ic_r, Icon::Activity, p.tertiary);
                    ui.add_space(8.0);
                    ui.label(RichText::new("No active background tasks").color(p.secondary));
                });
                return;
            }

            egui::ScrollArea::vertical()
                .id_salt("activity-entries-scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for entry in &st.activity_sheet.entries {
                        egui::Frame::NONE
                            .fill(p.surface_elevated)
                            .stroke(Stroke::new(1.0, p.hairline))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Margin::symmetric(10, 8))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    if entry.finished {
                                        let (ic_r, _) = ui.allocate_exact_size(Vec2::splat(13.0), Sense::hover());
                                        icons::paint(ui.painter(), ic_r, Icon::Check, Color32::from_rgb(0x30, 0xd1, 0x58));
                                    } else if entry.fraction.is_none() {
                                        ui.add(egui::Spinner::new().size(12.0).color(p.accent));
                                    }
                                    ui.label(
                                        RichText::new(&entry.title)
                                            .font(FontId::new(12.5, semibold()))
                                            .color(p.text),
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if entry.cancellable && !entry.finished && ui.small_button("Cancel").clicked() {
                                            out.actions.push(Action::CancelActivity(entry.id));
                                        }
                                    });
                                });
                                if !entry.detail.is_empty() {
                                    ui.label(RichText::new(&entry.detail).size(11.0).color(p.secondary));
                                }
                                if let Some(frac) = entry.fraction {
                                    ui.add_space(4.0);
                                    ui.add(
                                        egui::ProgressBar::new(frac.clamp(0.0, 1.0))
                                            .desired_height(6.0)
                                            .show_percentage(),
                                    );
                                }
                            });
                        ui.add_space(6.0);
                    }
                });
        });

    st.activity_sheet.open = open;
}
