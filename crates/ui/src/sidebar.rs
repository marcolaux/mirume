//! Authentic macOS Mirume Sidebar (`SidebarView.swift` parity).
//!
//! Renders the resizable left scope list: compact rounded library filter,
//! **All Media**, **Sources** (recursive folder tree opening one level at a
//! time), **Albums** (with inline album creation), **Cameras**, and **Bin**
//! separated by a crisp hairline at the foot.

use std::collections::HashSet;

use egui::{
    Align, Align2, Color32, CornerRadius, FontFamily, FontId, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke,
    StrokeKind, Ui, Vec2,
};
use mirume_core::catalog;

use crate::icons::{self, Icon};
use crate::state::{Action, FolderNode, Frame, Output, SidebarScope, WindowUi};
use crate::theme::{Palette, semibold};
use crate::widgets;

const FOLDER_INDENT_STEP: f32 = 14.0;

/// Renders the resizable macOS sidebar panel on the left edge of the window.
pub fn show(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;
    egui::Panel::left("sidebar")
        .resizable(true)
        .default_size(228.0)
        .min_size(190.0)
        .max_size(340.0)
        .show_separator_line(false)
        .frame(egui::Frame::new().fill(p.sidebar))
        .show(ui, |ui| {
            let panel_rect = ui.max_rect();
            // Crisp 1 px right hairline matching macOS split view divider.
            ui.painter().vline(panel_rect.max.x - 0.5, panel_rect.y_range(), Stroke::new(1.0, p.hairline));

            egui::Frame::NONE
                .inner_margin(Margin { left: 8, right: 9, top: 8, bottom: 8 })
                .show(ui, |ui| {
                    // Top compact sidebar filter field
                    sidebar_search_field(ui, p, &mut st.sidebar_search, &f.tr.t("sidebar-filter-hint"));
                    ui.add_space(6.0);

                    let query = st.sidebar_search.trim().to_ascii_lowercase();

                    egui::ScrollArea::vertical()
                        .id_salt("sidebar-scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;

                            // ── All Media ──────────────────────────────────────────
                            let all_row = widgets::sidebar_row(
                                ui,
                                p,
                                Icon::Grid,
                                &f.tr.t("sidebar-all-media"),
                                Some(f.sidebar_data.all_count),
                                *f.scope == SidebarScope::AllMedia,
                                0.0,
                                None,
                            );
                            if all_row.clicked {
                                out.actions.push(Action::SetScope(SidebarScope::AllMedia));
                            }

                            // ── Sources ────────────────────────────────────────────
                            ui.add_space(10.0);
                            section_header_with_action(
                                ui,
                                p,
                                &f.tr.t("sidebar-sources"),
                                Icon::Plus,
                                false,
                                &f.tr.t("cmd-library-add-folder"),
                                || {
                                    out.actions.push(Action::Command(catalog::LIBRARY_ADD_FOLDER, Vec::new()));
                                },
                            );
                            ui.add_space(2.0);

                            if f.sidebar_data.roots.is_empty() {
                                ui.horizontal(|ui| {
                                    ui.add_space(8.0);
                                    ui.label(
                                        RichText::new(f.tr.t("sidebar-no-folders"))
                                            .size(12.0)
                                            .color(p.tertiary),
                                    );
                                });
                            } else {
                                for root in &f.sidebar_data.roots {
                                    let root_matches = query.is_empty() || matches_query(&root.name, &query);
                                    let any_child_matches =
                                        !query.is_empty() && root.folders.iter().any(|n| folder_matches(n, &query));
                                    if !root_matches && !any_child_matches {
                                        continue;
                                    }

                                    let key = (root.key, String::new());
                                    let has_children = !root.folders.is_empty();
                                    let is_expanded = if !query.is_empty() && any_child_matches {
                                        true
                                    } else {
                                        st.expanded_folders.contains(&key)
                                    };
                                    let icon = if has_children && is_expanded {
                                        Icon::FolderOpen
                                    } else {
                                        Icon::Folder
                                    };
                                    let selected = *f.scope == SidebarScope::Root(root.key);
                                    let row = widgets::sidebar_row(
                                        ui,
                                        p,
                                        icon,
                                        &root.name,
                                        Some(root.count),
                                        selected,
                                        0.0,
                                        has_children.then_some(is_expanded),
                                    );
                                    if row.toggle_expanded {
                                        toggle_expanded(&mut st.expanded_folders, key);
                                    }
                                    if row.clicked {
                                        out.actions.push(Action::SetScope(SidebarScope::Root(root.key)));
                                    }
                                    let resp = row.response.on_hover_text(root.path.display().to_string());
                                    resp.context_menu(|ui| {
                                        if ui.button(f.tr.t("sidebar-reveal")).clicked() {
                                            out.actions.push(Action::Reveal(root.path.clone()));
                                            ui.close();
                                        }
                                        if ui.button(f.tr.t("sidebar-remove")).clicked() {
                                            out.actions.push(Action::Command(
                                                catalog::LIBRARY_REMOVE_FOLDER,
                                                vec![root.path.to_string_lossy().into_owned()],
                                            ));
                                            ui.close();
                                        }
                                    });

                                    if has_children && is_expanded {
                                        for child in &root.folders {
                                            render_folder_node(
                                                ui,
                                                st,
                                                f,
                                                out,
                                                child,
                                                FOLDER_INDENT_STEP,
                                                &query,
                                                root_matches,
                                            );
                                        }
                                    }
                                }
                            }

                            // ── Albums ─────────────────────────────────────────────
                            ui.add_space(10.0);
                            let mut just_opened_album = false;
                            section_header_with_action(
                                ui,
                                p,
                                &f.tr.t("sidebar-albums"),
                                Icon::Plus,
                                st.new_album_open,
                                &f.tr.t("sidebar-new-album"),
                                || {
                                    st.new_album_open = !st.new_album_open;
                                    if st.new_album_open {
                                        st.new_album_name.clear();
                                        just_opened_album = true;
                                    }
                                },
                            );
                            ui.add_space(2.0);

                            if st.new_album_open {
                                inline_new_album_row(ui, st, f, out, just_opened_album);
                                ui.add_space(2.0);
                            }

                            for album in &f.sidebar_data.albums {
                                if !query.is_empty() && !matches_query(&album.name, &query) {
                                    continue;
                                }
                                let row = widgets::sidebar_row(
                                    ui,
                                    p,
                                    Icon::Album,
                                    &album.name,
                                    Some(album.count),
                                    *f.scope == SidebarScope::Album(album.key),
                                    0.0,
                                    None,
                                );
                                if row.clicked {
                                    out.actions.push(Action::SetScope(SidebarScope::Album(album.key)));
                                }
                                let resp = row.response.on_hover_text(&album.name);
                                resp.context_menu(|ui| {
                                    if ui.button(f.tr.t("sidebar-delete-album")).clicked() {
                                        out.actions.push(Action::DeleteAlbum(album.key));
                                        ui.close();
                                    }
                                });
                            }

                            // ── Cameras ────────────────────────────────────────────
                            if !f.sidebar_data.cameras.is_empty() || f.sidebar_data.unknown_camera_count > 0 {
                                let unknown_label = f.tr.t("sidebar-unknown-camera");
                                let show_unknown = f.sidebar_data.unknown_camera_count > 0
                                    && (query.is_empty() || matches_query(&unknown_label, &query));
                                let any_camera = f
                                    .sidebar_data
                                    .cameras
                                    .iter()
                                    .any(|(m, _)| query.is_empty() || matches_query(m, &query));

                                if any_camera || show_unknown {
                                    ui.add_space(10.0);
                                    section_header(ui, p, &f.tr.t("sidebar-cameras"));
                                    ui.add_space(2.0);

                                    for (model, count) in &f.sidebar_data.cameras {
                                        if !query.is_empty() && !matches_query(model, &query) {
                                            continue;
                                        }
                                        let selected = matches!(f.scope, SidebarScope::Camera(m) if m == model);
                                        let row = widgets::sidebar_row(
                                            ui,
                                            p,
                                            Icon::Camera,
                                            model,
                                            Some(*count),
                                            selected,
                                            0.0,
                                            None,
                                        );
                                        if row.clicked {
                                            out.actions.push(Action::SetScope(SidebarScope::Camera(model.clone())));
                                        }
                                    }

                                    if show_unknown {
                                        let row = widgets::sidebar_row(
                                            ui,
                                            p,
                                            Icon::Camera,
                                            &unknown_label,
                                            Some(f.sidebar_data.unknown_camera_count),
                                            *f.scope == SidebarScope::UnknownCamera,
                                            0.0,
                                            None,
                                        );
                                        if row.clicked {
                                            out.actions.push(Action::SetScope(SidebarScope::UnknownCamera));
                                        }
                                    }
                                }
                            }

                            // ── Bin (foot section separated by a crisp hairline) ──
                            ui.add_space(10.0);
                            let sep_w = ui.available_width().max(1.0);
                            let (sep_rect, _) = ui.allocate_exact_size(Vec2::new(sep_w, 1.0), Sense::hover());
                            ui.painter().hline(
                                sep_rect.left() + 4.0..=sep_rect.right() - 4.0,
                                sep_rect.center().y,
                                Stroke::new(1.0, p.hairline),
                            );
                            ui.add_space(6.0);

                            let bin_row = widgets::sidebar_row(
                                ui,
                                p,
                                Icon::Trash,
                                &f.tr.t("sidebar-bin"),
                                Some(f.sidebar_data.binned_count),
                                *f.scope == SidebarScope::Bin,
                                0.0,
                                None,
                            );
                            if bin_row.clicked {
                                out.actions.push(Action::SetScope(SidebarScope::Bin));
                            }
                        });
                });
        });
}

#[allow(clippy::too_many_arguments)]
fn render_folder_node(
    ui: &mut Ui,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
    node: &FolderNode,
    indent: f32,
    query: &str,
    ancestor_matched: bool,
) {
    let self_matches = query.is_empty() || matches_query(&node.name, query);
    let child_matches = !query.is_empty() && node.children.iter().any(|c| folder_matches(c, query));
    if !query.is_empty() && !self_matches && !child_matches && !ancestor_matched {
        return;
    }

    let p = f.palette;
    let key = (node.root_key, node.rel_prefix.clone());
    let has_children = !node.children.is_empty();
    let is_expanded = if !query.is_empty() && child_matches {
        true
    } else {
        st.expanded_folders.contains(&key)
    };
    let icon = if has_children && is_expanded { Icon::FolderOpen } else { Icon::Folder };
    let selected = matches!(
        f.scope,
        SidebarScope::Folder { root_key, rel_prefix }
            if *root_key == node.root_key && *rel_prefix == node.rel_prefix
    );

    let row = widgets::sidebar_row(
        ui,
        p,
        icon,
        &node.name,
        Some(node.count),
        selected,
        indent,
        has_children.then_some(is_expanded),
    );
    if row.toggle_expanded {
        toggle_expanded(&mut st.expanded_folders, key);
    }
    if row.clicked {
        out.actions.push(Action::SetScope(SidebarScope::Folder {
            root_key: node.root_key,
            rel_prefix: node.rel_prefix.clone(),
        }));
    }
    let _ = row.response.on_hover_text(&node.rel_prefix);

    if has_children && is_expanded {
        for child in &node.children {
            render_folder_node(
                ui,
                st,
                f,
                out,
                child,
                indent + FOLDER_INDENT_STEP,
                query,
                ancestor_matched || self_matches,
            );
        }
    }
}

fn matches_query(haystack: &str, query_lower: &str) -> bool {
    haystack.to_ascii_lowercase().contains(query_lower)
}

fn folder_matches(node: &FolderNode, query_lower: &str) -> bool {
    matches_query(&node.name, query_lower) || node.children.iter().any(|c| folder_matches(c, query_lower))
}

fn toggle_expanded(set: &mut HashSet<(i64, String)>, key: (i64, String)) {
    if !set.remove(&key) {
        set.insert(key);
    }
}

/// Compact macOS uppercase-style 11 pt semibold sidebar section heading.
fn section_header(ui: &mut Ui, p: &Palette, title: &str) {
    let w = ui.available_width().max(40.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 20.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().text(
            Pos2::new(rect.left() + 8.0, rect.center().y),
            Align2::LEFT_CENTER,
            title.to_uppercase(),
            FontId::new(11.0, semibold()),
            p.secondary,
        );
    }
}

/// Sidebar section heading paired with a subtle right-aligned chrome icon action button.
fn section_header_with_action(
    ui: &mut Ui,
    p: &Palette,
    title: &str,
    icon: Icon,
    active: bool,
    tooltip: &str,
    on_click: impl FnOnce(),
) {
    let w = ui.available_width().max(60.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 22.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().text(
            Pos2::new(rect.left() + 8.0, rect.center().y),
            Align2::LEFT_CENTER,
            title.to_uppercase(),
            FontId::new(11.0, semibold()),
            p.secondary,
        );
    }
    let btn_rect = Rect::from_min_size(Pos2::new(rect.right() - 28.0, rect.top()), Vec2::new(28.0, 22.0));
    let mut clicked = false;
    ui.scope_builder(egui::UiBuilder::new().max_rect(btn_rect), |ui| {
        if widgets::chrome_icon_button(ui, p, icon, active, tooltip).clicked() {
            clicked = true;
        }
    });
    if clicked {
        on_click();
    }
}

/// Sleek rounded macOS search input with leading magnifying glass and trailing clear `×`.
fn sidebar_search_field(ui: &mut Ui, p: &Palette, text: &mut String, hint: &str) {
    let w = ui.available_width().max(60.0);
    let h = 25.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    let radius = CornerRadius::same(7);
    let fill = if p.dark { Color32::from_rgb(0x1b, 0x1b, 0x1e) } else { Color32::from_rgb(0xe4, 0xe4, 0xe8) };

    let has_text = !text.is_empty();
    let clear_w = if has_text { 20.0 } else { 4.0 };
    let input_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 24.0, rect.top() + 2.0),
        Pos2::new((rect.right() - clear_w).max(rect.left() + 30.0), rect.bottom() - 2.0),
    );

    // Reserve paint layer behind the TextEdit so we can frame it after reading focus.
    let bg_idx = ui.painter().add(egui::Shape::Noop);
    let stroke_idx = ui.painter().add(egui::Shape::Noop);

    let edit_resp = ui
        .scope_builder(
            egui::UiBuilder::new()
                .max_rect(input_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.add(
                    egui::TextEdit::singleline(text)
                        .id_salt("sidebar-search-input")
                        .frame(egui::Frame::NONE)
                        .font(FontId::new(12.0, FontFamily::Proportional))
                        .hint_text(RichText::new(hint).size(12.0).color(p.tertiary))
                        .desired_width(input_rect.width()),
                )
            },
        )
        .inner;

    let focused = edit_resp.has_focus();
    let stroke = if focused {
        Stroke::new(1.25, p.accent.gamma_multiply(0.85))
    } else {
        Stroke::new(1.0, p.hairline)
    };
    ui.painter().set(bg_idx, egui::Shape::rect_filled(rect, radius, fill));
    ui.painter()
        .set(stroke_idx, egui::Shape::rect_stroke(rect, radius, stroke, StrokeKind::Inside));

    // Leading magnifying glass icon
    let icon_rect = Rect::from_center_size(Pos2::new(rect.left() + 13.0, rect.center().y), Vec2::splat(12.0));
    let icon_color = if focused { p.accent } else { p.tertiary };
    icons::paint(ui.painter(), icon_rect, Icon::Search, icon_color);

    // Trailing clear × button when non-empty
    if has_text {
        let clear_rect = Rect::from_center_size(Pos2::new(rect.right() - 11.0, rect.center().y), Vec2::splat(16.0));
        let clear_resp = ui.interact(clear_rect, ui.make_persistent_id("sidebar-search-clear"), Sense::click());
        let fg = if clear_resp.hovered() { p.text } else { p.secondary };
        if clear_resp.hovered() {
            ui.painter().circle_filled(clear_rect.center(), 7.0, p.hover);
        }
        icons::paint(
            ui.painter(),
            Rect::from_center_size(clear_rect.center(), Vec2::splat(9.0)),
            Icon::Close,
            fg,
        );
        if clear_resp.clicked() {
            text.clear();
        }
    }
}

/// Compact inline album creator shown directly below the Albums header when `+` is active.
fn inline_new_album_row(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output, just_opened: bool) {
    let p = f.palette;
    let w = ui.available_width().max(80.0);
    let h = 26.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    let radius = CornerRadius::same(6);
    let fill = if p.dark { Color32::from_rgb(0x1b, 0x1b, 0x1e) } else { Color32::WHITE };

    ui.painter().rect_filled(rect, radius, fill);
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, p.accent.gamma_multiply(0.65)),
        StrokeKind::Inside,
    );

    let confirm_rect = Rect::from_min_size(Pos2::new(rect.right() - 24.0, rect.top() + 2.0), Vec2::new(22.0, 22.0));
    let input_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 8.0, rect.top() + 2.0),
        Pos2::new((confirm_rect.left() - 2.0).max(rect.left() + 24.0), rect.bottom() - 2.0),
    );

    let edit_resp = ui
        .scope_builder(
            egui::UiBuilder::new()
                .max_rect(input_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut st.new_album_name)
                        .id_salt("sidebar-new-album-input")
                        .frame(egui::Frame::NONE)
                        .font(FontId::new(12.0, FontFamily::Proportional))
                        .hint_text(RichText::new(f.tr.t("sidebar-new-album")).size(12.0).color(p.tertiary))
                        .desired_width(input_rect.width()),
                )
            },
        )
        .inner;

    if just_opened {
        edit_resp.request_focus();
    }

    let can_create = !st.new_album_name.trim().is_empty();
    let confirm_resp = ui.interact(confirm_rect, ui.make_persistent_id("sidebar-new-album-ok"), Sense::click());
    if confirm_resp.hovered() && can_create {
        ui.painter()
            .rect_filled(confirm_rect, CornerRadius::same(4), p.accent.gamma_multiply(0.22));
    }
    let check_color = if can_create { p.accent } else { p.tertiary };
    icons::paint(
        ui.painter(),
        Rect::from_center_size(confirm_rect.center(), Vec2::splat(11.0)),
        Icon::Check,
        check_color,
    );

    let enter_pressed = edit_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    let escape_pressed = ui.input(|i| i.key_pressed(egui::Key::Escape));

    if (enter_pressed || confirm_resp.clicked()) && can_create {
        let name = st.new_album_name.trim().to_owned();
        out.actions.push(Action::CreateAlbum(name));
        st.new_album_name.clear();
        st.new_album_open = false;
    } else if escape_pressed {
        st.new_album_name.clear();
        st.new_album_open = false;
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::i18n::{Language, Tr};
    use crate::state::{
        AlbumEntry, CompareChoice, GridFilter, RootEntry, Settings, SidebarData, SurroundBg,
    };
    use crate::theme::SystemLook;

    fn sample_sidebar_data() -> SidebarData {
        SidebarData {
            all_count: 142,
            binned_count: 3,
            roots: vec![RootEntry {
                key: 1,
                name: "Pictures".into(),
                path: PathBuf::from("/Users/test/Pictures"),
                count: 142,
                folders: vec![FolderNode {
                    root_key: 1,
                    name: "2026".into(),
                    rel_prefix: "2026".into(),
                    count: 88,
                    children: vec![FolderNode {
                        root_key: 1,
                        name: "Kyoto".into(),
                        rel_prefix: "2026/Kyoto".into(),
                        count: 40,
                        children: Vec::new(),
                    }],
                }],
            }],
            albums: vec![AlbumEntry { key: 10, name: "Favorites".into(), count: 12 }],
            cameras: vec![("FUJIFILM X-T5".into(), 90), ("Leica Q3".into(), 50)],
            unknown_camera_count: 2,
            tags: vec![("street".into(), 14)],
        }
    }

    #[test]
    fn sidebar_renders_in_dark_and_light_and_filters_search() {
        let tr = Tr::new(Language::English);
        let data = sample_sidebar_data();
        let scope = SidebarScope::AllMedia;
        let filter = GridFilter::default();

        for dark in [true, false] {
            let palette = Palette::new(SystemLook { dark, accent: None });
            let ctx = egui::Context::default();
            crate::theme::apply(&ctx, &palette);

            let mut st = WindowUi::default();
            st.expanded_folders.insert((1, String::new()));
            st.new_album_open = true;

            let frame = Frame {
                tr: &tr,
                palette: &palette,
                roots: &[],
                sidebar_data: &data,
                scope: &scope,
                filter: &filter,
                tabs: &[],
                items: &[],
                total_items: 142,
                selected_index: None,
                selected_count: 0,
                selected_total_bytes: 0,
                selected_item: None,
                selected_exif: None,
                selected_note: None,
                selected_tags: &[],
                selected_snapshots: &[],
                selected_copies: &[],
                active_copy_id: None,
                styles: &[],
                has_copied_recipe: false,
                viewing: false,
                split_active: false,
                last_scan: None,
                progress: None,
                grid_headers: &[],
                visible_tiles: &[],
                grid_tile: 160.0,
                grid_scroll_fraction: 0.0,
                grid_date_range: None,
                viewer_zoom_pct: None,
                compare: CompareChoice::Off,
                surround_bg: SurroundBg::Dark,
                histogram: None,
                video_playing: None,
                video_time: None,
                video_muted: false,
                log_label: None,
                recipe: None,
                can_undo_edit: false,
                can_redo_edit: false,
                full_screen: false,
                mac: true,
                leading_inset: 92.0,
                surface: "EDR",
                headroom: Some(2.0),
                fps: Some(120.0),
                updates_available: false,
                app_version: "0.1.0",
                settings: Settings {
                    language: None,
                    cap_60: false,
                    animate: false,
                    auto_check_updates: false,
                },
            };

            let mut out = Output::default();
            let mut full = ctx.run_ui(egui::RawInput::default(), |ui| {
                show(ui, &mut st, &frame, &mut out);
            });
            full.textures_delta.clear();

            // Also verify search narrowing expands matching nested child
            st.sidebar_search = "kyoto".into();
            let mut full2 = ctx.run_ui(egui::RawInput::default(), |ui| {
                show(ui, &mut st, &frame, &mut out);
            });
            full2.textures_delta.clear();
        }
    }
}
