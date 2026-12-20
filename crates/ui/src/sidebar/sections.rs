use std::collections::HashSet;

use egui::{
    Align2, Color32, CornerRadius, FontFamily, FontId, Margin, Popup, PopupCloseBehavior, Pos2, Rect, RichText, Sense,
    Stroke, Ui, UiBuilder, Vec2,
};

use crate::ctx_menu;
use crate::design::{self, ConfirmOutcome};
use crate::icons::{self, Icon};
use crate::lucide::Lucide;
use crate::state::{
    Action, CameraCardUi, FolderNode, Frame, ImmichAlbumUi, Output, SidebarScope, WindowUi,
};
use crate::theme::{self, Palette, lerp_color, semibold};
use crate::widgets;

use super::albums::*;
use super::*;

pub(super) fn show_sidebar_contents(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output, panel_rect: Rect) {
    let p = f.palette;
    // Delicate 1 px right hairline matching macOS split view divider.
    ui.painter()
        .vline(panel_rect.max.x - 0.5, panel_rect.y_range(), Stroke::new(1.0, p.hairline.gamma_multiply(0.85)));

    NAV_ROWS.with(|n| n.borrow_mut().clear());
    // ── Top 34 pt macOS header band aligned with traffic lights (centerY = 17 pt) ──
    sidebar_top_header_band(ui, p, f, out);

    egui::Frame::NONE
        .inner_margin(Margin { left: 8, right: 9, top: 2, bottom: 8 })
        .show(ui, |ui| {
            // ── Project Switcher Row ───────────────────────────────────────────
            project_switcher_row(ui, p, st, out);
            ui.add_space(4.0);

            // Compact rounded filter field (Esc clears first, second Esc / ↓ hands focus to sidebar list)
            let search_w = ui.available_width().max(60.0);
            let search_out = design::search_field(
                ui,
                p,
                "sidebar-search",
                &mut st.sidebar_search,
                &f.tr.t("sidebar-filter-hint"),
                search_w,
                false,
            );
            if search_out.handoff_focus {
                st.focus_area = KeyboardFocusArea::Sidebar;
            }
            ui.add_space(6.0);

            let query = st.sidebar_search.trim().to_ascii_lowercase();
            // Reserve space at the bottom for the pinned 2-row footer (`Culled` + `Trash`).
            const PINNED_FOOTER_H: f32 = 72.0;
            let scroll_max_h = (ui.available_height() - PINNED_FOOTER_H).max(40.0);

            egui::ScrollArea::vertical()
                .id_salt("sidebar-scroll")
                .max_height(scroll_max_h)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;

                    // ── All Media ──────────────────────────────────────────────
                    let all_row = widgets::sidebar_row(
                        ui,
                        p,
                        Icon::Grid,
                        &f.tr.t("sidebar-all-media"),
                        Some(f.sidebar_data.all_count),
                        is_scope_selected(f, st, &SidebarScope::AllMedia),
                        0.0,
                        None,
                    );
                    nav_push(Some(SidebarScope::AllMedia), 0.0, None, false, all_row.response.rect);
                    if all_row.clicked {
                        emit_scope_activation(ui, SidebarScope::AllMedia, out);
                    }
                    if all_row.middle_clicked {
                        out.actions.push(Action::OpenInNewTab(SidebarScope::AllMedia));
                    }
                    ctx_menu::context_menu(&all_row.response, f.palette, |ui| {
                        open_elsewhere_menu(ui, f, SidebarScope::AllMedia, out);
                    });

                    // ── Import / Camera Cards (shown when cards are mounted) ───
                    if !st.extra.camera_cards.is_empty() {
                        let cards: Vec<CameraCardUi> = st
                            .extra
                            .camera_cards
                            .iter()
                            .filter(|c| query.is_empty() || matches_query(&c.name, &query))
                            .cloned()
                            .collect();
                        if !cards.is_empty() {
                            ui.add_space(12.0);
                            section_header(ui, p, &f.tr.t("sidebar-camera-cards"));
                            ui.add_space(2.0);
                            for card in &cards {
                                render_camera_card_row(ui, p, st, f, out, card);
                            }
                        }
                    }

                    // ── Sources ────────────────────────────────────────────────
                    ui.add_space(12.0);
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
                        for (root, heading, group_indent) in grouped_roots(&f.sidebar_data.roots, &query) {
                            let root_matches = query.is_empty() || matches_query(&root.name, &query);
                            let any_child_matches =
                                !query.is_empty() && root.folders.iter().any(|n| folder_matches(n, &query));
                            if let Some(parent) = heading {
                                root_group_heading(ui, p, parent);
                            }

                            let key = (root.key, String::new());
                            let has_children = !root.folders.is_empty();
                            let is_expanded = if !query.is_empty() && any_child_matches {
                                true
                            } else {
                                st.expanded_folders.contains(&key)
                            };
                            let icon = if has_children && is_expanded { Icon::FolderOpen } else { Icon::Folder };
                            let scope = SidebarScope::Root(root.key);
                            let selected = is_scope_selected(f, st, &scope);
                            let is_offline = st.extra.offline_roots.contains(&root.key);
                            let is_scanning = st.extra.scanning_roots.contains(&root.key);
                            let row = ui
                                .scope(|ui| {
                                    if is_offline {
                                        ui.multiply_opacity(0.58);
                                    }
                                    widgets::sidebar_row(
                                        ui,
                                        p,
                                        icon,
                                        &root.name,
                                        Some(root.count),
                                        selected,
                                        group_indent,
                                        has_children.then_some(is_expanded),
                                    )
                                })
                                .inner;
                            let row_rect = row.response.rect;
                            nav_push(
                                Some(scope.clone()),
                                group_indent,
                                has_children.then(|| NavExpand::Folder(key.clone())),
                                is_expanded,
                                row_rect,
                            );
                            if ui.is_rect_visible(row_rect) {
                                if is_offline {
                                    let badge_galley = ui.painter().layout_no_wrap(
                                        "Offline".to_owned(),
                                        FontId::new(9.5, semibold()),
                                        p.warning,
                                    );
                                    let bw = 12.0 + badge_galley.size().x + 7.0;
                                    let brect = Rect::from_min_size(
                                        Pos2::new(
                                            (row_rect.right() - 38.0 - bw).max(row_rect.left() + 42.0),
                                            row_rect.center().y - 7.5,
                                        ),
                                        Vec2::new(bw, 15.0),
                                    );
                                    ui.painter().rect_filled(
                                        brect,
                                        CornerRadius::same(7),
                                        p.warning.gamma_multiply(0.18),
                                    );
                                    icons::paint(
                                        ui.painter(),
                                        Rect::from_center_size(
                                            Pos2::new(brect.left() + 7.0, brect.center().y),
                                            Vec2::splat(9.5),
                                        ),
                                        Icon::Warning,
                                        p.warning,
                                    );
                                    ui.painter().galley(
                                        Pos2::new(
                                            brect.left() + 13.5,
                                            brect.center().y - badge_galley.size().y * 0.5,
                                        ),
                                        badge_galley,
                                        p.warning,
                                    );
                                } else if is_scanning {
                                    let spin_rect = Rect::from_center_size(
                                        Pos2::new((row_rect.right() - 44.0).max(row_rect.left() + 44.0), row_rect.center().y),
                                        Vec2::splat(11.0),
                                    );
                                    ui.scope_builder(UiBuilder::new().max_rect(spin_rect), |ui| {
                                        ui.add(egui::Spinner::new().size(10.5).color(p.accent));
                                    });
                                } else {
                                    paint_team_claim_pill(ui, p, row_rect, f, st, &scope);
                                }
                            }
                            if row.toggle_expanded {
                                toggle_expanded(&mut st.expanded_folders, key);
                            }
                            if row.clicked {
                                emit_scope_activation(ui, scope.clone(), out);
                            }
                            if row.middle_clicked {
                                out.actions.push(Action::OpenInNewTab(scope.clone()));
                            }
                            let mut hover_tip = if is_offline {
                                format!("{} (Offline)", root.path.display())
                            } else {
                                root.path.display().to_string()
                            };
                            if root.partial {
                                hover_tip.push('\n');
                                hover_tip.push_str(&f.tr.t("sidebar-partial-root-tip"));
                            }
                            let resp = row.response.on_hover_text(hover_tip);
                            ctx_menu::context_menu(&resp, f.palette, |ui| {
                                open_elsewhere_menu(ui, f, scope.clone(), out);
                                ctx_menu::separator(ui);
                                if ctx_menu::item(ui, Lucide::RefreshCw, f.tr.t("ctx-rescan-folder")).clicked() {
                                    out.actions.push(Action::RescanRoot(root.key));
                                    ui.close();
                                }
                                if root.partial
                                    && ctx_menu::item(ui, Lucide::FolderPlus, f.tr.t("ctx-include-whole-folder")).clicked()
                                {
                                    out.actions.push(Action::IncludeWholeFolder(root.key));
                                    ui.close();
                                }
                                if ctx_menu::item(ui, Lucide::FolderSymlink, f.tr.t("ctx-relink-folder")).clicked() {
                                    out.actions.push(Action::RelinkRoot(root.key));
                                    ui.close();
                                }
                                if ctx_menu::item(ui, Lucide::FolderSearch, f.tr.t("sidebar-reveal")).clicked() {
                                    out.actions.push(Action::Reveal(root.path.clone()));
                                    ui.close();
                                }
                                team_review_menu_items(ui, f, st, &scope, out);
                                ctx_menu::separator(ui);
                                if ctx_menu::item(ui, Lucide::FolderMinus, f.tr.t("ctx-remove-folder")).clicked() {
                                    st.confirm_remove_root = Some((root.key, root.name.clone()));
                                    ui.close();
                                }
                            });

                            let body_t = widgets::collapse_t(
                                ui.ctx(),
                                folder_body_id(ui, root.key, ""),
                                has_children && is_expanded,
                            );
                            widgets::animated_body(ui, folder_body_id(ui, root.key, ""), body_t, |ui| {
                                for child in &root.folders {
                                    render_folder_node(
                                        ui,
                                        st,
                                        f,
                                        out,
                                        child,
                                        FOLDER_INDENT_STEP + group_indent,
                                        &query,
                                        root_matches,
                                    );
                                }
                            });
                        }
                    }

                    // Conditional Missing Files badge row (hidden at zero)
                    if f.sidebar_data.missing_count > 0 {
                        let missing_label = f.tr.t("sidebar-missing");
                        if query.is_empty() || matches_query(&missing_label, &query) {
                            render_missing_files_row(ui, p, st, f, out, &missing_label);
                        }
                    }

                    // ── Albums (Groups, Smart Albums & Local Albums) ───────────
                    ui.add_space(10.0);
                    let mut just_opened_album = false;
                    let mut just_opened_group = false;
                    albums_section_header(
                        ui,
                        p,
                        st,
                        f,
                        out,
                        &mut just_opened_album,
                        &mut just_opened_group,
                    );
                    ui.add_space(2.0);

                    if st.new_album_open {
                        inline_new_album_row(ui, st, f, out, just_opened_album);
                        ui.add_space(2.0);
                    }
                    if st.new_album_group_open {
                        inline_new_album_group_row(ui, p, st, out, just_opened_group);
                        ui.add_space(2.0);
                    }

                    let group_keys: HashSet<i64> = f.sidebar_data.album_groups.iter().map(|g| g.key).collect();

                    // Top-level smart albums
                    for smart in &f.sidebar_data.smart_albums {
                        let is_top = smart.parent_key.is_none_or(|pk| !group_keys.contains(&pk));
                        if is_top && (query.is_empty() || matches_query(&smart.name, &query)) {
                            render_smart_album_row(ui, st, f, out, smart, 0.0);
                        }
                    }

                    // Top-level album groups (collapsible with animated chevrons + drop target)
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

                    // ── Immich Section (shown when connected or configured) ────
                    let show_immich = st.extra.immich_connected
                        || !st.extra.immich_albums.is_empty()
                        || st.extra.immich_all_count > 0
                        || st.extra.immich_bin_count > 0;
                    if show_immich {
                        render_immich_section(ui, p, st, f, out, &query);
                    }

                    // ── Cameras ────────────────────────────────────────────────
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
                            ui.add_space(12.0);
                            section_header(ui, p, &f.tr.t("sidebar-cameras"));
                            ui.add_space(2.0);

                            for (model, count) in &f.sidebar_data.cameras {
                                if !query.is_empty() && !matches_query(model, &query) {
                                    continue;
                                }
                                let scope = SidebarScope::Camera(model.clone());
                                let selected = is_scope_selected(f, st, &scope);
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
                                nav_push(Some(scope.clone()), 0.0, None, false, row.response.rect);
                                if row.clicked {
                                    emit_scope_activation(ui, scope.clone(), out);
                                }
                                if row.middle_clicked {
                                    out.actions.push(Action::OpenInNewTab(scope.clone()));
                                }
                                ctx_menu::context_menu(&row.response, f.palette, |ui| {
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
                                    is_scope_selected(f, st, &SidebarScope::UnknownCamera),
                                    0.0,
                                    None,
                                );
                                nav_push(Some(SidebarScope::UnknownCamera), 0.0, None, false, row.response.rect);
                                if row.clicked {
                                    emit_scope_activation(ui, SidebarScope::UnknownCamera, out);
                                }
                                if row.middle_clicked {
                                    out.actions.push(Action::OpenInNewTab(SidebarScope::UnknownCamera));
                                }
                                ctx_menu::context_menu(&row.response, f.palette, |ui| {
                                    open_elsewhere_menu(ui, f, SidebarScope::UnknownCamera, out);
                                });
                            }
                        }
                    }

                    // ── BlankSpaceGuard: absorbs clicks in empty sidebar space ─
                    // Clicking below the last row never clears the active scope.
                    let remaining_h = ui.available_height().max(12.0);
                    let remaining_w = ui.available_width().max(40.0);
                    let (blank_rect, _blank_resp) =
                        ui.allocate_exact_size(Vec2::new(remaining_w, remaining_h), Sense::click());
                    let _ = blank_rect;
                });

            // ── Pinned Bottom Footer: Stage 1 (Culled) & Stage 2 (OS Trash) ────
            render_pinned_trash_footer(ui, p, st, f, out);

            handle_sidebar_keys(ui, st, f, out);
        });
}

/// Top project switcher menu (`st.extra.project_name`, New/Open/Recent/Save As).
fn project_switcher_row(ui: &mut Ui, p: &Palette, st: &WindowUi, out: &mut Output) {
    let w = ui.available_width().max(60.0);
    let h = 24.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    if ui.is_rect_visible(rect) {
        let hov_t = theme::anim_bool(
            ui.ctx(),
            resp.id.with("hov"),
            resp.hovered(),
            theme::ChromeTiming::QUICK_FADE,
            st.extra.reduce_motion,
        );
        if hov_t > 0.01 {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(6), p.hover.gamma_multiply(hov_t));
        }
        let icon_rect = Rect::from_center_size(Pos2::new(rect.left() + 12.0, rect.center().y), Vec2::splat(13.0));
        icons::paint(ui.painter(), icon_rect, Icon::Layers, p.accent);

        let name = st.extra.project_name.as_deref().unwrap_or("Mirume Library");
        let chevron_x = rect.right() - 10.0;
        let chev_rect = Rect::from_center_size(Pos2::new(chevron_x, rect.center().y), Vec2::splat(10.0));
        icons::paint(ui.painter(), chev_rect, Icon::ChevronDown, p.secondary);

        let label_clip = Rect::from_min_max(
            Pos2::new(rect.left() + 24.0, rect.top()),
            Pos2::new((chevron_x - 8.0).max(rect.left() + 30.0), rect.bottom()),
        );
        ui.painter().with_clip_rect(label_clip).text(
            Pos2::new(label_clip.left(), rect.center().y),
            Align2::LEFT_CENTER,
            name,
            FontId::new(12.0, semibold()),
            p.text,
        );
    }

    Popup::menu(&resp)
        .id(ui.make_persistent_id("sidebar-project-switcher-menu"))
        .style(design::macos_menu_style(p))
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_min_width(188.0);
            if ui.button("New Project").clicked() {
                out.actions.push(Action::NewProject);
                ui.close();
            }
            if ui.button("Open Project…").clicked() {
                out.actions.push(Action::OpenProject(None));
                ui.close();
            }
            ui.menu_button("Recent Projects", |ui| {
                if st.extra.recent_projects.is_empty() {
                    ui.add_enabled(false, egui::Button::new("No Recent Projects"));
                } else {
                    for path in &st.extra.recent_projects {
                        let label = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.display().to_string());
                        if ui.button(label).on_hover_text(path.display().to_string()).clicked() {
                            out.actions.push(Action::OpenProject(Some(path.clone())));
                            ui.close();
                        }
                    }
                }
            });
            design::menu_separator(ui, p);
            if ui.button("Save Project As…").clicked() {
                out.actions.push(Action::SaveProjectAs);
                ui.close();
            }
            if ui.button("Close Project").clicked() {
                out.actions.push(Action::CloseProject);
                ui.close();
            }
        });
}

/// Camera Card row with `Icon::Camera`, media count, press-to-select -> Import Sheet,
/// and trailing `Icon::Eject` button when removable.
fn render_camera_card_row(
    ui: &mut Ui,
    p: &Palette,
    st: &WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
    card: &CameraCardUi,
) {
    let scope = SidebarScope::CameraCard(card.mount_path.clone());
    let selected = is_scope_selected(f, st, &scope);
    let w = ui.available_width().max(60.0);
    let h = 26.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    nav_push(Some(scope.clone()), 0.0, None, false, rect);

    let eject_rect = card.removable.then(|| {
        Rect::from_center_size(Pos2::new(rect.right() - 12.0, rect.center().y), Vec2::splat(18.0))
    });
    let press = sidebar_row_press_pos(ui, rect, &resp);
    let eject_hit = eject_rect.is_some_and(|er| press.is_some_and(|pos| er.contains(pos)));

    if let Some(_pos) = press {
        if eject_hit {
            out.actions.push(Action::EjectVolume(card.mount_path.clone()));
        } else if ui.input(|i| i.modifiers.command || i.modifiers.shift) {
            emit_scope_activation(ui, scope.clone(), out);
        } else {
            out.actions.push(Action::OpenImportSheet(Some(card.mount_path.clone())));
        }
    }
    if resp.middle_clicked() {
        out.actions.push(Action::OpenInNewTab(scope.clone()));
    }

    if ui.is_rect_visible(rect) {
        let reduce_motion = theme::is_reduce_motion(ui.ctx());
        let hov_t = theme::anim_bool(ui.ctx(), resp.id.with("hov"), resp.hovered() && !selected, 0.10, reduce_motion);
        let sel_t = if selected { 1.0 } else { 0.0 };
        let bg = lerp_color(lerp_color(Color32::TRANSPARENT, p.hover, hov_t), p.sidebar_selected, sel_t);
        if bg.a() > 0 {
            ui.painter().rect_filled(rect, CornerRadius::same(6), bg);
        }

        let icon_rect = Rect::from_center_size(Pos2::new(rect.left() + 15.0, rect.center().y), Vec2::splat(14.0));
        let icon_color = lerp_color(p.accent.gamma_multiply(0.88), p.accent, sel_t.max(hov_t * 0.6));
        icons::paint(ui.painter(), icon_rect, Icon::Camera, icon_color);

        let mut right_limit = rect.right() - 8.0;
        if let Some(er) = eject_rect {
            let e_hov = ui.rect_contains_pointer(er);
            if e_hov {
                ui.painter().rect_filled(er, CornerRadius::same(4), p.hover);
            }
            icons::paint(
                ui.painter(),
                Rect::from_center_size(er.center(), Vec2::splat(11.0)),
                Icon::Eject,
                if e_hov { p.text } else { p.secondary },
            );
            right_limit = er.left() - 5.0;
        }

        if card.media_count > 0 {
            let count_color = lerp_color(p.tertiary, p.secondary, sel_t);
            let count_galley = ui.painter().layout_no_wrap(
                card.media_count.to_string(),
                FontId::new(11.0, FontFamily::Monospace),
                count_color,
            );
            let count_pos = Pos2::new(right_limit - count_galley.size().x, rect.center().y - count_galley.size().y * 0.5);
            ui.painter().galley(count_pos, count_galley, count_color);
            right_limit = count_pos.x - 6.0;
        }

        let text_clip = Rect::from_min_max(
            Pos2::new(rect.left() + 28.0, rect.top()),
            Pos2::new(right_limit.max(rect.left() + 32.0), rect.bottom()),
        );
        let text_color = lerp_color(p.text.gamma_multiply(0.88), p.text, sel_t.max(hov_t * 0.6));
        ui.painter().with_clip_rect(text_clip).text(
            Pos2::new(text_clip.left(), rect.center().y),
            Align2::LEFT_CENTER,
            &card.name,
            FontId::new(12.5, FontFamily::Proportional),
            text_color,
        );
    }

    let resp = resp.on_hover_text(card.mount_path.display().to_string());
    ctx_menu::context_menu(&resp, f.palette, |ui| {
        if ctx_menu::item(ui, Lucide::Download, f.tr.t("ctx-import-from-card")).clicked() {
            out.actions.push(Action::OpenImportSheet(Some(card.mount_path.clone())));
            ui.close();
        }
        open_elsewhere_menu(ui, f, scope, out);
        if card.removable {
            ctx_menu::separator(ui);
            if ctx_menu::item(ui, Lucide::Eject, f.tr.t("ctx-eject")).clicked() {
                out.actions.push(Action::EjectVolume(card.mount_path.clone()));
                ui.close();
            }
        }
    });
}

/// Missing files row with amber warning badge; press-to-select selects the Missing Files view so the
/// user can inspect missing files before relinking via the view banner or right-click menu.
fn render_missing_files_row(
    ui: &mut Ui,
    p: &Palette,
    st: &WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
    label: &str,
) {
    let scope = SidebarScope::MissingFiles;
    let selected = is_scope_selected(f, st, &scope);
    let w = ui.available_width().max(60.0);
    let h = 26.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    nav_push(Some(scope.clone()), 0.0, None, false, rect);

    if sidebar_row_press_pos(ui, rect, &resp).is_some() {
        emit_scope_activation(ui, scope.clone(), out);
    }
    if resp.middle_clicked() {
        out.actions.push(Action::OpenInNewTab(scope.clone()));
    }

    if ui.is_rect_visible(rect) {
        let reduce_motion = theme::is_reduce_motion(ui.ctx());
        let hov_t = theme::anim_bool(ui.ctx(), resp.id.with("hov"), resp.hovered() && !selected, 0.10, reduce_motion);
        let sel_t = if selected { 1.0 } else { 0.0 };
        let bg = lerp_color(lerp_color(Color32::TRANSPARENT, p.hover, hov_t), p.sidebar_selected, sel_t);
        if bg.a() > 0 {
            ui.painter().rect_filled(rect, CornerRadius::same(6), bg);
        }

        let icon_rect = Rect::from_center_size(Pos2::new(rect.left() + 15.0, rect.center().y), Vec2::splat(13.5));
        icons::paint(ui.painter(), icon_rect, Icon::Warning, p.warning);

        let count_text = f.sidebar_data.missing_count.to_string();
        let count_galley = ui.painter().layout_no_wrap(count_text, FontId::new(10.5, semibold()), p.warning);
        let badge_w = count_galley.size().x + 10.0;
        let badge_rect = Rect::from_min_size(
            Pos2::new(rect.right() - 6.0 - badge_w, rect.center().y - 8.0),
            Vec2::new(badge_w, 16.0),
        );
        ui.painter()
            .rect_filled(badge_rect, CornerRadius::same(8), p.warning.gamma_multiply(0.18));
        ui.painter().galley(
            Pos2::new(
                badge_rect.center().x - count_galley.size().x * 0.5,
                badge_rect.center().y - count_galley.size().y * 0.5,
            ),
            count_galley,
            p.warning,
        );

        let text_color = lerp_color(p.text.gamma_multiply(0.88), p.text, sel_t.max(hov_t * 0.6));
        ui.painter().text(
            Pos2::new(rect.left() + 28.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            FontId::new(12.5, FontFamily::Proportional),
            text_color,
        );
    }

    let resp = resp.on_hover_text(label);
    ctx_menu::context_menu(&resp, f.palette, |ui| {
        if ctx_menu::item(ui, Lucide::Search, f.tr.t("ctx-locate-missing")).clicked() {
            out.actions.push(Action::OpenRelinkSheet);
            ui.close();
        }
        ctx_menu::separator(ui);
        open_elsewhere_menu(ui, f, scope, out);
    });
}

/// Immich Library, Owned & Shared Albums (`viewer` read-only pill badge), and Immich Bin.
fn render_immich_section(
    ui: &mut Ui,
    p: &Palette,
    st: &WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
    query: &str,
) {
    let show_all = query.is_empty() || matches_query("Immich Library", query);
    let show_bin = query.is_empty() || matches_query("Immich Bin", query);
    let matching_albums: Vec<&ImmichAlbumUi> = st
        .extra
        .immich_albums
        .iter()
        .filter(|a| query.is_empty() || matches_query(&a.name, query))
        .collect();
    if !show_all && !show_bin && matching_albums.is_empty() {
        return;
    }

    ui.add_space(10.0);
    section_header(ui, p, "Immich");
    ui.add_space(2.0);

    if show_all {
        let scope = SidebarScope::ImmichAll;
        let row = widgets::sidebar_row(
            ui,
            p,
            Icon::Cloud,
            "Immich Library",
            Some(st.extra.immich_all_count),
            is_scope_selected(f, st, &scope),
            0.0,
            None,
        );
        nav_push(Some(scope.clone()), 0.0, None, false, row.response.rect);
        if row.clicked {
            emit_scope_activation(ui, scope.clone(), out);
        }
        if row.middle_clicked {
            out.actions.push(Action::OpenInNewTab(scope.clone()));
        }
        ctx_menu::context_menu(&row.response, f.palette, |ui| {
            open_elsewhere_menu(ui, f, scope, out);
            ctx_menu::separator(ui);
            if ctx_menu::item(ui, Lucide::RefreshCw, f.tr.t("ctx-sync-immich")).clicked() {
                out.actions.push(Action::ImmichSyncNow);
                ui.close();
            }
        });
    }

    for album in matching_albums {
        render_immich_album_row(ui, p, st, f, out, album);
    }

    if show_bin {
        let scope = SidebarScope::ImmichBin;
        let row = widgets::sidebar_row(
            ui,
            p,
            Icon::Trash,
            "Immich Bin",
            Some(st.extra.immich_bin_count),
            is_scope_selected(f, st, &scope),
            0.0,
            None,
        );
        nav_push(Some(scope.clone()), 0.0, None, false, row.response.rect);
        if row.clicked {
            emit_scope_activation(ui, scope.clone(), out);
        }
        if row.middle_clicked {
            out.actions.push(Action::OpenInNewTab(scope.clone()));
        }
        ctx_menu::context_menu(&row.response, f.palette, |ui| {
            open_elsewhere_menu(ui, f, scope, out);
        });
    }
}

fn render_immich_album_row(
    ui: &mut Ui,
    p: &Palette,
    st: &WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
    album: &ImmichAlbumUi,
) {
    let scope = SidebarScope::ImmichAlbum(album.id.clone());
    let selected = is_scope_selected(f, st, &scope);
    let w = ui.available_width().max(60.0);
    let h = 26.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    nav_push(Some(scope.clone()), 0.0, None, false, rect);

    if sidebar_row_press_pos(ui, rect, &resp).is_some() {
        emit_scope_activation(ui, scope.clone(), out);
    }
    if resp.middle_clicked() {
        out.actions.push(Action::OpenInNewTab(scope.clone()));
    }

    if ui.is_rect_visible(rect) {
        let reduce_motion = theme::is_reduce_motion(ui.ctx());
        let hov_t = theme::anim_bool(ui.ctx(), resp.id.with("hov"), resp.hovered() && !selected, 0.10, reduce_motion);
        let sel_t = if selected { 1.0 } else { 0.0 };
        let bg = lerp_color(lerp_color(Color32::TRANSPARENT, p.hover, hov_t), p.sidebar_selected, sel_t);
        if bg.a() > 0 {
            ui.painter().rect_filled(rect, CornerRadius::same(6), bg);
        }

        let icon = if album.shared { Icon::Person } else { Icon::Album };
        let icon_rect = Rect::from_center_size(Pos2::new(rect.left() + 15.0, rect.center().y), Vec2::splat(13.5));
        let icon_color = lerp_color(p.accent.gamma_multiply(0.88), p.accent, sel_t.max(hov_t * 0.6));
        icons::paint(ui.painter(), icon_rect, icon, icon_color);

        let mut right_limit = rect.right() - 8.0;
        let count_color = lerp_color(p.tertiary, p.secondary, sel_t);
        let count_galley = ui.painter().layout_no_wrap(
            album.count.to_string(),
            FontId::new(11.0, FontFamily::Monospace),
            count_color,
        );
        let count_pos = Pos2::new(right_limit - count_galley.size().x, rect.center().y - count_galley.size().y * 0.5);
        ui.painter().galley(count_pos, count_galley, count_color);
        right_limit = count_pos.x - 5.0;

        // Read-only `viewer` pill badge when shared album is view-only
        if album.read_only_viewer {
            let v_galley = ui.painter().layout_no_wrap("viewer".to_owned(), FontId::new(9.5, semibold()), p.secondary);
            let vw = v_galley.size().x + 8.0;
            let v_rect = Rect::from_min_size(
                Pos2::new(right_limit - vw, rect.center().y - 7.5),
                Vec2::new(vw, 15.0),
            );
            let pill_fill = if p.dark { Color32::from_white_alpha(16) } else { Color32::from_black_alpha(12) };
            ui.painter().rect_filled(v_rect, CornerRadius::same(7), pill_fill);
            ui.painter().galley(
                Pos2::new(v_rect.center().x - v_galley.size().x * 0.5, v_rect.center().y - v_galley.size().y * 0.5),
                v_galley,
                p.secondary,
            );
            right_limit = v_rect.left() - 5.0;
        }

        let text_clip = Rect::from_min_max(
            Pos2::new(rect.left() + 28.0, rect.top()),
            Pos2::new(right_limit.max(rect.left() + 30.0), rect.bottom()),
        );
        let text_color = lerp_color(p.text.gamma_multiply(0.88), p.text, sel_t.max(hov_t * 0.6));
        ui.painter().with_clip_rect(text_clip).text(
            Pos2::new(text_clip.left(), rect.center().y),
            Align2::LEFT_CENTER,
            &album.name,
            FontId::new(12.5, FontFamily::Proportional),
            text_color,
        );
    }

    let resp = resp.on_hover_text(&album.name);
    ctx_menu::context_menu(&resp, f.palette, |ui| {
        open_elsewhere_menu(ui, f, scope, out);
    });
}

/// Pinned bottom sidebar footer showing the two distinct deletion stages:
/// - **Culled / Aussortiert** (`SidebarScope::Bin`, `Icon::StagingTray`, amber badge pill):
///   non-destructive in-app staging; files stay untouched on disk.
/// - **Trash / Papierkorb** (`SidebarScope::OsTrash`, `Icon::Trash`, crimson badge pill):
///   visual mirror of files moved to macOS Trash with Put Back & Open in Finder.
fn render_pinned_trash_footer(ui: &mut Ui, p: &Palette, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    ui.add_space(4.0);
    let sep_w = ui.available_width().max(20.0);
    let (sep_rect, _) = ui.allocate_exact_size(Vec2::new(sep_w, 1.0), Sense::hover());
    if ui.is_rect_visible(sep_rect) {
        ui.painter().hline(
            (sep_rect.left() + 4.0)..=(sep_rect.right() - 4.0),
            sep_rect.center().y,
            Stroke::new(1.0, p.hairline.gamma_multiply(0.9)),
        );
    }
    ui.add_space(5.0);
    ui.spacing_mut().item_spacing.y = 2.0;

    // ── Row 1: Culled (Stage 1 — Staging Tray) ─────────────────────────────────
    let culled_count = f.sidebar_data.binned_count;
    let culled_icon_tint = if culled_count > 0 { Some(p.warning) } else { Some(p.secondary) };
    let culled_row = widgets::sidebar_row_tinted(
        ui,
        p,
        Icon::StagingTray,
        &f.tr.t("sidebar-bin"),
        Some(culled_count),
        is_scope_selected(f, st, &SidebarScope::Bin),
        0.0,
        None,
        Sense::click(),
        culled_icon_tint,
        Some(p.warning),
    );
    let culled_rect = culled_row.response.rect;
    nav_push(Some(SidebarScope::Bin), 0.0, None, false, culled_rect);
    if culled_row.clicked {
        emit_scope_activation(ui, SidebarScope::Bin, out);
    }
    if culled_row.middle_clicked {
        out.actions.push(Action::OpenInNewTab(SidebarScope::Bin));
    }
    // Drag-and-drop tiles onto Culled -> instant non-destructive cull
    if let Some(keys) = accept_tile_drop_on_footer_row(ui, p.warning, culled_rect, st) {
        out.actions.push(Action::CullKeys(keys));
    }
    ctx_menu::context_menu(&culled_row.response, f.palette, |ui| {
        open_elsewhere_menu(ui, f, SidebarScope::Bin, out);
        if culled_count > 0 {
            ctx_menu::separator(ui);
            if ctx_menu::item(ui, Lucide::Undo2, f.tr.t("ctx-restore-all-culled")).clicked() {
                out.actions.push(Action::RestoreAllCulled);
                ui.close();
            }
            if ctx_menu::item(ui, Lucide::Trash, f.tr.t("ctx-empty-bin")).clicked() {
                out.actions.push(Action::RequestConfirmTrashAllCulled);
                ui.close();
            }
        }
    });

    // ── Row 2: Trash (Stage 2 — System OS Trash) ───────────────────────────────
    let trash_count = f.sidebar_data.os_trash_count;
    let trash_icon_tint = if trash_count > 0 { Some(p.danger) } else { Some(p.secondary) };
    let trash_row = widgets::sidebar_row_tinted(
        ui,
        p,
        Icon::Trash,
        &f.tr.t("sidebar-os-trash"),
        Some(trash_count),
        is_scope_selected(f, st, &SidebarScope::OsTrash),
        0.0,
        None,
        Sense::click(),
        trash_icon_tint,
        Some(p.danger),
    );
    let trash_rect = trash_row.response.rect;
    nav_push(Some(SidebarScope::OsTrash), 0.0, None, false, trash_rect);
    if trash_row.clicked {
        // OS Trash is a standalone visual view (never combined into a multi-scope union).
        out.actions.push(Action::SetScope(SidebarScope::OsTrash));
    }
    if trash_row.middle_clicked {
        out.actions.push(Action::OpenInNewTab(SidebarScope::OsTrash));
    }
    // Drag-and-drop tiles onto Trash -> opens unified OS Trash confirmation sheet
    if let Some(keys) = accept_tile_drop_on_footer_row(ui, p.danger, trash_rect, st) {
        out.actions.push(Action::RequestConfirmTrashKeys(keys));
    }
    ctx_menu::context_menu(&trash_row.response, f.palette, |ui| {
        open_elsewhere_menu(ui, f, SidebarScope::OsTrash, out);
        if trash_count > 0 {
            ctx_menu::separator(ui);
            if ctx_menu::item(ui, Lucide::Undo2, f.tr.t("ctx-put-back-all")).clicked() {
                out.actions.push(Action::PutBackFromTrash(Vec::new()));
                ui.close();
            }
        }
        ctx_menu::separator(ui);
        if ctx_menu::item(ui, Lucide::FolderSearch, f.tr.t("ctx-open-trash-finder")).clicked() {
            out.actions.push(Action::OpenOsTrashInFinder);
            ui.close();
        }
    });
}

fn accept_tile_drop_on_footer_row(
    ui: &Ui,
    highlight: Color32,
    row_rect: Rect,
    st: &mut WindowUi,
) -> Option<Vec<i64>> {
    if st.grid_drag_keys.is_empty() && st.filmstrip_drag_keys.is_empty() {
        return None;
    }
    let ptr = ui
        .ctx()
        .input(|i| i.pointer.latest_pos().or_else(|| i.pointer.interact_pos()));
    if !ptr.is_some_and(|pos| row_rect.contains(pos)) {
        return None;
    }
    let pointer_down = ui.ctx().input(|i| i.pointer.any_down());
    if pointer_down {
        ui.painter()
            .rect_filled(row_rect, CornerRadius::same(6), highlight.gamma_multiply(0.16));
        ui.painter().rect_stroke(
            row_rect,
            CornerRadius::same(6),
            Stroke::new(1.5, highlight),
            egui::StrokeKind::Inside,
        );
        None
    } else if !st.grid_drag_keys.is_empty() {
        st.grid_drag_paths.clear();
        Some(std::mem::take(&mut st.grid_drag_keys))
    } else {
        Some(std::mem::take(&mut st.filmstrip_drag_keys))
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
    let selected = is_scope_selected(f, st, &scope);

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
    paint_team_claim_pill(ui, p, row.response.rect, f, st, &scope);
    nav_push(
        Some(scope.clone()),
        indent,
        has_children.then(|| NavExpand::Folder(key.clone())),
        is_expanded,
        row.response.rect,
    );
    if row.toggle_expanded {
        toggle_expanded(&mut st.expanded_folders, key.clone());
    }
    if row.clicked {
        emit_scope_activation(ui, scope.clone(), out);
    }
    if row.middle_clicked {
        out.actions.push(Action::OpenInNewTab(scope.clone()));
    }
    let resp = row.response.on_hover_text(&node.rel_prefix);
    ctx_menu::context_menu(&resp, f.palette, |ui| {
        open_elsewhere_menu(ui, f, scope.clone(), out);
        team_review_menu_items(ui, f, st, &scope, out);
    });

    let body_id = folder_body_id(ui, key.0, &key.1);
    let body_t = widgets::collapse_t(ui.ctx(), body_id, has_children && is_expanded);
    widgets::animated_body(ui, body_id, body_t, |ui| {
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
    });
}

/// Stable animation id for the children of the folder `(root_key, rel_prefix)`.
fn folder_body_id(ui: &Ui, root_key: i64, rel_prefix: &str) -> egui::Id {
    ui.make_persistent_id(("sidebar-folder-body", root_key, rel_prefix.to_owned()))
}

/// HIG-safe confirmation sheet before removing a source folder from the library
/// (`st.confirm_remove_root` -> `Action::RemoveRoot(root_key)`).
pub(super) fn remove_root_confirmation_dialog(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let Some((root_key, root_name)) = st.confirm_remove_root.clone() else {
        return;
    };
    let title = f.tr.t_args(
        "confirm-remove-root-title",
        &[("name", fluent_bundle::FluentValue::from(root_name.as_str()))],
    );
    let body = f.tr.t("confirm-remove-root-body");
    let remove_lbl = f.tr.t("confirm-remove-root-action");
    let cancel_lbl = f.tr.t("export-cancel");

    match design::confirm_destructive_sheet(
        ctx,
        f.palette,
        "confirm-remove-root-dialog",
        &title,
        &body,
        &remove_lbl,
        &cancel_lbl,
    ) {
        ConfirmOutcome::Confirmed => {
            out.actions.push(Action::RemoveRoot(root_key));
            st.confirm_remove_root = None;
        }
        ConfirmOutcome::Cancelled => {
            st.confirm_remove_root = None;
        }
        ConfirmOutcome::Pending => {}
    }
}
