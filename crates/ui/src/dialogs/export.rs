use std::sync::atomic::{AtomicU64, Ordering};

use egui::{
    Align, Align2, Color32, CornerRadius, FontFamily, FontId, Layout, Order, Pos2, Rect, RichText, Sense, Stroke,
    StrokeKind, Ui, Vec2,
};
use mirume_develop::LutDomain;
use mirume_develop::export_plan::{
    BorderUnit, BuiltInExportPreset, ExportColorSpace, ExportLocationBase, ExportMetadataPolicy, ExportPreset,
    ExportRecipeFormat, ExportScale, ExportTemplate, FolderTemplateProblem, GroupCheckState, OutputSharpening,
    ResampleKernel, TemplateValues,
};

use crate::design::{self, ButtonVariant, ModalSheetConfig, Space, TextFieldConfig};
use crate::icons::{self, Icon};
use crate::state::{Action, Frame, Output, PaneContentKind, WindowUi};
use crate::theme::{self, Palette, semibold};
use crate::widgets;

use super::enter_pressed_outside_multiline;

static PRESET_UID_COUNTER: AtomicU64 = AtomicU64::new(1);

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

    let sheet = &mut st.multi_export_sheet;
    if sheet.library.presets.is_empty() {
        sheet.library = mirume_develop::export_plan::ExportPresetLibrary::seeded();
    }
    if sheet.selected_preset_idx >= sheet.library.presets.len() {
        sheet.selected_preset_idx = 0;
    }

    let checked_count = sheet.library.checked_presets().len();
    let total_outputs = checked_count * sheet.batch_count.max(1);

    let outcome = design::modal_sheet_frame(
        ctx,
        p,
        ModalSheetConfig::resizable("mirume-multi-recipe-export-sheet", Some("Export Recipes"), 720.0, 500.0),
        |ui, _handle| {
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
                    ui.spacing_mut().item_spacing.x = 5.0;
                    if design::button_small(ui, p, "+ Preset", ButtonVariant::Secondary).clicked()
                        && let Some(new_preset) = build_custom_preset(sheet.library.presets.len() + 1)
                    {
                        let id = sheet.library.add_preset(new_preset);
                        sheet.library.set_checked(id, true);
                        sheet.selected_preset_idx = sheet.library.presets.len().saturating_sub(1);
                    }
                    design::text_field(ui, p, "multi-export-group-name", &mut sheet.new_group_name, "Group name", 104.0);
                    if design::button_small(ui, p, "+ Group", ButtonVariant::Secondary).clicked() {
                        let name = if sheet.new_group_name.trim().is_empty() {
                            format!("Group {}", sheet.library.groups.len() + 1)
                        } else {
                            sheet.new_group_name.trim().to_owned()
                        };
                        let members: Vec<_> = sheet.library.checked.iter().copied().collect();
                        sheet.library.add_group(name, members);
                        sheet.new_group_name.clear();
                    }
                    if design::button_small(ui, p, "Restore", ButtonVariant::Secondary)
                        .on_hover_text("Restore built-in presets")
                        .clicked()
                    {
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
                if design::button_secondary(ui, p, "Save Presets").clicked() {
                    out.actions.push(Action::SaveExportPresetLibrary(sheet.library.clone()));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = Space::SM;
                    let btn_label = if total_outputs == 1 {
                        "Export 1 File".to_owned()
                    } else {
                        format!("Export {total_outputs} Files")
                    };
                    if design::button_primary_enabled(ui, p, &btn_label, total_outputs > 0 && !sheet.running).clicked() {
                        run_export = true;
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
            design::text_field(ui, p, "exp-preset-name", &mut preset.name, "Recipe name", 210.0);
            ui.end_row();

            ui.label(RichText::new("File Tag").color(p.secondary));
            design::text_field(ui, p, "exp-preset-tag", &mut preset.file_tag, "tag", 140.0);
            ui.end_row();

            // Format (all 8 variants incl. Heic8/Heic10/Heic10Hdr)
            ui.label(RichText::new("Format").color(p.secondary));
            let fmt_idx = format_variant_idx(preset.format);
            let mut next_idx = fmt_idx;
            egui::ComboBox::from_id_salt("exp-fmt")
                .popup_style(design::macos_menu_style(p))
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
                .popup_style(design::macos_menu_style(p))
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
                    .popup_style(design::macos_menu_style(p))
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
                .popup_style(design::macos_menu_style(p))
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
                        if design::button_small(ui, p, "White", ButtonVariant::Secondary).clicked() {
                            preset.border.color_srgb = [255, 255, 255];
                        }
                        if design::button_small(ui, p, "Black", ButtonVariant::Secondary).clicked() {
                            preset.border.color_srgb = [0, 0, 0];
                        }
                    });
                }
            });
            ui.end_row();

            // Metadata Policy
            ui.label(RichText::new("Metadata").color(p.secondary));
            egui::ComboBox::from_id_salt("exp-meta")
                .popup_style(design::macos_menu_style(p))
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
                design::text_field(ui, p, "exp-naming-tpl", &mut preset.naming_template, "{filename}", 210.0);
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
                    .popup_style(design::macos_menu_style(p))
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
                    design::text_field(ui, p, "exp-loc-folder", path, "/path/to/export", 210.0);
                }
                design::text_field(
                    ui,
                    p,
                    "exp-loc-subfolder",
                    &mut preset.location.subfolder,
                    "Subfolder template (e.g. {preset})",
                    210.0,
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
    let in_viewer = f.viewing
        || st.force_viewer
        || st.extra.workspace_tree.focused_pane_kind() == Some(PaneContentKind::Viewer);
    let is_light = if in_viewer {
        theme::surround_is_light(f.surround_bg)
    } else {
        !p.dark
    };
    let ink = widgets::glass_ink_palette(p, is_light);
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
            theme::emit_glass_pill(ui, out, rect, is_light, 0.0, 0.0, 1.0);

            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(rect.shrink2(Vec2::new(10.0, 4.0)))
                    .layout(Layout::left_to_right(Align::Center)),
                |ui| {
                    ui.add(egui::Spinner::new().size(12.0).color(ink.accent));
                    ui.label(
                        RichText::new(format!("Exporting {done} / {total}"))
                            .size(11.5)
                            .color(ink.text),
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
// 7. ExportLutSheet (`#LUMIXPHOTOSTYLE` 33³)
// ============================================================================

fn lut_domain_label(domain: LutDomain) -> &'static str {
    match domain {
        LutDomain::DisplaySrgb => "Display sRGB",
        LutDomain::PanasonicVLog => "Panasonic V-Log",
        LutDomain::SonySLog3 => "Sony S-Log3",
        LutDomain::SonySLog2 => "Sony S-Log2",
        LutDomain::AppleLog => "Apple Log",
        LutDomain::CanonCLog3 => "Canon C-Log3",
        LutDomain::NikonNLog => "Nikon N-Log",
        LutDomain::FujiFLog2 => "Fujifilm F-Log2",
        LutDomain::DjiDLogM => "DJI D-Log",
    }
}

const EXPORT_LUT_DOMAINS: &[LutDomain] = &[
    LutDomain::DisplaySrgb,
    LutDomain::PanasonicVLog,
    LutDomain::SonySLog3,
    LutDomain::AppleLog,
    LutDomain::CanonCLog3,
    LutDomain::NikonNLog,
    LutDomain::FujiFLog2,
    LutDomain::DjiDLogM,
    LutDomain::SonySLog2,
];

/// 3D `.cube` LUT & Panasonic Lumix Photo Style (`#LUMIXPHOTOSTYLE`) export sheet.
pub fn export_lut_sheet(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    if !st.export_lut_sheet.open {
        return;
    }

    let p = f.palette;
    let mut open = st.export_lut_sheet.open;
    let mut cancel_clicked = false;
    let mut run_lut = false;

    let s = &mut st.export_lut_sheet;
    let sheet_title = f.tr.t("export-lut-title");
    let outcome = design::modal_sheet_frame(
        ctx,
        p,
        ModalSheetConfig::fixed("mirume-export-lut-sheet", Some(&sheet_title), 464.0),
        |ui, handle| {
            egui::Grid::new("export-lut-grid").num_columns(2).spacing([14.0, 10.0]).show(ui, |ui| {
                ui.label(RichText::new("Title").color(p.secondary));
                let title_id = egui::Id::unique("export-lut-title");
                handle.focus_first(ui, title_id);
                design::text_field_with_config(
                    ui,
                    p,
                    "export-lut-title-field",
                    &mut s.title,
                    TextFieldConfig::new("Mirume Look", 250.0).id(title_id),
                );
                ui.end_row();

                ui.label(RichText::new(f.tr.t("export-lut-domain")).color(p.secondary));
                egui::ComboBox::from_id_salt("export-lut-log-domain")
                    .popup_style(design::macos_menu_style(p))
                    .width(250.0)
                    .selected_text(lut_domain_label(s.log_domain))
                    .show_ui(ui, |ui| {
                        for &dom in EXPORT_LUT_DOMAINS {
                            ui.selectable_value(&mut s.log_domain, dom, lut_domain_label(dom));
                        }
                    });
                ui.end_row();

                ui.label(RichText::new(f.tr.t("export-lut-size")).color(p.secondary));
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
                    .checkbox(&mut s.lumix_photo_style, f.tr.t("export-lut-lumix"))
                    .changed()
                    && s.lumix_photo_style
                {
                    s.cube_size = 33;
                    s.log_domain = LutDomain::PanasonicVLog;
                }
                ui.end_row();

                ui.label(RichText::new(f.tr.t("export-destination")).color(p.secondary));
                ui.horizontal(|ui| {
                    let dst = s
                        .destination
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "Choose .cube path…".to_owned());
                    ui.label(RichText::new(dst).size(12.0).color(p.text));
                    if design::button_small(ui, p, "Choose…", ButtonVariant::Secondary).clicked() {
                        out.actions.push(Action::PickExportLutDestination);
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
                ui.spacing_mut().item_spacing.x = Space::SM;
                if design::button_primary_enabled(ui, p, &f.tr.t("export-lut-run"), can_run).clicked() {
                    run_lut = true;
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
        out.actions.push(Action::RunExportLutWithDomain {
            cube_size: if st.export_lut_sheet.lumix_photo_style { 33 } else { st.export_lut_sheet.cube_size },
            lumix_photo_style: st.export_lut_sheet.lumix_photo_style,
            log_domain: st.export_lut_sheet.log_domain,
            title: st.export_lut_sheet.title.trim().to_owned(),
            destination,
        });
        open = false;
    }
    st.export_lut_sheet.open = open;
}

