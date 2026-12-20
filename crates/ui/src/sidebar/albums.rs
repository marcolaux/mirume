use egui::{
    Align2, CornerRadius, FontId, Popup, PopupCloseBehavior, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2,
};

use crate::ctx_menu;
use crate::design::{self, ConfirmOutcome, InlineSubmitOutcome};
use crate::icons::Icon;
use crate::lucide::Lucide;
use crate::state::{
    Action, AlbumEntry, AlbumGroupEntry, Frame, Output, SidebarScope, SmartAlbumEntry, WindowUi,
};
use crate::theme::{Palette, semibold};
use crate::widgets;

use super::*;

/// Albums section header with `+` dropdown menu (New Album, New Group, New Smart Album…).
pub(super) fn albums_section_header(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
    just_opened_album: &mut bool,
    just_opened_group: &mut bool,
) {
    let w = ui.available_width().max(60.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 22.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().text(
            Pos2::new(rect.left() + 8.0, rect.center().y),
            Align2::LEFT_CENTER,
            f.tr.t("sidebar-albums"),
            FontId::new(11.0, semibold()),
            p.secondary.gamma_multiply(0.88),
        );
    }

    let plus_rect = Rect::from_min_size(Pos2::new(rect.right() - 28.0, rect.top()), Vec2::new(28.0, 22.0));
    let plus_resp = ui
        .scope_builder(UiBuilder::new().max_rect(plus_rect), |ui| {
            widgets::chrome_icon_button(
                ui,
                p,
                Icon::Plus,
                st.new_album_open || st.new_album_group_open,
                &f.tr.t("sidebar-new-album"),
            )
        })
        .inner;

    Popup::menu(&plus_resp)
        .id(ui.make_persistent_id("sidebar-albums-add-menu"))
        .style(design::macos_menu_style(p))
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_min_width(164.0);
            if ui.button(f.tr.t("sidebar-new-album")).clicked() {
                st.new_album_open = true;
                st.new_album_group_open = false;
                st.new_album_name.clear();
                *just_opened_album = true;
                ui.close();
            }
            if ui.button("New Album Group…").clicked() {
                st.new_album_group_open = true;
                st.new_album_open = false;
                st.new_album_group_name.clear();
                *just_opened_group = true;
                ui.close();
            }
            if ui.button("New Smart Album…").clicked() {
                out.actions.push(Action::OpenSmartAlbumEditor(None));
                ui.close();
            }
        });
}

pub(super) fn render_smart_album_row(
    ui: &mut Ui,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
    smart: &SmartAlbumEntry,
    indent: f32,
) {
    let scope = SidebarScope::SmartAlbum(smart.key);
    let count = st.extra.smart_album_counts.get(&smart.key).copied();
    let row = widgets::sidebar_row(
        ui,
        f.palette,
        Icon::SmartAlbum,
        &smart.name,
        count,
        is_scope_selected(f, st, &scope),
        indent,
        None,
    );
    nav_push(Some(scope.clone()), indent, None, false, row.response.rect);
    if row.response.double_clicked() {
        out.actions.push(Action::OpenSmartAlbumEditor(Some(smart.key)));
    } else if row.clicked {
        emit_scope_activation(ui, scope.clone(), out);
    }
    if row.middle_clicked {
        out.actions.push(Action::OpenInNewTab(scope.clone()));
    }
    let resp = row.response.on_hover_text(&smart.name);
    ctx_menu::context_menu(&resp, f.palette, |ui| {
        if ctx_menu::item(ui, Lucide::Pencil, f.tr.t("ctx-edit-smart-album")).clicked() {
            out.actions.push(Action::OpenSmartAlbumEditor(Some(smart.key)));
            ui.close();
        }
        ctx_menu::separator(ui);
        open_elsewhere_menu(ui, f, scope.clone(), out);
        ctx_menu::separator(ui);
        if ctx_menu::item(ui, Lucide::Trash, f.tr.t("ctx-delete-smart-album")).clicked() {
            st.confirm_delete_smart_album = Some((smart.key, smart.name.clone()));
            ui.close();
        }
    });
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_album_group(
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

    let init_id = ui.make_persistent_id(("sidebar-album-group-init", group.key));
    let initialized = ui.ctx().data(|d| d.get_temp::<bool>(init_id)).unwrap_or(false);
    if !initialized {
        st.expanded_album_groups.insert(group.key);
        ui.ctx().data_mut(|d| d.insert_temp(init_id, true));
    }

    let is_open = if !query.is_empty() && any_child_matches {
        true
    } else {
        st.expanded_album_groups.contains(&group.key)
    };

    let has_children = !child_smarts.is_empty() || !child_groups.is_empty() || !child_albums.is_empty();
    let is_renaming = st.renaming_album_group.as_ref().is_some_and(|(k, _)| *k == group.key);
    if is_renaming {
        inline_rename_album_group_row(ui, st, f, out, group.key, indent);
    } else {
        let icon = if has_children && is_open { Icon::FolderOpen } else { Icon::Folder };
        let row = widgets::sidebar_row(
            ui,
            f.palette,
            icon,
            &group.name,
            None,
            false,
            indent,
            Some(is_open),
        );
        nav_push(None, indent, Some(NavExpand::Group(group.key)), is_open, row.response.rect);
        if (row.toggle_expanded || row.clicked) && !st.expanded_album_groups.remove(&group.key) {
            st.expanded_album_groups.insert(group.key);
        }

        // Accept dragged album dropped onto this album group
        if let Some(payload) = row.response.dnd_release_payload::<DraggedAlbumPayload>() {
            out.actions.push(Action::MoveAlbumToGroup {
                album_key: payload.album_key,
                group_key: Some(group.key),
            });
        } else if row.response.dnd_hover_payload::<DraggedAlbumPayload>().is_some() {
            ui.painter().rect_stroke(
                row.response.rect,
                CornerRadius::same(6),
                Stroke::new(1.5, f.palette.accent),
                StrokeKind::Inside,
            );
        }

        ctx_menu::context_menu(&row.response, f.palette, |ui| {
            if ctx_menu::item(ui, Lucide::Pencil, f.tr.t("ctx-rename-group")).clicked() {
                st.renaming_album_group = Some((group.key, group.name.clone()));
                let focus_id = ui.make_persistent_id(("sidebar-rename-group-focus", group.key));
                ui.ctx().data_mut(|d| d.insert_temp(focus_id, true));
                ui.close();
            }
            if ctx_menu::item(ui, Lucide::Trash, f.tr.t("ctx-delete-group")).clicked() {
                st.confirm_delete_album_group = Some((group.key, group.name.clone()));
                ui.close();
            }
        });
    }

    let body_id = ui.make_persistent_id(("sidebar-group-body", group.key));
    let body_t = widgets::collapse_t(ui.ctx(), body_id, has_children && is_open);
    widgets::animated_body(ui, body_id, body_t, |ui| {
        let next_indent = indent + FOLDER_INDENT_STEP;
        let matched = ancestor_matched || self_matches;
        for smart in child_smarts {
            if query.is_empty() || matched || matches_query(&smart.name, query) {
                render_smart_album_row(ui, st, f, out, smart, next_indent);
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
    });
}

pub(super) fn album_group_matches(f: &Frame<'_>, group: &AlbumGroupEntry, query_lower: &str) -> bool {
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

pub(super) fn render_album_row(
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
    let row = widgets::sidebar_row_with_sense(
        ui,
        f.palette,
        Icon::Album,
        &album.name,
        Some(album.count),
        is_scope_selected(f, st, &scope),
        indent,
        None,
        Sense::click_and_drag(),
    );
    let row_rect = row.response.rect;
    nav_push(Some(scope.clone()), indent, None, false, row_rect);
    paint_team_claim_pill(ui, f.palette, row_rect, f, st, &scope);

    // Accept internal Grid (`st.grid_drag_keys`) or Filmstrip (`st.filmstrip_drag_keys`)
    // tile drag drops onto this Album row!
    if !st.grid_drag_keys.is_empty() || !st.filmstrip_drag_keys.is_empty() {
        let ptr = ui
            .ctx()
            .input(|i| i.pointer.latest_pos().or_else(|| i.pointer.interact_pos()));
        if ptr.is_some_and(|pos| row_rect.contains(pos)) {
            let pointer_down = ui.ctx().input(|i| i.pointer.any_down());
            if pointer_down {
                ui.painter().rect_filled(
                    row_rect,
                    CornerRadius::same(6),
                    f.palette.accent.gamma_multiply(0.16),
                );
                ui.painter().rect_stroke(
                    row_rect,
                    CornerRadius::same(6),
                    Stroke::new(1.5, f.palette.accent),
                    StrokeKind::Inside,
                );
            } else {
                let item_keys = if !st.grid_drag_keys.is_empty() {
                    st.grid_drag_paths.clear();
                    std::mem::take(&mut st.grid_drag_keys)
                } else {
                    std::mem::take(&mut st.filmstrip_drag_keys)
                };
                out.actions.push(Action::AddItemsToAlbum {
                    album_key: album.key,
                    item_keys,
                });
            }
        }
    }

    if row.clicked {
        emit_scope_activation(ui, scope.clone(), out);
    }
    if row.middle_clicked {
        out.actions.push(Action::OpenInNewTab(scope.clone()));
    }
    // Enable dragging an album into an AlbumGroup using the same single widget response
    // (an overlapping `ui.interact(..., Sense::drag())` would swallow clicks on this row).
    if row.response.dragged() {
        egui::DragAndDrop::set_payload(ui.ctx(), DraggedAlbumPayload { album_key: album.key });
    }

    let resp = row.response.on_hover_text(&album.name);
    ctx_menu::context_menu(&resp, f.palette, |ui| {
        open_elsewhere_menu(ui, f, scope.clone(), out);
        if !f.sidebar_data.album_groups.is_empty() || album.parent_key.is_some() {
            ctx_menu::submenu(ui, Lucide::FolderInput, f.tr.t("ctx-move-to-group"), |ui| {
                if album.parent_key.is_some() && ctx_menu::plain(ui, f.tr.t("ctx-top-level")).clicked() {
                    out.actions.push(Action::MoveAlbumToGroup { album_key: album.key, group_key: None });
                    ui.close();
                }
                for grp in &f.sidebar_data.album_groups {
                    if ctx_menu::plain(ui, &grp.name).clicked() {
                        out.actions.push(Action::MoveAlbumToGroup {
                            album_key: album.key,
                            group_key: Some(grp.key),
                        });
                        ui.close();
                    }
                }
            });
        }
        team_review_menu_items(ui, f, st, &scope, out);
        ctx_menu::separator(ui);
        if ctx_menu::item(ui, Lucide::Pencil, f.tr.t("sidebar-rename-album")).clicked() {
            st.renaming_album = Some((album.key, album.name.clone()));
            let focus_id = ui.make_persistent_id(("sidebar-rename-focus", album.key));
            ui.ctx().data_mut(|d| d.insert_temp(focus_id, true));
            ui.close();
        }
        if ctx_menu::item(ui, Lucide::Trash, f.tr.t("sidebar-delete-album")).clicked() {
            st.confirm_delete_album = Some((album.key, album.name.clone()));
            ui.close();
        }
    });
}

pub(super) fn inline_rename_album_row(
    ui: &mut Ui,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
    album_key: i64,
    indent: f32,
) {
    let Some((_, ref mut draft)) = st.renaming_album else {
        return;
    };
    let focus_id = ui.make_persistent_id(("sidebar-rename-focus", album_key));
    let should_focus = ui.ctx().data(|d| d.get_temp::<bool>(focus_id)).unwrap_or(false);
    if should_focus {
        ui.ctx().data_mut(|d| d.insert_temp(focus_id, false));
    }

    match design::inline_text_submit_row(
        ui,
        f.palette,
        ("sidebar-rename-album", album_key),
        draft,
        &f.tr.t("sidebar-rename-album"),
        indent,
        should_focus,
    ) {
        InlineSubmitOutcome::Submitted => {
            let trimmed = draft.trim().to_owned();
            if !trimmed.is_empty() {
                out.actions.push(Action::RenameAlbum { key: album_key, name: trimmed });
            }
            st.renaming_album = None;
        }
        InlineSubmitOutcome::Cancelled => {
            st.renaming_album = None;
        }
        InlineSubmitOutcome::Pending => {}
    }
}

/// HIG-safe confirmation sheet before deleting a local album, reassuring the user
/// that photos are untouched and only the album entry is removed.
pub(super) fn delete_album_confirmation_dialog(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let Some((album_key, album_name)) = st.confirm_delete_album.clone() else {
        return;
    };
    let title = format!("{} “{}”", f.tr.t("sidebar-delete-album-title"), album_name);
    let body = f.tr.t("sidebar-delete-album-body");
    let delete_lbl = f.tr.t("sidebar-delete-album");
    let cancel_lbl = f.tr.t("export-cancel");

    match design::confirm_destructive_sheet(
        ctx,
        f.palette,
        "confirm-delete-album-dialog",
        &title,
        &body,
        &delete_lbl,
        &cancel_lbl,
    ) {
        ConfirmOutcome::Confirmed => {
            out.actions.push(Action::DeleteAlbum(album_key));
            st.confirm_delete_album = None;
        }
        ConfirmOutcome::Cancelled => {
            st.confirm_delete_album = None;
        }
        ConfirmOutcome::Pending => {}
    }
}

pub(super) fn delete_smart_or_group_confirmation_dialogs(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let cancel_lbl = f.tr.t("export-cancel");
    let delete_lbl = f.tr.t("confirm-delete-action");

    if let Some((key, name)) = st.confirm_delete_smart_album.clone() {
        let title = f.tr.t_args(
            "confirm-delete-smart-album-title",
            &[("name", fluent_bundle::FluentValue::from(name.as_str()))],
        );
        let body = f.tr.t("confirm-delete-smart-album-body");
        match design::confirm_destructive_sheet(
            ctx,
            f.palette,
            "confirm-delete-smart-album-dialog",
            &title,
            &body,
            &delete_lbl,
            &cancel_lbl,
        ) {
            ConfirmOutcome::Confirmed => {
                out.actions.push(Action::DeleteSmartAlbum(key));
                st.confirm_delete_smart_album = None;
            }
            ConfirmOutcome::Cancelled => {
                st.confirm_delete_smart_album = None;
            }
            ConfirmOutcome::Pending => {}
        }
    }

    if let Some((key, name)) = st.confirm_delete_album_group.clone() {
        let title = f.tr.t_args(
            "confirm-delete-album-group-title",
            &[("name", fluent_bundle::FluentValue::from(name.as_str()))],
        );
        let body = f.tr.t("confirm-delete-album-group-body");
        match design::confirm_destructive_sheet(
            ctx,
            f.palette,
            "confirm-delete-album-group-dialog",
            &title,
            &body,
            &delete_lbl,
            &cancel_lbl,
        ) {
            ConfirmOutcome::Confirmed => {
                out.actions.push(Action::DeleteAlbumGroup(key));
                st.confirm_delete_album_group = None;
            }
            ConfirmOutcome::Cancelled => {
                st.confirm_delete_album_group = None;
            }
            ConfirmOutcome::Pending => {}
        }
    }
}

pub(super) fn inline_rename_album_group_row(
    ui: &mut Ui,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
    group_key: i64,
    indent: f32,
) {
    let Some((_, ref mut draft)) = st.renaming_album_group else {
        return;
    };
    let focus_id = ui.make_persistent_id(("sidebar-rename-group-focus", group_key));
    let should_focus = ui.ctx().data(|d| d.get_temp::<bool>(focus_id)).unwrap_or(false);
    if should_focus {
        ui.ctx().data_mut(|d| d.insert_temp(focus_id, false));
    }

    match design::inline_text_submit_row(
        ui,
        f.palette,
        ("sidebar-rename-group", group_key),
        draft,
        &f.tr.t("ctx-rename-group"),
        indent,
        should_focus,
    ) {
        InlineSubmitOutcome::Submitted => {
            let trimmed = draft.trim().to_owned();
            if !trimmed.is_empty() {
                out.actions.push(Action::RenameAlbumGroup { key: group_key, name: trimmed });
            }
            st.renaming_album_group = None;
        }
        InlineSubmitOutcome::Cancelled => {
            st.renaming_album_group = None;
        }
        InlineSubmitOutcome::Pending => {}
    }
}

/// Compact inline album creator shown directly below the Albums header when `+` is active.
pub(super) fn inline_new_album_row(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output, just_opened: bool) {
    match design::inline_text_submit_row(
        ui,
        f.palette,
        "sidebar-new-album",
        &mut st.new_album_name,
        &f.tr.t("sidebar-new-album"),
        0.0,
        just_opened,
    ) {
        InlineSubmitOutcome::Submitted => {
            let name = st.new_album_name.trim().to_owned();
            if !name.is_empty() {
                out.actions.push(Action::CreateAlbum(name));
            }
            st.new_album_name.clear();
            st.new_album_open = false;
        }
        InlineSubmitOutcome::Cancelled => {
            st.new_album_name.clear();
            st.new_album_open = false;
        }
        InlineSubmitOutcome::Pending => {}
    }
}

/// Compact inline album group creator.
pub(super) fn inline_new_album_group_row(ui: &mut Ui, p: &Palette, st: &mut WindowUi, out: &mut Output, just_opened: bool) {
    match design::inline_text_submit_row(
        ui,
        p,
        "sidebar-new-album-group",
        &mut st.new_album_group_name,
        "Group name…",
        0.0,
        just_opened,
    ) {
        InlineSubmitOutcome::Submitted => {
            let name = st.new_album_group_name.trim().to_owned();
            if !name.is_empty() {
                out.actions.push(Action::CreateAlbumGroup { name, parent_key: None });
            }
            st.new_album_group_name.clear();
            st.new_album_group_open = false;
        }
        InlineSubmitOutcome::Cancelled => {
            st.new_album_group_name.clear();
            st.new_album_group_open = false;
        }
        InlineSubmitOutcome::Pending => {}
    }
}
