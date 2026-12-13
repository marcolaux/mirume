//! The window's chrome: toolbar, sidebar, transparent GPU grid overlay (date
//! header labels + pointer/scroll routing), viewer HUD strip, inspector, status
//! bar, drop overlay, and the small Settings and About windows.
//!
//! The chrome never acts directly. It returns [`Action`]s, and every action
//! that changes the session is a command (plan, design rule 1).

use std::path::PathBuf;

use egui::{Align, Align2, Color32, CornerRadius, FontId, Layout, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2};
use mirume_core::{CommandId, MediaKind, catalog};
use mirume_develop::{
    BlackAndWhite, Clarity, ClarityMode, Dehaze, EditRecipe, Exposure, Grain, HighDynamicRange, Layer,
    LayerAdjustments, Mask, Vignette, WhiteBalance,
};
use mirume_session::{Item as SessionItem, ScanStats};

use crate::i18n::{Language, Tr};
use crate::theme::{Palette, semibold};

pub const TOOLBAR_HEIGHT: f32 = 52.0;
pub const STATUS_HEIGHT: f32 = 24.0;
/// Room for the window buttons (close, minimise, zoom) on macOS when the
/// platform cannot say.
pub const TRAFFIC_LIGHT_INSET: f32 = 92.0;
const VIEWER_STRIP: f32 = 34.0;

/// One visible day header rectangle from `GridModel::visible_headers`, in
/// content-relative points.
#[derive(Clone, Copy, Debug)]
pub struct GridHeader {
    /// Days since 1970-01-01 (`mirume_grid::day_number`).
    pub day: i32,
    /// `[x, y, w, h]` relative to the grid content rect, in points.
    pub rect: [f32; 4],
}

/// 2D grid navigation key pressed while browsing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridKey {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
}

/// Per-window chrome state.
pub struct WindowUi {
    pub sidebar: bool,
    pub inspector: bool,
    pub settings_open: bool,
    pub about_open: bool,
    pub search: String,
    pub notes: String,
    /// Number of files hovering over the window during a drag in, 0 if none.
    pub hovered_files: usize,
    /// Show the test image in the centre whatever is selected (benchmarks,
    /// `--test-image`).
    pub force_viewer: bool,
    /// Animate a panel over the photo every frame, like the toolkit
    /// comparison's "light" chrome (benchmarks).
    pub animate_overlay: bool,
    epoch: Option<std::time::Instant>,
}

impl Default for WindowUi {
    fn default() -> Self {
        Self {
            sidebar: true,
            inspector: false,
            settings_open: false,
            about_open: false,
            search: String::new(),
            notes: String::new(),
            hovered_files: 0,
            force_viewer: false,
            animate_overlay: false,
            epoch: None,
        }
    }
}

/// The settings the Settings window edits; owned by the app.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    /// `None` follows the system.
    pub language: Option<Language>,
    pub cap_60: bool,
    pub animate: bool,
    pub auto_check_updates: bool,
}

/// What this frame of the chrome is drawn from. All reads are non-blocking
/// snapshots so the UI never freezes behind a running scan.
#[derive(Clone, Copy)]
pub struct Frame<'a> {
    pub tr: &'a Tr,
    pub palette: &'a Palette,
    pub roots: &'a [PathBuf],
    pub total_items: usize,
    pub selected_index: Option<usize>,
    pub selected_item: Option<&'a SessionItem>,
    pub viewing: bool,
    pub last_scan: Option<&'a ScanStats>,
    /// Non-blocking background activity text (scan or thumbnail generation).
    pub progress: Option<&'a str>,
    pub grid_headers: &'a [GridHeader],
    pub grid_tile: f32,
    pub viewer_zoom_pct: Option<u32>,
    /// Video playback state when viewing a video (`Some(playing)`), else `None`.
    pub video_playing: Option<bool>,
    /// `(position_secs, duration_secs)` when viewing a video.
    pub video_time: Option<(f64, f64)>,
    /// Active display-only LOG profile label (e.g. `"S-Log3"`), or `None` when off.
    pub log_label: Option<&'a str>,
    /// Active non-destructive develop recipe for the selected item.
    pub recipe: Option<&'a EditRecipe>,
    pub can_undo_edit: bool,
    pub can_redo_edit: bool,
    pub full_screen: bool,
    pub mac: bool,
    /// Room for the window buttons at the toolbar's left, in points.
    pub leading_inset: f32,
    pub surface: &'a str,
    pub headroom: Option<f32>,
    pub fps: Option<f32>,
    pub updates_available: bool,
    pub app_version: &'a str,
    pub settings: Settings,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Command(CommandId, Vec<String>),
    /// Drag these files out of the window (to Finder, Mail, another app).
    DragOut(Vec<PathBuf>),
    StartWindowDrag,
    ZoomWindow,
    Reveal(PathBuf),
    Settings(Settings),
    SearchChanged(String),
    GridClick { pos: [f32; 2], shift: bool, toggle: bool, double: bool },
    GridDragStart { pos: [f32; 2] },
    GridContextReveal { pos: [f32; 2] },
    GridScroll { delta_y: f32, zoom: bool },
    GridTileSize(f32),
    GridNav { key: GridKey, shift: bool, toggle: bool },
    ViewerToggleZoom { pos: [f32; 2] },
    ViewerZoom { factor: f32, pos: [f32; 2] },
    ViewerPan { delta: [f32; 2] },
    VideoTogglePlay,
    VideoSeek(f64),
    CycleLogProfile,
    /// Live slider preview (does not commit undo/DB yet; `wb_dragging` selects mip-1 moments).
    DevelopPreview { recipe: EditRecipe, wb_dragging: bool },
    /// Committed edit (pushes undo history, persists to `library.sqlite`, settles full moments).
    DevelopCommit(EditRecipe),
    DevelopUndo,
    DevelopRedo,
    DevelopReset,
}

#[derive(Default)]
pub struct Output {
    /// Where the GPU content layer draws (grid, viewer, or test pattern), in
    /// points; `None` when the chrome covers the whole window (empty state).
    pub content: Option<Rect>,
    pub actions: Vec<Action>,
}

fn cmd(id: CommandId) -> Action {
    Action::Command(id, Vec::new())
}

pub fn show(ui: &mut egui::Ui, st: &mut WindowUi, f: Frame<'_>) -> Output {
    let mut out = Output::default();
    let p = f.palette;
    toolbar(ui, st, &f, &mut out);
    status_bar(ui, &f, &mut out);
    if st.sidebar {
        sidebar(ui, &f, &mut out);
    }
    if st.inspector {
        inspector(ui, st, &f, &mut out);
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
        } else if f.viewing && f.selected_item.is_some() {
            // The name strip sits below the photo, not over it: a translucent
            // strip cannot dim HDR highlights enough to be read.
            let photo = Rect::from_min_max(rect.min, Pos2::new(rect.max.x, (rect.max.y - VIEWER_STRIP).max(rect.min.y)));
            out.content = Some(photo);
            viewer_hud(ui, rect, photo, &f, &mut out);
        } else {
            // Transparent central area: `GridLayer` draws thumbnails underneath,
            // while egui draws date header labels and routes pointer/scroll input.
            out.content = Some(rect);
            grid_overlay(ui, rect, &f, &mut out);
        }
        if st.hovered_files > 0 {
            drop_overlay(ui, rect, st.hovered_files, &f);
        }
    });
    settings_window(ui.ctx(), st, &f, &mut out);
    about_window(ui.ctx(), st, &f);
    out
}

// ---- toolbar ---------------------------------------------------------------------

fn toolbar(ui: &mut egui::Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;
    egui::Panel::top("toolbar")
        .exact_size(TOOLBAR_HEIGHT)
        .resizable(false)
        .show_separator_line(false)
        .frame(egui::Frame::new().fill(p.toolbar))
        .show(ui, |ui| {
            let rect = ui.max_rect();
            // The empty toolbar moves the window and zooms it on double-click,
            // like a native title bar. Widgets drawn after this sit on top.
            let bg = ui.interact(rect, ui.make_persistent_id("toolbar-bg"), Sense::click_and_drag());
            if bg.drag_started() {
                out.actions.push(Action::StartWindowDrag);
            }
            if bg.double_clicked() {
                out.actions.push(Action::ZoomWindow);
            }
            ui.painter().hline(rect.x_range(), rect.max.y - 0.5, Stroke::new(1.0, p.separator));

            let inset = f.leading_inset;
            let mut inner = rect.shrink2(Vec2::new(0.0, 0.0));
            inner.min.x += inset;
            inner.max.x -= 12.0;
            ui.scope_builder(egui::UiBuilder::new().max_rect(inner).layout(Layout::left_to_right(Align::Center)), |ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                if icon_button(ui, p, Icon::Sidebar, st.sidebar).on_hover_text(f.tr.t("toolbar-sidebar-tip")).clicked() {
                    out.actions.push(cmd(catalog::VIEW_TOGGLE_SIDEBAR));
                }
                ui.add_space(4.0);
                ui.label(RichText::new(f.tr.t("app-name")).font(FontId::new(15.0, semibold())).color(p.text));

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if icon_button(ui, p, Icon::Inspector, st.inspector).on_hover_text(f.tr.t("toolbar-inspector-tip")).clicked() {
                        out.actions.push(cmd(catalog::VIEW_TOGGLE_INSPECTOR));
                    }
                    let search_resp = ui.add(
                        egui::TextEdit::singleline(&mut st.search)
                            .hint_text(f.tr.t("toolbar-search"))
                            .desired_width(180.0)
                            .margin(egui::Margin::symmetric(8, 4)),
                    );
                    if search_resp.changed() {
                        out.actions.push(Action::SearchChanged(st.search.clone()));
                    }
                    let viewing = f.viewing;
                    let can_view = f.selected_item.is_some();
                    // A two-segment control: Browse | View.
                    let (view_clicked, browse_clicked) =
                        segmented(ui, p, [&f.tr.t("toolbar-view"), &f.tr.t("toolbar-browse")], viewing, can_view);
                    if (view_clicked && !viewing) || (browse_clicked && viewing) {
                        out.actions.push(cmd(catalog::VIEW_OPEN_SELECTED));
                    }
                });
            });
        });
}

#[derive(Clone, Copy)]
enum Icon {
    Sidebar,
    Inspector,
}

fn icon_button(ui: &mut egui::Ui, p: &Palette, icon: Icon, on: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(30.0, 24.0), Sense::click());
    let painter = ui.painter();
    if resp.hovered() || resp.is_pointer_button_down_on() {
        painter.rect_filled(rect, 6.0, p.hover);
    }
    let colour = if on { p.text } else { p.secondary };
    let glyph = Rect::from_center_size(rect.center(), Vec2::new(18.0, 14.0));
    painter.rect_stroke(glyph, 3.0, Stroke::new(1.3, colour), StrokeKind::Inside);
    let split = match icon {
        Icon::Sidebar => glyph.min.x + 6.5,
        Icon::Inspector => glyph.max.x - 6.5,
    };
    painter.vline(split, glyph.y_range().shrink(1.0), Stroke::new(1.3, colour));
    let pane = match icon {
        Icon::Sidebar => Rect::from_x_y_ranges(glyph.min.x + 1.5..=split, glyph.y_range().shrink(1.5)),
        Icon::Inspector => Rect::from_x_y_ranges(split..=glyph.max.x - 1.5, glyph.y_range().shrink(1.5)),
    };
    if on {
        painter.rect_filled(pane, 1.5, colour.gamma_multiply(0.35));
    }
    resp
}

/// Two segments drawn right to left (the layout is right-to-left); returns
/// which was clicked.
fn segmented(ui: &mut egui::Ui, p: &Palette, labels: [&str; 2], first_on: bool, first_enabled: bool) -> (bool, bool) {
    let font = FontId::proportional(12.5);
    let widths: Vec<f32> = labels
        .iter()
        .map(|l| ui.painter().layout_no_wrap((*l).to_owned(), font.clone(), p.text).size().x + 24.0)
        .collect();
    let total = Vec2::new(widths[0] + widths[1] + 4.0, 24.0);
    let (rect, _) = ui.allocate_exact_size(total, Sense::hover());
    let painter = ui.painter().clone();
    let track = if p.dark { Color32::from_white_alpha(16) } else { Color32::from_black_alpha(14) };
    painter.rect_filled(rect, 7.0, track);
    // labels[1] is drawn on the left, labels[0] on the right.
    let left = Rect::from_min_size(rect.min + Vec2::new(2.0, 2.0), Vec2::new(widths[1], 20.0));
    let right = Rect::from_min_size(Pos2::new(left.max.x, rect.min.y + 2.0), Vec2::new(widths[0], 20.0));
    let mut clicked = [false; 2];
    for (i, seg) in [(0, right), (1, left)] {
        let enabled = i == 1 || first_enabled;
        let on = (i == 0) == first_on;
        let resp = ui.interact(seg, ui.make_persistent_id(("segment", i)), if enabled { Sense::click() } else { Sense::hover() });
        if on {
            let thumb = if p.dark { Color32::from_rgb(0x63, 0x63, 0x66) } else { Color32::WHITE };
            painter.rect_filled(seg, 5.0, thumb);
        } else if resp.hovered() && enabled {
            painter.rect_filled(seg, 5.0, p.hover);
        }
        let colour = if !enabled { p.tertiary } else { p.text };
        painter.text(seg.center(), Align2::CENTER_CENTER, labels[i], font.clone(), colour);
        clicked[i] = resp.clicked();
    }
    (clicked[0], clicked[1])
}

// ---- sidebar ---------------------------------------------------------------------

fn sidebar(ui: &mut egui::Ui, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;
    egui::Panel::left("sidebar")
        .resizable(true)
        .default_size(220.0)
        .size_range(170.0..=360.0)
        .show_separator_line(false)
        .frame(egui::Frame::new().fill(p.sidebar).inner_margin(egui::Margin { left: 10, right: 10, top: 12, bottom: 8 }))
        .show(ui, |ui| {
            let rect = ui.max_rect().expand2(Vec2::new(10.0, 12.0));
            ui.painter().vline(rect.max.x - 0.5, rect.y_range(), Stroke::new(1.0, p.separator));
            ui.label(RichText::new(f.tr.t("sidebar-library")).font(FontId::new(11.0, semibold())).color(p.secondary));
            ui.add_space(2.0);
            if f.roots.is_empty() {
                ui.label(RichText::new(f.tr.t("sidebar-no-folders")).color(p.tertiary));
            }
            for root in f.roots {
                let name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| root.display().to_string());
                let (row, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 24.0), Sense::click());
                if resp.hovered() {
                    ui.painter().rect_filled(row, 6.0, p.hover);
                }
                folder_glyph(ui.painter(), Pos2::new(row.min.x + 12.0, row.center().y), p.accent);
                ui.painter().with_clip_rect(row).text(
                    Pos2::new(row.min.x + 26.0, row.center().y),
                    Align2::LEFT_CENTER,
                    name,
                    FontId::proportional(13.0),
                    p.text,
                );
                let resp = resp.on_hover_text(root.display().to_string());
                resp.context_menu(|ui| {
                    if ui.button(f.tr.t("sidebar-reveal")).clicked() {
                        out.actions.push(Action::Reveal(root.clone()));
                        ui.close();
                    }
                    if ui.button(f.tr.t("sidebar-remove")).clicked() {
                        out.actions.push(Action::Command(catalog::LIBRARY_REMOVE_FOLDER, vec![root.to_string_lossy().into_owned()]));
                        ui.close();
                    }
                });
            }
        });
}

fn folder_glyph(painter: &egui::Painter, centre: Pos2, colour: Color32) {
    let body = Rect::from_center_size(centre + Vec2::new(0.0, 1.0), Vec2::new(15.0, 11.0));
    let tab = Rect::from_min_size(body.min - Vec2::new(0.0, 2.5), Vec2::new(6.5, 3.5));
    painter.rect_filled(tab, 1.5, colour.gamma_multiply(0.8));
    painter.rect_filled(body, 2.0, colour);
}

// ---- inspector -------------------------------------------------------------------

/// A form label, right-aligned in a fixed column, as in macOS inspectors.
fn form_label(ui: &mut egui::Ui, text: String) {
    ui.allocate_ui_with_layout(Vec2::new(80.0, 18.0), Layout::right_to_left(Align::Center), |ui| {
        ui.label(text);
    });
}

fn section(ui: &mut egui::Ui, p: &Palette, title: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(title).font(FontId::new(11.0, semibold())).color(p.secondary));
}

fn inspector(ui: &mut egui::Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;
    egui::Panel::right("inspector")
        .resizable(false)
        .exact_size(280.0)
        .show_separator_line(false)
        .frame(egui::Frame::new().fill(p.sidebar).inner_margin(egui::Margin { left: 14, right: 14, top: 10, bottom: 8 }))
        .show(ui, |ui| {
            let rect = ui.max_rect().expand2(Vec2::new(14.0, 10.0));
            ui.painter().vline(rect.min.x + 0.5, rect.y_range(), Stroke::new(1.0, p.separator));
            if std::env::var_os("MIRUME_DEBUG_LAYOUT").is_some() {
                eprintln!("inspector: max {:?} avail {:?} clip {:?}", ui.max_rect(), ui.available_rect_before_wrap(), ui.clip_rect());
            }
            egui::ScrollArea::vertical().id_salt("inspector").auto_shrink([false, false]).show(ui, |ui| {
                section(ui, p, &f.tr.t("inspector-image"));
                egui::Grid::new("image-info").num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
                    let dim = |t: String| RichText::new(t).color(p.secondary);
                    if let Some(item) = f.selected_item {
                        ui.label(dim(f.tr.t("column-name")));
                        ui.label(item.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
                        ui.end_row();
                        ui.label(dim(f.tr.t("column-kind")));
                        ui.label(kind_label(f.tr, item.kind));
                        ui.end_row();
                        ui.label(dim(f.tr.t("column-size")));
                        ui.label(format_size(item.size));
                        ui.end_row();
                        if let Some((w, h)) = item.pixel_size {
                            ui.label(dim("Pixels".into()));
                            ui.label(format!("{w} × {h}"));
                            ui.end_row();
                        }
                        ui.label(dim(f.tr.t("column-date")));
                        ui.label(item.modified.map(format_time).unwrap_or_default());
                        ui.end_row();
                    } else {
                        ui.label(RichText::new("—").color(p.tertiary));
                        ui.end_row();
                    }
                });

                section(ui, p, &f.tr.t("inspector-adjust"));
                if let Some(base_recipe) = f.recipe {
                    let mut recipe = base_recipe.clone();
                    let mut preview_changed = false;
                    let mut wb_dragging = false;
                    let mut commit_now = false;

                    // Undo / Redo / Reset row
                    ui.horizontal(|ui| {
                        if ui.add_enabled(f.can_undo_edit, egui::Button::new(f.tr.t("cmd-edit-undo")).small()).clicked() {
                            out.actions.push(Action::DevelopUndo);
                        }
                        if ui.add_enabled(f.can_redo_edit, egui::Button::new(f.tr.t("cmd-edit-redo")).small()).clicked() {
                            out.actions.push(Action::DevelopRedo);
                        }
                        if ui.add_enabled(!recipe.is_visually_neutral(), egui::Button::new(f.tr.t("inspector-reset")).small()).clicked() {
                            out.actions.push(Action::DevelopReset);
                        }
                    });
                    ui.add_space(4.0);

                    // White Balance (mip-level-1 moments while dragging, full-res on release)
                    let mut temp = recipe.white_balance.and_then(|w| w.temperature).unwrap_or(WhiteBalance::NEUTRAL_TEMP) as f32;
                    let mut tint = recipe.white_balance.and_then(|w| w.tint).unwrap_or(0.0) as f32;
                    ui.horizontal(|ui| {
                        form_label(ui, f.tr.t("inspector-temp"));
                        let r = ui.add(egui::Slider::new(&mut temp, 2500.0..=12000.0).fixed_decimals(0));
                        if r.changed() {
                            let w = recipe.white_balance.get_or_insert_with(WhiteBalance::default);
                            w.temperature = Some(f64::from(temp));
                            preview_changed = true;
                        }
                        if r.dragged() {
                            wb_dragging = true;
                        }
                        if r.drag_stopped() {
                            commit_now = true;
                        }
                    });
                    ui.horizontal(|ui| {
                        form_label(ui, f.tr.t("inspector-tint"));
                        let r = ui.add(egui::Slider::new(&mut tint, -150.0..=150.0).fixed_decimals(0));
                        if r.changed() {
                            let w = recipe.white_balance.get_or_insert_with(WhiteBalance::default);
                            w.tint = Some(f64::from(tint));
                            preview_changed = true;
                        }
                        if r.dragged() {
                            wb_dragging = true;
                        }
                        if r.drag_stopped() {
                            commit_now = true;
                        }
                    });

                    // Tone: Exposure, Contrast, Brightness, Saturation
                    let mut exp = recipe.exposure.map_or(0.0, |e| e.exposure) as f32;
                    let mut con = recipe.exposure.map_or(0.0, |e| e.contrast) as f32;
                    let mut sat = recipe.exposure.map_or(0.0, |e| e.saturation) as f32;
                    for (label, val, range, dec, apply) in [
                        ("inspector-exposure", &mut exp, -4.0f32..=4.0, 2usize, 0u8),
                        ("inspector-contrast", &mut con, -100.0..=100.0, 0, 1),
                        ("inspector-saturation", &mut sat, -100.0..=100.0, 0, 2),
                    ] {
                        ui.horizontal(|ui| {
                            form_label(ui, f.tr.t(label));
                            let r = ui.add(egui::Slider::new(val, range).fixed_decimals(dec));
                            if r.changed() {
                                let e = recipe.exposure.get_or_insert_with(Exposure::default);
                                match apply {
                                    0 => e.exposure = f64::from(*val),
                                    1 => e.contrast = f64::from(*val),
                                    _ => e.saturation = f64::from(*val),
                                }
                                preview_changed = true;
                            }
                            if r.drag_stopped() {
                                commit_now = true;
                            }
                        });
                    }

                    // HDR: Highlights, Shadows, Whites, Blacks
                    let mut hl = recipe.high_dynamic_range.map_or(0.0, |h| h.highlights) as f32;
                    let mut sh = recipe.high_dynamic_range.map_or(0.0, |h| h.shadows) as f32;
                    let mut wh = recipe.high_dynamic_range.map_or(0.0, |h| h.whites) as f32;
                    let mut bl = recipe.high_dynamic_range.map_or(0.0, |h| h.blacks) as f32;
                    for (label, val, idx) in [
                        ("inspector-highlights", &mut hl, 0u8),
                        ("inspector-shadows", &mut sh, 1),
                        ("inspector-whites", &mut wh, 2),
                        ("inspector-blacks", &mut bl, 3),
                    ] {
                        ui.horizontal(|ui| {
                            form_label(ui, f.tr.t(label));
                            let r = ui.add(egui::Slider::new(val, -100.0..=100.0).fixed_decimals(0));
                            if r.changed() {
                                let h = recipe.high_dynamic_range.get_or_insert_with(HighDynamicRange::default);
                                match idx {
                                    0 => h.highlights = f64::from(*val),
                                    1 => h.shadows = f64::from(*val),
                                    2 => h.whites = f64::from(*val),
                                    _ => h.blacks = f64::from(*val),
                                }
                                preview_changed = true;
                            }
                            if r.drag_stopped() {
                                commit_now = true;
                            }
                        });
                    }

                    // Local contrast: Clarity (Local Laplacian / Guided), Structure, Compress, Dehaze
                    let mut cl = recipe.clarity.map_or(0.0, |c| c.amount) as f32;
                    let mut st_v = recipe.clarity.map_or(0.0, |c| c.structure) as f32;
                    let mut cmp = recipe.clarity.map_or(0.0, |c| c.compress) as f32;
                    let mut dh = recipe.dehaze.map_or(0.0, |d| d.amount) as f32;
                    let mut cl_mode = recipe.clarity.map_or(ClarityMode::LocalLaplacian, |c| c.mode);
                    for (label, val, range, idx) in [
                        ("inspector-clarity", &mut cl, -100.0f32..=100.0, 0u8),
                        ("inspector-structure", &mut st_v, -100.0..=100.0, 1),
                        ("inspector-compress", &mut cmp, 0.0..=100.0, 2),
                        ("inspector-dehaze", &mut dh, -100.0..=100.0, 3),
                    ] {
                        ui.horizontal(|ui| {
                            form_label(ui, f.tr.t(label));
                            let r = ui.add(egui::Slider::new(val, range).fixed_decimals(0));
                            if r.changed() {
                                match idx {
                                    0 => recipe.clarity.get_or_insert_with(Clarity::default).amount = f64::from(*val),
                                    1 => recipe.clarity.get_or_insert_with(Clarity::default).structure = f64::from(*val),
                                    2 => recipe.clarity.get_or_insert_with(Clarity::default).compress = f64::from(*val),
                                    _ => recipe.dehaze.get_or_insert_with(Dehaze::default).amount = f64::from(*val),
                                }
                                preview_changed = true;
                            }
                            if r.drag_stopped() {
                                commit_now = true;
                            }
                        });
                    }
                    ui.horizontal(|ui| {
                        form_label(ui, f.tr.t("inspector-clarity-mode"));
                        let mode_lbl = |m: ClarityMode| match m {
                            ClarityMode::LocalLaplacian => f.tr.t("inspector-mode-llap"),
                            ClarityMode::Guided => f.tr.t("inspector-mode-guided"),
                            ClarityMode::Blur => "Blur".to_owned(),
                        };
                        let prev_mode = cl_mode;
                        egui::ComboBox::from_id_salt("clarity-mode")
                            .selected_text(mode_lbl(cl_mode))
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut cl_mode, ClarityMode::LocalLaplacian, mode_lbl(ClarityMode::LocalLaplacian));
                                ui.selectable_value(&mut cl_mode, ClarityMode::Guided, mode_lbl(ClarityMode::Guided));
                            });
                        if cl_mode != prev_mode {
                            recipe.clarity.get_or_insert_with(Clarity::default).mode = cl_mode;
                            commit_now = true;
                        }
                    });

                    // Monochrome, Vignette, Grain
                    let mut mono = recipe.black_and_white.is_some_and(|b| b.enabled);
                    if ui.checkbox(&mut mono, f.tr.t("inspector-mono")).changed() {
                        recipe.black_and_white.get_or_insert_with(BlackAndWhite::default).enabled = mono;
                        commit_now = true;
                    }
                    let mut vig = recipe.vignette.map_or(0.0, |v| v.amount) as f32;
                    let mut gr = recipe.grain.map_or(0.0, |g| g.amount) as f32;
                    ui.horizontal(|ui| {
                        form_label(ui, f.tr.t("inspector-vignette"));
                        let r = ui.add(egui::Slider::new(&mut vig, -100.0..=100.0).fixed_decimals(0));
                        if r.changed() {
                            recipe.vignette.get_or_insert_with(Vignette::default).amount = f64::from(vig);
                            preview_changed = true;
                        }
                        if r.drag_stopped() {
                            commit_now = true;
                        }
                    });
                    ui.horizontal(|ui| {
                        form_label(ui, f.tr.t("inspector-grain"));
                        let r = ui.add(egui::Slider::new(&mut gr, 0.0..=100.0).fixed_decimals(0));
                        if r.changed() {
                            recipe.grain.get_or_insert_with(Grain::default).amount = f64::from(gr);
                            preview_changed = true;
                        }
                        if r.drag_stopped() {
                            commit_now = true;
                        }
                    });

                    // Local Masks quick controls
                    section(ui, p, &f.tr.t("inspector-masks"));
                    let mask_count = recipe.layers.as_ref().map_or(0, Vec::len);
                    ui.horizontal(|ui| {
                        if ui.small_button(f.tr.t("inspector-mask-linear")).clicked() {
                            let layers = recipe.layers.get_or_insert_with(Vec::new);
                            layers.push(Layer {
                                id: format!("m-{}", layers.len() + 1),
                                name: "Linear".into(),
                                enabled: true,
                                opacity: 1.0,
                                mask: Mask::LinearGradient { start: [0.5, 0.0], end: [0.5, 0.55], invert: false },
                                adjustments: LayerAdjustments { exposure: -0.6, ..Default::default() },
                            });
                            commit_now = true;
                        }
                        if ui.small_button(f.tr.t("inspector-mask-radial")).clicked() {
                            let layers = recipe.layers.get_or_insert_with(Vec::new);
                            layers.push(Layer {
                                id: format!("m-{}", layers.len() + 1),
                                name: "Radial".into(),
                                enabled: true,
                                opacity: 1.0,
                                mask: Mask::RadialGradient { center: [0.5, 0.5], radius: [0.35, 0.35], feather: 0.5, invert: false },
                                adjustments: LayerAdjustments { exposure: 0.5, ..Default::default() },
                            });
                            commit_now = true;
                        }
                        if ui.small_button(f.tr.t("inspector-mask-luma")).clicked() {
                            let layers = recipe.layers.get_or_insert_with(Vec::new);
                            layers.push(Layer {
                                id: format!("m-{}", layers.len() + 1),
                                name: "Luma".into(),
                                enabled: true,
                                opacity: 1.0,
                                mask: Mask::LuminanceRange { low: 0.55, high: 1.0, feather: 0.15, invert: false },
                                adjustments: LayerAdjustments { exposure: -0.5, ..Default::default() },
                            });
                            commit_now = true;
                        }
                    });
                    if mask_count > 0 {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(format!("{mask_count} active")).size(11.0).color(p.secondary));
                            if ui.small_button(f.tr.t("inspector-mask-clear")).clicked() {
                                recipe.layers = None;
                                commit_now = true;
                            }
                        });
                    }

                    if commit_now {
                        out.actions.push(Action::DevelopCommit(recipe));
                    } else if preview_changed {
                        out.actions.push(Action::DevelopPreview { recipe, wb_dragging });
                    }
                } else {
                    ui.label(RichText::new("—").color(p.tertiary));
                }

                section(ui, p, &f.tr.t("inspector-display"));
                egui::Grid::new("display-info").num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
                    let dim = |t: String| RichText::new(t).color(p.secondary);
                    ui.label(dim(f.tr.t("inspector-surface")));
                    ui.label(f.surface);
                    ui.end_row();
                    ui.label(dim(f.tr.t("inspector-headroom")));
                    ui.label(f.headroom.map(|h| format!("{h:.2}×")).unwrap_or_else(|| "—".into()));
                    ui.end_row();
                    ui.label(dim(f.tr.t("inspector-frames")));
                    ui.label(f.fps.map(|v| format!("{v:.0} fps")).unwrap_or_else(|| "—".into()));
                    ui.end_row();
                });

                section(ui, p, &f.tr.t("inspector-notes"));
                ui.add(
                    egui::TextEdit::multiline(&mut st.notes)
                        .hint_text(f.tr.t("inspector-notes-hint"))
                        .desired_rows(4)
                        .desired_width(f32::INFINITY),
                );
            });
        });
}

// ---- centre ----------------------------------------------------------------------

fn empty_state(ui: &mut egui::Ui, rect: Rect, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;
    ui.painter().rect_filled(rect, 0.0, p.content);
    let card = Rect::from_center_size(rect.center(), Vec2::new(rect.width().min(420.0) - 32.0, 200.0));
    dashed_round_rect(ui.painter(), card, 14.0, Stroke::new(1.5, p.tertiary));
    ui.scope_builder(egui::UiBuilder::new().max_rect(card.shrink(20.0)).layout(Layout::top_down(Align::Center)), |ui| {
        ui.add_space(22.0);
        ui.label(RichText::new(f.tr.t("empty-title")).font(FontId::new(20.0, semibold())).color(p.text));
        ui.add_space(4.0);
        ui.label(RichText::new(f.tr.t("empty-body")).color(p.secondary));
        ui.add_space(14.0);
        if ui.button(f.tr.t("empty-add")).clicked() {
            out.actions.push(cmd(catalog::LIBRARY_ADD_FOLDER));
        }
    });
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

/// Transparent overlay over `GridLayer`: draws crisp date header text labels
/// inside the GPU header bands and routes clicks, drags, scroll/zoom and 2D
/// navigation keys back to `GridModel`.
fn grid_overlay(ui: &mut egui::Ui, rect: Rect, f: &Frame<'_>, out: &mut Output) {
    let painter = ui.painter().with_clip_rect(rect);
    let head_font = FontId::new(12.0, semibold());
    let head_color = Color32::from_rgb(0xC8, 0xC8, 0xCE);
    for h in f.grid_headers {
        let x = rect.min.x + h.rect[0] + 10.0;
        let y = rect.min.y + h.rect[1] + h.rect[3] * 0.5;
        painter.text(Pos2::new(x, y), Align2::LEFT_CENTER, format_day(h.day), head_font.clone(), head_color);
    }

    let resp = ui.interact(rect, ui.make_persistent_id("gpu-grid"), Sense::click_and_drag());
    let modifiers = ui.ctx().input(|i| i.modifiers);
    let to_local = |p: Pos2| [p.x - rect.min.x, p.y - rect.min.y];

    if resp.double_clicked()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        out.actions.push(Action::GridClick {
            pos: to_local(pos),
            shift: modifiers.shift,
            toggle: modifiers.command,
            double: true,
        });
    } else if resp.clicked()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        out.actions.push(Action::GridClick {
            pos: to_local(pos),
            shift: modifiers.shift,
            toggle: modifiers.command,
            double: false,
        });
    }

    if resp.drag_started()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        out.actions.push(Action::GridDragStart { pos: to_local(pos) });
    }

    let ctx_pos = ui.ctx().input(|i| i.pointer.interact_pos());
    resp.context_menu(|ui| {
        if ui.button(f.tr.t("sidebar-reveal")).clicked() {
            if let Some(pos) = ctx_pos {
                out.actions.push(Action::GridContextReveal { pos: to_local(pos) });
            }
            ui.close();
        }
    });

    // Scroll wheel & trackpad scroll / Cmd+scroll tile zoom over the grid.
    if resp.hovered() {
        let (scroll_y, zoom_delta, cmd_down) = ui.ctx().input(|i| (i.smooth_scroll_delta.y, i.zoom_delta(), i.modifiers.command));
        if (zoom_delta - 1.0).abs() > 0.001 {
            out.actions.push(Action::GridScroll { delta_y: (zoom_delta - 1.0) * 120.0, zoom: true });
        } else if scroll_y.abs() > 0.1 {
            out.actions.push(Action::GridScroll { delta_y: scroll_y, zoom: cmd_down });
        }
    }

    // 2D grid keyboard navigation when not typing in a text field.
    if !ui.ctx().egui_wants_keyboard_input() {
        ui.ctx().input_mut(|input| {
            let m = input.modifiers;
            for (egui_k, grid_k) in [
                (egui::Key::ArrowLeft, GridKey::Left),
                (egui::Key::ArrowRight, GridKey::Right),
                (egui::Key::ArrowUp, GridKey::Up),
                (egui::Key::ArrowDown, GridKey::Down),
                (egui::Key::Home, GridKey::Home),
                (egui::Key::End, GridKey::End),
                (egui::Key::PageUp, GridKey::PageUp),
                (egui::Key::PageDown, GridKey::PageDown),
            ] {
                if input.consume_key(m, egui_k) {
                    out.actions.push(Action::GridNav { key: grid_k, shift: m.shift, toggle: m.command });
                }
            }
        });
    }
}

fn viewer_hud(ui: &mut egui::Ui, rect: Rect, photo: Rect, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;
    let Some(item) = f.selected_item else { return };
    let painter = ui.painter();

    let strip = Rect::from_min_max(Pos2::new(rect.min.x, rect.max.y - VIEWER_STRIP), rect.max);
    painter.rect_filled(strip, CornerRadius::ZERO, p.toolbar);
    painter.hline(strip.x_range(), strip.min.y + 0.5, Stroke::new(1.0, p.separator));
    let name = item.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();

    let zoom_suffix = match f.viewer_zoom_pct {
        Some(pct) => format!(" · {pct}%"),
        None => String::new(),
    };
    let pos_text = match f.selected_index {
        Some(i) => format!("{} / {}{zoom_suffix} · {}", i + 1, f.total_items, f.tr.t("viewer-back")),
        None => format!("{}{zoom_suffix}", f.tr.t("viewer-back")),
    };

    ui.scope_builder(egui::UiBuilder::new().max_rect(strip.shrink2(Vec2::new(10.0, 2.0))), |ui| {
        ui.horizontal_centered(|ui| {
            ui.label(RichText::new(name).font(FontId::new(13.0, semibold())).color(p.text));
            ui.add_space(10.0);

            // Clickable 1..=5 star rating (writes .xmp sidecar via `item.rate`).
            let cur_rating = item.rating.unwrap_or(0);
            for star in 1u8..=5 {
                let filled = star <= cur_rating;
                let glyph = if filled { "★" } else { "☆" };
                let color = if filled { p.accent } else { p.secondary };
                if ui
                    .add(egui::Button::new(RichText::new(glyph).size(13.0).color(color)).frame(false))
                    .clicked()
                {
                    let next = if cur_rating == star { 0 } else { star };
                    out.actions.push(Action::Command(catalog::ITEM_RATE, vec![next.to_string()]));
                }
            }

            // Video transport controls + display-only LOG LUT toggle.
            if let Some(playing) = f.video_playing {
                ui.add_space(10.0);
                let play_glyph = if playing { "⏸" } else { "▶" };
                if ui.small_button(play_glyph).clicked() {
                    out.actions.push(Action::VideoTogglePlay);
                }
                if let Some((pos_s, dur_s)) = f.video_time
                    && dur_s > 0.05
                {
                    let mut scrub = pos_s.clamp(0.0, dur_s);
                    let resp = ui.add(
                        egui::Slider::new(&mut scrub, 0.0..=dur_s)
                            .show_value(false)
                            .trailing_fill(true),
                    );
                    if resp.changed() {
                        out.actions.push(Action::VideoSeek(scrub));
                    }
                    ui.label(
                        RichText::new(format!("{}:{:02} / {}:{:02}", (pos_s as u64) / 60, (pos_s as u64) % 60, (dur_s as u64) / 60, (dur_s as u64) % 60))
                            .size(11.0)
                            .color(p.secondary),
                    );
                }
                ui.add_space(6.0);
                let log_text = match f.log_label {
                    Some(lbl) => format!("LOG: {lbl}"),
                    None => "LOG: Off".into(),
                };
                if ui.small_button(log_text).clicked() {
                    out.actions.push(Action::CycleLogProfile);
                }
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(pos_text).size(12.0).color(p.secondary));
            });
        });
    });

    // Number keys 0..=5 set star ratings and K toggles video playback when not editing text.
    if !ui.ctx().egui_wants_keyboard_input() {
        ui.ctx().input_mut(|input| {
            let m = input.modifiers;
            if !m.command && !m.ctrl && !m.alt {
                for (k, r) in [
                    (egui::Key::Num0, 0u8),
                    (egui::Key::Num1, 1),
                    (egui::Key::Num2, 2),
                    (egui::Key::Num3, 3),
                    (egui::Key::Num4, 4),
                    (egui::Key::Num5, 5),
                ] {
                    if input.consume_key(egui::Modifiers::NONE, k) {
                        out.actions.push(Action::Command(catalog::ITEM_RATE, vec![r.to_string()]));
                    }
                }
                if f.video_playing.is_some() && input.consume_key(egui::Modifiers::NONE, egui::Key::K) {
                    out.actions.push(Action::VideoTogglePlay);
                }
            }
        });
    }

    let resp = ui.interact(photo, ui.make_persistent_id("viewer"), Sense::click_and_drag());
    let to_local = |pos: Pos2| [pos.x - photo.min.x, pos.y - photo.min.y];
    if resp.double_clicked()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        out.actions.push(Action::ViewerToggleZoom { pos: to_local(pos) });
    }
    if resp.dragged() {
        let d = resp.drag_delta();
        if d.x.abs() > 0.01 || d.y.abs() > 0.01 {
            out.actions.push(Action::ViewerPan { delta: [d.x, d.y] });
        }
    }
    if resp.hovered() {
        let (zoom_delta, scroll_y, pointer) = ui.ctx().input(|i| (i.zoom_delta(), i.smooth_scroll_delta.y, i.pointer.hover_pos()));
        let anchor = pointer.map(to_local).unwrap_or([photo.width() * 0.5, photo.height() * 0.5]);
        if (zoom_delta - 1.0).abs() > 0.001 {
            out.actions.push(Action::ViewerZoom { factor: zoom_delta, pos: anchor });
        } else if scroll_y.abs() > 0.5 {
            let factor = (1.0 + scroll_y * 0.004).clamp(0.5, 2.0);
            out.actions.push(Action::ViewerZoom { factor, pos: anchor });
        }
    }
}

/// The toolkit comparison's "light" workload: one translucent panel moving
/// over the photo, redrawn every frame.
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

fn status_bar(ui: &mut egui::Ui, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;
    egui::Panel::bottom("status")
        .exact_size(STATUS_HEIGHT)
        .resizable(false)
        .show_separator_line(false)
        .frame(egui::Frame::new().fill(p.toolbar).inner_margin(egui::Margin::symmetric(12, 0)))
        .show(ui, |ui| {
            let rect = ui.max_rect().expand2(Vec2::new(12.0, 0.0));
            ui.painter().hline(rect.x_range(), rect.min.y + 0.5, Stroke::new(1.0, p.separator));
            ui.horizontal_centered(|ui| {
                let small = |t: String| RichText::new(t).size(11.5).color(p.secondary);
                ui.label(small(f.tr.count("status-items", f.total_items)));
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
                    if !f.viewing && !f.roots.is_empty() {
                        let mut tile = f.grid_tile;
                        ui.spacing_mut().slider_width = 90.0;
                        if ui.add(egui::Slider::new(&mut tile, 64.0..=320.0).show_value(false)).changed() {
                            out.actions.push(Action::GridTileSize(tile));
                        }
                    }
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
                ui.label(RichText::new(format!("{} (rust-rewrite, M4)", env!("CARGO_PKG_VERSION"))).color(f.palette.secondary));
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

fn kind_label(tr: &Tr, kind: MediaKind) -> String {
    tr.t(match kind {
        MediaKind::Image => "kind-image",
        MediaKind::Raw => "kind-raw",
        MediaKind::Video => "kind-video",
        MediaKind::Sidecar => "kind-sidecar",
    })
}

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
