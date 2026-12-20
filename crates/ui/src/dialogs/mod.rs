//! Modal & sheet dialogs: `SmartAlbumEditorSheet`, Capture One–style
//! Multi-Recipe `ExportSheet` & floating Liquid Glass `ExportProgressPill`,
//! `ImportSheet`, `RelinkSheet`, `DuplicatesSheet`, `CaptureOneImportSheet`,
//! `ExportLutSheet` (`#LUMIXPHOTOSTYLE`), 3-tab `SettingsSheet` (`General`,
//! `Immich`, `Team`), and `ActivitySheet` (`⌥⌘0`).

use egui::{Key, Modifiers};

use crate::design::{self, ConfirmOutcome};
use crate::state::{Action, Frame, Output, WindowUi};
use crate::theme;

mod activity_updates;
mod export;
mod import_catalog;
mod settings;
#[cfg(test)]
mod tests;

pub use activity_updates::{activity_sheet, update_sheet};
pub use export::{export_lut_sheet, export_progress_pill, multi_recipe_export_sheet};
pub use import_catalog::{
    capture_one_import_sheet, duplicates_sheet, import_sheet, relink_sheet, smart_album_editor_sheet,
};
pub use settings::{settings_sheet, settings_window_ui};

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
    confirm_leave_team_dialog(ctx, st, f, out);
    update_sheet(ctx, st, f, out);
    activity_sheet(ctx, st, f, out);
    confirm_trash_dialog(ctx, st, f, out);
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
// 10. Destructive Confirmation Sheets (HIG-Safe)
// ============================================================================

/// HIG-safe confirmation sheet before disconnecting from a shared `.mirume-team`.
pub fn confirm_leave_team_dialog(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    if !st.confirm_leave_team {
        return;
    }
    let title = f.tr.t("confirm-leave-team");
    let body = f.tr.t("confirm-leave-team-body");
    let leave_lbl = f.tr.t("team-leave");
    let cancel_lbl = f.tr.t("export-cancel");
    match design::confirm_destructive_sheet(
        ctx,
        f.palette,
        "confirm-leave-team-dialog",
        &title,
        &body,
        &leave_lbl,
        &cancel_lbl,
    ) {
        ConfirmOutcome::Confirmed => {
            st.confirm_leave_team = false;
            out.actions.push(Action::TeamLeave);
        }
        ConfirmOutcome::Cancelled => {
            st.confirm_leave_team = false;
        }
        ConfirmOutcome::Pending => {}
    }
}

/// Unified HIG-safe window-level confirmation sheet before moving real files
/// to the system OS Trash and/or removing virtual copies from the catalog.
pub fn confirm_trash_dialog(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let Some(pending) = st.confirm_trash.clone() else {
        return;
    };
    let size_str = crate::trash_ui::format_byte_size(pending.total_bytes);

    let (title, body, confirm_lbl) = if pending.file_count > 0 && pending.virtual_copy_count > 0 {
        let title = f.tr.t_args(
            "confirm-trash-title-mixed",
            &[
                ("files", fluent_bundle::FluentValue::from(pending.file_count as i64)),
                ("copies", fluent_bundle::FluentValue::from(pending.virtual_copy_count as i64)),
            ],
        );
        let body = f.tr.t_args(
            "confirm-trash-body-mixed",
            &[
                ("files", fluent_bundle::FluentValue::from(pending.file_count as i64)),
                ("copies", fluent_bundle::FluentValue::from(pending.virtual_copy_count as i64)),
                ("size", fluent_bundle::FluentValue::from(size_str)),
            ],
        );
        (title, body, f.tr.t("confirm-trash-action-files"))
    } else if pending.file_count == 0 && pending.virtual_copy_count > 0 {
        let title = f.tr.count("confirm-trash-title-copies", pending.virtual_copy_count);
        let body = f.tr.t("confirm-trash-body-copies");
        (title, body, f.tr.t("confirm-trash-action-copies"))
    } else {
        let count = pending.file_count.max(1);
        let title = if count == 1
            && let Some(name) = pending.single_name.as_deref()
        {
            f.tr.t_args("confirm-trash-title-named", &[("name", fluent_bundle::FluentValue::from(name))])
        } else {
            f.tr.count("confirm-trash-title-files", count)
        };
        let body = f.tr.t_args(
            "confirm-trash-body-files",
            &[
                ("count", fluent_bundle::FluentValue::from(count as i64)),
                ("size", fluent_bundle::FluentValue::from(size_str)),
            ],
        );
        (title, body, f.tr.t("confirm-trash-action-files"))
    };
    let cancel_lbl = f.tr.t("export-cancel");

    match design::confirm_destructive_sheet(
        ctx,
        f.palette,
        "confirm-trash-dialog",
        &title,
        &body,
        &confirm_lbl,
        &cancel_lbl,
    ) {
        ConfirmOutcome::Confirmed => {
            let target = pending.target;
            st.confirm_trash = None;
            match target {
                crate::state::ConfirmTrashTarget::Selected => {
                    out.actions.push(Action::MoveSelectedToOsTrash);
                }
                crate::state::ConfirmTrashTarget::AllCulled => {
                    out.actions.push(Action::EmptyBin);
                }
                crate::state::ConfirmTrashTarget::ExplicitKeys(keys) => {
                    out.actions.push(Action::MoveKeysToOsTrash(keys));
                }
            }
        }
        ConfirmOutcome::Cancelled => {
            st.confirm_trash = None;
        }
        ConfirmOutcome::Pending => {}
    }
}

