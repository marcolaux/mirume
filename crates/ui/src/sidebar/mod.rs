//! Authentic macOS Mirume Sidebar (`SidebarView.swift` parity).
//!
//! Renders the resizable left scope list with Liquid Glass vibrancy fill
//! (`sidebar_surface_fill`), Project switcher, live library filter +
//! `BlankSpaceGuard`, `⌘`/`⇧` multi-scope selection, **Import / Camera Cards**,
//! **All Media**, **Sources** (recursive folder tree + Missing Files badge &
//! Relink trigger), **Albums** (hierarchical album groups with animated
//! chevrons & drag-to-group, Smart Albums with editor trigger, inline album
//! creation/rename, safe delete confirmation), **Immich** (Library, owned &
//! shared albums with `viewer` badge, Bin), **Cameras**, and **Bin** (with
//! Put Back).

use std::collections::{HashMap, HashSet};
use std::path::Path;

use egui::{
    Align, Align2, CornerRadius, FontFamily, FontId, Layout, Popup, PopupCloseBehavior, Pos2, Rect, Sense, Ui,
    UiBuilder, Vec2,
};
use mirume_core::catalog;

use crate::ctx_menu;
use crate::design;
use crate::icons::{self, Icon};
use crate::lucide::Lucide;
use crate::state::{
    Action, FolderNode, Frame, KeyboardFocusArea, Output, RootEntry, SidebarScope, WindowUi,
};
use crate::theme::{self, Palette, semibold};
use crate::widgets;

mod albums;
mod sections;
#[cfg(test)]
mod tests;

use albums::{delete_album_confirmation_dialog, delete_smart_or_group_confirmation_dialogs};
use sections::{remove_root_confirmation_dialog, show_sidebar_contents};

const HEADER_BAND_HEIGHT: f32 = 34.0;
const FOLDER_INDENT_STEP: f32 = 14.0;

#[derive(Clone, Copy, Debug)]
struct DraggedAlbumPayload {
    album_key: i64,
}

/// Renders the resizable macOS sidebar panel on the left edge of the window.
pub fn show(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    show_animated(ui, st, f, out, 1.0);
}

/// Renders the left sidebar with a smooth macOS split-view slide animation (`open_t` in `0..=1`).
/// At `open_t >= 0.999` it behaves as a normal resizable panel; during the glide it clips cleanly
/// to the animated width while keeping the inner layout at full `st.sidebar_width` (zero reflow).
pub fn show_animated(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output, open_t: f32) {
    let p = f.palette;
    theme::set_reduce_motion(ui.ctx(), st.extra.reduce_motion);
    theme::set_reduce_transparency(ui.ctx(), st.extra.reduce_transparency);
    let fill = theme::sidebar_surface_fill(p, &f.settings, st.extra.reduce_transparency);
    let target_w = st.sidebar_width.clamp(180.0, 340.0);
    let t = open_t.clamp(0.0, 1.0);
    if t <= 0.001 {
        delete_album_confirmation_dialog(ui.ctx(), st, f, out);
        delete_smart_or_group_confirmation_dialogs(ui.ctx(), st, f, out);
        remove_root_confirmation_dialog(ui.ctx(), st, f, out);
        return;
    }

    if t >= 0.999 {
        egui::Panel::left("sidebar")
            .resizable(true)
            .default_size(target_w)
            .min_size(180.0)
            .max_size(340.0)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(fill))
            .show(ui, |ui| {
                let panel_rect = ui.max_rect();
                st.sidebar_width = panel_rect.width().clamp(180.0, 340.0);
                if !st.has_open_modal()
                    && !Popup::is_any_open(ui.ctx())
                    && ui.ctx().input(|i| {
                        (i.pointer.button_pressed(egui::PointerButton::Primary)
                            || i.pointer.button_pressed(egui::PointerButton::Secondary))
                            && i.pointer.interact_pos().is_some_and(|pos| panel_rect.contains(pos))
                    })
                {
                    st.focus_area = KeyboardFocusArea::Sidebar;
                }
                show_sidebar_contents(ui, st, f, out, panel_rect);
            });
    } else {
        let ease = t * t * (3.0 - 2.0 * t);
        let anim_w = (target_w * ease).max(1.0);
        egui::Panel::left("sidebar-anim")
            .resizable(false)
            .exact_size(anim_w)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(fill))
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

    // Safe confirmation modals (rendered above panels)
    delete_album_confirmation_dialog(ui.ctx(), st, f, out);
    delete_smart_or_group_confirmation_dialogs(ui.ctx(), st, f, out);
    remove_root_confirmation_dialog(ui.ctx(), st, f, out);
}

/// Canonical Team review claim key matching `WindowSnapshotExtra::team_scope_claims`
/// (`root:<id>`, `folder:<root_id>:<rel_prefix>`, `album:<id>`).
pub fn team_scope_key(scope: &SidebarScope) -> Option<String> {
    match scope {
        SidebarScope::Root(k) => Some(format!("root:{k}")),
        SidebarScope::Folder { root_key, rel_prefix } => Some(format!("folder:{root_key}:{rel_prefix}")),
        SidebarScope::Album(k) => Some(format!("album:{k}")),
        _ => None,
    }
}

fn paint_team_claim_pill(ui: &Ui, p: &Palette, row_rect: Rect, f: &Frame<'_>, st: &WindowUi, scope: &SidebarScope) {
    let Some(team) = f.team_status.filter(|t| t.connected) else {
        return;
    };
    let Some(key) = team_scope_key(scope) else {
        return;
    };
    let Some(claimed_by) = st.extra.team_scope_claims.get(&key) else {
        return;
    };
    if !ui.is_rect_visible(row_rect) {
        return;
    }
    let mine = !team.author.is_empty() && claimed_by == &team.author;
    let tint = if mine { p.accent } else { p.warning };
    let short = if mine {
        "You".to_owned()
    } else {
        claimed_by.chars().take(6).collect::<String>()
    };
    let galley = ui
        .painter()
        .layout_no_wrap(short, FontId::new(9.5, semibold()), tint);
    let pill_w = 13.0 + galley.size().x + 8.0;
    // Place subtly left of the right-aligned count column so neither overlaps.
    let pill_rect = Rect::from_min_size(
        Pos2::new((row_rect.right() - 40.0 - pill_w).max(row_rect.left() + 44.0), row_rect.center().y - 7.5),
        Vec2::new(pill_w, 15.0),
    );
    ui.painter()
        .rect_filled(pill_rect, CornerRadius::same(7), tint.gamma_multiply(0.18));
    icons::paint(
        ui.painter(),
        Rect::from_center_size(Pos2::new(pill_rect.left() + 7.5, pill_rect.center().y), Vec2::splat(9.5)),
        Icon::Person,
        tint,
    );
    ui.painter().galley(
        Pos2::new(pill_rect.left() + 14.0, pill_rect.center().y - galley.size().y * 0.5),
        galley,
        tint,
    );
}

fn team_review_menu_items(ui: &mut Ui, f: &Frame<'_>, st: &WindowUi, scope: &SidebarScope, out: &mut Output) {
    let Some(team) = f.team_status.filter(|t| t.connected) else {
        return;
    };
    let Some(key) = team_scope_key(scope) else {
        return;
    };
    ctx_menu::separator(ui);
    if let Some(claimed_by) = st.extra.team_scope_claims.get(&key) {
        let mine = !team.author.is_empty() && claimed_by == &team.author;
        if mine {
            if ctx_menu::item(ui, Lucide::Square, f.tr.t("ctx-end-review")).clicked() {
                out.actions.push(Action::TeamEndReview(key));
                ui.close();
            }
        } else {
            if ctx_menu::item(
                ui,
                Lucide::ArrowLeftRight,
                f.tr.t_args("ctx-take-over-review", &[("name", claimed_by.as_str().into())]),
            ).clicked() {
                out.actions.push(Action::TeamStartReview(key.clone()));
                ui.close();
            }
            if ctx_menu::item(ui, Lucide::Square, f.tr.t("ctx-end-review")).clicked() {
                out.actions.push(Action::TeamEndReview(key));
                ui.close();
            }
        }
    } else if ctx_menu::item(ui, Lucide::Play, f.tr.t("ctx-start-review")).clicked() {
        out.actions.push(Action::TeamStartReview(key));
        ui.close();
    }
}

fn is_scope_selected(f: &Frame<'_>, st: &WindowUi, scope: &SidebarScope) -> bool {
    *f.scope == *scope || st.extra.multi_scopes.contains(scope)
}

fn emit_scope_activation(ui: &Ui, scope: SidebarScope, out: &mut Output) {
    let (cmd, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
    if cmd || shift {
        out.actions.push(Action::ToggleMultiScope { scope, range: shift });
    } else {
        out.actions.push(Action::SetScope(scope));
    }
}

/// Press-to-select hit test matching `widgets::sidebar_row_with_sense` (`NSOutlineView` parity):
/// acts immediately on primary button press inside `rect`, eliminating release-drift misses
/// while also supporting single-frame tap-to-click (`press_origin.or(interact_pos)`).
fn sidebar_row_press_pos(ui: &Ui, rect: Rect, resp: &egui::Response) -> Option<Pos2> {
    let (primary_pressed, press_origin, interact_pos) = ui.ctx().input(|i| {
        (
            i.pointer.primary_pressed(),
            i.pointer.press_origin(),
            i.pointer.interact_pos(),
        )
    });
    (primary_pressed && resp.hovered())
        .then_some(press_origin.or(interact_pos))
        .flatten()
        .filter(|pt| rect.contains(*pt))
}

// ── Keyboard navigation (Finder-style source list) ────────────────────────────

/// What a row's disclosure triangle toggles.
#[derive(Clone, Debug, PartialEq, Eq)]
enum NavExpand {
    Folder((i64, String)),
    Group(i64),
}

/// One visible sidebar row, recorded while drawing so Up/Down/Left/Right can
/// walk the list exactly as it is on screen.
#[derive(Clone, Debug)]
struct NavEntry {
    /// `None` for rows that cannot be selected (album groups).
    scope: Option<SidebarScope>,
    depth: u8,
    expand: Option<NavExpand>,
    expanded: bool,
    rect: Rect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NavKey {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NavMove {
    None,
    Select(usize),
    SetExpanded(usize, bool),
}

thread_local! {
    static NAV_ROWS: std::cell::RefCell<Vec<NavEntry>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Indent of a root shown under a shared-folder heading.
const ROOT_GROUP_INDENT: f32 = 12.0;

/// The roots in sidebar order, each with the heading to draw above it (the
/// first visible root of a group) and its indent. Two or more roots in the same
/// parent folder are shown together under that folder's name, at the place of
/// the first of them; the heading is a label only, never a root (PLAN.md,
/// "Adding single files in place"). A root hidden by `query` is left out, and
/// a heading whose roots are all hidden is not drawn.
fn grouped_roots<'a>(roots: &'a [RootEntry], query: &str) -> Vec<(&'a RootEntry, Option<&'a Path>, f32)> {
    let visible = |r: &RootEntry| {
        query.is_empty() || matches_query(&r.name, query) || r.folders.iter().any(|n| folder_matches(n, query))
    };
    let mut by_parent: HashMap<&Path, Vec<usize>> = HashMap::new();
    for (i, r) in roots.iter().enumerate() {
        if let Some(parent) = r.path.parent().filter(|p| p.file_name().is_some()) {
            by_parent.entry(parent).or_default().push(i);
        }
    }
    let mut out = Vec::with_capacity(roots.len());
    let mut placed = vec![false; roots.len()];
    for (i, r) in roots.iter().enumerate() {
        if placed[i] {
            continue;
        }
        let group = r.path.parent().and_then(|p| by_parent.get(p).map(|g| (p, g))).filter(|(_, g)| g.len() >= 2);
        match group {
            Some((parent, members)) => {
                let mut heading = Some(parent);
                for &m in members {
                    placed[m] = true;
                    if visible(&roots[m]) {
                        out.push((&roots[m], heading.take(), ROOT_GROUP_INDENT));
                    }
                }
            }
            None => {
                placed[i] = true;
                if visible(r) {
                    out.push((r, None, 0.0));
                }
            }
        }
    }
    out
}

/// The label above roots that share a parent folder: dimmed, not clickable.
fn root_group_heading(ui: &mut Ui, p: &Palette, parent: &Path) {
    let name = parent.file_name().map_or_else(|| parent.display().to_string(), |n| n.to_string_lossy().into_owned());
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width().max(40.0), 22.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        let icon_rect = Rect::from_center_size(Pos2::new(rect.left() + 15.0, rect.center().y), Vec2::splat(13.0));
        icons::paint(ui.painter(), icon_rect, Icon::Folder, p.tertiary);
        ui.painter().text(
            Pos2::new(icon_rect.right() + 7.0, rect.center().y),
            Align2::LEFT_CENTER,
            name,
            FontId::new(12.0, FontFamily::Proportional),
            p.secondary,
        );
    }
    resp.on_hover_text(parent.display().to_string());
}

fn nav_push(scope: Option<SidebarScope>, indent: f32, expand: Option<NavExpand>, expanded: bool, rect: Rect) {
    let depth = (indent / FOLDER_INDENT_STEP).round().clamp(0.0, 32.0) as u8;
    NAV_ROWS.with(|n| n.borrow_mut().push(NavEntry { scope, depth, expand, expanded, rect }));
}

fn nav_parent(entries: &[NavEntry], idx: usize) -> Option<usize> {
    let d = entries[idx].depth;
    if d == 0 {
        return None;
    }
    (0..idx).rev().find(|&i| entries[i].depth < d)
}

/// Pure key → move rule. `current` is the selected row.
fn nav_move(entries: &[NavEntry], current: Option<usize>, key: NavKey) -> NavMove {
    let selectable = |i: usize| entries[i].scope.is_some();
    match key {
        NavKey::Down | NavKey::Up => {
            let found = match (key, current) {
                (NavKey::Down, Some(c)) => (c + 1..entries.len()).find(|&i| selectable(i)),
                (NavKey::Down, None) => (0..entries.len()).find(|&i| selectable(i)),
                (_, Some(c)) => (0..c).rev().find(|&i| selectable(i)),
                (_, None) => (0..entries.len()).rev().find(|&i| selectable(i)),
            };
            found.map_or(NavMove::None, NavMove::Select)
        }
        NavKey::Right => {
            let Some(c) = current else { return NavMove::None };
            let e = &entries[c];
            if e.expand.is_some() && !e.expanded {
                NavMove::SetExpanded(c, true)
            } else if e.expand.is_some() && e.expanded {
                // Already open: step into the first child.
                match entries.get(c + 1) {
                    Some(n) if n.depth > e.depth && selectable(c + 1) => NavMove::Select(c + 1),
                    _ => NavMove::None,
                }
            } else {
                NavMove::None
            }
        }
        NavKey::Left => {
            let Some(c) = current else { return NavMove::None };
            let e = &entries[c];
            if e.expand.is_some() && e.expanded {
                NavMove::SetExpanded(c, false)
            } else {
                match nav_parent(entries, c) {
                    Some(par) if selectable(par) => NavMove::Select(par),
                    _ => NavMove::None,
                }
            }
        }
    }
}

/// Handles arrow keys for the sidebar when it holds keyboard focus. Called at
/// the end of the scroll content, after every row has registered itself.
fn handle_sidebar_keys(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let entries: Vec<NavEntry> = NAV_ROWS.with(|n| std::mem::take(&mut *n.borrow_mut()));
    if st.focus_area != KeyboardFocusArea::Sidebar
        || st.has_open_modal()
        || Popup::is_any_open(ui.ctx())
        || ui.ctx().egui_wants_keyboard_input()
        || entries.is_empty()
    {
        return;
    }
    let mut pressed = None;
    let mut enter_pressed = false;
    ui.ctx().input_mut(|i| {
        if !i.modifiers.is_none() {
            return;
        }
        if i.consume_key(egui::Modifiers::NONE, egui::Key::Enter) {
            enter_pressed = true;
            return;
        }
        for (k, nk) in [
            (egui::Key::ArrowUp, NavKey::Up),
            (egui::Key::ArrowDown, NavKey::Down),
            (egui::Key::ArrowLeft, NavKey::Left),
            (egui::Key::ArrowRight, NavKey::Right),
        ] {
            if i.consume_key(egui::Modifiers::NONE, k) {
                pressed = Some(nk);
            }
        }
    });
    let current = entries.iter().position(|e| e.scope.as_ref() == Some(f.scope));
    if enter_pressed {
        if let Some(i) = current
            && let Some(scope) = entries[i].scope.clone()
        {
            match scope {
                SidebarScope::CameraCard(mount_path) => {
                    out.actions.push(Action::OpenImportSheet(Some(mount_path)));
                }
                other => {
                    out.actions.push(Action::SetScope(other));
                    st.focus_area = KeyboardFocusArea::Grid;
                }
            }
        }
        return;
    }
    let Some(key) = pressed else { return };
    match nav_move(&entries, current, key) {
        NavMove::None => {}
        NavMove::Select(i) => {
            if let Some(scope) = entries[i].scope.clone() {
                ui.scroll_to_rect(entries[i].rect, None);
                out.actions.push(Action::SetScope(scope));
            }
        }
        NavMove::SetExpanded(i, open) => match &entries[i].expand {
            Some(NavExpand::Folder(k)) => {
                if open {
                    st.expanded_folders.insert(k.clone());
                } else {
                    st.expanded_folders.remove(k);
                }
            }
            Some(NavExpand::Group(k)) => {
                if open {
                    st.expanded_album_groups.insert(*k);
                } else {
                    st.expanded_album_groups.remove(k);
                }
            }
            None => {}
        },
    }
}

/// Top 34 pt header band inside the sidebar aligned with macOS traffic lights
/// (`midY = 17 pt`). Order matches Swift: `[Sidebar]` button FIRST (just right
/// of traffic lights), `[+]` dropdown button SECOND.
fn sidebar_top_header_band(ui: &mut Ui, p: &Palette, f: &Frame<'_>, out: &mut Output) {
    let width = ui.available_width().max(1.0);
    let (band_rect, _) = ui.allocate_exact_size(Vec2::new(width, HEADER_BAND_HEIGHT), Sense::hover());

    // Native window drag & double-click zoom on empty space in the header band.
    // Interacted first so buttons painted after sit on top, then checked after
    // buttons so press origins inside any header button never hijack clicks into
    // a window drag or zoom.
    let drag_resp = ui.interact(band_rect, ui.make_persistent_id("sidebar-header-drag"), Sense::click_and_drag());
    let menu_id = ui.make_persistent_id("sidebar-top-add-menu");

    let leading = if f.mac && !f.full_screen { f.leading_inset.max(76.0) } else { 10.0 };
    let controls_rect = Rect::from_min_max(
        Pos2::new((band_rect.left() + leading).min(band_rect.right()), band_rect.top()),
        Pos2::new((band_rect.right() - 8.0).max(band_rect.left()), band_rect.bottom()),
    );

    let mut btn_rects: [Rect; 2] = [Rect::NOTHING; 2];
    let mut any_btn_active = false;

    ui.scope_builder(
        UiBuilder::new()
            .max_rect(controls_rect)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let sidebar_btn =
                widgets::chrome_icon_button(ui, p, Icon::Sidebar, false, &f.tr.t("toolbar-sidebar-tip"));
            btn_rects[0] = sidebar_btn.rect;
            any_btn_active |= sidebar_btn.clicked() || sidebar_btn.is_pointer_button_down_on();
            if sidebar_btn.clicked() {
                out.actions.push(Action::Command(catalog::VIEW_TOGGLE_SIDEBAR, Vec::new()));
            }
            let plus_btn = widgets::chrome_icon_button(ui, p, Icon::Plus, false, &f.tr.t("cmd-library-add-folder"));
            btn_rects[1] = plus_btn.rect;
            any_btn_active |= plus_btn.clicked() || plus_btn.is_pointer_button_down_on();
            Popup::menu(&plus_btn)
                .id(menu_id)
                .style(design::macos_menu_style(p))
                .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| {
                    ui.set_min_width(196.0);
                    if ui.button("Add Folder in Place…").clicked() {
                        out.actions.push(Action::Command(catalog::LIBRARY_ADD_FOLDER, Vec::new()));
                        ui.close();
                    }
                    if ui.button("Import from Card or Folder…").clicked() {
                        out.actions.push(Action::AddFolderToImport(None));
                        ui.close();
                    }
                });
        },
    );

    let press_origin = ui.ctx().input(|i| i.pointer.press_origin());
    let interact_pos = drag_resp.interact_pointer_pos();
    let in_button = |pos: Pos2| btn_rects.iter().any(|r| r.contains(pos));
    let drag_in_button = press_origin.or(interact_pos).is_some_and(in_button);
    let click_in_button = press_origin.is_some_and(in_button) || interact_pos.is_some_and(in_button);
    let menu_open = Popup::is_id_open(ui.ctx(), menu_id);

    if !any_btn_active && !menu_open {
        if drag_resp.drag_started() && !drag_in_button {
            out.actions.push(Action::StartWindowDrag);
        }
        if drag_resp.double_clicked() && !click_in_button {
            out.actions.push(Action::ZoomWindow);
        }
    }
}

fn open_elsewhere_menu(ui: &mut Ui, f: &Frame<'_>, scope: SidebarScope, out: &mut Output) {
    if ctx_menu::item(ui, Lucide::AppWindowPlus, f.tr.t("sidebar-open-new-tab")).clicked() {
        out.actions.push(Action::OpenInNewTab(scope.clone()));
        ui.close();
    }
    if ctx_menu::item(ui, Lucide::Columns2, f.tr.t("sidebar-open-split")).clicked() {
        out.actions.push(Action::OpenInSplit(scope));
        ui.close();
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
