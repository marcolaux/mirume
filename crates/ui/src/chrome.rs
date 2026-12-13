//! Borderless macOS window chrome orchestrator (`LibraryWindowController` parity):
//! delegates to the dedicated modules (`sidebar`, `grid_ui`, `viewer_ui`,
//! `inspector`), floating corner chrome buttons when panels are collapsed,
//! floating bottom-left progress pill, empty state, drop overlay, tabbed
//! Settings window (General + Team), Keyboard Shortcuts cheat sheet, and About.
//!
//! The chrome never mutates library state directly: it returns [`Action`]s
//! routed through `App` and the command registry (Design Rule 1).

use egui::{
    Align, Align2, Color32, CornerRadius, FontFamily, FontId, Key, Layout, Margin, Modifiers, Order, Pos2, Rect,
    RichText, Sense, Stroke, StrokeKind, Ui, Vec2,
};
use mirume_core::{CommandId, catalog};

use crate::grid_ui;
use crate::i18n::Language;
use crate::icons::{self, Icon};
use crate::inspector;
use crate::sidebar;
use crate::theme::{Palette, semibold};
use crate::viewer_ui;
use crate::widgets;

pub use crate::state::{
    Action, AlbumEntry, AlbumGroupEntry, CompareChoice, CopyEntry, CurveChannel, DayBand, EditMode, EditTab,
    ExportFormatChoice, ExportResizeChoice, ExportSheetState, FilmstripEdge, FolderNode, Frame, GridFilter,
    GridHeader, GridKey, InspectorFace, KindFilter, Output, PasteEditsState, RatingFilter, RootEntry, Settings,
    SettingsTab, SidebarData, SidebarScope, SmartAlbumEntry, SnapshotEntry, SortMode, StyleEntry, SurroundBg,
    TabHeader, TabKind, TeamStatusUi, VisibleTile, WindowUi,
};

pub const TOOLBAR_HEIGHT: f32 = grid_ui::GRID_HEADER_HEIGHT;
pub const STATUS_HEIGHT: f32 = 24.0;
pub const TRAFFIC_LIGHT_INSET: f32 = 92.0;

fn cmd(id: CommandId) -> Action {
    Action::Command(id, Vec::new())
}

pub fn show(ui: &mut egui::Ui, st: &mut WindowUi, f: Frame<'_>) -> Output {
    let mut out = Output::default();
    let p = f.palette;
    let window_rect = ui.max_rect();

    // Borderless Swift-exact layout with silky 120 Hz slide animations (0% idle CPU):
    // - Sidebar glides edge-to-edge on the left (owning top-left traffic lights + `+` + toggle).
    // - Inspector glides edge-to-edge on the right (works even in Focus Mode!).
    let want_sidebar = !st.focus_mode && st.sidebar;
    let sidebar_t = ui.ctx().animate_bool_with_time(egui::Id::unique("sidebar-panel-slide"), want_sidebar, 0.20);
    let inspector_t = ui.ctx().animate_bool_with_time(egui::Id::unique("inspector-panel-slide"), st.inspector, 0.20);

    if sidebar_t > 0.001 {
        sidebar::show_animated(ui, st, &f, &mut out, sidebar_t);
    }
    if inspector_t > 0.001 {
        inspector::show_animated(ui, st, &f, &mut out, inspector_t);
    }

    let mut progress_anchor_rect = window_rect;
    let show_tabs = (f.tabs.len() > 1 || f.split_active) && !st.focus_mode;
    let viewer_touches_top = !show_tabs && f.viewing && f.selected_item.is_some() && !f.roots.is_empty();

    egui::CentralPanel::no_frame().show(ui, |ui| {
        let full_rect = ui.max_rect();
        let mut rect = full_rect;

        // 29 pt Workspace Tab Strip ONLY when multiple tabs or Split View are active.
        if show_tabs {
            let tab_rect = Rect::from_min_max(
                rect.min,
                Pos2::new(rect.max.x, (rect.min.y + viewer_ui::TAB_STRIP_HEIGHT).min(rect.max.y)),
            );
            viewer_ui::workspace_tab_strip(ui, tab_rect, st, &f, &mut out);
            rect = Rect::from_min_max(Pos2::new(rect.min.x, tab_rect.max.y), rect.max);
        }

        progress_anchor_rect = rect;

        if st.force_viewer {
            out.content = Some(rect);
            if st.animate_overlay {
                moving_panel(ui, rect, st, &f);
            }
        } else if f.roots.is_empty() {
            if f.progress.is_some() {
                ui.painter().rect_filled(rect, 0.0, p.content);
                paint_titlebar_drag_band(ui, rect, &mut out);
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
            drop_overlay(ui, full_rect, st.hovered_files, &f);
        }
    });

    // Floating corner chrome buttons cross-fade smoothly when Sidebar / Inspector close (Swift parity).
    if !st.focus_mode {
        if sidebar_t < 0.98 {
            paint_floating_leading_chrome(ui.ctx(), window_rect, viewer_touches_top, 1.0 - sidebar_t, &f, &mut out);
        }
        if inspector_t < 0.98 {
            paint_floating_trailing_chrome(ui.ctx(), window_rect, viewer_touches_top, 1.0 - inspector_t, &f, &mut out);
        }
    }

    // Compact floating progress pill at bottom-left ONLY while scanning / generating thumbnails.
    if let Some(progress) = f.progress
        && !f.roots.is_empty()
    {
        let bottom_offset = if f.viewing && f.selected_item.is_some() {
            viewer_ui::VIEWER_HUD_HEIGHT + 12.0
        } else {
            12.0
        };
        paint_floating_progress_pill(ui.ctx(), progress_anchor_rect, bottom_offset, progress, &f);
    }

    viewer_ui::note_popover(ui.ctx(), st, &f, &mut out);
    viewer_ui::export_sheet(ui.ctx(), st, &f, &mut out);
    viewer_ui::paste_edits_sheet(ui.ctx(), st, &f, &mut out);
    settings_window(ui.ctx(), st, &f, &mut out);
    shortcuts_window(ui.ctx(), st, &f);
    about_window(ui.ctx(), st, &f);
    out
}

/// Renders the per-grid `GridHeaderBar`, optional `ScopeChipRow`, and either
/// `empty_collection_state` (when no items match / Bin is empty) or the
/// left-edge Date Timeline Scrubber + transparent GPU `grid_overlay`.
fn show_grid_column(
    ui: &mut egui::Ui,
    area: Rect,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) -> Rect {
    let mut top = area.min.y;
    let full_header_rect = Rect::from_min_max(
        Pos2::new(area.min.x, top),
        Pos2::new(area.max.x, (top + grid_ui::GRID_HEADER_HEIGHT).min(area.max.y)),
    );
    let touches_top = area.min.y <= 1.0 && !st.focus_mode;
    let header_lead = if touches_top && !st.sidebar { f.leading_inset.max(10.0) + 64.0 } else { 0.0 };
    let header_trail = if touches_top && !st.inspector && !f.split_active { 38.0 } else { 0.0 };
    if header_lead > 0.0 || header_trail > 0.0 {
        // Fill full edge-to-edge toolbar background + hairline behind the floating corner buttons.
        ui.painter().rect_filled(full_header_rect, CornerRadius::ZERO, f.palette.toolbar);
        ui.painter().hline(full_header_rect.x_range(), full_header_rect.max.y - 0.5, Stroke::new(1.0, f.palette.hairline));
    }
    let header_left = (full_header_rect.min.x + header_lead).min(full_header_rect.max.x);
    let header_right = (full_header_rect.max.x - header_trail).max((header_left + 40.0).min(full_header_rect.max.x));
    let header_rect = Rect::from_min_max(
        Pos2::new(header_left, full_header_rect.min.y),
        Pos2::new(header_right, full_header_rect.max.y),
    );
    ui.scope_builder(egui::UiBuilder::new().max_rect(header_rect), |ui| {
        grid_ui::header_bar(ui, st, f, out);
    });
    top = full_header_rect.max.y;

    let has_chips = f.scope != &SidebarScope::AllMedia || f.filter.has_active_filters();
    if has_chips && top + 26.0 < area.max.y {
        let chip_rect = Rect::from_min_max(Pos2::new(area.min.x, top), Pos2::new(area.max.x, top + 26.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(chip_rect), |ui| {
            grid_ui::scope_chip_row(ui, f, out);
        });
        top = chip_rect.max.y;
    }

    let below_rect = Rect::from_min_max(Pos2::new(area.min.x, top), area.max);
    if f.items.is_empty() && !f.roots.is_empty() {
        grid_ui::empty_collection_state(ui, below_rect, f, out);
        return below_rect;
    }

    let left_w = grid_ui::scrubber_inset(f, area.width());
    let grid_rect = if left_w > 0.0 && left_w < below_rect.width() - 40.0 {
        let scrubber_rect = Rect::from_min_max(
            below_rect.min,
            Pos2::new(below_rect.min.x + left_w, below_rect.max.y),
        );
        grid_ui::paint_date_timeline(ui, scrubber_rect, f, out);
        Rect::from_min_max(Pos2::new(scrubber_rect.max.x, below_rect.min.y), below_rect.max)
    } else {
        below_rect
    };

    grid_ui::grid_overlay(ui, grid_rect, f, out);
    grid_rect
}

// ---- floating corner chrome & progress pill --------------------------------------

fn paint_floating_leading_chrome(
    ctx: &egui::Context,
    window_rect: Rect,
    glass: bool,
    opacity: f32,
    f: &Frame<'_>,
    out: &mut Output,
) {
    let p = if glass { floating_glass_palette(f.palette) } else { *f.palette };
    let x = window_rect.min.x + f.leading_inset.max(10.0);
    let y = window_rect.min.y + 17.0 - if glass { 13.0 } else { 11.0 };
    let hit_rect = Rect::from_min_size(Pos2::new(x, y), Vec2::new(if glass { 68.0 } else { 60.0 }, if glass { 26.0 } else { 22.0 }));
    let hovered = ctx.input(|i| i.pointer.hover_pos()).is_some_and(|pos| hit_rect.expand(4.0).contains(pos));
    let hover_t = ctx.animate_bool_with_time(egui::Id::unique("floating-leading-hover"), hovered, 0.14);

    egui::Area::new(egui::Id::unique("floating-leading-chrome"))
        .order(Order::Foreground)
        .fixed_pos(Pos2::new(x, y))
        .show(ctx, |ui| {
            ui.multiply_opacity(opacity.clamp(0.0, 1.0));
            let frame = if glass { floating_glass_frame(hover_t) } else { egui::Frame::NONE };
            frame.show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if widgets::chrome_icon_button(ui, &p, Icon::Plus, false, &f.tr.t("cmd-library-add-folder"))
                        .clicked()
                    {
                        out.actions.push(cmd(catalog::LIBRARY_ADD_FOLDER));
                    }
                    if widgets::chrome_icon_button(ui, &p, Icon::Sidebar, false, &f.tr.t("toolbar-sidebar-tip"))
                        .clicked()
                    {
                        out.actions.push(cmd(catalog::VIEW_TOGGLE_SIDEBAR));
                    }
                });
            });
        });
}

fn paint_floating_trailing_chrome(
    ctx: &egui::Context,
    window_rect: Rect,
    glass: bool,
    opacity: f32,
    f: &Frame<'_>,
    out: &mut Output,
) {
    let p = if glass { floating_glass_palette(f.palette) } else { *f.palette };
    let pad = if glass { 4.0 } else { 0.0 };
    let w = 28.0 + pad * 2.0;
    let x = (window_rect.max.x - 10.0 - w).max(window_rect.min.x);
    let y = window_rect.min.y + 17.0 - if glass { 13.0 } else { 11.0 };
    let hit_rect = Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, if glass { 26.0 } else { 22.0 }));
    let hovered = ctx.input(|i| i.pointer.hover_pos()).is_some_and(|pos| hit_rect.expand(4.0).contains(pos));
    let hover_t = ctx.animate_bool_with_time(egui::Id::unique("floating-trailing-hover"), hovered, 0.14);

    egui::Area::new(egui::Id::unique("floating-trailing-chrome"))
        .order(Order::Foreground)
        .fixed_pos(Pos2::new(x, y))
        .show(ctx, |ui| {
            ui.multiply_opacity(opacity.clamp(0.0, 1.0));
            let frame = if glass { floating_glass_frame(hover_t) } else { egui::Frame::NONE };
            frame.show(ui, |ui| {
                if widgets::chrome_icon_button(ui, &p, Icon::Inspector, false, &f.tr.t("toolbar-inspector-tip"))
                    .clicked()
                {
                    out.actions.push(cmd(catalog::VIEW_TOGGLE_INSPECTOR));
                }
            });
        });
}

fn floating_glass_palette(p: &Palette) -> Palette {
    Palette {
        dark: true,
        text: Color32::from_rgb(0xf2, 0xf2, 0xf6),
        secondary: Color32::from_rgb(0xc8, 0xc8, 0xd0),
        hover: Color32::from_white_alpha(28),
        ..*p
    }
}

fn floating_glass_frame(hover_t: f32) -> egui::Frame {
    let t = hover_t.clamp(0.0, 1.0);
    let bg_alpha = (176.0 + 38.0 * t).round() as u8;
    let rim_alpha = (30.0 + 28.0 * t).round() as u8;
    egui::Frame::NONE
        .fill(Color32::from_rgba_unmultiplied(0x16, 0x16, 0x1a, bg_alpha))
        .stroke(Stroke::new(1.0, Color32::from_white_alpha(rim_alpha)))
        .corner_radius(CornerRadius::same(13))
        .inner_margin(Margin::symmetric(4, 2))
}

fn paint_floating_progress_pill(
    ctx: &egui::Context,
    content_rect: Rect,
    bottom_offset: f32,
    progress: &str,
    f: &Frame<'_>,
) {
    let p = f.palette;
    let anchor_pos = Pos2::new(content_rect.min.x + 12.0, (content_rect.max.y - bottom_offset).max(content_rect.min.y + 40.0));
    egui::Area::new(egui::Id::unique("floating-progress-pill"))
        .order(Order::Foreground)
        .pivot(Align2::LEFT_BOTTOM)
        .fixed_pos(anchor_pos)
        .interactable(false)
        .show(ctx, |ui| {
            let fill = if p.dark {
                Color32::from_rgba_unmultiplied(0x1e, 0x1e, 0x22, 224)
            } else {
                Color32::from_rgba_unmultiplied(0xf7, 0xf7, 0xf9, 236)
            };
            egui::Frame::NONE
                .fill(fill)
                .stroke(Stroke::new(1.0, p.pill_stroke))
                .corner_radius(CornerRadius::same(13))
                .inner_margin(Margin::symmetric(10, 5))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.add(egui::Spinner::new().size(11.0).color(p.accent));
                        ui.label(RichText::new(progress).size(11.5).color(p.text));
                    });
                });
        });
}

fn paint_titlebar_drag_band(ui: &mut Ui, rect: Rect, out: &mut Output) {
    let band = Rect::from_min_max(rect.min, Pos2::new(rect.max.x, (rect.min.y + 34.0).min(rect.max.y)));
    let resp = ui.interact(band, ui.make_persistent_id("empty-titlebar-drag"), Sense::click_and_drag());
    if resp.drag_started() {
        out.actions.push(Action::StartWindowDrag);
    }
    if resp.double_clicked() {
        out.actions.push(Action::ZoomWindow);
    }
}

// ---- empty state, drop overlay, test animation -----------------------------------

fn empty_state(ui: &mut egui::Ui, rect: Rect, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;
    ui.painter().rect_filled(rect, 0.0, p.content);
    paint_titlebar_drag_band(ui, rect, out);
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
        f.tr.t("viewer-standin"),
        FontId::proportional(13.0),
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
    painter.text(
        inner.center() - Vec2::new(0.0, 12.0),
        Align2::CENTER_CENTER,
        f.tr.t("drop-title"),
        FontId::new(20.0, semibold()),
        p.text,
    );
    painter.text(
        inner.center() + Vec2::new(0.0, 14.0),
        Align2::CENTER_CENTER,
        f.tr.count("drop-body", count),
        FontId::proportional(13.0),
        p.secondary,
    );
}

// ---- Settings window (General & Team tabs) ---------------------------------------

fn settings_window(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    if !st.settings_open {
        return;
    }

    let p = f.palette;
    let mut open = st.settings_open;
    if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        open = false;
    }
    let mut s = f.settings;

    egui::Window::new(f.tr.t("settings-title"))
        .id(egui::Id::unique("mirume-settings-window"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, -32.0])
        .fixed_size([460.0, 0.0])
        .show(ctx, |ui| {
            // Centered General | Team tab pill.
            let general_lbl = f.tr.t("settings-tab-general");
            let team_lbl = f.tr.t("settings-tab-team");
            ui.vertical_centered(|ui| {
                widgets::mode_pill(
                    ui,
                    p,
                    &mut st.settings_tab,
                    &[
                        (SettingsTab::General, Icon::Wrench, &general_lbl),
                        (SettingsTab::Team, Icon::FolderOpen, &team_lbl),
                    ],
                );
            });
            ui.add_space(10.0);
            ui.separator();
            ui.add_space(8.0);

            match st.settings_tab {
                SettingsTab::General => settings_general_tab(ui, p, &mut s, f, out),
                SettingsTab::Team => settings_team_tab(ui, p, st, f, out),
            }
        });

    st.settings_open = open;
    if s != f.settings {
        out.actions.push(Action::Settings(s));
    }
}

fn settings_general_tab(ui: &mut Ui, p: &Palette, s: &mut Settings, f: &Frame<'_>, out: &mut Output) {
    egui::Grid::new("settings-general-grid").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
        // Language selector
        ui.label(f.tr.t("settings-language"));
        let label = |l: Option<Language>| match l {
            None => f.tr.t("settings-language-system"),
            Some(Language::English) => "English".to_owned(),
            Some(Language::German) => "Deutsch".to_owned(),
        };
        egui::ComboBox::from_id_salt("settings-language-combo")
            .selected_text(label(s.language))
            .show_ui(ui, |ui| {
                for l in [None, Some(Language::English), Some(Language::German)] {
                    ui.selectable_value(&mut s.language, l, label(l));
                }
            });
        ui.end_row();

        // Frame Rate
        ui.label(f.tr.t("settings-frame-rate"));
        ui.horizontal(|ui| {
            ui.radio_value(&mut s.cap_60, false, f.tr.t("settings-frame-rate-display"));
            ui.radio_value(&mut s.cap_60, true, f.tr.t("settings-frame-rate-60"));
        });
        ui.end_row();

        // Write ratings to .xmp sidecars
        ui.label("");
        ui.checkbox(&mut s.write_xmp_ratings, f.tr.t("settings-xmp-ratings"));
        ui.end_row();

        // Default Viewer Background (4 clickable swatches)
        ui.label(f.tr.t("settings-viewer-bg"));
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let choices = [
                (SurroundBg::Black, Color32::from_rgb(0x06, 0x06, 0x07), f.tr.t("viewer-bg-black")),
                (SurroundBg::Dark, Color32::from_rgb(0x1b, 0x1b, 0x1e), f.tr.t("viewer-bg-dark")),
                (SurroundBg::MidGrey, Color32::from_rgb(0x7d, 0x7d, 0x82), f.tr.t("viewer-bg-grey")),
                (SurroundBg::White, Color32::from_rgb(0xf4, 0xf4, 0xf6), f.tr.t("viewer-bg-white")),
            ];
            for (bg, swatch, tip) in choices {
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

        // Thumbnail Cache size + Clear Cache button
        ui.label(f.tr.t("settings-cache"));
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format_size(f.cache_bytes))
                    .font(FontId::new(12.0, FontFamily::Monospace))
                    .color(p.secondary),
            );
            ui.add_space(6.0);
            if ui.button(f.tr.t("settings-cache-clear")).clicked() {
                out.actions.push(Action::ClearThumbnailCache);
            }
        });
        ui.end_row();

        // Updates
        ui.label(f.tr.t("settings-updates"));
        ui.vertical(|ui| {
            ui.label(RichText::new(f.app_version).color(p.secondary));
            if f.updates_available {
                ui.checkbox(&mut s.auto_check_updates, f.tr.t("settings-auto-check"));
                if ui.button(f.tr.t("settings-check-now")).clicked() {
                    out.actions.push(cmd(catalog::APP_CHECK_UPDATES));
                }
            } else {
                ui.label(RichText::new(f.tr.t("settings-updates-unavailable")).size(11.5).color(p.secondary));
            }
        });
        ui.end_row();
    });
}

fn settings_team_tab(ui: &mut Ui, p: &Palette, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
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

        egui::Grid::new("settings-team-connected-grid").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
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
            ui.label(RichText::new(f.tr.t("team-not-connected")).font(FontId::new(13.0, semibold())).color(p.secondary));
        });
        ui.add_space(10.0);

        egui::Grid::new("settings-team-disconnected-grid").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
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

// ---- Keyboard Shortcuts window (`⌘/` / `?`) -------------------------------------

fn shortcuts_window(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>) {
    if !st.shortcuts_open {
        return;
    }

    let p = f.palette;
    let mut open = st.shortcuts_open;
    if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        open = false;
    }

    egui::Window::new(f.tr.t("shortcuts-title"))
        .id(egui::Id::unique("mirume-shortcuts-window"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, -16.0])
        .fixed_size([680.0, 470.0])
        .show(ctx, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.columns(2, |cols| {
                    // Left column: Navigation & Views + Rating & Culling
                    let nav_rows = [
                        (f.tr.t("cmd-view-open-selected"), &["Space", "↩"][..]),
                        (f.tr.t("cmd-view-toggle-inspector"), &["I", "⌘I"][..]),
                        (f.tr.t("cmd-view-toggle-edit"), &["E"][..]),
                        (f.tr.t("cmd-view-focus-search"), &["⌘F"][..]),
                        (f.tr.t("cmd-item-note-popover"), &["T"][..]),
                        (f.tr.t("cmd-view-toggle-sidebar"), &["⌃⌘S"][..]),
                        (f.tr.t("cmd-view-zoom-toggle"), &["Z"][..]),
                        (f.tr.t("viewer-back-to-grid"), &["Esc"][..]),
                        (f.tr.t("cmd-view-shortcuts"), &["⌘/", "?"][..]),
                    ];
                    shortcut_section_card(&mut cols[0], p, Icon::Grid, &f.tr.t("shortcuts-nav"), &nav_rows);
                    cols[0].add_space(12.0);

                    let prev_next = format!("{} / {}", f.tr.t("cmd-select-previous"), f.tr.t("cmd-select-next"));
                    let cull_rows = [
                        (prev_next, &["←", "→", "Space"][..]),
                        (f.tr.t("cmd-item-rate"), &["1–5"][..]),
                        (f.tr.t("filter-rating-unrated"), &["0", "U"][..]),
                        (f.tr.t("shortcuts-raise-rating"), &["↑"][..]),
                        (f.tr.t("cmd-item-reject"), &["X"][..]),
                        (f.tr.t("cmd-item-label"), &["6–9"][..]),
                        (f.tr.t("cmd-item-bin"), &["⌫"][..]),
                        (f.tr.t("cmd-copy-create"), &["⌘'"][..]),
                    ];
                    shortcut_section_card(&mut cols[0], p, Icon::StarFilled, &f.tr.t("shortcuts-cull"), &cull_rows);

                    // Right column: Develop & Edits + Video + Tabs & Windows
                    let undo_redo = format!("{} / {}", f.tr.t("cmd-edit-undo"), f.tr.t("cmd-edit-redo"));
                    let dev_rows = [
                        (f.tr.t("cmd-view-toggle-compare"), &["\\", "Y"][..]),
                        (f.tr.t("cmd-develop-copy"), &["⇧⌘C"][..]),
                        (f.tr.t("cmd-develop-paste"), &["⇧⌘V"][..]),
                        (f.tr.t("cmd-develop-paste-selective"), &["⌥⇧⌘V"][..]),
                        (f.tr.t("cmd-develop-export-sheet"), &["⌘E"][..]),
                        (undo_redo, &["⌘Z", "⇧⌘Z"][..]),
                    ];
                    shortcut_section_card(&mut cols[1], p, Icon::Sliders, &f.tr.t("shortcuts-develop"), &dev_rows);
                    cols[1].add_space(12.0);

                    let video_rows = [
                        (f.tr.t("cmd-video-toggle-play"), &["Space", "K"][..]),
                        (f.tr.t("shortcuts-video-shuttle"), &["J", "L"][..]),
                        (f.tr.t("shortcuts-video-step"), &[",", "."][..]),
                        (f.tr.t("shortcuts-video-mute"), &["M"][..]),
                        (f.tr.t("cmd-view-cycle-log"), &["↓"][..]),
                    ];
                    shortcut_section_card(&mut cols[1], p, Icon::Play, &f.tr.t("shortcuts-video"), &video_rows);
                    cols[1].add_space(12.0);

                    let tabs_rows = [
                        (f.tr.t("cmd-tab-new"), &["⌘T"][..]),
                        (f.tr.t("cmd-tab-reopen"), &["⇧⌘T"][..]),
                        (f.tr.t("cmd-tab-close"), &["⌘W"][..]),
                        (f.tr.t("cmd-window-close"), &["⇧⌘W"][..]),
                        (f.tr.t("cmd-tab-split"), &["⌘D"][..]),
                        (f.tr.t("cmd-view-toggle-focus"), &["⇧F"][..]),
                        (f.tr.t("cmd-window-new"), &["⌘N"][..]),
                        (f.tr.t("cmd-window-full-screen"), &["⌃⌘F"][..]),
                    ];
                    shortcut_section_card(&mut cols[1], p, Icon::Split, &f.tr.t("shortcuts-tabs"), &tabs_rows);
                });
            });
        });

    st.shortcuts_open = open;
}

fn shortcut_section_card(ui: &mut Ui, p: &Palette, icon: Icon, title: &str, rows: &[(String, &[&str])]) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        let (ir, _) = ui.allocate_exact_size(Vec2::splat(13.0), Sense::hover());
        icons::paint(ui.painter(), ir, icon, p.secondary);
        ui.label(RichText::new(title).font(FontId::new(12.0, semibold())).color(p.secondary));
    });
    ui.add_space(4.0);

    let card_fill = if p.dark { Color32::from_white_alpha(8) } else { Color32::from_black_alpha(7) };
    egui::Frame::NONE
        .fill(card_fill)
        .stroke(Stroke::new(1.0, p.hairline))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            for (idx, (action, keys)) in rows.iter().enumerate() {
                if idx > 0 {
                    let w = ui.available_width().max(10.0);
                    let (r, _) = ui.allocate_exact_size(Vec2::new(w, 1.0), Sense::hover());
                    ui.painter().hline(r.x_range(), r.center().y, Stroke::new(1.0, p.hairline));
                }
                ui.horizontal(|ui| {
                    ui.set_min_height(22.0);
                    ui.label(RichText::new(action).size(12.0).color(p.text));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        for key in keys.iter().rev() {
                            paint_keycap(ui, p, key);
                        }
                    });
                });
            }
        });
}

fn paint_keycap(ui: &mut Ui, p: &Palette, text: &str) {
    let font = FontId::new(10.5, FontFamily::Monospace);
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, p.text);
    let size = Vec2::new((galley.size().x + 10.0).max(20.0), 18.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    if ui.is_rect_visible(rect) {
        let radius = CornerRadius::same(4);
        ui.painter().rect_filled(rect, radius, p.pill_bg);
        ui.painter().rect_stroke(rect, radius, Stroke::new(1.0, p.pill_stroke), StrokeKind::Inside);
        let pos = Pos2::new(rect.center().x - galley.size().x * 0.5, rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(pos, galley, p.text);
    }
}

// ---- About window ----------------------------------------------------------------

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
                ui.label(RichText::new(f.app_version).color(f.palette.secondary));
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
    use std::collections::HashMap;
    use std::path::PathBuf;

    use super::*;
    use crate::i18n::{Language, Tr};
    use crate::theme::{Palette, SystemLook};

    #[test]
    fn formats() {
        assert_eq!(format_size(999), "999 B");
        assert_eq!(format_size(1_500_000), "1.5 MB");
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_765_548_000);
        assert_eq!(format_time(t), "2025-12-12 14:00");
        assert_eq!(format_day(0), "1970-01-01");
    }

    #[test]
    fn chrome_windows_and_borderless_layout_render() {
        let tr = Tr::new(Language::English);
        let palette = Palette::new(SystemLook { dark: true, accent: None });
        let sidebar_data = SidebarData::default();
        let scope = SidebarScope::default();
        let filter = GridFilter::default();
        let roots = [PathBuf::from("/photos")];
        let tabs = [TabHeader { id: 1, title: "All Media".into(), kind: TabKind::Grid, active: true, filtered: false }];
        let thumbs = HashMap::new();
        let team = TeamStatusUi {
            connected: true,
            team_name: "Studio".into(),
            author: "Alex".into(),
            folder: Some(PathBuf::from("/shared/studio")),
            pending_ops: 3,
            synced_roots: 2,
            last_message: Some("Synced".into()),
        };

        let ctx = egui::Context::default();
        crate::theme::apply(&ctx, &palette);
        let mut st = WindowUi {
            sidebar: false,
            inspector: false,
            settings_open: true,
            settings_tab: SettingsTab::Team,
            shortcuts_open: true,
            ..WindowUi::default()
        };

        let frame = Frame {
            tr: &tr,
            palette: &palette,
            roots: &roots,
            sidebar_data: &sidebar_data,
            scope: &scope,
            filter: &filter,
            tabs: &tabs,
            items: &[],
            total_items: 0,
            selected_index: None,
            selected_count: 0,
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
            progress: Some("Scanning…"),
            grid_headers: &[],
            visible_tiles: &[],
            day_bands: &[],
            grid_visible_fraction: 1.0,
            grid_tile: 160.0,
            grid_scroll_fraction: 0.0,
            grid_date_range: None,
            filmstrip_thumbs: &thumbs,
            filmstrip_thumb_sizes: &std::collections::HashMap::new(),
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
            surface: "Rgba16Float",
            headroom: None,
            fps: Some(120.0),
            cache_bytes: 42_000_000,
            team_status: Some(&team),
            updates_available: false,
            app_version: "0.1.0",
            settings: Settings::default(),
        };

        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
            ..egui::RawInput::default()
        };
        let mut out = Output::default();
        let mut full = ctx.run_ui(raw, |ui| {
            out = show(ui, &mut st, frame);
        });
        full.textures_delta.clear();
        assert!(out.content.is_some());
    }
}
