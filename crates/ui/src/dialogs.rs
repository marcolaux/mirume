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
use mirume_develop::LutDomain;
use mirume_develop::export_plan::{
    BorderUnit, BuiltInExportPreset, ExportColorSpace, ExportLocationBase, ExportMetadataPolicy, ExportPreset,
    ExportRecipeFormat, ExportScale, ExportTemplate, FolderTemplateProblem, GroupCheckState, OutputSharpening,
    ResampleKernel, TemplateValues,
};

use crate::design::{
    self, ButtonSize, ButtonVariant, SemanticTone, Space, Type,
};
use crate::i18n::Language;
use crate::icons::{self, Icon};
use crate::state::{
    Action, Appearance, Frame, Output, PaneContentKind, Settings, SettingsTab, SurroundBg, UpdateChannelUi,
    UpdatePhaseUi, WindowUi,
};
use crate::theme::{self, Palette, color_label_rgb, semibold};
use crate::widgets;

static PRESET_UID_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Renders every open modal sheet and floating progress pill for the window.
pub fn show_all_dialogs(ui: &mut egui::Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let ctx = ui.ctx();
    theme::set_reduce_motion(ctx, st.extra.reduce_motion);
    theme::set_reduce_transparency(ctx, st.extra.reduce_transparency);
    smart_album_editor_sheet(ctx, st, f, out);
    multi_recipe_export_sheet(ctx, st, f, out);
    export_progress_pill(ctx, st, f, out);
    import_sheet(ctx, st, f, out);
    relink_sheet(ctx, st, f, out);
    duplicates_sheet(ctx, st, f, out);
    capture_one_import_sheet(ctx, st, f, out);
    export_lut_sheet(ctx, st, f, out);
    settings_sheet(ctx, st, f, out);
    update_sheet(ctx, st, f, out);
    activity_sheet(ctx, st, f, out);
    confirm_bin_selected_dialog(ctx, st, f, out);
}

fn consume_escape(ctx: &egui::Context) -> bool {
    if egui::Popup::is_any_open(ctx) {
        return false;
    }
    ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
}

fn enter_pressed_outside_multiline(ctx: &egui::Context) -> bool {
    if egui::Popup::is_any_open(ctx) {
        return false;
    }
    ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter))
}

/// Return never confirms a destructive action (macOS HIG: Cancel is the default
/// button of a destructive confirmation); the explicit shortcut is ⌘⌫.
fn consume_destructive_confirm(ctx: &egui::Context) -> bool {
    if egui::Popup::is_any_open(ctx) {
        return false;
    }
    ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Backspace))
}

// ============================================================================
// macOS-style sheet presentation: dimming scrim, top-center attachment,
// ~180 ms ease-out fade + slide, 20 pt padding, shared radius/shadow tokens.
// ============================================================================

/// Duration of the sheet fade/slide-in, seconds.
const SHEET_ANIM_SECS: f64 = 0.18;
/// Distance below the top edge of the window where a sheet attaches.
const SHEET_TOP_INSET: f32 = 40.0;
/// Vertical slide distance during the entrance animation.
const SHEET_SLIDE: f32 = 14.0;

/// Per-frame presentation state of one sheet.
#[derive(Clone, Copy)]
struct SheetFx {
    key: &'static str,
    /// Eased entrance progress, `0.0..=1.0`.
    t: f32,
    /// True on the first frame a sheet is shown (used for initial focus).
    first: bool,
}

impl SheetFx {
    /// Advances the entrance animation, paints the scrim over the owning
    /// window and returns the state to build the sheet window with.
    fn begin(ctx: &egui::Context, key: &'static str) -> Self {
        let id = egui::Id::unique(("mirume-sheet-fx", key));
        let now = ctx.input(|i| i.time);
        let pass = ctx.cumulative_pass_nr();
        let (start, last) = ctx.data(|d| d.get_temp::<(f64, u64)>(id)).unwrap_or((now, 0));
        let first = last == 0 || last.saturating_add(1) < pass;
        let start = if first { now } else { start };
        ctx.data_mut(|d| d.insert_temp(id, (start, pass)));
        let reduce = ctx.data(|d| d.get_temp::<bool>(egui::Id::unique("mirume-reduce-motion"))).unwrap_or(false);
        let raw = if reduce { 1.0 } else { ((now - start) / SHEET_ANIM_SECS).clamp(0.0, 1.0) as f32 };
        if raw < 1.0 {
            ctx.request_repaint();
        }
        let t = egui::emath::easing::cubic_out(raw);
        let dark = ctx.global_style().visuals.dark_mode;
        let alpha = (if dark { 120.0 } else { 70.0 } * t) as u8;
        let screen = ctx.content_rect();
        egui::Area::new(egui::Id::unique((key, "scrim")))
            .order(Order::Middle)
            .fixed_pos(screen.min)
            .interactable(false)
            .show(ctx, |ui| {
                ui.painter().rect_filled(screen, 0.0, Color32::from_black_alpha(alpha));
            });
        if first {
            // A field focused behind the sheet (e.g. the grid search) must not
            // keep receiving typing while the sheet owns the window.
            ctx.memory_mut(|m| {
                if let Some(focused) = m.focused() {
                    m.surrender_focus(focused);
                }
            });
        }
        Self { key, t, first }
    }

    /// Builds the sheet window: attached top-centre, no title bar, opaque
    /// elevated surface with hairline border and soft shadow.
    fn window<'a>(self, ctx: &egui::Context, p: &Palette, title: &str) -> egui::Window<'a> {
        let id = egui::Id::unique(("mirume-sheet", self.key));
        // Block interaction (mouse + Tab focus) with everything underneath.
        ctx.memory_mut(|m| m.set_modal_layer(egui::LayerId::new(Order::Foreground, id)));
        let style = ctx.global_style();
        let frame = egui::Frame::window(&style)
            .fill(p.surface_elevated)
            .stroke(Stroke::new(1.0, p.pill_stroke))
            .corner_radius(CornerRadius::same(design::Radius::SHEET + 2))
            .inner_margin(Margin::same(20))
            .multiply_with_opacity(self.t);
        egui::Window::new(title.to_owned())
            .id(id)
            .order(Order::Foreground)
            .title_bar(false)
            .collapsible(false)
            .anchor(Align2::CENTER_TOP, [0.0, SHEET_TOP_INSET - (1.0 - self.t) * SHEET_SLIDE])
            .frame(frame)
    }

    /// First thing inside the sheet body: applies the fade and draws the heading.
    fn enter(self, ui: &mut Ui, p: &Palette, title: Option<&str>) {
        ui.set_opacity(self.t);
        if let Some(title) = title {
            ui.label(RichText::new(title).font(FontId::new(15.0, semibold())).color(p.text));
            ui.add_space(12.0);
        }
    }

    /// Requests keyboard focus for `id` on the first frame of the sheet.
    fn focus_first(self, ui: &Ui, id: egui::Id) {
        if self.first {
            ui.memory_mut(|m| m.request_focus(id));
        }
    }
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

    let sheet_title = (title).to_string();
    let fx = SheetFx::begin(ctx, "mirume-smart-album-editor");
    fx
        .window(ctx, p, &sheet_title)
        .open(&mut open)
        .resizable(true)
        .default_size([560.0, 360.0])
        .show(ctx, |ui| {
            fx.enter(ui, p, Some(&sheet_title));
            // Album name + All/Any match selector
            ui.horizontal(|ui| {
                ui.label(RichText::new("Name").color(p.secondary));
                let name_id = egui::Id::unique("smart-album-name");
                fx.focus_first(ui, name_id);
                ui.add(
                    egui::TextEdit::singleline(&mut st.smart_album_sheet.name)
                        .id(name_id)
                        .hint_text("e.g. 5-Star RAW Selects")
                        .desired_width(240.0),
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
            ui.horizontal(|ui| {
                if let Some(live_count) = st.smart_album_sheet.live_match_count {
                    ui.label(
                        RichText::new(f.tr.count("smart-album-live-matches", live_count))
                            .font(FontId::new(12.0, semibold()))
                            .color(p.accent),
                    );
                }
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

    let sheet_title = ("Export Recipes").to_string();
    let fx = SheetFx::begin(ctx, "mirume-multi-recipe-export-sheet");
    fx
        .window(ctx, p, &sheet_title)
        .open(&mut open)
        .resizable(true)
        .default_size([720.0, 500.0])
        .show(ctx, |ui| {
            fx.enter(ui, p, Some(&sheet_title));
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
    if !st.import_sheet.running && consume_escape(ctx) {
        open = false;
    }

    let s = &mut st.import_sheet;
    let sheet_title = f.tr.t("import-title");
    let fx = SheetFx::begin(ctx, "mirume-import-sheet");
    fx
        .window(ctx, p, &sheet_title)
        .open(&mut open)
        .resizable(false)
        .fixed_size([500.0, 0.0])
        .show(ctx, |ui| {
            fx.enter(ui, p, Some(&sheet_title));
            egui::Grid::new("import-sheet-grid").num_columns(2).spacing([14.0, 10.0]).show(ui, |ui| {
                ui.label(RichText::new(f.tr.t("import-source")).color(p.secondary));
                ui.horizontal(|ui| {
                    let src_text = s
                        .source
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "No card or folder selected".to_owned());
                    ui.label(RichText::new(src_text).size(12.0).color(p.text));
                    if ui.add_enabled(!s.running, egui::Button::new("Choose…")).clicked() {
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
                    if ui.add_enabled(!s.running, egui::Button::new("Choose…")).clicked() {
                        out.actions.push(Action::PickImportDestination);
                    }
                });
                ui.end_row();

                ui.label(RichText::new(f.tr.t("import-subfolder")).color(p.secondary));
                ui.vertical(|ui| {
                    ui.add_enabled(
                        !s.running,
                        egui::TextEdit::singleline(&mut s.subfolder_template).desired_width(280.0),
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
                let btn = egui::Button::new(
                    RichText::new(f.tr.t("import-run"))
                        .font(FontId::new(12.5, semibold()))
                        .color(p.on_accent),
                )
                .fill(p.accent);
                if ui.add_enabled(can_run, btn).clicked() {
                    run_import = true;
                }
                let cancel_label = if s.running {
                    f.tr.t("import-cancel-running")
                } else {
                    f.tr.t("export-cancel")
                };
                if ui.button(cancel_label).clicked() {
                    cancel_clicked = true;
                }
            });
        });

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
    if consume_escape(ctx) {
        open = false;
    }

    let s = &mut st.relink_sheet;
    let sheet_title = ("Locate Missing Files").to_string();
    let fx = SheetFx::begin(ctx, "mirume-relink-sheet");
    fx
        .window(ctx, p, &sheet_title)
        .open(&mut open)
        .resizable(false)
        .fixed_size([440.0, 0.0])
        .show(ctx, |ui| {
            fx.enter(ui, p, Some(&sheet_title));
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
    let sheet_title = ("Duplicate Files").to_string();
    let fx = SheetFx::begin(ctx, "mirume-duplicates-sheet");
    fx
        .window(ctx, p, &sheet_title)
        .open(&mut open)
        .resizable(true)
        .default_size([540.0, 380.0])
        .show(ctx, |ui| {
            fx.enter(ui, p, Some(&sheet_title));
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
                                        if ui.small_button(f.tr.t("duplicates-keep")).clicked() {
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
                    let count = s.selected_trash_keys.len();
                    let mut sorted_keys: Vec<i64> = s.selected_trash_keys.iter().copied().collect();
                    sorted_keys.sort_unstable();

                    let rm_btn = egui::Button::new(
                        RichText::new(format!("{} ({count})", f.tr.t("duplicates-remove-library")))
                            .font(FontId::new(12.0, semibold()))
                            .color(Color32::WHITE),
                    )
                    .fill(p.accent);
                    if ui.add_enabled(count > 0, rm_btn).clicked() {
                        out.actions.push(Action::RemoveDuplicatesFromLibrary(sorted_keys));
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
    let sheet_title = (f.tr.t("capture-one-title")).to_string();
    let fx = SheetFx::begin(ctx, "mirume-capture-one-sheet");
    fx
        .window(ctx, p, &sheet_title)
        .open(&mut open)
        .resizable(false)
        .fixed_size([496.0, 0.0])
        .show(ctx, |ui| {
            fx.enter(ui, p, Some(&sheet_title));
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
                    if ui.button(f.tr.t("capture-one-choose")).clicked() {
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
                                        if ui.small_button(f.tr.t("team-locate-root")).clicked() {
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
                let btn = egui::Button::new(
                    RichText::new(f.tr.t("capture-one-run"))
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
    if consume_escape(ctx) {
        open = false;
    }

    let s = &mut st.export_lut_sheet;
    let sheet_title = (f.tr.t("export-lut-title")).to_string();
    let fx = SheetFx::begin(ctx, "mirume-export-lut-sheet");
    fx
        .window(ctx, p, &sheet_title)
        .open(&mut open)
        .resizable(false)
        .fixed_size([464.0, 0.0])
        .show(ctx, |ui| {
            fx.enter(ui, p, Some(&sheet_title));
            egui::Grid::new("export-lut-grid").num_columns(2).spacing([14.0, 10.0]).show(ui, |ui| {
                ui.label(RichText::new("Title").color(p.secondary));
                let title_id = egui::Id::unique("export-lut-title");
                fx.focus_first(ui, title_id);
                ui.add(egui::TextEdit::singleline(&mut s.title).id(title_id).desired_width(250.0));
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
                    if ui.button("Choose…").clicked() {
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
                let btn = egui::Button::new(
                    RichText::new(f.tr.t("export-lut-run"))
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

// ============================================================================
// 8. 3-Tab Settings (Native Preferences Window + Fallback Sheet)
// ============================================================================

/// Renders the standalone native Preferences window content (`General`, `Immich`, `Team`)
/// using Mirume's macOS design language (`design::preferences_tab_bar`, grouped inset
/// cards, animated toggle switches, sliding segmented controls, and semantic buttons).
///
/// Pressing `Esc` sets `st.settings_open = false` so the host window closes cleanly.
pub fn settings_window_ui(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>) -> Output {
    let mut out = Output::default();
    let p = f.palette;
    if consume_escape(ui.ctx()) {
        st.settings_open = false;
        st.confirm_clear_cache = false;
        return out;
    }

    let mut s = f.settings;

    let general_lbl = f.tr.t("settings-tab-general");
    let team_lbl = f.tr.t("settings-tab-team");

    egui::Panel::top("mirume-settings-toolbar")
        .frame(egui::Frame::new().fill(p.bar))
        .show_separator_line(false)
        .show(ui, |ui| {
            design::preferences_tab_bar(
                ui,
                p,
                &mut st.settings_tab,
                &[
                    (SettingsTab::General, Icon::Wrench, &general_lbl),
                    (SettingsTab::Immich, Icon::Cloud, "Immich"),
                    (SettingsTab::Team, Icon::Person, &team_lbl),
                ],
            );
        });

    egui::CentralPanel::default()
        .frame(
            egui::Frame::new()
                .fill(design::preferences_canvas(p))
                .inner_margin(Margin::symmetric(20, 16)),
        )
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("mirume-settings-body-scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    render_settings_tab_body(ui, p, st, &mut s, f, &mut out);
                });
        });

    if s != f.settings {
        out.actions.push(Action::Settings(s));
    }
    out
}

/// In-window 3-tab Settings sheet fallback (used in single-window tests or when
/// `st.settings_open` is explicitly toggled on a main window).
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

    let sheet_title = f.tr.t("settings-title");
    let fx = SheetFx::begin(ctx, "mirume-settings-sheet");
    fx
        .window(ctx, p, &sheet_title)
        .open(&mut open)
        .resizable(false)
        .fixed_size([560.0, 520.0])
        .frame(
            egui::Frame::window(&ctx.style_of(ctx.theme()))
                .fill(design::preferences_canvas(p))
                .corner_radius(CornerRadius::same(design::Radius::SHEET + 2))
                .inner_margin(Margin::ZERO)
                .multiply_with_opacity(fx.t),
        )
        .show(ctx, |ui| {
            fx.enter(ui, p, None);
            let general_lbl = f.tr.t("settings-tab-general");
            let team_lbl = f.tr.t("settings-tab-team");
            design::preferences_tab_bar(
                ui,
                p,
                &mut st.settings_tab,
                &[
                    (SettingsTab::General, Icon::Wrench, &general_lbl),
                    (SettingsTab::Immich, Icon::Cloud, "Immich"),
                    (SettingsTab::Team, Icon::Person, &team_lbl),
                ],
            );
            egui::Frame::new()
                .inner_margin(Margin::symmetric(18, 14))
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("mirume-settings-sheet-scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            render_settings_tab_body(ui, p, st, &mut s, f, out);
                        });
                });
        });

    if !open {
        st.confirm_clear_cache = false;
    }
    st.settings_open = open;
    if s != f.settings {
        out.actions.push(Action::Settings(s));
    }
}

fn render_settings_tab_body(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    s: &mut Settings,
    f: &Frame<'_>,
    out: &mut Output,
) {
    match st.settings_tab {
        SettingsTab::General => render_settings_general_tab(ui, p, st, s, f, out),
        SettingsTab::Immich => render_settings_immich_tab(ui, p, st, f, out),
        SettingsTab::Team => render_settings_team_tab(ui, p, st, f, out),
    }
}

fn render_settings_general_tab(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    s: &mut Settings,
    f: &Frame<'_>,
    out: &mut Output,
) {
    // 1. Appearance & Interface
    design::settings_card(ui, p, Some("Appearance"), None, |ui| {
        let lang_title = f.tr.t("settings-language");
        let lang_label = |l: Option<Language>| match l {
            None => f.tr.t("settings-language-system"),
            Some(Language::English) => "English".to_owned(),
            Some(Language::German) => "Deutsch".to_owned(),
        };
        design::settings_row(ui, p, &lang_title, None, |ui| {
            egui::ComboBox::from_id_salt("settings-sheet-lang")
                .popup_style(design::macos_menu_style(p))
                .width(150.0)
                .selected_text(lang_label(s.language))
                .show_ui(ui, |ui| {
                    for l in [None, Some(Language::English), Some(Language::German)] {
                        ui.selectable_value(&mut s.language, l, lang_label(l));
                    }
                });
        });

        design::settings_row_divider(ui, p);

        let app_title = f.tr.t("settings-appearance");
        let sys_lbl = f.tr.t("settings-appearance-system");
        let light_lbl = f.tr.t("settings-appearance-light");
        let dark_lbl = f.tr.t("settings-appearance-dark");
        design::settings_row(ui, p, &app_title, None, |ui| {
            design::segmented_control(
                ui,
                p,
                "settings-appearance-seg",
                &mut s.appearance,
                &[
                    (Appearance::System, sys_lbl.as_str()),
                    (Appearance::Light, light_lbl.as_str()),
                    (Appearance::Dark, dark_lbl.as_str()),
                ],
            );
        });

        design::settings_row_divider(ui, p);

        let bg_title = f.tr.t("settings-viewer-bg");
        design::settings_row(
            ui,
            p,
            &bg_title,
            Some("Neutral greys stay fixed across Light and Dark mode."),
            |ui| {
                design::surround_swatch_picker(ui, p, &mut s.default_surround_bg, |bg| match bg {
                    SurroundBg::Black => f.tr.t("viewer-bg-black"),
                    SurroundBg::Dark => f.tr.t("viewer-bg-dark"),
                    SurroundBg::MidGrey => f.tr.t("viewer-bg-grey"),
                    SurroundBg::LightGrey => f.tr.t("viewer-bg-light-grey"),
                    SurroundBg::White => f.tr.t("viewer-bg-white"),
                });
            },
        );

        design::settings_row_divider(ui, p);

        let glass_title = f.tr.t("settings-liquid-glass");
        design::settings_row(
            ui,
            p,
            &glass_title,
            Some("Frosted vibrancy on the sidebar and floating viewer controls."),
            |ui| {
                design::toggle_switch(ui, p, &mut s.liquid_glass_transparency);
            },
        );

        design::settings_row_divider(ui, p);

        let chime_title = f.tr.t("settings-rating-chime");
        design::settings_row(
            ui,
            p,
            &chime_title,
            Some("Subtle chime when assigning star ratings."),
            |ui| {
                design::toggle_switch(ui, p, &mut s.rating_chime);
            },
        );
    });

    ui.add_space(Space::LG);

    // 2. Video & XMP Sidecars
    design::settings_card(ui, p, Some("Video & XMP Sidecars"), None, |ui| {
        let log_title = f.tr.t("settings-auto-log");
        design::settings_row(
            ui,
            p,
            &log_title,
            Some("Display-only GPU Rec. 709 preview for detected LOG clips. Originals stay untouched."),
            |ui| {
                design::toggle_switch(ui, p, &mut s.applies_log_correction);
            },
        );

        design::settings_row_divider(ui, p);

        let xmp_ratings = f.tr.t("settings-xmp-ratings");
        design::settings_row(
            ui,
            p,
            &xmp_ratings,
            Some("Save star ratings, rejects, and color labels into .xmp sidecars."),
            |ui| {
                design::toggle_switch(ui, p, &mut s.write_xmp_ratings);
            },
        );

        design::settings_row_divider(ui, p);

        let xmp_tags = f.tr.t("settings-xmp-tags");
        design::settings_row(
            ui,
            p,
            &xmp_tags,
            Some("Write keywords to dc:subject in .xmp sidecars."),
            |ui| {
                design::toggle_switch(ui, p, &mut s.write_xmp_tags);
            },
        );

        design::settings_row_divider(ui, p);

        let xmp_edits = f.tr.t("settings-xmp-edits");
        design::settings_row(
            ui,
            p,
            &xmp_edits,
            Some("Write Lightroom-compatible adjustments without overwriting foreign settings."),
            |ui| {
                design::toggle_switch(ui, p, &mut s.write_xmp_edits);
            },
        );

        design::settings_row_divider(ui, p);

        let xmp_foreign = f.tr.t("settings-read-foreign-xmp");
        design::settings_row(
            ui,
            p,
            &xmp_foreign,
            Some("Offer to import develop settings when a Lightroom/ACR sidecar is detected."),
            |ui| {
                design::toggle_switch(ui, p, &mut s.read_foreign_xmp);
            },
        );
    });

    ui.add_space(Space::LG);

    // 3. Storage & Diagnostics
    design::settings_card(ui, p, Some("Storage & Diagnostics"), None, |ui| {
        let cache_title = f.tr.t("settings-cache");
        design::settings_row(
            ui,
            p,
            &cache_title,
            Some("Cached grid thumbnails and previews. Photos, ratings, and edits are never touched."),
            |ui| {
                if st.confirm_clear_cache {
                    let cancel_lbl = f.tr.t("export-cancel");
                    if design::button(ui, p, &cancel_lbl, ButtonVariant::Secondary, ButtonSize::Small).clicked() {
                        st.confirm_clear_cache = false;
                    }
                    let confirm_lbl = f.tr.t("settings-cache-confirm-btn");
                    if design::button(ui, p, &confirm_lbl, ButtonVariant::Destructive, ButtonSize::Small).clicked() {
                        st.confirm_clear_cache = false;
                        out.actions.push(Action::ClearThumbnailCache);
                    }
                    ui.label(
                        RichText::new(f.tr.t("settings-cache-confirm-prompt"))
                            .font(Type::caption())
                            .color(p.warning),
                    );
                } else {
                    let clear_lbl = f.tr.t("settings-cache-clear");
                    if design::button(ui, p, &clear_lbl, ButtonVariant::Secondary, ButtonSize::Small).clicked() {
                        st.confirm_clear_cache = true;
                    }
                    design::status_badge(ui, p, &format_bytes(f.cache_bytes), SemanticTone::Neutral, false);
                }
            },
        );

        design::settings_row_divider(ui, p);

        design::settings_row(
            ui,
            p,
            "Diagnostics Log",
            Some("Local log of startup, Immich, project, thumbnail, and crash events."),
            |ui| {
                if design::button(ui, p, "Show in Finder", ButtonVariant::Secondary, ButtonSize::Small).clicked() {
                    out.actions.push(Action::RevealDebugLog);
                }
            },
        );
    });

    ui.add_space(Space::LG);

    // 4. Updates
    let updates_title = f.tr.t("settings-updates");
    design::settings_card(ui, p, Some(&updates_title), None, |ui| {
        match st.update_ui.channel {
            UpdateChannelUi::LinuxFlatpak => {
                design::settings_row(ui, p, "Mirume", Some(&f.tr.t("settings-updates-flatpak")), |ui| {
                    design::status_badge(ui, p, f.app_version, SemanticTone::Neutral, false);
                });
            }
            _ => {
                if f.updates_available {
                    let auto_lbl = f.tr.t("settings-auto-check");
                    design::settings_row(
                        ui,
                        p,
                        &auto_lbl,
                        Some("Periodically check for new versions in the background."),
                        |ui| {
                            design::toggle_switch(ui, p, &mut s.auto_check_updates);
                        },
                    );
                    design::settings_row_divider(ui, p);
                }

                design::settings_row(ui, p, "Software Update", Some(f.app_version), |ui| {
                    if f.updates_available {
                        render_update_controls(ui, p, st, f, out);
                    } else {
                        design::status_badge(
                            ui,
                            p,
                            &f.tr.t("settings-updates-unavailable"),
                            SemanticTone::Neutral,
                            false,
                        );
                    }
                });

                if let Some(warn) = &st.update_ui.preflight_warning {
                    ui.add_space(Space::SM);
                    design::callout_banner(ui, p, SemanticTone::Warning, Icon::Warning, warn, None);
                }
            }
        }
    });

    ui.add_space(Space::MD);
    ui.label(
        RichText::new("Bundled film emulation LUTs include spektrafilm profiles licensed under CC BY-SA 4.0.")
            .font(Type::micro())
            .color(p.tertiary),
    );
}

fn render_update_controls(ui: &mut Ui, p: &Palette, st: &WindowUi, f: &Frame<'_>, out: &mut Output) {
    match &st.update_ui.phase {
        UpdatePhaseUi::Idle => {
            let lbl = f.tr.t("settings-check-now");
            if design::button(ui, p, &lbl, ButtonVariant::Secondary, ButtonSize::Small).clicked() {
                out.actions.push(Action::Command(catalog::APP_CHECK_UPDATES, Vec::new()));
            }
        }
        UpdatePhaseUi::Checking => {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(13.0).color(p.secondary));
                ui.label(RichText::new(f.tr.t("settings-updates-checking")).font(Type::caption()).color(p.secondary));
            });
        }
        UpdatePhaseUi::UpToDate => {
            let lbl = f.tr.t("settings-check-now");
            if design::button(ui, p, &lbl, ButtonVariant::Secondary, ButtonSize::Small).clicked() {
                out.actions.push(Action::Command(catalog::APP_CHECK_UPDATES, Vec::new()));
            }
            design::status_badge(ui, p, &f.tr.t("settings-updates-up-to-date"), SemanticTone::Success, true);
        }
        UpdatePhaseUi::Available { version, release_notes_url, can_self_install } => {
            if let Some(url) = release_notes_url {
                let lbl = f.tr.t("settings-updates-release-notes");
                if design::button(ui, p, &lbl, ButtonVariant::Secondary, ButtonSize::Small).clicked() {
                    out.actions.push(Action::OpenUrl(url.clone()));
                }
            }
            if *can_self_install {
                let lbl = f.tr.t("settings-updates-download");
                if design::button(ui, p, &lbl, ButtonVariant::Primary, ButtonSize::Small).clicked() {
                    out.actions.push(Action::DownloadUpdate);
                }
            } else if let Some(url) = release_notes_url {
                let lbl = f.tr.t("settings-updates-download-manual");
                if design::button(ui, p, &lbl, ButtonVariant::Primary, ButtonSize::Small).clicked() {
                    out.actions.push(Action::OpenUrl(url.clone()));
                }
            }
            let msg = f.tr.t_args(
                "settings-updates-available",
                &[("version", fluent_bundle::FluentValue::from(version.as_str()))],
            );
            design::status_badge(ui, p, &msg, SemanticTone::Accent, true);
        }
        UpdatePhaseUi::Downloading { version, progress } => {
            let pct = (progress.clamp(0.0, 1.0) * 100.0).round() as u32;
            let msg = f.tr.t_args(
                "settings-updates-downloading",
                &[
                    ("version", fluent_bundle::FluentValue::from(version.as_str())),
                    ("pct", fluent_bundle::FluentValue::from(pct)),
                ],
            );
            ui.vertical(|ui| {
                ui.label(RichText::new(msg).font(Type::caption()).color(p.secondary));
                ui.add(egui::ProgressBar::new(progress.clamp(0.0, 1.0)).desired_width(180.0));
            });
        }
        UpdatePhaseUi::ReadyToInstall { version } => {
            let lbl = f.tr.t("settings-updates-install");
            if design::button(ui, p, &lbl, ButtonVariant::Primary, ButtonSize::Small).clicked() {
                out.actions.push(Action::InstallUpdate);
            }
            let msg = f.tr.t_args(
                "settings-updates-ready",
                &[("version", fluent_bundle::FluentValue::from(version.as_str()))],
            );
            design::status_badge(ui, p, &msg, SemanticTone::Success, true);
        }
        UpdatePhaseUi::Error(err) => {
            let lbl = f.tr.t("settings-check-now");
            if design::button(ui, p, &lbl, ButtonVariant::Secondary, ButtonSize::Small).clicked() {
                out.actions.push(Action::Command(catalog::APP_CHECK_UPDATES, Vec::new()));
            }
            ui.label(RichText::new(err).font(Type::caption()).color(p.danger));
        }
    }
}

/// Modal update sheet shown on Windows / Linux when checking for or installing an update.
pub fn update_sheet(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    if !st.update_ui.dialog_open {
        return;
    }
    let p = f.palette;
    let mut open = st.update_ui.dialog_open;
    let mut close = consume_escape(ctx);
    let sheet_title = (f.tr.t("settings-updates")).to_string();
    let fx = SheetFx::begin(ctx, "mirume-update-sheet");
    fx
        .window(ctx, p, &sheet_title)
        .open(&mut open)
        .resizable(false)
        .fixed_size([380.0, 0.0])
        .show(ctx, |ui| {
            fx.enter(ui, p, Some(&sheet_title));
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    if let Some(icon_tex) = st.app_icon {
                        ui.add(egui::Image::new((icon_tex, Vec2::splat(40.0))).corner_radius(CornerRadius::same(9)));
                        ui.add_space(6.0);
                    }
                    ui.vertical(|ui| {
                        ui.label(RichText::new(f.tr.t("app-name")).font(FontId::new(15.0, semibold())));
                        ui.label(RichText::new(f.app_version).size(11.5).color(p.secondary));
                    });
                });
                ui.add_space(10.0);
                if st.update_ui.channel == UpdateChannelUi::LinuxFlatpak {
                    ui.label(RichText::new(f.tr.t("settings-updates-flatpak")).size(12.0).color(p.secondary));
                } else {
                    if let Some(warn) = &st.update_ui.preflight_warning {
                        ui.label(RichText::new(warn).size(11.5).color(p.warning));
                        ui.add_space(4.0);
                    }
                    render_update_controls(ui, p, st, f, out);
                }
                ui.add_space(12.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button(f.tr.t("about-close")).clicked() {
                        close = true;
                    }
                });
            });
        });
    st.update_ui.dialog_open = open && !close;
}

fn render_settings_immich_tab(ui: &mut Ui, p: &Palette, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let im = &mut st.immich_settings;

    // 1. Account & Connection
    let mut conn_badge = |ui: &mut Ui| {
        if im.syncing {
            design::status_badge(ui, p, "Syncing…", SemanticTone::Accent, true);
        } else if im.connected {
            design::status_badge(
                ui,
                p,
                &format!("Connected · {} assets", im.asset_count),
                SemanticTone::Success,
                true,
            );
        } else {
            design::status_badge(ui, p, "Not connected", SemanticTone::Neutral, true);
        }
    };
    design::settings_card(ui, p, Some("Server Connection"), Some(&mut conn_badge), |ui| {
        let url_lbl = f.tr.t("immich-server-url");
        design::settings_row(ui, p, &url_lbl, None, |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut im.server_url)
                    .hint_text("https://photos.example.com")
                    .desired_width(280.0),
            );
        });

        design::settings_row_divider(ui, p);

        let key_lbl = f.tr.t("immich-api-key");
        design::settings_row(ui, p, &key_lbl, None, |ui| {
            if im.has_saved_key {
                design::status_badge(ui, p, "Keychain", SemanticTone::Success, false);
            }
            ui.add(
                egui::TextEdit::singleline(&mut im.api_key_draft)
                    .password(true)
                    .hint_text(if im.has_saved_key { "Stored in Keychain" } else { "Paste Immich API key" })
                    .desired_width(if im.has_saved_key { 205.0 } else { 280.0 }),
            );
        });

        design::settings_row_divider(ui, p);

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = Space::SM;
            if design::button(ui, p, "Save Settings", ButtonVariant::Primary, ButtonSize::Regular).clicked() {
                let key = (!im.api_key_draft.trim().is_empty()).then(|| im.api_key_draft.trim().to_owned());
                out.actions.push(Action::ImmichSaveConfig {
                    server_url: im.server_url.trim().to_owned(),
                    api_key: key,
                    publish_edits: im.publish_edits,
                    edits_root: im.edits_root.clone(),
                    path_mappings: im.path_mappings.clone(),
                });
            }
            if design::button(ui, p, "Test Connection", ButtonVariant::Secondary, ButtonSize::Regular).clicked() {
                out.actions.push(Action::ImmichTestConnection);
            }
            if design::button_with_icon(
                ui,
                p,
                None,
                "Sync Now",
                ButtonVariant::Secondary,
                ButtonSize::Regular,
                !im.syncing,
            )
            .clicked()
            {
                out.actions.push(Action::ImmichSyncNow);
            }
        });
    });

    if let Some(status) = &im.status {
        ui.add_space(Space::SM);
        let tone = if status.to_ascii_lowercase().contains("error") || status.to_ascii_lowercase().contains("fail") {
            SemanticTone::Danger
        } else {
            SemanticTone::Neutral
        };
        design::callout_banner(ui, p, tone, Icon::Info, status, None);
    }

    ui.add_space(Space::LG);

    // 2. Edit Publishing (`__edit`)
    design::settings_card(ui, p, Some("Edit Publishing"), None, |ui| {
        let pub_lbl = f.tr.t("immich-publish-edits");
        design::settings_row(
            ui,
            p,
            &pub_lbl,
            Some("Export developed renders into a sibling __edit folder without touching originals."),
            |ui| {
                design::toggle_switch(ui, p, &mut im.publish_edits);
            },
        );

        design::settings_row_divider(ui, p);

        let root_lbl = im
            .edits_root
            .as_ref()
            .map(|r| r.display().to_string())
            .unwrap_or_else(|| "Default (__edit/ beside source)".to_owned());
        design::settings_row(ui, p, "Render Destination", Some(&root_lbl), |ui| {
            let pub_now = f.tr.t("immich-publish-now");
            if design::button_with_icon(
                ui,
                p,
                None,
                &pub_now,
                ButtonVariant::Secondary,
                ButtonSize::Small,
                f.selected_count > 0,
            )
            .clicked()
            {
                out.actions.push(Action::ImmichPublishSelectedEdits);
            }
            let choose_lbl = f.tr.t("immich-choose-edits-root");
            if design::button(ui, p, &choose_lbl, ButtonVariant::Secondary, ButtonSize::Small).clicked() {
                out.actions.push(Action::PickImmichEditsRoot);
            }
        });
    });

    ui.add_space(Space::LG);

    // 3. External Library Path Mappings
    let mut find_mine_clicked = false;
    let mut header_action = |ui: &mut Ui| {
        if design::button(ui, p, "Find Mine", ButtonVariant::Secondary, ButtonSize::Small)
            .on_hover_text("Auto-match Immich external paths to local folders")
            .clicked()
        {
            find_mine_clicked = true;
        }
    };
    design::settings_card(ui, p, Some("External Library Path Mappings"), Some(&mut header_action), |ui| {
        if im.path_mappings.is_empty() {
            ui.label(
                RichText::new("Map Immich server folder prefixes to where those folders are mounted on this Mac.")
                    .font(Type::caption())
                    .color(p.secondary),
            );
            ui.add_space(Space::SM);
        } else {
            let mut remove_idx = None;
            egui::ScrollArea::vertical()
                .id_salt("immich-mappings-scroll")
                .max_height(116.0)
                .show(ui, |ui| {
                    for (idx, (remote, local)) in im.path_mappings.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.add(egui::TextEdit::singleline(remote).desired_width(180.0));
                            ui.label(RichText::new("→").color(p.tertiary));
                            let mut local_str = local.display().to_string();
                            if ui.add(egui::TextEdit::singleline(&mut local_str).desired_width(210.0)).changed() {
                                *local = PathBuf::from(local_str);
                            }
                            if design::button_with_icon(
                                ui,
                                p,
                                Some(Icon::Close),
                                "",
                                ButtonVariant::Subtle,
                                ButtonSize::Small,
                                true,
                            )
                            .clicked()
                            {
                                remove_idx = Some(idx);
                            }
                        });
                        ui.add_space(4.0);
                    }
                });
            if let Some(rm) = remove_idx {
                im.path_mappings.remove(rm);
            }
            design::settings_row_divider(ui, p);
        }

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = Space::SM;
            ui.add(
                egui::TextEdit::singleline(&mut im.new_remote_prefix)
                    .hint_text("/mnt/nas/photos")
                    .desired_width(240.0),
            );
            let can_add = !im.new_remote_prefix.trim().is_empty();
            if design::button_with_icon(
                ui,
                p,
                Some(Icon::Plus),
                "Add Mapping",
                ButtonVariant::Secondary,
                ButtonSize::Small,
                can_add,
            )
            .clicked()
            {
                let prefix = im.new_remote_prefix.trim().to_owned();
                im.path_mappings.push((prefix, PathBuf::new()));
                im.new_remote_prefix.clear();
            }
        });
    });
    if find_mine_clicked {
        out.actions.push(Action::ImmichFindMyMappings);
    }
}

fn render_settings_team_tab(ui: &mut Ui, p: &Palette, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let connected_status = f.team_status.filter(|t| t.connected);

    if let Some(ts) = connected_status {
        if st.team_author_draft.is_empty() && !ts.author.is_empty() {
            st.team_author_draft = ts.author.clone();
        }

        // 1. Team Overview Card
        let mut sync_clicked = false;
        let connected_lbl = f.tr.t("team-connected");
        let sync_lbl = f.tr.t("team-sync");
        let mut header_right = |ui: &mut Ui| {
            if design::button(ui, p, &sync_lbl, ButtonVariant::Secondary, ButtonSize::Small).clicked() {
                sync_clicked = true;
            }
            design::status_badge(ui, p, &connected_lbl, SemanticTone::Success, true);
        };
        design::settings_card(ui, p, Some(&ts.team_name), Some(&mut header_right), |ui| {
            let author_lbl = f.tr.t("team-author");
            design::settings_row(ui, p, &author_lbl, None, |ui| {
                let trimmed = st.team_author_draft.trim().to_owned();
                let author_dirty = !trimmed.is_empty() && trimmed != ts.author;
                let save_lbl = f.tr.t("inspector-save");
                let clicked_save = design::button_with_icon(
                    ui,
                    p,
                    None,
                    &save_lbl,
                    ButtonVariant::Primary,
                    ButtonSize::Small,
                    author_dirty,
                )
                .clicked();
                let author_resp = ui.add(
                    egui::TextEdit::singleline(&mut st.team_author_draft)
                        .id_salt("team-connected-author-edit")
                        .desired_width(175.0),
                );
                let commit_author = clicked_save
                    || (author_dirty && author_resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)));
                if commit_author {
                    out.actions.push(Action::TeamSetAuthor(trimmed));
                }
            });

            if let Some(folder) = &ts.folder {
                design::settings_row_divider(ui, p);
                let folder_lbl = f.tr.t("inspector-folder");
                let path_str = folder.display().to_string();
                design::settings_row(ui, p, &folder_lbl, Some(&path_str), |_ui| {});
            }

            design::settings_row_divider(ui, p);

            let stats_lbl = format!("{} · {}", f.tr.t("team-pending"), f.tr.t("sidebar-sources"));
            design::settings_row(ui, p, &stats_lbl, None, |ui| {
                design::status_badge(
                    ui,
                    p,
                    &format!("{} roots", ts.synced_roots),
                    SemanticTone::Neutral,
                    false,
                );
                let tone = if ts.pending_ops > 0 { SemanticTone::Accent } else { SemanticTone::Neutral };
                design::status_badge(ui, p, &format!("{} pending", ts.pending_ops), tone, false);
            });
        });
        if sync_clicked {
            out.actions.push(Action::TeamSync);
        }

        // 2. Shared Folders
        if !st.extra.team_shared_roots.is_empty() {
            ui.add_space(Space::LG);
            let roots_title = f.tr.t("team-shared-roots");
            design::settings_card(ui, p, Some(&roots_title), None, |ui| {
                for (idx, root) in st.extra.team_shared_roots.iter().enumerate() {
                    if idx > 0 {
                        design::settings_row_divider(ui, p);
                    }
                    ui.push_id(&root.id, |ui| {
                        let missing_lbl = f.tr.t("team-root-missing");
                        let desc = root
                            .local_path
                            .as_ref()
                            .map(|p| p.display().to_string())
                            .unwrap_or_else(|| missing_lbl.clone());
                        design::settings_row(ui, p, &root.label, Some(&desc), |ui| {
                            let loc_lbl = f.tr.t("team-locate-root");
                            if design::button(ui, p, &loc_lbl, ButtonVariant::Secondary, ButtonSize::Small).clicked() {
                                out.actions.push(Action::TeamLocateSharedRoot(root.id.clone()));
                            }
                            if root.local_path.is_none() {
                                design::status_badge(ui, p, "Missing", SemanticTone::Warning, true);
                            }
                        });
                    });
                }
            });
        }

        // 3. Colleagues
        if !st.extra.team_people.is_empty() {
            ui.add_space(Space::LG);
            let people_title = f.tr.t("team-colleagues");
            design::settings_card(ui, p, Some(&people_title), None, |ui| {
                for (idx, person) in st.extra.team_people.iter().enumerate() {
                    if idx > 0 {
                        design::settings_row_divider(ui, p);
                    }
                    design::settings_row(ui, p, &person.author, person.active_scope.as_deref(), |ui| {
                        let (lbl, tone) = if person.online {
                            ("Online", SemanticTone::Success)
                        } else {
                            ("Offline", SemanticTone::Neutral)
                        };
                        design::status_badge(ui, p, lbl, tone, true);
                    });
                }
            });
        }

        // 4. Reviews in Progress
        if !st.extra.team_reviews.is_empty() {
            ui.add_space(Space::LG);
            let rev_title = f.tr.t("team-active-reviews");
            design::settings_card(ui, p, Some(&rev_title), None, |ui| {
                for (idx, review) in st.extra.team_reviews.iter().enumerate() {
                    if idx > 0 {
                        design::settings_row_divider(ui, p);
                    }
                    ui.push_id(&review.scope_key, |ui| {
                        let by = format!("Claimed by {}", review.claimed_by);
                        design::settings_row(ui, p, &review.scope_label, Some(&by), |ui| {
                            let end_lbl = f.tr.t("team-end-review");
                            if design::button(ui, p, &end_lbl, ButtonVariant::Secondary, ButtonSize::Small).clicked() {
                                out.actions.push(Action::TeamEndReview(review.scope_key.clone()));
                            }
                        });
                    });
                }
            });
        }

        if let Some(msg) = ts.last_message.as_deref()
            && !msg.is_empty()
        {
            ui.add_space(Space::SM);
            design::callout_banner(ui, p, SemanticTone::Neutral, Icon::Info, msg, None);
        }

        ui.add_space(Space::LG);
        design::settings_card(ui, p, Some("Team Actions"), None, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = Space::SM;
                let add_lbl = f.tr.t("team-add-root");
                if design::button_with_icon(
                    ui,
                    p,
                    Some(Icon::Plus),
                    &add_lbl,
                    ButtonVariant::Secondary,
                    ButtonSize::Regular,
                    true,
                )
                .clicked()
                {
                    out.actions.push(Action::TeamAddRoot);
                }
                let force_lbl = f.tr.t("team-force-read");
                if design::button(ui, p, &force_lbl, ButtonVariant::Secondary, ButtonSize::Regular).clicked() {
                    out.actions.push(Action::TeamForceReadAgain);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = Space::SM;
                    if st.confirm_leave_team {
                        let leave_lbl = f.tr.t("team-leave");
                        if design::button(ui, p, &leave_lbl, ButtonVariant::Destructive, ButtonSize::Small).clicked() {
                            st.confirm_leave_team = false;
                            out.actions.push(Action::TeamLeave);
                        }
                        let cancel_lbl = f.tr.t("export-cancel");
                        if design::button(ui, p, &cancel_lbl, ButtonVariant::Secondary, ButtonSize::Small).clicked() {
                            st.confirm_leave_team = false;
                        }
                        ui.label(RichText::new("Leave this team?").font(Type::caption()).color(p.danger));
                    } else {
                        let leave_lbl = f.tr.t("team-leave");
                        if design::button(ui, p, &leave_lbl, ButtonVariant::Destructive, ButtonSize::Regular).clicked()
                        {
                            st.confirm_leave_team = true;
                        }
                    }
                });
            });
        });
    } else {
        design::callout_banner(
            ui,
            p,
            SemanticTone::Neutral,
            Icon::Person,
            &f.tr.t("team-not-connected"),
            Some("Share ratings, labels, tags, notes, edits, and albums over a NAS folder (.mirume-team) without modifying any source media."),
        );
        ui.add_space(Space::LG);

        design::settings_card(ui, p, Some("Create or Join a Team"), None, |ui| {
            let name_lbl = f.tr.t("team-name");
            design::settings_row(ui, p, &name_lbl, None, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut st.team_name_draft)
                        .hint_text("Studio")
                        .desired_width(240.0),
                );
            });

            design::settings_row_divider(ui, p);

            let author_lbl = f.tr.t("team-author");
            design::settings_row(ui, p, &author_lbl, None, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut st.team_author_draft)
                        .hint_text("Your display name")
                        .desired_width(240.0),
                );
            });

            design::settings_row_divider(ui, p);

            let has_name = !st.team_name_draft.trim().is_empty();
            let has_author = !st.team_author_draft.trim().is_empty();
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = Space::SM;
                let create_lbl = f.tr.t("team-create");
                if design::button_with_icon(
                    ui,
                    p,
                    Some(Icon::Plus),
                    &create_lbl,
                    ButtonVariant::Primary,
                    ButtonSize::Regular,
                    has_name && has_author,
                )
                .clicked()
                {
                    out.actions.push(Action::TeamCreate {
                        name: st.team_name_draft.trim().to_owned(),
                        author: st.team_author_draft.trim().to_owned(),
                    });
                }
                let join_lbl = f.tr.t("team-join");
                if design::button_with_icon(
                    ui,
                    p,
                    Some(Icon::FolderOpen),
                    &join_lbl,
                    ButtonVariant::Secondary,
                    ButtonSize::Regular,
                    has_author,
                )
                .clicked()
                {
                    out.actions.push(Action::TeamJoin { author: st.team_author_draft.trim().to_owned() });
                }
            });
        });

        if let Some(msg) = f.team_status.and_then(|t| t.last_message.as_deref())
            && !msg.is_empty()
        {
            ui.add_space(Space::SM);
            design::callout_banner(ui, p, SemanticTone::Neutral, Icon::Info, msg, None);
        }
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

    // Activity is a non-modal progress panel (no scrim, no modal layer): the
    // user keeps working while watching it, and its title bar has a close box.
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
                                        icons::paint(ui.painter(), ic_r, Icon::Check, p.success);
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

// ============================================================================
// 10. Grid Move-to-Bin Confirmation Dialog
// ============================================================================

/// Confirmation modal before moving selected Grid item(s) to the Bin via keyboard shortcut.
pub fn confirm_bin_selected_dialog(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let Some(pending) = st.confirm_bin_selected.clone() else {
        return;
    };
    let p = f.palette;
    // HIG: the default (Return) button of a destructive confirmation is Cancel.
    // Confirming takes an explicit click or ⌘⌫; Escape and Return both cancel.
    // A Tab-focused button keeps Return for itself (egui activates it).
    let enter_cancels = ctx.memory(|m| m.focused().is_none()) && enter_pressed_outside_multiline(ctx);
    let mut close = consume_escape(ctx) || enter_cancels;
    let mut confirm = !close && consume_destructive_confirm(ctx);

    let title = if pending.count == 1
        && let Some(name) = pending.single_name.as_deref()
    {
        f.tr.t_args("confirm-bin-title-named", &[("name", fluent_bundle::FluentValue::from(name))])
    } else {
        f.tr.count("confirm-bin-title-count", pending.count.max(1))
    };

    let fx = SheetFx::begin(ctx, "confirm-bin-selected-dialog");
    fx.window(ctx, p, &title)
        .resizable(false)
        .fixed_size([344.0, 0.0])
        .show(ctx, |ui| {
            fx.enter(ui, p, None);
            ui.label(RichText::new(&title).font(FontId::new(14.0, semibold())).color(p.text));
            ui.add_space(6.0);
            ui.label(RichText::new(f.tr.t("confirm-bin-body")).size(12.5).color(p.secondary));
            ui.add_space(16.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                // Cancel is the default button (rightmost, accent-filled).
                let cancel_btn = egui::Button::new(
                    RichText::new(f.tr.t("export-cancel")).font(FontId::new(12.5, semibold())).color(p.on_accent),
                )
                .fill(p.accent);
                if ui.add(cancel_btn).clicked() {
                    close = true;
                }
                let bin_btn = egui::Button::new(
                    RichText::new(f.tr.t("ctx-move-to-bin")).font(FontId::new(12.5, semibold())).color(p.danger),
                );
                if ui.add(bin_btn).clicked() {
                    confirm = true;
                }
            });
        });

    if confirm {
        out.actions.push(Action::ToggleBin);
        st.confirm_bin_selected = None;
    } else if close {
        st.confirm_bin_selected = None;
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::i18n::Tr;
    use crate::state::{
        CompareChoice, DuplicateGroupUi, DuplicateMemberUi, GridFilter, SidebarData, SidebarScope, TeamPersonUi,
        TeamReviewUi, TeamSharedRootUi, TeamStatusUi,
    };
    use crate::theme::SystemLook;

    #[allow(clippy::too_many_arguments)]
    fn make_test_frame<'a>(
        tr: &'a Tr,
        palette: &'a Palette,
        sidebar_data: &'a SidebarData,
        scope: &'a SidebarScope,
        filter: &'a GridFilter,
        thumbs: &'a HashMap<i64, egui::TextureId>,
        thumb_sizes: &'a HashMap<i64, [u32; 2]>,
        team: Option<&'a TeamStatusUi>,
    ) -> Frame<'a> {
        Frame {
            tr,
            palette,
            roots: &[],
            sidebar_data,
            scope,
            filter,
            tabs: &[],
            items: &[],
            total_items: 0,
            selected_index: None,
            selected_count: 1,
            selected_total_bytes: 0,
            selected_items: &[],
            selected_item: None,
            selected_exif: None,
            selected_note: None,
            selected_tags: &[],
            selected_snapshots: &[],
            selected_copies: &[],
            active_copy_id: None,
            styles: &[],
            has_copied_recipe: false,
            history_entries: &[],
            history_cursor: 0,
            viewing: false,
            split_active: false,
            last_scan: None,
            progress: None,
            grid_headers: &[],
            visible_tiles: &[],
            day_bands: &[],
            grid_visible_fraction: 1.0,
            grid_tile: 160.0,
            grid_scroll_fraction: 0.0,
            grid_date_range: None,
            filmstrip_thumbs: thumbs,
            filmstrip_thumb_sizes: thumb_sizes,
            viewer_zoom_pct: None,
            viewer_visible_rect: [0.0, 0.0, 1.0, 1.0],
            compare: CompareChoice::Off,
            surround_bg: SurroundBg::Dark,
            histogram: None,
            video_playing: None,
            video_time: None,
            video_muted: false,
            video_volume: 1.0,
            log_label: None,
            recipe: None,
            can_undo_edit: false,
            can_redo_edit: false,
            full_screen: false,
            mac: true,
            leading_inset: 84.0,
            surface: "EDR",
            headroom: Some(2.0),
            fps: Some(120.0),
            cache_bytes: 64 * 1024 * 1024,
            team_status: team,
            updates_available: false,
            app_version: "0.2.0",
            settings: Settings::default(),
        }
    }

    #[test]
    fn smart_album_preserves_rejected_rating_and_pink_label_and_live_matches() {
        let tr = Tr::new(Language::English);
        let palette = Palette::new(SystemLook { dark: true, accent: None });
        let sidebar_data = SidebarData::default();
        let scope = SidebarScope::AllMedia;
        let filter = GridFilter::default();
        let thumbs = HashMap::new();
        let thumb_sizes = HashMap::new();
        let f = make_test_frame(&tr, &palette, &sidebar_data, &scope, &filter, &thumbs, &thumb_sizes, None);

        let ctx = egui::Context::default();
        let mut st = WindowUi::default();
        st.smart_album_sheet.open = true;
        st.smart_album_sheet.name = "Rejected Pink".to_owned();
        st.smart_album_sheet.live_match_count = Some(17);
        st.smart_album_sheet.predicate = SmartAlbumPredicate::all([
            SmartAlbumRule::new(SmartAlbumField::Rating, SmartAlbumOperator::Equals, SmartAlbumValue::Int(-1)),
            SmartAlbumRule::new(
                SmartAlbumField::ColorLabel,
                SmartAlbumOperator::Equals,
                SmartAlbumValue::Text(ColorLabel::Pink.xmp_name().to_owned()),
            ),
        ]);

        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
            ..Default::default()
        };
        raw.events.push(egui::Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        });

        let mut out = Output::default();
        let mut full = ctx.run_ui(raw, |ui| {
            smart_album_editor_sheet(ui.ctx(), &mut st, &f, &mut out);
        });
        full.textures_delta.clear();

        // Pressing Enter saves and preserves `SmartAlbumValue::Int(-1)` (Rejected) and `"Pink"`!
        assert!(!st.smart_album_sheet.open);
        assert_eq!(out.actions.len(), 1);
        let Action::SaveSmartAlbum { name, predicate, .. } = &out.actions[0] else {
            panic!("expected SaveSmartAlbum, got {:?}", out.actions);
        };
        assert_eq!(name, "Rejected Pink");
        let SmartAlbumPredicate::Group { children, .. } = predicate else {
            panic!("expected Group predicate");
        };
        let SmartAlbumPredicate::Rule(r0) = &children[0] else {
            panic!("expected Rule at index 0");
        };
        assert_eq!((r0.field, r0.op, &r0.value), (SmartAlbumField::Rating, SmartAlbumOperator::Equals, &SmartAlbumValue::Int(-1)));
        let SmartAlbumPredicate::Rule(r1) = &children[1] else {
            panic!("expected Rule at index 1");
        };
        assert_eq!(
            (r1.field, r1.op, &r1.value),
            (SmartAlbumField::ColorLabel, SmartAlbumOperator::Equals, &SmartAlbumValue::Text("Pink".to_owned()))
        );
    }

    #[test]
    fn export_lut_domain_and_capture_one_options_and_team_settings_render_and_dispatch() {
        let tr = Tr::new(Language::English);
        let palette = Palette::new(SystemLook { dark: true, accent: None });
        let sidebar_data = SidebarData::default();
        let scope = SidebarScope::AllMedia;
        let filter = GridFilter::default();
        let thumbs = HashMap::new();
        let thumb_sizes = HashMap::new();
        let team = TeamStatusUi {
            connected: true,
            team_name: "Studio North".to_owned(),
            author: "Marco".to_owned(),
            folder: Some(PathBuf::from("/Volumes/Shared/.mirume-team")),
            pending_ops: 0,
            synced_roots: 2,
            last_message: None,
        };
        let f = make_test_frame(&tr, &palette, &sidebar_data, &scope, &filter, &thumbs, &thumb_sizes, Some(&team));

        // 1. ExportLutSheet emits `RunExportLutWithDomain` with `log_domain`.
        let ctx_lut = egui::Context::default();
        let mut st_lut = WindowUi::default();
        st_lut.export_lut_sheet.open = true;
        st_lut.export_lut_sheet.title = "V-Log Cinema".to_owned();
        st_lut.export_lut_sheet.lumix_photo_style = true;
        st_lut.export_lut_sheet.log_domain = LutDomain::PanasonicVLog;
        st_lut.export_lut_sheet.destination = Some(PathBuf::from("/tmp/vlog.cube"));
        let mut raw_lut = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
            ..Default::default()
        };
        raw_lut.events.push(egui::Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        let mut out_lut = Output::default();
        let mut d_lut = ctx_lut.run_ui(raw_lut, |ui| {
            export_lut_sheet(ui.ctx(), &mut st_lut, &f, &mut out_lut);
        });
        d_lut.textures_delta.clear();
        assert_eq!(
            out_lut.actions,
            vec![Action::RunExportLutWithDomain {
                cube_size: 33,
                lumix_photo_style: true,
                log_domain: LutDomain::PanasonicVLog,
                title: "V-Log Cinema".to_owned(),
                destination: PathBuf::from("/tmp/vlog.cube"),
            }]
        );

        // 2. CaptureOneImportSheet emits `RunCaptureOneImportWithOptions` with checkboxes & folder mappings.
        let ctx_c1 = egui::Context::default();
        let mut st_c1 = WindowUi::default();
        st_c1.capture_one_sheet.open = true;
        st_c1.capture_one_sheet.catalog_path = Some(PathBuf::from("/Catalogs/Shoot.cocatalogdb"));
        st_c1.capture_one_sheet.import_ratings = true;
        st_c1.capture_one_sheet.import_labels = true;
        st_c1.capture_one_sheet.import_albums = false;
        st_c1.capture_one_sheet.import_keywords = true;
        st_c1.capture_one_sheet.folder_mappings = vec![
            ("/Volumes/RAID/2026".to_owned(), Some(PathBuf::from("/Users/marco/Photos/2026"))),
            ("/Volumes/RAID/Offline".to_owned(), None),
        ];
        let mut raw_c1 = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
            ..Default::default()
        };
        raw_c1.events.push(egui::Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        let mut out_c1 = Output::default();
        let mut d_c1 = ctx_c1.run_ui(raw_c1, |ui| {
            capture_one_import_sheet(ui.ctx(), &mut st_c1, &f, &mut out_c1);
        });
        d_c1.textures_delta.clear();
        assert_eq!(
            out_c1.actions,
            vec![Action::RunCaptureOneImportWithOptions {
                catalog_path: PathBuf::from("/Catalogs/Shoot.cocatalogdb"),
                import_ratings: true,
                import_labels: true,
                import_albums: false,
                import_keywords: true,
                folder_mappings: vec![(
                    "/Volumes/RAID/2026".to_owned(),
                    PathBuf::from("/Users/marco/Photos/2026")
                )],
            }]
        );

        // 3. Settings (General confirm_clear_cache, Immich, Team shared roots / people / active reviews) + Duplicates render cleanly.
        let ctx_s = egui::Context::default();
        let mut st_s = WindowUi {
            settings_open: true,
            confirm_clear_cache: true,
            ..WindowUi::default()
        };
        st_s.extra.team_shared_roots = vec![
            TeamSharedRootUi {
                id: "root-1".to_owned(),
                label: "2026 Editorial".to_owned(),
                local_path: Some(PathBuf::from("/Photos/2026")),
            },
            TeamSharedRootUi { id: "root-2".to_owned(), label: "Archive".to_owned(), local_path: None },
        ];
        st_s.extra.team_people = vec![TeamPersonUi {
            author: "Elena".to_owned(),
            active_scope: Some("Selects".to_owned()),
            online: true,
        }];
        st_s.extra.team_reviews = vec![TeamReviewUi {
            scope_key: "album:10".to_owned(),
            scope_label: "Selects".to_owned(),
            claimed_by: "Marco".to_owned(),
            claimed_by_self: true,
        }];
        st_s.duplicates_sheet.open = true;
        st_s.duplicates_sheet.groups = vec![DuplicateGroupUi {
            hash_hex: "0123456789abcdef".to_owned(),
            members: vec![
                DuplicateMemberUi {
                    key: 1,
                    filename: "A.RAF".to_owned(),
                    path: PathBuf::from("/A.RAF"),
                    bytes: 1024,
                    keeper: true,
                },
                DuplicateMemberUi {
                    key: 2,
                    filename: "A_copy.RAF".to_owned(),
                    path: PathBuf::from("/A_copy.RAF"),
                    bytes: 1024,
                    keeper: false,
                },
            ],
        }];
        st_s.duplicates_sheet.selected_trash_keys.insert(2);

        for tab in [SettingsTab::General, SettingsTab::Immich, SettingsTab::Team] {
            st_s.settings_tab = tab;
            let mut out_s = Output::default();
            let raw_s = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 860.0))),
                ..Default::default()
            };
            let mut d_s = ctx_s.run_ui(raw_s, |ui| {
                show_all_dialogs(ui, &mut st_s, &f, &mut out_s);
            });
            d_s.textures_delta.clear();
        }
    }

    #[test]
    fn confirm_bin_selected_dialog_return_cancels_and_cmd_backspace_confirms() {
        let tr = Tr::new(Language::English);
        let palette = Palette::new(SystemLook { dark: true, accent: None });
        let data = SidebarData::default();
        let scope = SidebarScope::AllMedia;
        let filter = GridFilter::default();
        let thumbs = HashMap::new();
        let thumb_sizes = HashMap::new();
        let f = make_test_frame(&tr, &palette, &data, &scope, &filter, &thumbs, &thumb_sizes, None);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));

        // 1. Escape closes the dialog without emitting ToggleBin.
        let ctx_esc = egui::Context::default();
        let mut st_esc = WindowUi {
            confirm_bin_selected: Some(crate::state::ConfirmBinState {
                count: 1,
                single_name: Some("DSCF0001.RAF".to_owned()),
            }),
            ..WindowUi::default()
        };
        assert!(st_esc.has_open_modal());
        let mut raw_esc = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
        raw_esc.events.push(egui::Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        let mut out_esc = Output::default();
        let mut full_esc = ctx_esc.run_ui(raw_esc, |ui| {
            show_all_dialogs(ui, &mut st_esc, &f, &mut out_esc);
        });
        full_esc.textures_delta.clear();
        assert!(st_esc.confirm_bin_selected.is_none());
        assert!(!out_esc.actions.contains(&Action::ToggleBin));

        // 2. Return is the *default* button = Cancel: it must never confirm a destructive action.
        let run = |key: Key, modifiers: Modifiers| {
            let ctx = egui::Context::default();
            let mut st = WindowUi {
                confirm_bin_selected: Some(crate::state::ConfirmBinState { count: 3, single_name: None }),
                ..WindowUi::default()
            };
            let mut raw = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            raw.events.push(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers });
            let mut out = Output::default();
            let mut full = ctx.run_ui(raw, |ui| {
                show_all_dialogs(ui, &mut st, &f, &mut out);
            });
            full.textures_delta.clear();
            (st.confirm_bin_selected.is_none(), out.actions.contains(&Action::ToggleBin))
        };
        assert_eq!(run(Key::Enter, Modifiers::NONE), (true, false), "Return cancels, never bins");

        // 3. ⌘⌫ is the explicit keyboard confirmation.
        assert_eq!(run(Key::Backspace, Modifiers::COMMAND), (true, true));

        // 4. Plain Backspace/Delete does nothing.
        assert_eq!(run(Key::Backspace, Modifiers::NONE), (false, false));
    }

    #[test]
    fn standalone_settings_window_renders_all_tabs_and_closes_on_escape() {
        let tr = Tr::new(Language::English);
        let data = SidebarData::default();
        let scope = SidebarScope::AllMedia;
        let filter = GridFilter::default();
        let thumbs = HashMap::new();
        let thumb_sizes = HashMap::new();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 560.0));

        for dark in [true, false] {
            let palette = Palette::new(SystemLook { dark, accent: None });
            let f = make_test_frame(&tr, &palette, &data, &scope, &filter, &thumbs, &thumb_sizes, None);
            let ctx = egui::Context::default();
            let mut st = WindowUi { settings_open: true, ..WindowUi::default() };

            for tab in [SettingsTab::General, SettingsTab::Immich, SettingsTab::Team] {
                st.settings_tab = tab;
                let raw = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
                let mut out = Output::default();
                let mut full = ctx.run_ui(raw, |ui| {
                    out = settings_window_ui(ui, &mut st, &f);
                });
                full.textures_delta.clear();
                assert!(st.settings_open);
                assert!(!full.shapes.is_empty());
            }

            let mut raw_esc = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            raw_esc.events.push(egui::Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            });
            let mut full = ctx.run_ui(raw_esc, |ui| {
                let _ = settings_window_ui(ui, &mut st, &f);
            });
            full.textures_delta.clear();
            assert!(!st.settings_open, "Escape should close standalone Settings window");
        }
    }

    /// Drives `header_search_field` through focus + one key press; returns
    /// `(text, still_focused, focus_area)`.
    fn search_field_after_key(initial: &str, key: Key) -> (String, bool, crate::state::KeyboardFocusArea) {
        let palette = Palette::new(SystemLook { dark: true, accent: None });
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 200.0));
        let mut text = initial.to_owned();
        let mut area = crate::state::KeyboardFocusArea::Sidebar;
        let mut frame = |events: Vec<egui::Event>, request: bool| {
            let raw = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
            let mut focused = false;
            let mut full = ctx.run_ui(raw, |ui| {
                crate::grid_ui::header_search_field(ui, &palette, &mut text, "Search", 160.0, request, &mut area);
                focused = ui.ctx().text_edit_focused();
            });
            full.textures_delta.clear();
            focused
        };
        frame(vec![], true);
        assert!(frame(vec![], false), "search field takes focus when requested");
        let press = egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
        frame(vec![press], false);
        let focused = frame(vec![], false);
        (text, focused, area)
    }

    #[test]
    fn search_field_blurs_on_return_down_and_second_escape() {
        use crate::state::KeyboardFocusArea::Grid;
        let (_, focused, area) = search_field_after_key("sunset", Key::Enter);
        assert!(!focused && area == Grid, "Return blurs and hands focus to the grid");
        let (_, focused, area) = search_field_after_key("sunset", Key::ArrowDown);
        assert!(!focused && area == Grid, "Down moves focus to the grid");
        let (text, focused, _) = search_field_after_key("sunset", Key::Escape);
        assert!(text.is_empty() && focused, "first Escape clears but keeps focus");
        let (_, focused, area) = search_field_after_key("", Key::Escape);
        assert!(!focused && area == Grid, "Escape on an empty field blurs");
    }

    #[test]
    fn open_sheets_block_menu_commands_but_popovers_and_activity_do_not() {
        let mut st = WindowUi::default();
        assert!(!st.blocks_commands());
        st.activity_sheet.open = true;
        st.note_popover_open = true;
        assert!(!st.blocks_commands(), "activity panel and popovers are non-modal");
        st.import_sheet.open = true;
        assert!(st.blocks_commands());
        st.import_sheet.open = false;
        st.confirm_bin_selected = Some(crate::state::ConfirmBinState { count: 1, single_name: None });
        assert!(st.blocks_commands());
    }

    #[test]
    fn sheet_dims_scrim_and_takes_initial_focus_in_first_text_field() {
        let tr = Tr::new(Language::English);
        let palette = Palette::new(SystemLook { dark: false, accent: None });
        let data = SidebarData::default();
        let scope = SidebarScope::AllMedia;
        let filter = GridFilter::default();
        let thumbs = HashMap::new();
        let sizes = HashMap::new();
        let f = make_test_frame(&tr, &palette, &data, &scope, &filter, &thumbs, &sizes, None);
        let ctx = egui::Context::default();
        let mut st = WindowUi::default();
        st.smart_album_sheet.open = true;
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0));
        let mut run = || {
            let raw = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            let mut out = Output::default();
            let mut full = ctx.run_ui(raw, |ui| show_all_dialogs(ui, &mut st, &f, &mut out));
            full.textures_delta.clear();
        };
        run();
        run();
        assert!(ctx.text_edit_focused(), "name field of the new sheet is focused initially");
    }
}
