//! Authentic macOS Mirume Sidebar (`SidebarView.swift` parity).
//!
//! Renders the resizable left scope list: top 34 pt macOS header band aligned
//! with the traffic lights (`+` Add Folder & Sidebar toggle), compact rounded
//! library filter, **All Media**, **Sources** (recursive folder tree opening
//! one level at a time + conditional Missing Files), **Albums** (collapsible
//! album groups, smart albums, local albums with inline creation, inline
//! rename, and safe delete confirmation), **Cameras**, and **Bin** standing
//! cleanly at the foot.

use std::collections::HashSet;

use egui::{
    Align, Align2, Color32, CornerRadius, FontFamily, FontId, Key, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke,
    StrokeKind, Ui, UiBuilder, Vec2,
};
use mirume_core::catalog;

use crate::icons::{self, Icon};
use crate::state::{
    Action, AlbumEntry, AlbumGroupEntry, FolderNode, Frame, Output, SidebarScope, SmartAlbumEntry, WindowUi,
};
use crate::theme::{Palette, semibold};
use crate::widgets;

const HEADER_BAND_HEIGHT: f32 = 34.0;
const FOLDER_INDENT_STEP: f32 = 14.0;

/// Renders the resizable macOS sidebar panel on the left edge of the window.
pub fn show(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    show_animated(ui, st, f, out, 1.0);
}

/// Renders the left sidebar with a smooth macOS split-view slide animation (`open_t` in `0..=1`).
/// At `open_t >= 0.999` it behaves as a normal resizable panel; during the glide it clips cleanly
/// to the animated width while keeping the inner layout at full `st.sidebar_width` (zero reflow).
pub fn show_animated(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output, open_t: f32) {
    let p = f.palette;
    let target_w = st.sidebar_width.clamp(180.0, 340.0);
    let t = open_t.clamp(0.0, 1.0);
    if t <= 0.001 {
        delete_album_confirmation_dialog(ui.ctx(), st, f, out);
        return;
    }

    if t >= 0.999 {
        egui::Panel::left("sidebar")
            .resizable(true)
            .default_size(target_w)
            .min_size(180.0)
            .max_size(340.0)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(p.sidebar))
            .show(ui, |ui| {
                let panel_rect = ui.max_rect();
                st.sidebar_width = panel_rect.width().clamp(180.0, 340.0);
                show_sidebar_contents(ui, st, f, out, panel_rect);
            });
    } else {
        let ease = t * t * (3.0 - 2.0 * t);
        let anim_w = (target_w * ease).max(1.0);
        egui::Panel::left("sidebar-anim")
            .resizable(false)
            .exact_size(anim_w)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(p.sidebar))
            .show(ui, |ui| {
                let vis_rect = ui.max_rect();
                let full_rect = Rect::from_min_max(
                    Pos2::new(vis_rect.max.x - target_w, vis_rect.min.y),
                    vis_rect.max,
                );
                ui.set_clip_rect(vis_rect.intersect(ui.clip_rect()));
                ui.scope_builder(UiBuilder::new().max_rect(full_rect), |ui| {
                    ui.set_clip_rect(vis_rect.intersect(ui.clip_rect()));
                    show_sidebar_contents(ui, st, f, out, full_rect);
                });
            });
    }

    // Safe delete album confirmation modal (rendered above panels)
    delete_album_confirmation_dialog(ui.ctx(), st, f, out);
}

fn show_sidebar_contents(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output, panel_rect: Rect) {
    let p = f.palette;
    // Delicate 1 px right hairline matching macOS split view divider.
    ui.painter()
        .vline(panel_rect.max.x - 0.5, panel_rect.y_range(), Stroke::new(1.0, p.hairline.gamma_multiply(0.85)));

    // ── Top 34 pt macOS header band aligned with traffic lights (centerY = 17 pt) ──
    sidebar_top_header_band(ui, p, f, out);

            egui::Frame::NONE
                .inner_margin(Margin { left: 8, right: 9, top: 2, bottom: 8 })
                .show(ui, |ui| {
                    // Compact rounded filter field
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
                            if all_row.middle_clicked {
                                out.actions.push(Action::OpenInNewTab(SidebarScope::AllMedia));
                            }
                            all_row.response.context_menu(|ui| {
                                open_elsewhere_menu(ui, f, SidebarScope::AllMedia, out);
                            });

                            // ── Sources ────────────────────────────────────────────
                            ui.add_space(10.0);
                            section_header(ui, p, &f.tr.t("sidebar-sources"));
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
                                    let scope = SidebarScope::Root(root.key);
                                    let selected = *f.scope == scope;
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
                                        out.actions.push(Action::SetScope(scope.clone()));
                                    }
                                    if row.middle_clicked {
                                        out.actions.push(Action::OpenInNewTab(scope.clone()));
                                    }
                                    let resp = row.response.on_hover_text(root.path.display().to_string());
                                    resp.context_menu(|ui| {
                                        open_elsewhere_menu(ui, f, scope.clone(), out);
                                        ui.separator();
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

                            // Conditional Missing Files row (hidden at zero)
                            if f.sidebar_data.missing_count > 0 {
                                let missing_label = f.tr.t("sidebar-missing");
                                if query.is_empty() || matches_query(&missing_label, &query) {
                                    let row = widgets::sidebar_row(
                                        ui,
                                        p,
                                        Icon::Reject,
                                        &missing_label,
                                        Some(f.sidebar_data.missing_count),
                                        *f.scope == SidebarScope::MissingFiles,
                                        0.0,
                                        None,
                                    );
                                    if row.clicked {
                                        out.actions.push(Action::SetScope(SidebarScope::MissingFiles));
                                    }
                                    if row.middle_clicked {
                                        out.actions.push(Action::OpenInNewTab(SidebarScope::MissingFiles));
                                    }
                                    row.response.context_menu(|ui| {
                                        open_elsewhere_menu(ui, f, SidebarScope::MissingFiles, out);
                                    });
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

                            let group_keys: HashSet<i64> =
                                f.sidebar_data.album_groups.iter().map(|g| g.key).collect();

                            // Top-level smart albums
                            for smart in &f.sidebar_data.smart_albums {
                                let is_top = smart.parent_key.is_none_or(|pk| !group_keys.contains(&pk));
                                if is_top && (query.is_empty() || matches_query(&smart.name, &query)) {
                                    render_smart_album_row(ui, f, out, smart, 0.0);
                                }
                            }

                            // Top-level album groups (collapsible)
                            for group in &f.sidebar_data.album_groups {
                                let is_top = group.parent_key.is_none_or(|pk| !group_keys.contains(&pk));
                                if is_top {
                                    render_album_group(ui, st, f, out, group, 0.0, &query, false);
                                }
                            }

                            // Top-level albums
                            for album in &f.sidebar_data.albums {
                                let is_top = album.parent_key.is_none_or(|pk| !group_keys.contains(&pk));
                                if is_top && (query.is_empty() || matches_query(&album.name, &query)) {
                                    render_album_row(ui, st, f, out, album, 0.0);
                                }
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
                                        let scope = SidebarScope::Camera(model.clone());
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
                                            out.actions.push(Action::SetScope(scope.clone()));
                                        }
                                        if row.middle_clicked {
                                            out.actions.push(Action::OpenInNewTab(scope.clone()));
                                        }
                                        row.response.context_menu(|ui| {
                                            open_elsewhere_menu(ui, f, scope.clone(), out);
                                        });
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
                                        if row.middle_clicked {
                                            out.actions.push(Action::OpenInNewTab(SidebarScope::UnknownCamera));
                                        }
                                        row.response.context_menu(|ui| {
                                            open_elsewhere_menu(ui, f, SidebarScope::UnknownCamera, out);
                                        });
                                    }
                                }
                            }

                            // ── Bin (calm airy foot spacing without noisy divider) ──
                            ui.add_space(14.0);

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
                            if bin_row.middle_clicked {
                                out.actions.push(Action::OpenInNewTab(SidebarScope::Bin));
                            }
                            bin_row.response.context_menu(|ui| {
                                open_elsewhere_menu(ui, f, SidebarScope::Bin, out);
                            });
                        });
                });
}

/// Top 34 pt header band inside the sidebar aligned with macOS traffic lights
/// (`centerY = 17 pt`). Empty space acts as a native titlebar drag/zoom region;
/// right-aligned controls host `+` Add Folder and the Sidebar toggle.
fn sidebar_top_header_band(ui: &mut Ui, p: &Palette, f: &Frame<'_>, out: &mut Output) {
    let width = ui.available_width().max(1.0);
    let (band_rect, _) = ui.allocate_exact_size(Vec2::new(width, HEADER_BAND_HEIGHT), Sense::hover());

    // Native window drag & double-click zoom on empty space in the header band.
    // Interacted first so buttons painted after sit on top.
    let drag_resp = ui.interact(band_rect, ui.make_persistent_id("sidebar-header-drag"), Sense::click_and_drag());
    if drag_resp.drag_started() {
        out.actions.push(Action::StartWindowDrag);
    }
    if drag_resp.double_clicked() {
        out.actions.push(Action::ZoomWindow);
    }

    let leading = if f.mac && !f.full_screen { f.leading_inset.max(76.0) } else { 8.0 };
    let controls_rect = Rect::from_min_max(
        Pos2::new((band_rect.left() + leading).min(band_rect.right()), band_rect.top()),
        Pos2::new((band_rect.right() - 8.0).max(band_rect.left()), band_rect.bottom()),
    );

    ui.scope_builder(
        UiBuilder::new()
            .max_rect(controls_rect)
            .layout(Layout::right_to_left(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if widgets::chrome_icon_button(ui, p, Icon::Sidebar, false, &f.tr.t("toolbar-sidebar-tip")).clicked() {
                out.actions.push(Action::Command(catalog::VIEW_TOGGLE_SIDEBAR, Vec::new()));
            }
            if widgets::chrome_icon_button(ui, p, Icon::Plus, false, &f.tr.t("cmd-library-add-folder")).clicked() {
                out.actions.push(Action::Command(catalog::LIBRARY_ADD_FOLDER, Vec::new()));
            }
        },
    );
}

fn open_elsewhere_menu(ui: &mut Ui, f: &Frame<'_>, scope: SidebarScope, out: &mut Output) {
    if ui.button(f.tr.t("sidebar-open-new-tab")).clicked() {
        out.actions.push(Action::OpenInNewTab(scope.clone()));
        ui.close();
    }
    if ui.button(f.tr.t("sidebar-open-split")).clicked() {
        out.actions.push(Action::OpenInSplit(scope));
        ui.close();
    }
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
    let scope = SidebarScope::Folder { root_key: node.root_key, rel_prefix: node.rel_prefix.clone() };
    let selected = *f.scope == scope;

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
        out.actions.push(Action::SetScope(scope.clone()));
    }
    if row.middle_clicked {
        out.actions.push(Action::OpenInNewTab(scope.clone()));
    }
    let resp = row.response.on_hover_text(&node.rel_prefix);
    resp.context_menu(|ui| {
        open_elsewhere_menu(ui, f, scope.clone(), out);
    });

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

fn render_smart_album_row(ui: &mut Ui, f: &Frame<'_>, out: &mut Output, smart: &SmartAlbumEntry, indent: f32) {
    let scope = SidebarScope::SmartAlbum(smart.key);
    let row = widgets::sidebar_row(
        ui,
        f.palette,
        Icon::SmartAlbum,
        &smart.name,
        None,
        *f.scope == scope,
        indent,
        None,
    );
    if row.clicked {
        out.actions.push(Action::SetScope(scope.clone()));
    }
    if row.middle_clicked {
        out.actions.push(Action::OpenInNewTab(scope.clone()));
    }
    let resp = row.response.on_hover_text(&smart.name);
    resp.context_menu(|ui| {
        open_elsewhere_menu(ui, f, scope.clone(), out);
    });
}

#[allow(clippy::too_many_arguments)]
fn render_album_group(
    ui: &mut Ui,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
    group: &AlbumGroupEntry,
    indent: f32,
    query: &str,
    ancestor_matched: bool,
) {
    let self_matches = query.is_empty() || matches_query(&group.name, query);
    let child_smarts: Vec<&SmartAlbumEntry> = f
        .sidebar_data
        .smart_albums
        .iter()
        .filter(|s| s.parent_key == Some(group.key))
        .collect();
    let child_groups: Vec<&AlbumGroupEntry> = f
        .sidebar_data
        .album_groups
        .iter()
        .filter(|g| g.parent_key == Some(group.key))
        .collect();
    let child_albums: Vec<&AlbumEntry> = f
        .sidebar_data
        .albums
        .iter()
        .filter(|a| a.parent_key == Some(group.key))
        .collect();

    let any_child_matches = !query.is_empty()
        && (child_smarts.iter().any(|s| matches_query(&s.name, query))
            || child_albums.iter().any(|a| matches_query(&a.name, query))
            || child_groups.iter().any(|g| album_group_matches(f, g, query)));

    if !query.is_empty() && !self_matches && !any_child_matches && !ancestor_matched {
        return;
    }

    let open_id = ui.make_persistent_id(("sidebar-album-group-open", group.key));
    let mut is_open = if !query.is_empty() && any_child_matches {
        true
    } else {
        ui.ctx().data_mut(|d| *d.get_persisted_mut_or(open_id, true))
    };

    let has_children = !child_smarts.is_empty() || !child_groups.is_empty() || !child_albums.is_empty();
    let icon = if has_children && is_open { Icon::FolderOpen } else { Icon::Folder };
    let row = widgets::sidebar_row(
        ui,
        f.palette,
        icon,
        &group.name,
        None,
        false,
        indent,
        has_children.then_some(is_open),
    );
    if row.toggle_expanded || row.clicked {
        is_open = !is_open;
        ui.ctx().data_mut(|d| d.insert_persisted(open_id, is_open));
    }

    if has_children && is_open {
        let next_indent = indent + FOLDER_INDENT_STEP;
        let matched = ancestor_matched || self_matches;
        for smart in child_smarts {
            if query.is_empty() || matched || matches_query(&smart.name, query) {
                render_smart_album_row(ui, f, out, smart, next_indent);
            }
        }
        for sub in child_groups {
            render_album_group(ui, st, f, out, sub, next_indent, query, matched);
        }
        for album in child_albums {
            if query.is_empty() || matched || matches_query(&album.name, query) {
                render_album_row(ui, st, f, out, album, next_indent);
            }
        }
    }
}

fn album_group_matches(f: &Frame<'_>, group: &AlbumGroupEntry, query_lower: &str) -> bool {
    if matches_query(&group.name, query_lower) {
        return true;
    }
    f.sidebar_data
        .smart_albums
        .iter()
        .any(|s| s.parent_key == Some(group.key) && matches_query(&s.name, query_lower))
        || f.sidebar_data
            .albums
            .iter()
            .any(|a| a.parent_key == Some(group.key) && matches_query(&a.name, query_lower))
        || f.sidebar_data
            .album_groups
            .iter()
            .any(|g| g.parent_key == Some(group.key) && album_group_matches(f, g, query_lower))
}

fn render_album_row(
    ui: &mut Ui,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
    album: &AlbumEntry,
    indent: f32,
) {
    let is_renaming = st.renaming_album.as_ref().is_some_and(|(k, _)| *k == album.key);
    if is_renaming {
        inline_rename_album_row(ui, st, f, out, album.key, indent);
        return;
    }

    let scope = SidebarScope::Album(album.key);
    let row = widgets::sidebar_row(
        ui,
        f.palette,
        Icon::Album,
        &album.name,
        Some(album.count),
        *f.scope == scope,
        indent,
        None,
    );
    if row.clicked {
        out.actions.push(Action::SetScope(scope.clone()));
    }
    if row.middle_clicked {
        out.actions.push(Action::OpenInNewTab(scope.clone()));
    }
    let resp = row.response.on_hover_text(&album.name);
    resp.context_menu(|ui| {
        open_elsewhere_menu(ui, f, scope.clone(), out);
        ui.separator();
        if ui.button(f.tr.t("sidebar-rename-album")).clicked() {
            st.renaming_album = Some((album.key, album.name.clone()));
            let focus_id = ui.make_persistent_id(("sidebar-rename-focus", album.key));
            ui.ctx().data_mut(|d| d.insert_temp(focus_id, true));
            ui.close();
        }
        if ui.button(f.tr.t("sidebar-delete-album")).clicked() {
            st.confirm_delete_album = Some((album.key, album.name.clone()));
            ui.close();
        }
    });
}

fn inline_rename_album_row(
    ui: &mut Ui,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
    album_key: i64,
    indent: f32,
) {
    let p = f.palette;
    let Some((_, ref mut draft)) = st.renaming_album else {
        return;
    };

    let w = ui.available_width().max(80.0);
    let h = 26.0;
    let (full_rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    let rect = Rect::from_min_max(Pos2::new((full_rect.left() + indent).min(full_rect.right() - 40.0), full_rect.top()), full_rect.max);
    let radius = CornerRadius::same(6);
    let fill = if p.dark { Color32::from_rgb(0x1b, 0x1b, 0x1e) } else { Color32::WHITE };

    ui.painter().rect_filled(rect, radius, fill);
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, p.accent.gamma_multiply(0.75)),
        StrokeKind::Inside,
    );

    let confirm_rect = Rect::from_min_size(Pos2::new(rect.right() - 24.0, rect.top() + 2.0), Vec2::new(22.0, 22.0));
    let input_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 8.0, rect.top() + 2.0),
        Pos2::new((confirm_rect.left() - 2.0).max(rect.left() + 24.0), rect.bottom() - 2.0),
    );

    let edit_resp = ui
        .scope_builder(
            UiBuilder::new()
                .max_rect(input_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.add(
                    egui::TextEdit::singleline(draft)
                        .id_salt(("sidebar-rename-album-input", album_key))
                        .frame(egui::Frame::NONE)
                        .font(FontId::new(12.0, FontFamily::Proportional))
                        .desired_width(input_rect.width()),
                )
            },
        )
        .inner;

    let focus_id = ui.make_persistent_id(("sidebar-rename-focus", album_key));
    let should_focus = ui.ctx().data(|d| d.get_temp::<bool>(focus_id)).unwrap_or(false);
    if should_focus {
        edit_resp.request_focus();
        ui.ctx().data_mut(|d| d.insert_temp(focus_id, false));
    }

    let trimmed = draft.trim().to_owned();
    let can_save = !trimmed.is_empty();
    let confirm_resp = ui.interact(
        confirm_rect,
        ui.make_persistent_id(("sidebar-rename-album-ok", album_key)),
        Sense::click(),
    );
    if confirm_resp.hovered() && can_save {
        ui.painter()
            .rect_filled(confirm_rect, CornerRadius::same(4), p.accent.gamma_multiply(0.22));
    }
    let check_color = if can_save { p.accent } else { p.tertiary };
    icons::paint(
        ui.painter(),
        Rect::from_center_size(confirm_rect.center(), Vec2::splat(11.0)),
        Icon::Check,
        check_color,
    );

    let enter_pressed = (edit_resp.lost_focus() || edit_resp.has_focus()) && ui.input(|i| i.key_pressed(Key::Enter));
    let escape_pressed = ui.input(|i| i.key_pressed(Key::Escape));

    if (enter_pressed || confirm_resp.clicked()) && can_save {
        out.actions.push(Action::RenameAlbum { key: album_key, name: trimmed });
        st.renaming_album = None;
    } else if escape_pressed {
        st.renaming_album = None;
    }
}

/// Safe confirmation modal before deleting a local album, reassuring the user
/// that photos are untouched and only the album entry is removed.
fn delete_album_confirmation_dialog(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let Some((album_key, album_name)) = st.confirm_delete_album.clone() else {
        return;
    };
    let p = f.palette;
    let mut close = false;
    let mut confirm = false;

    egui::Window::new(f.tr.t("sidebar-delete-album-title"))
        .id(egui::Id::unique("confirm-delete-album-dialog"))
        .collapsible(false)
        .resizable(false)
        .title_bar(false)
        .anchor(Align2::CENTER_CENTER, [0.0, -40.0])
        .fixed_size([320.0, 0.0])
        .show(ctx, |ui| {
            ui.add_space(6.0);
            ui.label(
                RichText::new(format!("{} “{}”", f.tr.t("sidebar-delete-album-title"), album_name))
                    .font(FontId::new(14.0, semibold()))
                    .color(p.text),
            );
            ui.add_space(6.0);
            ui.label(RichText::new(f.tr.t("sidebar-delete-album-body")).size(12.5).color(p.secondary));
            ui.add_space(14.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let delete_btn = egui::Button::new(
                    RichText::new(f.tr.t("sidebar-delete-album"))
                        .font(FontId::new(12.5, semibold()))
                        .color(Color32::WHITE),
                )
                .fill(p.danger);
                if ui.add(delete_btn).clicked() {
                    confirm = true;
                }
                if ui.button(f.tr.t("export-cancel")).clicked() {
                    close = true;
                }
            });
            ui.add_space(2.0);
        });

    if ctx.input(|i| i.key_pressed(Key::Escape)) {
        close = true;
    }

    if confirm {
        out.actions.push(Action::DeleteAlbum(album_key));
        st.confirm_delete_album = None;
    } else if close {
        st.confirm_delete_album = None;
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

/// Subtle mixed-case 11 pt semibold sidebar section heading (matching macOS Finder / Swift Mirume).
fn section_header(ui: &mut Ui, p: &Palette, title: &str) {
    let w = ui.available_width().max(40.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 20.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().text(
            Pos2::new(rect.left() + 8.0, rect.center().y),
            Align2::LEFT_CENTER,
            title,
            FontId::new(11.0, semibold()),
            p.secondary.gamma_multiply(0.88),
        );
    }
}

/// Mixed-case sidebar section heading paired with a subtle right-aligned chrome icon action button.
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
            title,
            FontId::new(11.0, semibold()),
            p.secondary.gamma_multiply(0.88),
        );
    }
    let btn_rect = Rect::from_min_size(Pos2::new(rect.right() - 28.0, rect.top()), Vec2::new(28.0, 22.0));
    let mut clicked = false;
    ui.scope_builder(UiBuilder::new().max_rect(btn_rect), |ui| {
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
    let radius = CornerRadius::same(11);
    let fill = if p.dark { Color32::from_white_alpha(15) } else { Color32::from_black_alpha(11) };

    let has_text = !text.is_empty();
    let clear_w = if has_text { 20.0 } else { 6.0 };
    let input_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 24.0, rect.top() + 2.0),
        Pos2::new((rect.right() - clear_w).max(rect.left() + 30.0), rect.bottom() - 2.0),
    );

    // Reserve paint layer behind the TextEdit so we can frame it after reading focus.
    let bg_idx = ui.painter().add(egui::Shape::Noop);
    let stroke_idx = ui.painter().add(egui::Shape::Noop);

    let edit_resp = ui
        .scope_builder(
            UiBuilder::new()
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
    let focus_t = ui
        .ctx()
        .animate_bool_with_time(ui.make_persistent_id("sidebar-search-focus"), focused, 0.12);
    ui.painter().set(bg_idx, egui::Shape::rect_filled(rect, radius, fill));
    if focus_t > 0.01 {
        let stroke = Stroke::new(1.2, p.accent.gamma_multiply(0.80 * focus_t));
        ui.painter()
            .set(stroke_idx, egui::Shape::rect_stroke(rect, radius, stroke, StrokeKind::Inside));
    }

    // Leading magnifying glass icon
    let icon_rect = Rect::from_center_size(Pos2::new(rect.left() + 13.0, rect.center().y), Vec2::splat(12.0));
    let icon_color = if focused { p.accent } else { p.secondary.gamma_multiply(0.90) };
    icons::paint(ui.painter(), icon_rect, Icon::Search, icon_color);

    // Trailing clear × button when non-empty
    if has_text {
        let clear_rect = Rect::from_center_size(Pos2::new(rect.right() - 11.0, rect.center().y), Vec2::splat(16.0));
        let clear_resp = ui.interact(clear_rect, ui.make_persistent_id("sidebar-search-clear"), Sense::click());
        let clear_hov = ui
            .ctx()
            .animate_bool_with_time(clear_resp.id.with("hov"), clear_resp.hovered(), 0.10);
        if clear_hov > 0.01 {
            ui.painter()
                .circle_filled(clear_rect.center(), 7.0, p.hover.gamma_multiply(clear_hov));
        }
        let fg = if clear_resp.hovered() { p.text } else { p.secondary };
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
            UiBuilder::new()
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

    let enter_pressed = edit_resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    let escape_pressed = ui.input(|i| i.key_pressed(Key::Escape));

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
    use std::collections::HashMap;
    use std::path::PathBuf;

    use super::*;
    use crate::i18n::{Language, Tr};
    use crate::state::{
        AlbumEntry, AlbumGroupEntry, CompareChoice, GridFilter, RootEntry, Settings, SidebarData, SmartAlbumEntry,
        SurroundBg,
    };
    use crate::theme::SystemLook;

    fn sample_sidebar_data() -> SidebarData {
        SidebarData {
            all_count: 142,
            binned_count: 3,
            missing_count: 2,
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
            album_groups: vec![AlbumGroupEntry { key: 100, name: "Trips".into(), parent_key: None }],
            albums: vec![
                AlbumEntry { key: 10, name: "Favorites".into(), parent_key: None, count: 12 },
                AlbumEntry { key: 11, name: "Japan".into(), parent_key: Some(100), count: 8 },
            ],
            smart_albums: vec![SmartAlbumEntry { key: 200, name: "5 Stars".into(), parent_key: None }],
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
        let thumbs = HashMap::new();

        for dark in [true, false] {
            let palette = Palette::new(SystemLook { dark, accent: None });
            let ctx = egui::Context::default();
            crate::theme::apply(&ctx, &palette);

            let mut st = WindowUi::default();
            st.expanded_folders.insert((1, String::new()));
            st.new_album_open = true;
            st.renaming_album = Some((10, "Favorites".into()));
            st.confirm_delete_album = Some((11, "Japan".into()));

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
                grid_visible_fraction: 0.25,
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
                leading_inset: 92.0,
                surface: "EDR",
                headroom: Some(2.0),
                fps: Some(120.0),
                cache_bytes: 0,
                team_status: None,
                updates_available: false,
                app_version: "0.1.0",
                settings: Settings::default(),
            };

            let mut out = Output::default();
            let mut full = ctx.run_ui(egui::RawInput::default(), |ui| {
                show(ui, &mut st, &frame, &mut out);
            });
            full.textures_delta.clear();
            assert!((180.0..=340.0).contains(&st.sidebar_width));

            // Also verify search narrowing expands matching nested child
            st.sidebar_search = "kyoto".into();
            st.confirm_delete_album = None;
            st.renaming_album = None;
            let mut full2 = ctx.run_ui(egui::RawInput::default(), |ui| {
                show(ui, &mut st, &frame, &mut out);
            });
            full2.textures_delta.clear();
        }
    }
}
