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
    Align, Align2, Color32, CornerRadius, FontFamily, FontId, Key, Layout, Margin, Popup, PopupCloseBehavior, Pos2,
    Rect, RichText, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2,
};
use mirume_core::catalog;

use crate::ctx_menu;
use crate::icons::{self, Icon};
use crate::lucide::Lucide;
use crate::state::{
    Action, AlbumEntry, AlbumGroupEntry, CameraCardUi, FolderNode, Frame, ImmichAlbumUi, KeyboardFocusArea, Output,
    RootEntry, SidebarScope, SmartAlbumEntry, WindowUi,
};
use crate::theme::{self, Palette, semibold};
use crate::widgets;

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

fn show_sidebar_contents(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output, panel_rect: Rect) {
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

            // Compact rounded filter field
            sidebar_search_field(ui, p, &mut st.sidebar_search, &f.tr.t("sidebar-filter-hint"));
            ui.add_space(6.0);

            let query = st.sidebar_search.trim().to_ascii_lowercase();

            egui::ScrollArea::vertical()
                .id_salt("sidebar-scroll")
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
                        inline_new_album_group_row(ui, st, out, just_opened_group);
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

                    // ── Bin (calm airy foot spacing + Put Back support) ────────
                    ui.add_space(14.0);
                    render_bin_row(ui, p, st, f, out);

                    // ── BlankSpaceGuard: absorbs clicks in empty sidebar space ─
                    // Clicking below the last row never clears the active scope.
                    let remaining_h = ui.available_height().max(24.0);
                    let remaining_w = ui.available_width().max(40.0);
                    let (blank_rect, _blank_resp) =
                        ui.allocate_exact_size(Vec2::new(remaining_w, remaining_h), Sense::click());
                    let _ = blank_rect;

                    handle_sidebar_keys(ui, st, f, out);
                });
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
            ui.separator();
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

/// Camera Card row with `Icon::Camera`, media count, click -> Import Sheet,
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
    let eject_hit = eject_rect.is_some_and(|er| resp.interact_pointer_pos().is_some_and(|pos| er.contains(pos)));

    if resp.clicked() {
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
        let bg = if selected {
            p.sidebar_selected
        } else if resp.hovered() {
            p.hover
        } else {
            Color32::TRANSPARENT
        };
        if bg.a() > 0 {
            ui.painter().rect_filled(rect, CornerRadius::same(6), bg);
        }

        let icon_rect = Rect::from_center_size(Pos2::new(rect.left() + 15.0, rect.center().y), Vec2::splat(14.0));
        icons::paint(ui.painter(), icon_rect, Icon::Camera, p.accent);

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
            let count_galley = ui.painter().layout_no_wrap(
                card.media_count.to_string(),
                FontId::new(11.0, FontFamily::Monospace),
                p.tertiary,
            );
            let count_pos = Pos2::new(right_limit - count_galley.size().x, rect.center().y - count_galley.size().y * 0.5);
            ui.painter().galley(count_pos, count_galley, p.tertiary);
            right_limit = count_pos.x - 6.0;
        }

        let text_clip = Rect::from_min_max(
            Pos2::new(rect.left() + 28.0, rect.top()),
            Pos2::new(right_limit.max(rect.left() + 32.0), rect.bottom()),
        );
        ui.painter().with_clip_rect(text_clip).text(
            Pos2::new(text_clip.left(), rect.center().y),
            Align2::LEFT_CENTER,
            &card.name,
            FontId::new(12.5, if selected { semibold() } else { FontFamily::Proportional }),
            p.text,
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

/// Missing files row with amber warning badge; clicking selects the Missing Files view so the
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

    if resp.clicked() {
        emit_scope_activation(ui, scope.clone(), out);
    }
    if resp.middle_clicked() {
        out.actions.push(Action::OpenInNewTab(scope.clone()));
    }

    if ui.is_rect_visible(rect) {
        let bg = if selected {
            p.sidebar_selected
        } else if resp.hovered() {
            p.hover
        } else {
            Color32::TRANSPARENT
        };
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

        ui.painter().text(
            Pos2::new(rect.left() + 28.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            FontId::new(12.5, if selected { semibold() } else { FontFamily::Proportional }),
            p.text,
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

/// Albums section header with `+` dropdown menu (New Album, New Group, New Smart Album…).
fn albums_section_header(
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

    if resp.clicked() {
        emit_scope_activation(ui, scope.clone(), out);
    }
    if resp.middle_clicked() {
        out.actions.push(Action::OpenInNewTab(scope.clone()));
    }

    if ui.is_rect_visible(rect) {
        let bg = if selected {
            p.sidebar_selected
        } else if resp.hovered() {
            p.hover
        } else {
            Color32::TRANSPARENT
        };
        if bg.a() > 0 {
            ui.painter().rect_filled(rect, CornerRadius::same(6), bg);
        }

        let icon = if album.shared { Icon::Person } else { Icon::Album };
        let icon_rect = Rect::from_center_size(Pos2::new(rect.left() + 15.0, rect.center().y), Vec2::splat(13.5));
        icons::paint(ui.painter(), icon_rect, icon, p.accent);

        let mut right_limit = rect.right() - 8.0;
        let count_galley = ui.painter().layout_no_wrap(
            album.count.to_string(),
            FontId::new(11.0, FontFamily::Monospace),
            p.tertiary,
        );
        let count_pos = Pos2::new(right_limit - count_galley.size().x, rect.center().y - count_galley.size().y * 0.5);
        ui.painter().galley(count_pos, count_galley, p.tertiary);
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
        ui.painter().with_clip_rect(text_clip).text(
            Pos2::new(text_clip.left(), rect.center().y),
            Align2::LEFT_CENTER,
            &album.name,
            FontId::new(12.5, if selected { semibold() } else { FontFamily::Proportional }),
            p.text,
        );
    }

    let resp = resp.on_hover_text(&album.name);
    ctx_menu::context_menu(&resp, f.palette, |ui| {
        open_elsewhere_menu(ui, f, scope, out);
    });
}

fn render_bin_row(ui: &mut Ui, p: &Palette, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let bin_row = widgets::sidebar_row(
        ui,
        p,
        Icon::Trash,
        &f.tr.t("sidebar-bin"),
        Some(f.sidebar_data.binned_count),
        is_scope_selected(f, st, &SidebarScope::Bin),
        0.0,
        None,
    );
    nav_push(Some(SidebarScope::Bin), 0.0, None, false, bin_row.response.rect);
    if bin_row.clicked {
        emit_scope_activation(ui, SidebarScope::Bin, out);
    }
    if bin_row.middle_clicked {
        out.actions.push(Action::OpenInNewTab(SidebarScope::Bin));
    }
    ctx_menu::context_menu(&bin_row.response, f.palette, |ui| {
        open_elsewhere_menu(ui, f, SidebarScope::Bin, out);
        if st.extra.can_put_back_trash {
            ctx_menu::separator(ui);
            if ctx_menu::item(ui, Lucide::Undo2, f.tr.t("ctx-put-back")).clicked() {
                out.actions.push(Action::PutBackFromTrash);
                ui.close();
            }
        }
        if f.sidebar_data.binned_count > 0 {
            ctx_menu::separator(ui);
            if ctx_menu::item(ui, Lucide::Trash, f.tr.t("ctx-empty-bin")).clicked() {
                st.confirm_empty_bin = true;
                ui.close();
            }
        }
    });

    if st.extra.can_put_back_trash && *f.scope == SidebarScope::Bin {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            if ui.small_button(f.tr.t("ctx-put-back")).clicked() {
                out.actions.push(Action::PutBackFromTrash);
            }
        });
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

fn render_smart_album_row(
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
    let rect = Rect::from_min_max(
        Pos2::new((full_rect.left() + indent).min(full_rect.right() - 40.0), full_rect.top()),
        full_rect.max,
    );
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

fn delete_smart_or_group_confirmation_dialogs(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;
    if let Some((key, name)) = st.confirm_delete_smart_album.clone() {
        let mut close = false;
        let mut confirm = false;
        egui::Window::new("Delete Smart Album")
            .id(egui::Id::unique("confirm-delete-smart-album-dialog"))
            .collapsible(false)
            .resizable(false)
            .title_bar(false)
            .anchor(Align2::CENTER_CENTER, [0.0, -40.0])
            .fixed_size([320.0, 0.0])
            .show(ctx, |ui| {
                ui.add_space(6.0);
                ui.label(
                    RichText::new(format!("Delete Smart Album “{name}”?"))
                        .font(FontId::new(14.0, semibold()))
                        .color(p.text),
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new("Only the smart album definition is removed. Your photos are untouched.")
                        .size(12.5)
                        .color(p.secondary),
                );
                ui.add_space(14.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let btn = egui::Button::new(
                        RichText::new("Delete")
                            .font(FontId::new(12.5, semibold()))
                            .color(Color32::WHITE),
                    )
                    .fill(p.danger);
                    if ui.add(btn).clicked() {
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
            out.actions.push(Action::DeleteSmartAlbum(key));
            st.confirm_delete_smart_album = None;
        } else if close {
            st.confirm_delete_smart_album = None;
        }
    }

    if let Some((key, name)) = st.confirm_delete_album_group.clone() {
        let mut close = false;
        let mut confirm = false;
        egui::Window::new("Delete Group")
            .id(egui::Id::unique("confirm-delete-album-group-dialog"))
            .collapsible(false)
            .resizable(false)
            .title_bar(false)
            .anchor(Align2::CENTER_CENTER, [0.0, -40.0])
            .fixed_size([320.0, 0.0])
            .show(ctx, |ui| {
                ui.add_space(6.0);
                ui.label(
                    RichText::new(format!("Delete Group “{name}”?"))
                        .font(FontId::new(14.0, semibold()))
                        .color(p.text),
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new("Albums inside the group will be moved to the top level. Your photos are untouched.")
                        .size(12.5)
                        .color(p.secondary),
                );
                ui.add_space(14.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let btn = egui::Button::new(
                        RichText::new("Delete")
                            .font(FontId::new(12.5, semibold()))
                            .color(Color32::WHITE),
                    )
                    .fill(p.danger);
                    if ui.add(btn).clicked() {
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
            out.actions.push(Action::DeleteAlbumGroup(key));
            st.confirm_delete_album_group = None;
        } else if close {
            st.confirm_delete_album_group = None;
        }
    }
}

fn inline_rename_album_group_row(
    ui: &mut Ui,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
    group_key: i64,
    indent: f32,
) {
    let p = f.palette;
    let Some((_, ref mut draft)) = st.renaming_album_group else {
        return;
    };

    let w = ui.available_width().max(80.0);
    let h = 26.0;
    let (full_rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    let rect = Rect::from_min_max(
        Pos2::new((full_rect.left() + indent).min(full_rect.right() - 40.0), full_rect.top()),
        full_rect.max,
    );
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
                        .id_salt(("sidebar-rename-group-input", group_key))
                        .frame(egui::Frame::NONE)
                        .font(FontId::new(12.0, FontFamily::Proportional))
                        .desired_width(input_rect.width()),
                )
            },
        )
        .inner;

    let focus_id = ui.make_persistent_id(("sidebar-rename-group-focus", group_key));
    let should_focus = ui.ctx().data(|d| d.get_temp::<bool>(focus_id)).unwrap_or(false);
    if should_focus {
        edit_resp.request_focus();
        ui.ctx().data_mut(|d| d.insert_temp(focus_id, false));
    }

    let trimmed = draft.trim().to_owned();
    let can_save = !trimmed.is_empty();
    let confirm_resp = ui.interact(
        confirm_rect,
        ui.make_persistent_id(("sidebar-rename-group-ok", group_key)),
        Sense::click(),
    );
    if confirm_resp.hovered() && can_save {
        ui.painter()
            .rect_filled(confirm_rect, CornerRadius::same(4), p.accent.gamma_multiply(0.22));
    }
    icons::paint(
        ui.painter(),
        Rect::from_center_size(confirm_rect.center(), Vec2::splat(11.0)),
        Icon::Check,
        if can_save { p.accent } else { p.tertiary },
    );

    let enter_pressed = (edit_resp.lost_focus() || edit_resp.has_focus()) && ui.input(|i| i.key_pressed(Key::Enter));
    let escape_pressed = ui.input(|i| i.key_pressed(Key::Escape));

    if (enter_pressed || confirm_resp.clicked()) && can_save {
        out.actions.push(Action::RenameAlbumGroup {
            key: group_key,
            name: trimmed,
        });
        st.renaming_album_group = None;
    } else if escape_pressed {
        st.renaming_album_group = None;
    }
}

/// Safe confirmation modal before removing a source folder from the library
/// (`st.confirm_remove_root` -> `Action::RemoveRoot(root_key)`).
fn remove_root_confirmation_dialog(ctx: &egui::Context, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let Some((root_key, root_name)) = st.confirm_remove_root.clone() else {
        return;
    };
    let p = f.palette;
    let mut close = false;
    let mut confirm = false;

    egui::Window::new("Remove Folder from Library")
        .id(egui::Id::unique("confirm-remove-root-dialog"))
        .collapsible(false)
        .resizable(false)
        .title_bar(false)
        .anchor(Align2::CENTER_CENTER, [0.0, -40.0])
        .fixed_size([336.0, 0.0])
        .show(ctx, |ui| {
            ui.add_space(6.0);
            ui.label(
                RichText::new(format!("Remove “{root_name}” from Library?"))
                    .font(FontId::new(14.0, semibold()))
                    .color(p.text),
            );
            ui.add_space(6.0);
            ui.label(
                RichText::new("No files on disk are modified or deleted. You can add the folder back at any time.")
                    .size(12.5)
                    .color(p.secondary),
            );
            ui.add_space(14.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let remove_btn = egui::Button::new(
                    RichText::new("Remove Folder")
                        .font(FontId::new(12.5, semibold()))
                        .color(Color32::WHITE),
                )
                .fill(p.danger);
                if ui.add(remove_btn).clicked() {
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
        out.actions.push(Action::RemoveRoot(root_key));
        st.confirm_remove_root = None;
    } else if close {
        st.confirm_remove_root = None;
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

    let icon_rect = Rect::from_center_size(Pos2::new(rect.left() + 13.0, rect.center().y), Vec2::splat(12.0));
    let icon_color = if focused { p.accent } else { p.secondary.gamma_multiply(0.90) };
    icons::paint(ui.painter(), icon_rect, Icon::Search, icon_color);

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

/// Compact inline album group creator.
fn inline_new_album_group_row(ui: &mut Ui, st: &mut WindowUi, out: &mut Output, just_opened: bool) {
    let w = ui.available_width().max(80.0);
    let h = 26.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    let radius = CornerRadius::same(6);
    let dark = ui.visuals().dark_mode;
    let fill = if dark { Color32::from_rgb(0x1b, 0x1b, 0x1e) } else { Color32::WHITE };
    let accent = ui.visuals().selection.stroke.color;

    ui.painter().rect_filled(rect, radius, fill);
    ui.painter()
        .rect_stroke(rect, radius, Stroke::new(1.0, accent.gamma_multiply(0.65)), StrokeKind::Inside);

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
                    egui::TextEdit::singleline(&mut st.new_album_group_name)
                        .id_salt("sidebar-new-album-group-input")
                        .frame(egui::Frame::NONE)
                        .font(FontId::new(12.0, FontFamily::Proportional))
                        .hint_text("Group name…")
                        .desired_width(input_rect.width()),
                )
            },
        )
        .inner;

    if just_opened {
        edit_resp.request_focus();
    }

    let can_create = !st.new_album_group_name.trim().is_empty();
    let confirm_resp = ui.interact(
        confirm_rect,
        ui.make_persistent_id("sidebar-new-album-group-ok"),
        Sense::click(),
    );
    icons::paint(
        ui.painter(),
        Rect::from_center_size(confirm_rect.center(), Vec2::splat(11.0)),
        Icon::Check,
        if can_create { accent } else { Color32::GRAY },
    );

    let enter_pressed = edit_resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    let escape_pressed = ui.input(|i| i.key_pressed(Key::Escape));

    if (enter_pressed || confirm_resp.clicked()) && can_create {
        let name = st.new_album_group_name.trim().to_owned();
        out.actions.push(Action::CreateAlbumGroup { name, parent_key: None });
        st.new_album_group_name.clear();
        st.new_album_group_open = false;
    } else if escape_pressed {
        st.new_album_group_name.clear();
        st.new_album_group_open = false;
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
                partial: false,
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

            st.sidebar_search = "kyoto".into();
            st.confirm_delete_album = None;
            st.renaming_album = None;
            let mut full2 = ctx.run_ui(egui::RawInput::default(), |ui| {
                show(ui, &mut st, &frame, &mut out);
            });
            full2.textures_delta.clear();
        }
    }

    #[test]
    fn clicking_local_album_row_emits_set_scope_despite_drag_support() {
        let ctx = egui::Context::default();
        let tr = Tr::new(Language::English);
        let palette = Palette::new(SystemLook { dark: true, accent: None });
        let thumbs = HashMap::new();
        let album = AlbumEntry { key: 42, name: "Istanbul".into(), parent_key: None, count: 17 };
        let data = SidebarData { albums: vec![album.clone()], ..Default::default() };
        let filter = GridFilter::default();
        let mut st = WindowUi::default();
        let frame = Frame {
            tr: &tr,
            palette: &palette,
            roots: &[],
            sidebar_data: &data,
            scope: &SidebarScope::AllMedia,
            filter: &filter,
            tabs: &[],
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
            app_version: "0.2.0",
            settings: Settings::default(),
        };

        let mut row_center = Pos2::ZERO;
        let mut out = Output::default();
        let mut full = ctx.run_ui(egui::RawInput::default(), |ui| {
            let start = ui.cursor().min;
            render_album_row(ui, &mut st, &frame, &mut out, &album, 0.0);
            row_center = Pos2::new(start.x + 40.0, start.y + 13.0);
        });
        full.textures_delta.clear();

        // Simulate pointer press + release on the album row.
        for pressed in [true, false] {
            let mut raw = egui::RawInput::default();
            raw.events.push(egui::Event::PointerMoved(row_center));
            raw.events.push(egui::Event::PointerButton {
                pos: row_center,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            let mut step = ctx.run_ui(raw, |ui| {
                render_album_row(ui, &mut st, &frame, &mut out, &album, 0.0);
            });
            step.textures_delta.clear();
        }

        assert!(
            out.actions.contains(&Action::SetScope(SidebarScope::Album(42))),
            "clicking a local album row must emit SetScope(Album(42)), got {:?}",
            out.actions
        );
    }

    fn nav_entry(scope: Option<SidebarScope>, depth: u8, expand: Option<NavExpand>, expanded: bool) -> NavEntry {
        NavEntry { scope, depth, expand, expanded, rect: Rect::NOTHING }
    }

    #[test]
    fn sidebar_arrow_navigation_follows_finder_source_list_rules() {
        // 0 All Media · 1 Root (open) · 2 Folder (closed, has children) · 3 Group (no scope) · 4 Album in group
        let root_key = (1, String::new());
        let entries = vec![
            nav_entry(Some(SidebarScope::AllMedia), 0, None, false),
            nav_entry(Some(SidebarScope::Root(1)), 0, Some(NavExpand::Folder(root_key)), true),
            nav_entry(
                Some(SidebarScope::Folder { root_key: 1, rel_prefix: "a".into() }),
                1,
                Some(NavExpand::Folder((1, "a".into()))),
                false,
            ),
            nav_entry(None, 0, Some(NavExpand::Group(9)), true),
            nav_entry(Some(SidebarScope::Album(5)), 1, None, false),
        ];
        // Down/Up skip the non-selectable group and stop at the ends.
        assert_eq!(nav_move(&entries, Some(0), NavKey::Down), NavMove::Select(1));
        assert_eq!(nav_move(&entries, Some(2), NavKey::Down), NavMove::Select(4));
        assert_eq!(nav_move(&entries, Some(4), NavKey::Up), NavMove::Select(2));
        assert_eq!(nav_move(&entries, Some(0), NavKey::Up), NavMove::None);
        assert_eq!(nav_move(&entries, Some(4), NavKey::Down), NavMove::None);
        assert_eq!(nav_move(&entries, None, NavKey::Down), NavMove::Select(0));
        assert_eq!(nav_move(&entries, None, NavKey::Up), NavMove::Select(4));
        // Right expands a closed row, then steps into the first child of an open one.
        assert_eq!(nav_move(&entries, Some(2), NavKey::Right), NavMove::SetExpanded(2, true));
        assert_eq!(nav_move(&entries, Some(1), NavKey::Right), NavMove::Select(2));
        assert_eq!(nav_move(&entries, Some(0), NavKey::Right), NavMove::None);
        // Left collapses an open row, otherwise goes to the parent.
        assert_eq!(nav_move(&entries, Some(1), NavKey::Left), NavMove::SetExpanded(1, false));
        assert_eq!(nav_move(&entries, Some(2), NavKey::Left), NavMove::Select(1));
        assert_eq!(nav_move(&entries, Some(4), NavKey::Left), NavMove::None, "parent group is not selectable");
        assert_eq!(nav_move(&entries, Some(0), NavKey::Left), NavMove::None);
    }
}
