//! Authentic macOS Mirume Grid Header Bar (6-tier responsive `GridToolbarLayout`),
//! Flat `.bar` Chrome (`GridHeaderBar`, `ScopeChipRow`, `ForeignSettingsNotice`,
//! `TeamClaimBar`), Flush Left-Edge `52 pt` `DateTimelineScroller`, Pixel-Exact
//! Grid Viewport Alignment, 120 Hz Rubber-Band Marquee Selection, Internal
//! Drag-to-Album & Boundary Finder Drag-Out, Swift `AssetCell` Overlays,
//! Contextual Empty States, and Full Swift Grid Context Menu.

use egui::{
    Align, Align2, CornerRadius, FontFamily, FontId, Key, LayerId, Layout, Order, Popup, Pos2, Rect, RichText, Sense,
    Shape, Stroke, StrokeKind, Ui, UiBuilder, Vec2,
};

use crate::ctx_menu;
use crate::icons::{self, Icon};
use crate::state::{
    Action, Frame, GridKey, KeyboardFocusArea, Output, SidebarScope, WindowUi,
};
use crate::theme::{self, ChromeTiming, semibold};
use crate::widgets;
use crate::workspace_ui;

#[cfg(test)]
mod tests;
mod tile_chrome;
mod timeline;
mod toolbar;

#[cfg(test)]
pub(crate) use tile_chrome::format_duration;
#[cfg(test)]
pub(crate) use timeline::format_day;
pub(crate) use timeline::format_day_localized;
pub use timeline::{paint_date_timeline, paint_date_timeline_with_spans, scrubber_inset};
#[cfg(test)]
pub(crate) use toolbar::header_search_field;
pub use toolbar::{
    GridToolbarLayout, GridToolbarTier, display_color_label, foreign_settings_notice, header_bar,
    header_bar_with_insets, scope_chip_row, scope_chip_row_with_state, scope_label_for, sort_mode_label,
    team_claim_bar,
};

use tile_chrome::*;
use toolbar::{GRID_ZOOM_STEP, missing_files_relink_banner, new_album_with_selection_modal};

pub const GRID_HEADER_HEIGHT: f32 = 34.0;
const SCOPE_CHIP_HEIGHT: f32 = 26.0;
const NOTICE_BAR_HEIGHT: f32 = 28.0;
pub const SCRUBBER_WIDTH: f32 = 52.0;

pub const COLOR_LABEL_KEYS: [&str; 7] = ["red", "orange", "yellow", "green", "blue", "purple", "pink"];

#[derive(Clone, Debug, Default)]
struct NewAlbumSelectionModal {
    open: bool,
    name: String,
    just_opened: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct ActiveTileDrag {
    started_on_tile: bool,
    keys_populated: bool,
    drag_out_emitted: bool,
    hit_idx: usize,
    is_selected: bool,
    start_pos: Pos2,
    start_local: [f32; 2],
}


// ============================================================================
// 2. Flat `.bar` Grid Pane Entry Point & Exact GPU Viewport Alignment
// ============================================================================

/// Renders a complete Swift-parity Grid pane inside `area` (`0.0` chrome insets).
/// Returns the exact `tiles_rect` GPU viewport so `GridRenderer` thumbnails,
/// blue selection rings, hover highlights, clicks, and marquee align pixel-for-pixel.
pub fn show_grid_pane(
    ui: &mut Ui,
    area: Rect,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) -> Rect {
    show_grid_pane_with_insets(ui, area, 0.0, 0.0, st, f, out)
}

/// Renders a complete Swift-parity Grid pane (`LibraryDetailView.swift:39-62`):
/// 1. Flat `.bar` `GridHeaderBar` (`34 pt`) at the top of `area`, applying
///    `header_lead` and `header_trail` ONLY inside the header control row.
/// 2. Optional stacked flat `.bar` sub-bars (`ScopeChipRow`, `ForeignSettingsNotice`,
///    `TeamClaimBar`, and `EmptyBin` confirmation banner) + `1 pt` horizontal `p.hairline`.
/// 3. Flush LEFT-EDGE `52 pt` `DateTimelineScroller` below the top bars when
///    `f.filter.sort.groups_by_day() && f.day_bands.len() >= 2`.
/// 4. `tiles_rect` to the right of the timeline passed identically to
///    `grid_overlay_with_state` AND returned as the `wgpu` `GridRenderer` viewport.
pub fn show_grid_pane_with_insets(
    ui: &mut Ui,
    area: Rect,
    header_lead: f32,
    header_trail: f32,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) -> Rect {
    if !area.is_positive() {
        return area;
    }

    let p = f.palette;
    let reduce_motion = st.extra.reduce_motion;
    theme::set_reduce_motion(ui.ctx(), reduce_motion);
    theme::set_reduce_transparency(ui.ctx(), st.extra.reduce_transparency);
    theme::set_ui_language(ui.ctx(), f.tr.language());
    let mut top = area.min.y;

    // 1. Flat `.bar` GridHeaderBar (34 pt) spanning full `area.min.x .. area.max.x`
    let header_rect = Rect::from_min_max(
        Pos2::new(area.min.x, top),
        Pos2::new(area.max.x, (top + GRID_HEADER_HEIGHT).min(area.max.y)),
    );
    ui.scope_builder(UiBuilder::new().max_rect(header_rect), |ui| {
        header_bar_with_insets(ui, header_lead, header_trail, st, f, out);
    });
    top = header_rect.max.y;

    // 2. Stacked animated flat `.bar` sub-bars (`ChromeTiming::PANEL_SLIDE = 0.22s`)
    let has_multi_scopes = st.extra.multi_scopes.iter().any(|s| *s != SidebarScope::AllMedia);
    let suppress_plain_scope_chip =
        matches!(*f.scope, SidebarScope::Bin | SidebarScope::OsTrash) && !has_multi_scopes && !f.filter.has_active_filters();
    let want_chips = !suppress_plain_scope_chip
        && (*f.scope != SidebarScope::AllMedia || has_multi_scopes || f.filter.has_active_filters());
    let chips_t = theme::anim_bool(
        ui.ctx(),
        ui.make_persistent_id("grid-subbar-chips"),
        want_chips,
        ChromeTiming::PANEL_SLIDE,
        reduce_motion,
    );
    if chips_t > 0.01 && top < area.max.y {
        let h = (SCOPE_CHIP_HEIGHT * chips_t).min(area.max.y - top);
        let r = Rect::from_min_max(Pos2::new(area.min.x, top), Pos2::new(area.max.x, top + h));
        // Paint opaque bar backing BEFORE multiplying opacity so the transparent
        // macOS vibrancy window never bleeds through mid-animation.
        if ui.is_rect_visible(r) {
            ui.painter().rect_filled(r, CornerRadius::ZERO, p.bar);
        }
        ui.scope_builder(UiBuilder::new().max_rect(r), |ui| {
            ui.set_clip_rect(r.intersect(ui.clip_rect()));
            ui.multiply_opacity(chips_t);
            scope_chip_row_with_state(ui, st, f, out);
        });
        top = r.max.y;
    }

    let want_xmp = st.extra.foreign_xmp.is_some();
    let xmp_t = theme::anim_bool(
        ui.ctx(),
        ui.make_persistent_id("grid-subbar-xmp"),
        want_xmp,
        ChromeTiming::PANEL_SLIDE,
        reduce_motion,
    );
    if xmp_t > 0.01 && top < area.max.y {
        let h = (NOTICE_BAR_HEIGHT * xmp_t).min(area.max.y - top);
        let r = Rect::from_min_max(Pos2::new(area.min.x, top), Pos2::new(area.max.x, top + h));
        if ui.is_rect_visible(r) {
            ui.painter().rect_filled(r, CornerRadius::ZERO, p.bar);
        }
        ui.scope_builder(UiBuilder::new().max_rect(r), |ui| {
            ui.set_clip_rect(r.intersect(ui.clip_rect()));
            ui.multiply_opacity(xmp_t);
            foreign_settings_notice(ui, st, f, out);
        });
        top = r.max.y;
    }

    let want_claim = st.extra.team_claim.is_some();
    let claim_t = theme::anim_bool(
        ui.ctx(),
        ui.make_persistent_id("grid-subbar-claim"),
        want_claim,
        ChromeTiming::PANEL_SLIDE,
        reduce_motion,
    );
    if claim_t > 0.01 && top < area.max.y {
        let h = (NOTICE_BAR_HEIGHT * claim_t).min(area.max.y - top);
        let r = Rect::from_min_max(Pos2::new(area.min.x, top), Pos2::new(area.max.x, top + h));
        if ui.is_rect_visible(r) {
            ui.painter().rect_filled(r, CornerRadius::ZERO, p.bar);
        }
        ui.scope_builder(UiBuilder::new().max_rect(r), |ui| {
            ui.set_clip_rect(r.intersect(ui.clip_rect()));
            ui.multiply_opacity(claim_t);
            team_claim_bar(ui, st, f, out);
        });
        top = r.max.y;
    }

    if *f.scope == SidebarScope::MissingFiles && f.sidebar_data.missing_count > 0 && top < area.max.y {
        let h = NOTICE_BAR_HEIGHT.min(area.max.y - top);
        let r = Rect::from_min_max(Pos2::new(area.min.x, top), Pos2::new(area.max.x, top + h));
        ui.scope_builder(UiBuilder::new().max_rect(r), |ui| {
            missing_files_relink_banner(ui, f, out);
        });
        top = r.max.y;
    }

    if *f.scope == SidebarScope::Bin
        && (f.sidebar_data.binned_count > 0 || !f.items.is_empty())
        && top < area.max.y
    {
        let h = crate::trash_ui::ACTION_BAR_HEIGHT.min(area.max.y - top);
        let r = Rect::from_min_max(Pos2::new(area.min.x, top), Pos2::new(area.max.x, top + h));
        ui.scope_builder(UiBuilder::new().max_rect(r), |ui| {
            crate::trash_ui::culled_action_bar(ui, st, f, out);
        });
        top = r.max.y;
    }

    if *f.scope == SidebarScope::OsTrash && !st.extra.trashed_items.is_empty() && top < area.max.y {
        let h = crate::trash_ui::ACTION_BAR_HEIGHT.min(area.max.y - top);
        let r = Rect::from_min_max(Pos2::new(area.min.x, top), Pos2::new(area.max.x, top + h));
        ui.scope_builder(UiBuilder::new().max_rect(r), |ui| {
            crate::trash_ui::trash_action_bar(ui, st, f, out);
        });
        top = r.max.y;
    }

    if ui.is_rect_visible(area) {
        ui.painter().hline(area.x_range(), top - 0.5, Stroke::new(1.0, p.hairline));
    }
    st.extra.grid_top_inset = (top - area.min.y).max(0.0);

    let below_rect = Rect::from_min_max(Pos2::new(area.min.x, top), area.max);
    if *f.scope == SidebarScope::OsTrash {
        crate::trash_ui::show_trash_pane(ui, below_rect, st, f, out);
        return below_rect;
    }
    if f.items.is_empty() && !f.roots.is_empty() {
        empty_collection_state(ui, below_rect, f, out);
        return below_rect;
    }

    // 3. Flush LEFT-EDGE `52 pt` `DateTimelineScroller` (`LibraryDetailView.swift:39-62`)
    let show_timeline = f.filter.sort.groups_by_day()
        && f.day_bands.len() >= 2
        && below_rect.width() > SCRUBBER_WIDTH + 40.0
        && below_rect.height() > 24.0;

    let tiles_rect = if show_timeline {
        let timeline_rect = Rect::from_min_max(
            below_rect.min,
            Pos2::new((below_rect.min.x + SCRUBBER_WIDTH).min(below_rect.max.x), below_rect.max.y),
        );
        paint_date_timeline_with_spans(ui, timeline_rect, &st.extra.day_spans, reduce_motion, f, out);
        Rect::from_min_max(Pos2::new(timeline_rect.max.x, below_rect.min.y), below_rect.max)
    } else {
        below_rect
    };

    // 4. Interactive overlay & badges mapped identically onto `tiles_rect`
    grid_overlay_with_state(ui, tiles_rect, st, f, out);

    // 5. Overlay scrollbar (the timeline scrubber is the scrollbar when shown).
    if !show_timeline {
        crate::grid_scrollbar::show(
            ui,
            tiles_rect,
            p,
            f.grid_scroll_fraction,
            f.grid_visible_fraction,
            reduce_motion,
            out,
        );
    }

    tiles_rect
}


/// Filename caption strip below a tile, points.
pub const CAPTION_STRIP: f32 = 22.0;

/// `0..=1` caption visibility at tile edge `tile`: a smoothstep from 72 pt to
/// 100 pt so zooming never pops the caption. Mirrors `mirume_grid::caption_fade`
/// (this crate does not depend on the grid engine; `crates/app/tests/caption_parity.rs`
/// pins the two together).
pub fn caption_fade(tile: f32) -> f32 {
    let t = ((tile - 72.0) / (100.0 - 72.0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Eased tile hover transition, seconds.
const TILE_HOVER_SECS: f32 = 0.12;

// ============================================================================
// 6. Grid Overlay, 120 Hz Rubber-Band Marquee, Internal Drag & Badges
// ============================================================================

/// Backwards-compatible grid overlay entry point (used by `chrome.rs`).
pub fn grid_overlay(ui: &mut Ui, rect: Rect, f: &Frame<'_>, out: &mut Output) {
    let mut ephemeral = WindowUi::default();
    let marquee_id = ui.make_persistent_id("gpu-grid-compat-marquee");
    ephemeral.grid_marquee_origin = ui.ctx().data(|d| d.get_temp::<Option<Pos2>>(marquee_id)).flatten();
    grid_overlay_with_state(ui, rect, &mut ephemeral, f, out);
    ui.ctx()
        .data_mut(|d| d.insert_temp(marquee_id, ephemeral.grid_marquee_origin));
}

/// Full Wave-3 transparent overlay over `GridLayer`: draws localized day headers,
/// `AssetCell` tile overlays (`RAW+JPG`, connected Virtual-Copy rails, `\`
/// original indicator), 120 Hz rubber-band marquee selection with edge
/// autoscroll, internal drag & drop (triggering `Action::DragOut` only when
/// leaving window bounds), keyboard culling, and right-click context menu.
pub fn grid_overlay_with_state(ui: &mut Ui, rect: Rect, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;
    let lang = f.tr.language();

    // 1. Clean Swift Day Headers
    {
        let painter = ui.painter().with_clip_rect(rect);
        let head_font = FontId::new(13.0, semibold());
        let count_font = FontId::new(11.5, FontFamily::Monospace);
        for h in f.grid_headers {
            let x = rect.min.x + h.rect[0] + 12.0;
            let cy = rect.min.y + h.rect[1] + h.rect[3] * 0.5;
            let date_text = format_day_localized(h.day, lang);
            let date_galley = painter.layout_no_wrap(date_text, head_font.clone(), p.text);
            let date_w = date_galley.size().x;
            let date_h = date_galley.size().y;
            painter.galley(Pos2::new(x, cy - date_h * 0.5), date_galley, p.text);

            if h.count > 0 {
                let count_galley = painter.layout_no_wrap(h.count.to_string(), count_font.clone(), p.secondary);
                let count_h = count_galley.size().y;
                painter.galley(Pos2::new(x + date_w + 8.0, cy - count_h * 0.5 + 0.5), count_galley, p.secondary);
            }
        }
    }

    // 2. Pointer-pass-through Swift `AssetCell` tile overlays + Wave-3 badges
    for vt in f.visible_tiles {
        let Some(item) = f.items.get(vt.index) else {
            continue;
        };
        let cell = Rect::from_min_size(
            Pos2::new(rect.min.x + vt.rect[0], rect.min.y + vt.rect[1]),
            Vec2::new(vt.rect[2], vt.rect[3]),
        );
        let clipped_cell = cell.intersect(rect);
        if clipped_cell.width() < 16.0 || clipped_cell.height() < 16.0 {
            continue;
        }
        paint_tile_overlay(ui, p, st, f.items, vt.index, cell, clipped_cell, item, vt.aspect, vt.selected);
    }

    // `\` Original Grid Mode floating pill badge at top-right of grid when active
    if st.diagnostics.grid_show_original && rect.width() > 120.0 && rect.height() > 48.0 {
        let glass_active = f.settings.liquid_glass_transparency && !st.extra.reduce_transparency;
        theme::set_liquid_glass_active(ui.ctx(), glass_active);
        let is_light = !p.dark;
        let ink = widgets::glass_ink_palette(p, is_light);
        let badge_rect = Rect::from_min_size(Pos2::new(rect.right() - 88.0, rect.top() + 8.0), Vec2::new(78.0, 22.0));
        widgets::paint_glass_pill_shell(
            ui.painter(),
            out,
            badge_rect,
            ui.ctx().pixels_per_point(),
            is_light,
            0.0,
            0.0,
            1.0,
        );
        ui.painter().text(
            badge_rect.center(),
            Align2::CENTER_CENTER,
            "ORIGINAL",
            FontId::new(10.0, semibold()),
            ink.text,
        );
    }

    // 3. Grid pointer, 120 Hz rubber-band marquee, internal drag, scroll/zoom, keyboard nav
    let grid_id = ui.make_persistent_id("gpu-grid");
    let resp = ui.interact(rect, grid_id, Sense::click_and_drag());
    let modifiers = ui.ctx().input(|i| i.modifiers);
    let to_local = |pos: Pos2| [pos.x - rect.min.x, pos.y - rect.min.y];

    // Selection follows AppKit collection views: a press on an unselected tile or on empty space
    // selects (or clears) at once; a press on an already selected tile waits for the release, so
    // the whole selection can still be dragged. The release then only acts when the press did not.
    let press_handled_id = grid_id.with("press_handled");
    let (primary_pressed, press_origin) = ui.ctx().input(|i| (i.pointer.primary_pressed(), i.pointer.press_origin()));
    if primary_pressed
        && resp.hovered()
        && let Some(pos) = press_origin.filter(|pt| rect.contains(*pt))
    {
        let local = to_local(pos);
        let act_now = !matches!(tile_hit_at(f, local), Some((_, true)));
        if act_now {
            out.actions.push(Action::GridClick {
                pos: local,
                shift: modifiers.shift,
                toggle: modifiers.command,
                double: false,
            });
        }
        ui.ctx().data_mut(|d| d.insert_temp(press_handled_id, act_now));
    }
    let press_handled = ui.ctx().data(|d| d.get_temp::<bool>(press_handled_id)).unwrap_or(false);

    if resp.double_clicked()
        && let Some(pos) = press_origin.or_else(|| resp.interact_pointer_pos())
    {
        out.actions.push(Action::GridClick {
            pos: to_local(pos),
            shift: modifiers.shift,
            toggle: modifiers.command,
            double: true,
        });
    } else if resp.clicked()
        && !press_handled
        && let Some(pos) = press_origin.or_else(|| resp.interact_pointer_pos())
    {
        out.actions.push(Action::GridClick {
            pos: to_local(pos),
            shift: modifiers.shift,
            toggle: modifiers.command,
            double: false,
        });
    }

    let tile_drag_id = grid_id.with("active_tile_drag");
    let mut tile_drag = ui.ctx().data(|d| d.get_temp::<ActiveTileDrag>(tile_drag_id)).unwrap_or_default();
    let this_pane_id = st.rendering_pane_id.unwrap_or(st.extra.workspace_tree.focused_pane_id);

    // Anchor marquees and tile drags where the button went down, not where egui's 6 pt drag
    // threshold was crossed.
    if resp.drag_started()
        && let Some(pos) = press_origin.or_else(|| resp.interact_pointer_pos())
    {
        let local = to_local(pos);
        let hit = tile_hit_at(f, local);
        if hit.is_none() || modifiers.alt {
            // Start 120 Hz rubber-band marquee from empty gutter space or with ⌥ held.
            st.grid_marquee_origin = Some(pos);
            st.grid_marquee_pane_id = Some(this_pane_id);
            st.grid_marquee_origin_scroll = st.extra.grid_scroll_pts;
            st.grid_drag_keys.clear();
            st.grid_drag_paths.clear();
            tile_drag = ActiveTileDrag::default();
        } else if let Some((hit_idx, is_selected)) = hit {
            // Internal tile drag: do NOT hijack pointer immediately with external AppKit drag!
            // Populate `st.grid_drag_keys` & `st.grid_drag_paths` once past the 6 pt threshold
            // so Sidebar Album rows & Workspace drop zones can accept drops, and only fire Finder
            // `DragOut` at the outer window boundary when Option or Cmd is held.
            st.grid_marquee_origin = None;
            st.grid_marquee_pane_id = None;
            st.grid_marquee_origin_scroll = 0.0;
            st.grid_drag_keys.clear();
            st.grid_drag_paths.clear();
            tile_drag = ActiveTileDrag {
                started_on_tile: true,
                keys_populated: false,
                drag_out_emitted: false,
                hit_idx,
                is_selected,
                start_pos: pos,
                start_local: local,
            };
        }
    }

    let marquee_belongs_here = st.grid_marquee_pane_id.is_none_or(|pid| pid == this_pane_id);
    if marquee_belongs_here && let Some(origin) = st.grid_marquee_origin {
        let pointer_down = ui.ctx().input(|i| i.pointer.any_down());
        if let Some(cur_pos) = resp.interact_pointer_pos().or_else(|| ui.ctx().input(|i| i.pointer.latest_pos())) {
            let scroll_dy = st.extra.grid_scroll_pts - st.grid_marquee_origin_scroll;
            let visual_origin = Pos2::new(origin.x, origin.y - scroll_dy);
            let min_pt = Pos2::new(visual_origin.x.min(cur_pos.x), visual_origin.y.min(cur_pos.y));
            let max_pt = Pos2::new(visual_origin.x.max(cur_pos.x), visual_origin.y.max(cur_pos.y));
            let marquee_rect = Rect::from_min_max(min_pt, max_pt).intersect(rect);

            if marquee_rect.is_positive() {
                let painter = ui.painter().with_clip_rect(rect);
                painter.rect_filled(marquee_rect, CornerRadius::same(2), p.accent.gamma_multiply(0.20));
                painter.rect_stroke(marquee_rect, CornerRadius::same(2), Stroke::new(1.0, p.accent), StrokeKind::Inside);
            }

            let local_min = to_local(min_pt);
            let local_max = to_local(max_pt);
            out.actions.push(Action::GridMarqueeSelect {
                min: local_min,
                max: local_max,
                additive: modifiers.shift || modifiers.command,
            });

            // Smooth autoscroll within 24 pt of top/bottom edge: `(depth / 24)^2 * 1600 pt/s`
            const EDGE_ZONE: f32 = 24.0;
            let dt = ui.ctx().input(|i| i.stable_dt).clamp(1.0 / 240.0, 0.05);
            if cur_pos.y < rect.top() + EDGE_ZONE {
                let depth = (rect.top() + EDGE_ZONE - cur_pos.y).clamp(0.0, EDGE_ZONE);
                let speed = (depth / EDGE_ZONE).powi(2) * 1600.0;
                out.actions.push(Action::GridScroll { delta_y: speed * dt, zoom: false });
                ui.ctx().request_repaint();
            } else if cur_pos.y > rect.bottom() - EDGE_ZONE {
                let depth = (cur_pos.y - (rect.bottom() - EDGE_ZONE)).clamp(0.0, EDGE_ZONE);
                let speed = (depth / EDGE_ZONE).powi(2) * 1600.0;
                out.actions.push(Action::GridScroll { delta_y: -speed * dt, zoom: false });
                ui.ctx().request_repaint();
            }
        }
        if !pointer_down || resp.drag_stopped() {
            st.grid_marquee_origin = None;
            st.grid_marquee_pane_id = None;
            st.grid_marquee_origin_scroll = 0.0;
        }
    } else if tile_drag.started_on_tile {
        let pointer_down = ui.ctx().input(|i| i.pointer.any_down());
        if pointer_down {
            let win_rect = ui.ctx().content_rect();
            if let Some(ptr) = ui.ctx().input(|i| i.pointer.latest_pos().or_else(|| i.pointer.interact_pos())) {
                if !tile_drag.keys_populated && ptr.distance(tile_drag.start_pos) > 6.0 {
                    st.grid_drag_keys.clear();
                    st.grid_drag_paths.clear();
                    if !tile_drag.is_selected {
                        out.actions.push(Action::GridClick {
                            pos: tile_drag.start_local,
                            shift: false,
                            toggle: false,
                            double: false,
                        });
                        if let Some(it) = f.items.get(tile_drag.hit_idx) {
                            st.grid_drag_keys.push(it.key);
                            st.grid_drag_paths.push(it.path.clone());
                        }
                    } else if !f.selected_items.is_empty() {
                        for it in f.selected_items {
                            st.grid_drag_keys.push(it.key);
                            st.grid_drag_paths.push(it.path.clone());
                        }
                    } else if let Some(it) = f.items.get(tile_drag.hit_idx).or(f.selected_item) {
                        st.grid_drag_keys.push(it.key);
                        st.grid_drag_paths.push(it.path.clone());
                    }
                    tile_drag.keys_populated = true;
                }
                if tile_drag.keys_populated {
                    // Finder DragOut triggers only outside the outer window rect when Option or Cmd is held,
                    // leaving regular outside-window drags available for cross-window drop / tear-off.
                    // (The unified cursor drag ghost badge is painted once by `workspace_ui`.)
                    if !tile_drag.drag_out_emitted
                        && !win_rect.contains(ptr)
                        && (modifiers.alt || modifiers.command)
                        && !st.grid_drag_paths.is_empty()
                    {
                        out.actions.push(Action::DragOut(st.grid_drag_paths.clone()));
                        tile_drag.drag_out_emitted = true;
                    }
                }
            }
        } else {
            st.grid_drag_keys.clear();
            st.grid_drag_paths.clear();
            tile_drag = ActiveTileDrag::default();
        }
    } else if !st.grid_drag_keys.is_empty() && !ui.ctx().input(|i| i.pointer.any_down()) {
        st.grid_drag_keys.clear();
        st.grid_drag_paths.clear();
    }
    ui.ctx().data_mut(|d| d.insert_temp(tile_drag_id, tile_drag));

    // Right-click context menu targeting
    let ctx_pos_id = grid_id.with("ctx_local_pos");
    // Target the right-clicked tile as the button goes down, so the menu describes it.
    let secondary_pressed = ui.ctx().input(|i| i.pointer.secondary_pressed());
    if secondary_pressed
        && resp.hovered()
        && let Some(pos) = ui.ctx().input(|i| i.pointer.interact_pos())
    {
        let local = to_local(pos);
        ui.ctx().data_mut(|d| d.insert_temp(ctx_pos_id, local));
        if let Some((idx, is_selected)) = tile_hit_at(f, local)
            && !is_selected
        {
            out.actions.push(Action::GridSelectIndex(idx));
        }
    }
    let stored_ctx_pos: Option<[f32; 2]> = ui.ctx().data(|d| d.get_temp(ctx_pos_id));
    let new_album_modal_id = egui::Id::unique("grid-new-album-selection-modal");

    ctx_menu::context_menu(&resp, f.palette, |ui| {
        let target_item = stored_ctx_pos
            .and_then(|local| tile_hit_at(f, local).and_then(|(idx, _)| f.items.get(idx)))
            .or(f.selected_item);
        grid_context_menu(ui, st, f, target_item, stored_ctx_pos, new_album_modal_id, out);
    });

    new_album_with_selection_modal(ui.ctx(), new_album_modal_id, st, f, out);

    // Scroll wheel / trackpad scroll & pinch / Cmd+scroll zoom
    if resp.hovered() {
        let (scroll_y, zoom_delta, cmd_down) =
            ui.ctx().input(|i| (i.smooth_scroll_delta.y, i.zoom_delta(), i.modifiers.command));
        let pointer = ui.ctx().input(|i| i.pointer.hover_pos()).map(to_local);
        if (zoom_delta - 1.0).abs() > 0.001 {
            out.actions.push(Action::GridZoom { factor: zoom_delta, pos: pointer });
        } else if scroll_y.abs() > 0.1 {
            if cmd_down {
                out.actions.push(Action::GridZoom { factor: 1.0 + scroll_y * 0.005, pos: pointer });
            } else {
                out.actions.push(Action::GridScroll { delta_y: scroll_y, zoom: false });
            }
        }
    }

    // 2D keyboard navigation & culling shortcuts ONLY when this pane has focus, no modal/popup is open, and not typing
    if st.rendering_pane_focused
        && !st.has_open_modal()
        && !Popup::is_any_open(ui.ctx())
        && !ui.ctx().egui_wants_keyboard_input()
    {
        let cur_label = f.selected_item.and_then(|it| it.label.as_deref());
        let mut grid_bin_requested = false;
        ui.ctx().input_mut(|input| {
            let alt_only = egui::Modifiers { alt: true, ..Default::default() };
            if input.consume_key(alt_only, Key::ArrowUp) {
                out.actions.push(Action::NavigateDay(-1));
            }
            if input.consume_key(alt_only, Key::ArrowDown) {
                out.actions.push(Action::NavigateDay(1));
            }

            let cmd_only = egui::Modifiers { command: true, ..Default::default() };
            let cmd_shift = egui::Modifiers { command: true, shift: true, ..Default::default() };
            // `⌘-` / `⌘+` step the tile size (eased in the app).
            if input.consume_key(cmd_only, Key::Minus) {
                out.actions.push(Action::GridZoom { factor: 1.0 / GRID_ZOOM_STEP, pos: None });
            }
            if input.consume_key(cmd_only, Key::Equals)
                || input.consume_key(cmd_only, Key::Plus)
                || input.consume_key(cmd_shift, Key::Equals)
            {
                out.actions.push(Action::GridZoom { factor: GRID_ZOOM_STEP, pos: None });
            }
            for (k, idx) in [
                (Key::Num1, 0usize),
                (Key::Num2, 1),
                (Key::Num3, 2),
                (Key::Num4, 3),
                (Key::Num5, 4),
                (Key::Num6, 5),
                (Key::Num7, 6),
                (Key::Num8, 7),
                (Key::Num9, usize::MAX),
            ] {
                if input.consume_key(cmd_only, k) {
                    out.actions.push(Action::SelectTabByIndex(idx));
                }
            }

            // Two-stage deletion keyboard workflow ONLY when the Grid owns keyboard focus:
            // - Option+Cmd+Backspace (macOS) / Shift+Delete (Win/Linux): direct escalation to OS Trash confirmation.
            // - Shift+Cmd+Backspace or Option+Backspace inside Culled: instant Restore to Library.
            // - Cmd+Backspace (macOS) / Backspace or Delete (Win/Linux):
            //     * In Library: instant non-destructive Move to Culled (⌘Z undo, no blocking modal).
            //     * In Culled: escalate selected culled items to OS Trash confirmation sheet.
            if st.focus_area == KeyboardFocusArea::Grid {
                let opt_cmd = egui::Modifiers::COMMAND | egui::Modifiers::ALT;
                let shift_cmd = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
                let direct_trash = if f.mac {
                    input.consume_key(opt_cmd, Key::Backspace) || input.consume_key(opt_cmd, Key::Delete)
                } else {
                    input.consume_key(egui::Modifiers::SHIFT, Key::Delete)
                };
                let restore_culled = *f.scope == SidebarScope::Bin
                    && (input.consume_key(shift_cmd, Key::Backspace)
                        || input.consume_key(egui::Modifiers::ALT, Key::Backspace));
                if direct_trash {
                    if f.selected_count > 0 || !f.selected_items.is_empty() || f.selected_item.is_some() {
                        out.actions.push(Action::RequestConfirmTrashSelected);
                    }
                } else if restore_culled {
                    if f.selected_count > 0 || !f.selected_items.is_empty() || f.selected_item.is_some() {
                        out.actions.push(Action::ToggleBin);
                    }
                } else {
                    let remove_pressed = if f.mac {
                        input.consume_key(cmd_only, Key::Backspace)
                            || input.consume_key(cmd_only, Key::Delete)
                    } else {
                        input.consume_key(egui::Modifiers::NONE, Key::Backspace)
                            || input.consume_key(egui::Modifiers::NONE, Key::Delete)
                    };
                    if remove_pressed {
                        grid_bin_requested = true;
                    }
                }
            }

            let m = input.modifiers;
            if !m.alt && !m.ctrl {
                for (egui_k, grid_k) in [
                    (Key::ArrowLeft, GridKey::Left),
                    (Key::ArrowRight, GridKey::Right),
                    (Key::ArrowUp, GridKey::Up),
                    (Key::ArrowDown, GridKey::Down),
                    (Key::Home, GridKey::Home),
                    (Key::End, GridKey::End),
                    (Key::PageUp, GridKey::PageUp),
                    (Key::PageDown, GridKey::PageDown),
                ] {
                    if input.consume_key(m, egui_k) {
                        out.actions.push(Action::GridNav { key: grid_k, shift: m.shift, toggle: m.command });
                    }
                }
            }

            if !m.command && !m.ctrl && !m.alt && !m.shift {
                for (k, rating) in [
                    (Key::Num0, 0u8),
                    (Key::Num1, 1),
                    (Key::Num2, 2),
                    (Key::Num3, 3),
                    (Key::Num4, 4),
                    (Key::Num5, 5),
                ] {
                    if input.consume_key(egui::Modifiers::NONE, k) {
                        out.actions.push(Action::SetRating(rating));
                    }
                }
                if input.consume_key(egui::Modifiers::NONE, Key::U) {
                    out.actions.push(Action::SetRating(0));
                }
                for (k, label) in [
                    (Key::Num6, "red"),
                    (Key::Num7, "orange"),
                    (Key::Num8, "yellow"),
                    (Key::Num9, "green"),
                ] {
                    if input.consume_key(egui::Modifiers::NONE, k) {
                        let next = if cur_label.is_some_and(|l| l.eq_ignore_ascii_case(label)) {
                            None
                        } else {
                            Some(label.to_owned())
                        };
                        out.actions.push(Action::SetColorLabel(next));
                    }
                }
                if input.consume_key(egui::Modifiers::NONE, Key::X) {
                    out.actions.push(Action::ToggleReject);
                }
                if input.consume_key(egui::Modifiers::NONE, Key::Backslash) {
                    out.actions.push(Action::ToggleGridShowOriginal);
                }
            }
        });
        if grid_bin_requested {
            request_grid_bin_selected(st, f, out);
        }
    }
}

fn request_grid_bin_selected(_st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let selected_count = f
        .selected_count
        .max(f.selected_items.len())
        .max(usize::from(f.selected_item.is_some()));
    if selected_count == 0 {
        return;
    }
    let any_unbinned = if !f.selected_items.is_empty() {
        f.selected_items.iter().any(|it| !it.is_binned)
    } else if let Some(it) = f.selected_item {
        !it.is_binned
    } else {
        *f.scope != SidebarScope::Bin
    };
    if any_unbinned {
        // Stage 1: Instant, non-destructive Move to Culled (files stay untouched on disk,
        // reversible with ⌘Z + non-blocking toast). Zero modal friction.
        out.actions.push(Action::ToggleBin);
    } else {
        // Stage 2: Inside Culled, ⌘⌫ escalates cleanly to the honest OS Trash confirmation sheet.
        out.actions.push(Action::RequestConfirmTrashSelected);
    }
}

/// Contextual empty collection states for Culled and filtered/scoped views.
pub fn empty_collection_state(ui: &mut Ui, rect: Rect, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;
    ui.painter().rect_filled(rect, CornerRadius::ZERO, p.content);

    let is_bin = *f.scope == SidebarScope::Bin;
    let is_filtered_or_scoped = f.filter.has_active_filters() || *f.scope != SidebarScope::AllMedia;

    let box_rect = Rect::from_center_size(rect.center(), Vec2::new(rect.width().min(360.0) - 24.0, 180.0));
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(box_rect)
            .layout(Layout::top_down(Align::Center)),
        |ui| {
            ui.add_space(16.0);
            let icon = if is_bin {
                Icon::StagingTray
            } else if is_filtered_or_scoped {
                Icon::Filter
            } else {
                Icon::Grid
            };
            let (ic_rect, _) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
            icons::paint(ui.painter(), ic_rect, icon, p.tertiary);
            ui.add_space(10.0);

            if is_bin {
                ui.label(
                    RichText::new(f.tr.t("empty-bin-title"))
                        .font(FontId::new(15.5, semibold()))
                        .color(p.text),
                );
                ui.add_space(4.0);
                ui.label(RichText::new(f.tr.t("empty-bin-body")).size(12.5).color(p.secondary));
            } else if is_filtered_or_scoped {
                ui.label(
                    RichText::new(f.tr.t("empty-matches-title"))
                        .font(FontId::new(15.5, semibold()))
                        .color(p.text),
                );
                ui.add_space(4.0);
                ui.label(RichText::new(f.tr.t("empty-matches-body")).size(12.5).color(p.secondary));
                ui.add_space(14.0);
                let btn = egui::Button::new(
                    RichText::new(f.tr.t("empty-show-all"))
                        .font(FontId::new(12.5, semibold()))
                        .color(p.on_accent),
                )
                .fill(p.accent);
                if ui.add(btn).clicked() {
                    if f.filter.has_active_filters() {
                        let mut cleared = f.filter.clone();
                        cleared.clear_filters();
                        out.actions.push(Action::SetFilter(cleared));
                    }
                    if *f.scope != SidebarScope::AllMedia {
                        out.actions.push(Action::SetScope(SidebarScope::AllMedia));
                    }
                }
            } else {
                ui.label(
                    RichText::new(f.tr.count("status-items", 0))
                        .font(FontId::new(15.0, semibold()))
                        .color(p.secondary),
                );
            }
        },
    );
}

// ---- Tile overlays (Swift AssetCell parity + RAW+JPG, Copy Rails, Original) -----

