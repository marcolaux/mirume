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
    confirm_bin_selected_dialog(ctx, st, f, out);
    confirm_empty_bin_dialog(ctx, st, f, out);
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

/// Confirmation modal before moving selected Grid item(s) to the Bin via keyboard shortcut.
pub fn confirm_bin_selected_dialog(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let Some(pending) = st.confirm_bin_selected.clone() else {
        return;
    };
    let title = if pending.count == 1
        && let Some(name) = pending.single_name.as_deref()
    {
        f.tr.t_args("confirm-bin-title-named", &[("name", fluent_bundle::FluentValue::from(name))])
    } else {
        f.tr.count("confirm-bin-title-count", pending.count.max(1))
    };
    let body = f.tr.t("confirm-bin-body");
    let bin_lbl = f.tr.t("ctx-move-to-bin");
    let cancel_lbl = f.tr.t("export-cancel");

    match design::confirm_destructive_sheet(
        ctx,
        f.palette,
        "confirm-bin-selected-dialog",
        &title,
        &body,
        &bin_lbl,
        &cancel_lbl,
    ) {
        ConfirmOutcome::Confirmed => {
            out.actions.push(Action::ToggleBin);
            st.confirm_bin_selected = None;
        }
        ConfirmOutcome::Cancelled => {
            st.confirm_bin_selected = None;
        }
        ConfirmOutcome::Pending => {}
    }
}

/// Window-level HIG-safe confirmation modal before permanently emptying the Bin.
pub fn confirm_empty_bin_dialog(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    if !st.confirm_empty_bin {
        return;
    }
    let bin_count = f.sidebar_data.binned_count;
    let title = f.tr.t("confirm-empty-bin-title");
    let body = if bin_count > 0 {
        f.tr.count("confirm-empty-bin-body-count", bin_count)
    } else {
        f.tr.t("confirm-empty-bin-body")
    };
    let confirm_lbl = f.tr.t("confirm-empty-bin-action");
    let cancel_lbl = f.tr.t("export-cancel");

    match design::confirm_destructive_sheet(
        ctx,
        f.palette,
        "confirm-empty-bin",
        &title,
        &body,
        &confirm_lbl,
        &cancel_lbl,
    ) {
        ConfirmOutcome::Confirmed => {
            st.confirm_empty_bin = false;
            out.actions.push(Action::EmptyBin);
        }
        ConfirmOutcome::Cancelled => {
            st.confirm_empty_bin = false;
        }
        ConfirmOutcome::Pending => {}
    }
}

