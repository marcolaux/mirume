//! Window chrome orchestrator: delegates to the dedicated macOS-parity modules
//! (`viewer_ui::top_chrome_bar`, `sidebar`, `grid_ui`, `viewer_ui`, `inspector`),
//! plus status bar, empty state, drop overlay, Settings, and About windows.
//!
//! The chrome never mutates library state directly: it returns [`Action`]s
//! routed through `App` and the command registry (Design Rule 1).

use egui::{Align, Align2, Color32, FontId, Layout, Pos2, Rect, RichText, Stroke, StrokeKind, Vec2};
use mirume_core::{CommandId, catalog};

use crate::grid_ui;
use crate::i18n::Language;
use crate::icons::{self, Icon};
use crate::inspector;
use crate::sidebar;
use crate::theme::semibold;
use crate::viewer_ui;

pub use crate::state::{
    Action, AlbumEntry, CompareChoice, CopyEntry, EditMode, EditTab, ExportFormatChoice, ExportSheetState,
    FilmstripEdge, FolderNode, Frame, GridFilter, GridHeader, GridKey, InspectorFace, KindFilter, Output,
    PasteEditsState, RatingFilter, RootEntry, Settings, SidebarData, SidebarScope, SnapshotEntry, SortMode,
    StyleEntry, SurroundBg, TabHeader, TabKind, VisibleTile, WindowUi,
};

pub const TOOLBAR_HEIGHT: f32 = viewer_ui::TOP_CHROME_HEIGHT;
pub const STATUS_HEIGHT: f32 = 24.0;
pub const TRAFFIC_LIGHT_INSET: f32 = 92.0;

fn cmd(id: CommandId) -> Action {
    Action::Command(id, Vec::new())
}

pub fn show(ui: &mut egui::Ui, st: &mut WindowUi, f: Frame<'_>) -> Output {
    let mut out = Output::default();
    let p = f.palette;

    if !st.focus_mode {
        viewer_ui::top_chrome_bar(ui, st, &f, &mut out);
        status_bar(ui, &f, &mut out);
        if st.sidebar {
            sidebar::show(ui, st, &f, &mut out);
        }
        if st.inspector {
            inspector::show(ui, st, &f, &mut out);
        }
    }

    egui::CentralPanel::no_frame().show(ui, |ui| {
        let rect = ui.max_rect();
        if st.force_viewer {
            out.content = Some(rect);
            if st.animate_overlay {
                moving_panel(ui, rect, st, &f);
            }
        } else if f.roots.is_empty() {
            if f.progress.is_some() {
                ui.painter().rect_filled(rect, 0.0, p.content);
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(rect)
                        .layout(Layout::centered_and_justified(egui::Direction::TopDown)),
                    |ui| {
                        ui.horizontal_centered(|ui| {
                            ui.add(egui::Spinner::new().size(14.0).color(p.secondary));
                            ui.label(RichText::new(f.progress.unwrap_or_default()).color(p.secondary));
                        });
                    },
                );
            } else {
                empty_state(ui, rect, &f, &mut out);
            }
        } else if f.split_active && !st.focus_mode {
            // Side-by-side Split View: Grid on the left (44%), live Viewer on the right (56%).
            let split_x = (rect.min.x + rect.width() * 0.44).round();
            let left_full = Rect::from_min_max(rect.min, Pos2::new(split_x, rect.max.y));
            let right_full = Rect::from_min_max(Pos2::new((split_x + 1.0).min(rect.max.x), rect.min.y), rect.max);

            let left_grid = show_grid_column(ui, left_full, st, &f, &mut out);
            ui.painter().vline(split_x + 0.5, rect.y_range(), Stroke::new(1.0, p.hairline));
            let right_photo = viewer_ui::viewer_area(ui, right_full, st, &f, &mut out);

            out.content = Some(left_grid);
            out.split_secondary = Some(right_photo);
        } else if f.viewing && f.selected_item.is_some() {
            let photo = viewer_ui::viewer_area(ui, rect, st, &f, &mut out);
            out.content = Some(photo);
        } else {
            let grid_rect = show_grid_column(ui, rect, st, &f, &mut out);
            out.content = Some(grid_rect);
        }

        if st.hovered_files > 0 {
            drop_overlay(ui, rect, st.hovered_files, &f);
        }
    });

    viewer_ui::export_sheet(ui.ctx(), st, &f, &mut out);
    viewer_ui::paste_edits_sheet(ui.ctx(), st, &f, &mut out);
    settings_window(ui.ctx(), st, &f, &mut out);
    about_window(ui.ctx(), st, &f);
    out
}

/// Renders the per-grid `GridHeaderBar`, optional `ScopeChipRow`, and
/// transparent GPU `grid_overlay` inside `area`, returning the exact GPU grid rect.
fn show_grid_column(
    ui: &mut egui::Ui,
    area: Rect,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) -> Rect {
    let mut top = area.min.y;
    let header_rect = Rect::from_min_max(
        Pos2::new(area.min.x, top),
        Pos2::new(area.max.x, (top + grid_ui::GRID_HEADER_HEIGHT).min(area.max.y)),
    );
    ui.scope_builder(egui::UiBuilder::new().max_rect(header_rect), |ui| {
        grid_ui::header_bar(ui, st, f, out);
    });
    top = header_rect.max.y;

    let has_chips = f.scope != &SidebarScope::AllMedia || f.filter.has_active_filters();
    if has_chips && top + 26.0 < area.max.y {
        let chip_rect = Rect::from_min_max(Pos2::new(area.min.x, top), Pos2::new(area.max.x, top + 26.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(chip_rect), |ui| {
            grid_ui::scope_chip_row(ui, f, out);
        });
        top = chip_rect.max.y;
    }

    let grid_rect = Rect::from_min_max(Pos2::new(area.min.x, top), area.max);
    grid_ui::grid_overlay(ui, grid_rect, f, out);
    grid_rect
}

// ---- empty state, drop overlay, status bar ---------------------------------------

fn empty_state(ui: &mut egui::Ui, rect: Rect, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;
    ui.painter().rect_filled(rect, 0.0, p.content);
    let card = Rect::from_center_size(rect.center(), Vec2::new(rect.width().min(440.0) - 32.0, 224.0));
    dashed_round_rect(ui.painter(), card, 14.0, Stroke::new(1.5, p.tertiary));
    ui.scope_builder(
        egui::UiBuilder::new().max_rect(card.shrink(20.0)).layout(Layout::top_down(Align::Center)),
        |ui| {
            ui.add_space(14.0);
            let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(30.0), egui::Sense::hover());
            icons::paint(ui.painter(), icon_rect, Icon::FolderOpen, p.accent);
            ui.add_space(10.0);
            ui.label(RichText::new(f.tr.t("empty-title")).font(FontId::new(19.0, semibold())).color(p.text));
            ui.add_space(4.0);
            ui.label(RichText::new(f.tr.t("empty-body")).color(p.secondary));
            ui.add_space(14.0);
            if ui.button(f.tr.t("empty-add")).clicked() {
                out.actions.push(cmd(catalog::LIBRARY_ADD_FOLDER));
            }
        },
    );
}

fn dashed_round_rect(painter: &egui::Painter, rect: Rect, radius: f32, stroke: Stroke) {
    let r = radius;
    let edges = [
        (Pos2::new(rect.min.x + r, rect.min.y), Pos2::new(rect.max.x - r, rect.min.y)),
        (Pos2::new(rect.max.x, rect.min.y + r), Pos2::new(rect.max.x, rect.max.y - r)),
        (Pos2::new(rect.max.x - r, rect.max.y), Pos2::new(rect.min.x + r, rect.max.y)),
        (Pos2::new(rect.min.x, rect.max.y - r), Pos2::new(rect.min.x, rect.min.y + r)),
    ];
    for (a, b) in edges {
        painter.extend(egui::Shape::dashed_line(&[a, b], stroke, 6.0, 5.0));
    }
    let corners = [
        (Pos2::new(rect.min.x + r, rect.min.y + r), 180.0f32),
        (Pos2::new(rect.max.x - r, rect.min.y + r), 270.0),
        (Pos2::new(rect.max.x - r, rect.max.y - r), 0.0),
        (Pos2::new(rect.min.x + r, rect.max.y - r), 90.0),
    ];
    for (c, start) in corners {
        let pts: Vec<Pos2> = (0..=8)
            .map(|i| {
                let a = (start + 90.0 * i as f32 / 8.0).to_radians();
                c + Vec2::new(a.cos(), a.sin()) * r
            })
            .collect();
        painter.add(egui::Shape::line(pts, stroke));
    }
}

fn moving_panel(ui: &mut egui::Ui, rect: Rect, st: &mut WindowUi, f: &Frame<'_>) {
    let t = st.epoch.get_or_insert_with(std::time::Instant::now).elapsed().as_secs_f32();
    let size = Vec2::new(340.0, 76.0);
    let travel = (rect.width() - size.x - 48.0).max(0.0);
    let x = rect.min.x + 24.0 + travel * (0.5 + 0.5 * (t * 1.1).sin());
    let y = rect.min.y + 40.0 + 30.0 * (0.5 + 0.5 * (t * 1.7).cos());
    let panel = Rect::from_min_size(Pos2::new(x, y), size);
    let painter = ui.painter();
    painter.rect(panel, 12.0, f.palette.hud, Stroke::new(1.0, Color32::from_white_alpha(0x40)), StrokeKind::Inside);
    painter.text(
        panel.min + Vec2::new(16.0, 22.0),
        Align2::LEFT_CENTER,
        "egui over the photo, one swapchain",
        FontId::proportional(14.0),
        Color32::WHITE,
    );
    painter.text(
        panel.min + Vec2::new(16.0, 48.0),
        Align2::LEFT_CENTER,
        format!("t = {t:6.2} s"),
        FontId::proportional(11.0),
        Color32::from_white_alpha(0xb0),
    );
    ui.ctx().request_repaint();
}

fn drop_overlay(ui: &mut egui::Ui, rect: Rect, count: usize, f: &Frame<'_>) {
    let p = f.palette;
    let painter = ui.painter();
    let inner = rect.shrink(10.0);
    painter.rect_filled(inner, 12.0, p.accent.gamma_multiply(0.18));
    painter.rect_stroke(inner, 12.0, Stroke::new(2.5, p.accent), StrokeKind::Inside);
    painter.text(inner.center() - Vec2::new(0.0, 12.0), Align2::CENTER_CENTER, f.tr.t("drop-title"), FontId::new(20.0, semibold()), p.text);
    painter.text(
        inner.center() + Vec2::new(0.0, 14.0),
        Align2::CENTER_CENTER,
        f.tr.count("drop-body", count),
        FontId::proportional(13.0),
        p.secondary,
    );
}

fn status_bar(ui: &mut egui::Ui, f: &Frame<'_>, _out: &mut Output) {
    let p = f.palette;
    egui::Panel::bottom("status")
        .exact_size(STATUS_HEIGHT)
        .resizable(false)
        .show_separator_line(false)
        .frame(egui::Frame::new().fill(p.toolbar).inner_margin(egui::Margin::symmetric(12, 0)))
        .show(ui, |ui| {
            let rect = ui.max_rect().expand2(Vec2::new(12.0, 0.0));
            ui.painter().hline(rect.x_range(), rect.min.y + 0.5, Stroke::new(1.0, p.hairline));
            ui.horizontal_centered(|ui| {
                let small = |t: String| RichText::new(t).size(11.5).color(p.secondary);
                if f.selected_count > 1 {
                    ui.label(small(format!(
                        "{} · {}",
                        f.tr.count("inspector-multi-selected", f.selected_count),
                        format_size(f.selected_total_bytes)
                    )));
                } else {
                    ui.label(small(f.tr.count("status-items", f.total_items)));
                }
                if let Some(progress) = f.progress {
                    ui.label(small("·".into()));
                    ui.add(egui::Spinner::new().size(11.0).color(p.secondary));
                    ui.label(small(progress.to_owned()));
                } else if let Some(scan) = f.last_scan {
                    ui.label(small("·".into()));
                    ui.label(small(f.tr.t_args(
                        "status-scanned",
                        &[("files", scan.files_seen.into()), ("seconds", format!("{:.2}", scan.seconds).into())],
                    )));
                    let unreadable = scan.unreadable_dirs + scan.unreadable_files;
                    if unreadable > 0 {
                        ui.label(small("·".into()));
                        ui.label(small(f.tr.count("status-unreadable", unreadable)));
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some(fps) = f.fps {
                        ui.label(small(format!("{fps:.0} fps")));
                    }
                    ui.label(small(f.surface.to_owned()));
                });
            });
        });
}

// ---- small windows ----------------------------------------------------------------

fn settings_window(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let mut open = st.settings_open;
    let mut s = f.settings;
    egui::Window::new(f.tr.t("settings-title"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, -40.0])
        .show(ctx, |ui| {
            egui::Grid::new("settings").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
                ui.label(f.tr.t("settings-language"));
                let label = |l: Option<Language>| match l {
                    None => f.tr.t("settings-language-system"),
                    Some(Language::English) => "English".to_owned(),
                    Some(Language::German) => "Deutsch".to_owned(),
                };
                egui::ComboBox::from_id_salt("language").selected_text(label(s.language)).show_ui(ui, |ui| {
                    for l in [None, Some(Language::English), Some(Language::German)] {
                        ui.selectable_value(&mut s.language, l, label(l));
                    }
                });
                ui.end_row();
                ui.label(f.tr.t("settings-frame-rate"));
                ui.horizontal(|ui| {
                    ui.radio_value(&mut s.cap_60, false, f.tr.t("settings-frame-rate-display"));
                    ui.radio_value(&mut s.cap_60, true, f.tr.t("settings-frame-rate-60"));
                });
                ui.end_row();
                ui.label("");
                ui.checkbox(&mut s.animate, f.tr.t("settings-animate"));
                ui.end_row();
                ui.label(f.tr.t("settings-updates"));
                ui.vertical(|ui| {
                    ui.label(RichText::new(f.app_version).color(f.palette.secondary));
                    if f.updates_available {
                        ui.checkbox(&mut s.auto_check_updates, f.tr.t("settings-auto-check"));
                        if ui.button(f.tr.t("settings-check-now")).clicked() {
                            out.actions.push(cmd(catalog::APP_CHECK_UPDATES));
                        }
                    } else {
                        ui.label(RichText::new(f.tr.t("settings-updates-unavailable")).size(11.5).color(f.palette.secondary));
                    }
                });
                ui.end_row();
            });
        });
    st.settings_open = open;
    if s != f.settings {
        out.actions.push(Action::Settings(s));
    }
}

fn about_window(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>) {
    let mut open = st.about_open;
    let mut close = false;
    egui::Window::new(f.tr.t("about-title"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .title_bar(false)
        .anchor(Align2::CENTER_CENTER, [0.0, -40.0])
        .fixed_size([300.0, 0.0])
        .show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(10.0);
                ui.label(RichText::new(f.tr.t("app-name")).font(FontId::new(22.0, semibold())));
                ui.label(RichText::new(format!("{} (rust-rewrite, M4 macOS)", env!("CARGO_PKG_VERSION"))).color(f.palette.secondary));
                ui.add_space(8.0);
                ui.label(f.tr.t("about-body"));
                ui.add_space(10.0);
                if ui.button(f.tr.t("about-close")).clicked() {
                    close = true;
                }
                ui.add_space(4.0);
            });
        });
    st.about_open = open && !close;
}

// ---- formatting --------------------------------------------------------------------

pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1000.0 && u < UNITS.len() - 1 {
        v /= 1000.0;
        u += 1;
    }
    if u == 0 { format!("{bytes} B") } else { format!("{v:.1} {}", UNITS[u]) }
}

/// Formats a day number (days since 1970-01-01) as `YYYY-MM-DD`.
pub fn format_day(days: i32) -> String {
    let z = i64::from(days) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// `YYYY-MM-DD HH:MM` in UTC.
pub fn format_time(t: std::time::SystemTime) -> String {
    let secs = match t.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(_) => return String::new(),
    };
    let days = secs.div_euclid(86_400) as i32;
    let rem = secs.rem_euclid(86_400);
    format!("{} {:02}:{:02}", format_day(days), rem / 3600, (rem % 3600) / 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(format_size(999), "999 B");
        assert_eq!(format_size(1_500_000), "1.5 MB");
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_765_548_000);
        assert_eq!(format_time(t), "2025-12-12 14:00");
        assert_eq!(format_day(0), "1970-01-01");
    }
}
