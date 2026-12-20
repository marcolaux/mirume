use egui::{Align, Align2, CornerRadius, FontId, Layout, Margin, RichText, Sense, Stroke, Ui, Vec2};
use mirume_core::catalog;

use crate::design::{self, ButtonSize, ButtonVariant, ModalSheetConfig, SemanticTone, Type};
use crate::icons::{self, Icon};
use crate::state::{Action, Frame, Output, UpdateChannelUi, UpdatePhaseUi, WindowUi};
use crate::theme::{Palette, semibold};

use super::consume_escape;

pub(super) fn render_update_controls(ui: &mut Ui, p: &Palette, st: &WindowUi, f: &Frame<'_>, out: &mut Output) {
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
    let mut close = false;
    let sheet_title = f.tr.t("settings-updates");
    let outcome = design::modal_sheet_frame(
        ctx,
        p,
        ModalSheetConfig::fixed("mirume-update-sheet", Some(&sheet_title), 380.0),
        |ui, _handle| {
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
                    if design::button_secondary(ui, p, &f.tr.t("about-close")).clicked() {
                        close = true;
                    }
                });
            });
        },
    );
    if outcome.dismissed || close {
        st.update_ui.dialog_open = false;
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
                                        if entry.cancellable
                                            && !entry.finished
                                            && design::button_small(ui, p, &f.tr.t("export-cancel"), ButtonVariant::Secondary)
                                                .clicked()
                                        {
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

