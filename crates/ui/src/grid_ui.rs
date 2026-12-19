//! Authentic macOS Mirume Grid Header Bar (6-tier responsive `GridToolbarLayout`),
//! Flat `.bar` Chrome (`GridHeaderBar`, `ScopeChipRow`, `ForeignSettingsNotice`,
//! `TeamClaimBar`), Flush Left-Edge `52 pt` `DateTimelineScroller`, Pixel-Exact
//! Grid Viewport Alignment, 120 Hz Rubber-Band Marquee Selection, Internal
//! Drag-to-Album & Boundary Finder Drag-Out, Swift `AssetCell` Overlays,
//! Contextual Empty States, and Full Swift Grid Context Menu.

use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Key, LayerId, Layout, Order, Popup,
    PopupCloseBehavior, Pos2, Rect, RichText, Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder, Vec2,
};
use mirume_core::{MediaKind, catalog};
use mirume_session::Item as SessionItem;

use crate::ctx_menu;
use crate::i18n::Language;
use crate::lucide::Lucide;
use crate::icons::{self, Icon};
use crate::state::{
    Action, ConfirmBinState, CopyRailRole, Frame, GridFilter, GridKey, KeyboardFocusArea, KindFilter, Output,
    RatingFilter, SidebarScope, SortMode, WindowUi,
};
use crate::theme::{self, ChromeTiming, Palette, color_label_rgb, semibold};
use crate::widgets;
use crate::workspace_ui;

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
// 1. 6-Tier Responsive GridToolbarLayout (Swift GridToolbarLayout.swift parity)
// ============================================================================

/// Exact 6-tier responsive breakpoints for `GridHeaderBar`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GridToolbarTier {
    /// `>= 760 pt`: full inline controls + item count.
    FullWithCount,
    /// `>= 650 pt`: full inline controls without item count.
    Full,
    /// `>= 500 pt`: search collapses to popover button; tile-size slider stays inline.
    CompactSearch,
    /// `>= 390 pt`: both tile-size slider and search collapse to popovers.
    CompactSizeAndSearch,
    /// `>= 290 pt`: Rating/Kind/Color/Tags collapse into one Filter popover.
    CollapsedFilters,
    /// `< 290 pt`: compact Filter & View popover + Search icon (safe down to 280 pt).
    Minimal,
}

/// Pure responsive layout descriptor for `GridHeaderBar`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridToolbarLayout {
    pub tier: GridToolbarTier,
    pub shows_item_count: bool,
    pub shows_inline_search: bool,
    pub shows_inline_thumbnail_size: bool,
    pub shows_separate_filter_menus: bool,
    pub shows_separate_sort_menu: bool,
    pub shows_separate_size_popover: bool,
}

impl GridToolbarLayout {
    pub const THRESHOLD_ITEM_COUNT: f32 = 760.0;
    pub const THRESHOLD_FULL: f32 = 650.0;
    pub const THRESHOLD_COMPACT_SEARCH: f32 = 500.0;
    pub const THRESHOLD_COMPACT_SIZE_AND_SEARCH: f32 = 390.0;
    pub const THRESHOLD_COLLAPSED_FILTERS: f32 = 290.0;

    pub fn resolve(available_width: f32) -> Self {
        let w = available_width.max(0.0);
        if w >= Self::THRESHOLD_ITEM_COUNT {
            Self {
                tier: GridToolbarTier::FullWithCount,
                shows_item_count: true,
                shows_inline_search: true,
                shows_inline_thumbnail_size: true,
                shows_separate_filter_menus: true,
                shows_separate_sort_menu: true,
                shows_separate_size_popover: false,
            }
        } else if w >= Self::THRESHOLD_FULL {
            Self {
                tier: GridToolbarTier::Full,
                shows_item_count: false,
                shows_inline_search: true,
                shows_inline_thumbnail_size: true,
                shows_separate_filter_menus: true,
                shows_separate_sort_menu: true,
                shows_separate_size_popover: false,
            }
        } else if w >= Self::THRESHOLD_COMPACT_SEARCH {
            Self {
                tier: GridToolbarTier::CompactSearch,
                shows_item_count: false,
                shows_inline_search: false,
                shows_inline_thumbnail_size: true,
                shows_separate_filter_menus: true,
                shows_separate_sort_menu: true,
                shows_separate_size_popover: false,
            }
        } else if w >= Self::THRESHOLD_COMPACT_SIZE_AND_SEARCH {
            Self {
                tier: GridToolbarTier::CompactSizeAndSearch,
                shows_item_count: false,
                shows_inline_search: false,
                shows_inline_thumbnail_size: false,
                shows_separate_filter_menus: true,
                shows_separate_sort_menu: true,
                shows_separate_size_popover: true,
            }
        } else if w >= Self::THRESHOLD_COLLAPSED_FILTERS {
            Self {
                tier: GridToolbarTier::CollapsedFilters,
                shows_item_count: false,
                shows_inline_search: false,
                shows_inline_thumbnail_size: false,
                shows_separate_filter_menus: false,
                shows_separate_sort_menu: true,
                shows_separate_size_popover: true,
            }
        } else {
            Self {
                tier: GridToolbarTier::Minimal,
                shows_item_count: false,
                shows_inline_search: false,
                shows_inline_thumbnail_size: false,
                shows_separate_filter_menus: false,
                shows_separate_sort_menu: false,
                shows_separate_size_popover: false,
            }
        }
    }

    pub fn resolve_with_insets(pane_width: f32, leading_inset: f32, trailing_inset: f32) -> Self {
        let usable = (pane_width - leading_inset.max(0.0) - trailing_inset.max(0.0)).max(0.0);
        Self::resolve(usable)
    }
}

/// Returns the width reserved for the Swift-style `DateTimelineScroller` (`52 pt`),
/// or `0.0` when hidden (non-date sort, fewer than 2 day bands, or narrow pane).
pub fn scrubber_inset(f: &Frame<'_>, width: f32) -> f32 {
    if f.filter.sort.groups_by_day() && f.day_bands.len() >= 2 && width > 260.0 {
        SCRUBBER_WIDTH
    } else {
        0.0
    }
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
    let want_chips = *f.scope != SidebarScope::AllMedia || has_multi_scopes || f.filter.has_active_filters();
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

    if st.confirm_empty_bin && top < area.max.y {
        let h = NOTICE_BAR_HEIGHT.min(area.max.y - top);
        let r = Rect::from_min_max(Pos2::new(area.min.x, top), Pos2::new(area.max.x, top + h));
        ui.scope_builder(UiBuilder::new().max_rect(r), |ui| {
            empty_bin_confirm_banner(ui, st, f, out);
        });
        top = r.max.y;
    }

    if ui.is_rect_visible(area) {
        ui.painter().hline(area.x_range(), top - 0.5, Stroke::new(1.0, p.hairline));
    }
    st.extra.grid_top_inset = (top - area.min.y).max(0.0);

    let below_rect = Rect::from_min_max(Pos2::new(area.min.x, top), area.max);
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

// ============================================================================
// 3. 6-Tier Responsive Flat `.bar` `GridHeaderBar`
// ============================================================================

/// 6-tier responsive 34 pt flat `.bar` `GridHeaderBar` (`GridHeaderBar.swift` parity).
pub fn header_bar(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    header_bar_with_insets(ui, 0.0, 0.0, st, f, out);
}

/// 6-tier responsive 34 pt flat `.bar` `GridHeaderBar` with explicit leading and
/// trailing chrome clearance insets (`GridHeaderBar.swift:129-139` parity).
/// Never emits a floating 3D `GlassCard`.
pub fn header_bar_with_insets(
    ui: &mut Ui,
    leading_inset: f32,
    trailing_inset: f32,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) {
    let p = f.palette;
    let width = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, GRID_HEADER_HEIGHT), Sense::hover());

    // Flat native `.bar` strip + crisp 1 pt bottom hairline.
    if ui.is_rect_visible(rect) {
        ui.painter().rect_filled(rect, CornerRadius::ZERO, p.bar);
        ui.painter().hline(rect.x_range(), rect.max.y - 0.5, Stroke::new(1.0, p.hairline));
    }

    // Empty space acts as a native macOS titlebar drag/zoom region, evaluated
    // AFTER interactive children so sliders, buttons, icons, and search never hijack.
    let drag_resp = ui.interact(rect, ui.make_persistent_id("grid-header-drag"), Sense::click_and_drag());
    let mut interactive_rects: Vec<Rect> = Vec::new();

    let mut next_filter = f.filter.clone();
    let pane_id = st.rendering_pane_id.unwrap_or(st.extra.workspace_tree.focused_pane_id);
    let show_drag_handle =
        !st.focus_mode && workspace_ui::pane_needs_drag_handle(&st.extra.workspace_tree, pane_id);
    let grip_reserve = if show_drag_handle { 24.0 } else { 0.0 };
    let lead = leading_inset.max(0.0);
    let trail = trailing_inset.max(0.0);
    let leading_pad = lead + 10.0;
    let trailing_pad = trail + 10.0;
    let inner = Rect::from_min_max(
        Pos2::new((rect.min.x + leading_pad).min(rect.max.x), rect.min.y),
        Pos2::new((rect.max.x - trailing_pad).max(rect.min.x), rect.max.y),
    );
    let layout = GridToolbarLayout::resolve_with_insets(rect.width(), lead + grip_reserve, trail);
    let lang = f.tr.language();

    let non_search_filters_active = next_filter.rating != RatingFilter::Any
        || next_filter.kind != KindFilter::All
        || !next_filter.labels.is_empty()
        || !next_filter.tags.is_empty()
        || next_filter.edited_only
        || next_filter.hide_rejected;

    ui.scope_builder(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.set_clip_rect(inner.intersect(ui.clip_rect()));
            ui.spacing_mut().item_spacing.x = 4.0;

            if show_drag_handle {
                let (grip_rect, grip_resp) = ui.allocate_exact_size(Vec2::new(20.0, 24.0), Sense::click_and_drag());
                interactive_rects.push(grip_rect);
                if ui.is_rect_visible(grip_rect) {
                    let hovered = grip_resp.hovered() || grip_resp.dragged();
                    if hovered {
                        ui.painter().rect_filled(grip_rect, CornerRadius::same(6), p.hover);
                    }
                    icons::paint(
                        ui.painter(),
                        Rect::from_center_size(grip_rect.center(), Vec2::splat(13.0)),
                        Icon::Grip,
                        if hovered { p.text } else { p.secondary },
                    );
                }
                let grip_resp = grip_resp
                    .on_hover_cursor(CursorIcon::Grab)
                    .on_hover_text(f.tr.t("pane-drag-handle-tooltip"));
                if grip_resp.dragged() {
                    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                }
                if grip_resp.drag_started()
                    && let Some((tab_id, tab_index, pane_tab_count, title)) =
                        workspace_ui::active_tab_info_for_pane(&st.extra.workspace_tree, pane_id)
                {
                    workspace_ui::begin_pane_drag(ui.ctx(), pane_id, tab_id, pane_tab_count, tab_index, title);
                }
            }

            if layout.shows_separate_filter_menus {
                // Separate Rating, Type, Color, Tags popovers (Tiers >= 390 pt)
                let rating_active = next_filter.rating != RatingFilter::Any || next_filter.hide_rejected;
                let rating_btn = header_icon_button(ui, p, Icon::StarFilled, rating_active, rating_active, &f.tr.t("filter-rating"));
                interactive_rects.push(rating_btn.rect);
                Popup::menu(&rating_btn)
                    .id(ui.make_persistent_id("grid-header-rating-popover"))
                    .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| {
                        ui.set_min_width(204.0);
                        render_rating_filter_controls(ui, p, f, &mut next_filter);
                    });

                let kind_active = next_filter.kind != KindFilter::All || next_filter.edited_only;
                let kind_btn = header_icon_button(ui, p, Icon::Camera, kind_active, kind_active, &f.tr.t("filter-type"));
                interactive_rects.push(kind_btn.rect);
                Popup::menu(&kind_btn)
                    .id(ui.make_persistent_id("grid-header-kind-popover"))
                    .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| {
                        ui.set_min_width(188.0);
                        render_kind_filter_controls(ui, p, f, &mut next_filter);
                    });

                let color_active = !next_filter.labels.is_empty();
                let color_btn = header_icon_button(ui, p, Icon::Palette, color_active, color_active, &f.tr.t("inspector-label"));
                interactive_rects.push(color_btn.rect);
                Popup::menu(&color_btn)
                    .id(ui.make_persistent_id("grid-header-color-popover"))
                    .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| {
                        ui.set_min_width(194.0);
                        render_color_filter_controls(ui, p, f, lang, &mut next_filter);
                    });

                let tags_active = !next_filter.tags.is_empty();
                let tags_btn = header_icon_button(ui, p, Icon::Filter, tags_active, tags_active, &f.tr.t("filter-tags"));
                interactive_rects.push(tags_btn.rect);
                Popup::menu(&tags_btn)
                    .id(ui.make_persistent_id("grid-header-tags-popover"))
                    .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| {
                        ui.set_min_width(196.0);
                        render_tags_filter_controls(ui, p, f, &mut next_filter);
                    });
            } else if layout.shows_separate_sort_menu {
                // Tier 5 (290..390 pt): combined Filter popover
                let filter_btn = header_icon_button(
                    ui,
                    p,
                    Icon::Filter,
                    non_search_filters_active,
                    non_search_filters_active,
                    &f.tr.t("filter-type"),
                );
                interactive_rects.push(filter_btn.rect);
                Popup::menu(&filter_btn)
                    .id(ui.make_persistent_id("grid-header-filter-popover"))
                    .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| {
                        ui.set_min_width(236.0);
                        render_combined_filter_popover(ui, p, f, lang, &mut next_filter, non_search_filters_active);
                    });
            } else {
                // Tier 6 (< 290 pt): ultra-compact Filter & View popover
                let any_active = non_search_filters_active || next_filter.sort != SortMode::DateOldest;
                let fv_btn = header_icon_button(ui, p, Icon::Filter, any_active, non_search_filters_active, "Filter & View");
                interactive_rects.push(fv_btn.rect);
                Popup::menu(&fv_btn)
                    .id(ui.make_persistent_id("grid-header-filter-view-popover"))
                    .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| {
                        ui.set_min_width(244.0);
                        render_combined_filter_popover(ui, p, f, lang, &mut next_filter, non_search_filters_active);
                        ui.separator();
                        popover_section_label(ui, p, &f.tr.t("filter-sort"));
                        render_sort_menu_rows(ui, p, f, &mut next_filter);
                        ui.separator();
                        popover_section_label(ui, p, "Tile Size");
                        let _ = render_tile_size_row(ui, p, f, out, 150.0);
                    });
            }

            if layout.shows_separate_sort_menu {
                let sort_active = next_filter.sort != SortMode::DateOldest;
                let sort_btn = header_icon_button(ui, p, Icon::Sort, sort_active, false, &f.tr.t("filter-sort"));
                interactive_rects.push(sort_btn.rect);
                Popup::menu(&sort_btn)
                    .id(ui.make_persistent_id("grid-header-sort-popover"))
                    .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| {
                        ui.set_min_width(152.0);
                        render_sort_menu_rows(ui, p, f, &mut next_filter);
                    });
            }

            // Right-aligned cluster: Search + Tile Size + optional item count
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;

                if layout.shows_inline_search {
                    let search_w = (inner.width() * 0.24).clamp(112.0, 176.0);
                    let req = st.search_focus_requested;
                    let (_, search_rect) =
                        header_search_field(
                            ui,
                            p,
                            &mut next_filter.search,
                            &f.tr.t("toolbar-search"),
                            search_w,
                            req,
                            &mut st.focus_area,
                        );
                    interactive_rects.push(search_rect);
                    if req {
                        st.search_focus_requested = false;
                    }
                } else {
                    let search_active = !next_filter.search.is_empty();
                    let search_btn = header_icon_button(ui, p, Icon::Search, search_active, search_active, &f.tr.t("toolbar-search"));
                    interactive_rects.push(search_btn.rect);
                    if st.search_focus_requested {
                        Popup::open_id(ui.ctx(), ui.make_persistent_id("grid-header-search-popover"));
                    }
                    Popup::menu(&search_btn)
                        .id(ui.make_persistent_id("grid-header-search-popover"))
                        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                        .show(|ui| {
                            let req = st.search_focus_requested;
                            let _ = header_search_field(
                                ui,
                                p,
                                &mut next_filter.search,
                                &f.tr.t("toolbar-search"),
                                180.0,
                                req,
                                &mut st.focus_area,
                            );
                            if req {
                                st.search_focus_requested = false;
                            }
                        });
                }
                st.search.clone_from(&next_filter.search);

                if layout.shows_inline_thumbnail_size {
                    let row_rect = render_tile_size_row(ui, p, f, out, 86.0);
                    interactive_rects.push(row_rect);
                } else if layout.shows_separate_size_popover {
                    let size_btn = header_icon_button(ui, p, Icon::Grid, false, false, &f.tr.t("toolbar-browse"));
                    interactive_rects.push(size_btn.rect);
                    Popup::menu(&size_btn)
                        .id(ui.make_persistent_id("grid-header-size-popover"))
                        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                        .show(|ui| {
                            ui.set_min_width(188.0);
                            let _ = render_tile_size_row(ui, p, f, out, 140.0);
                        });
                }

                if layout.shows_item_count {
                    ui.label(
                        RichText::new(f.tr.count("status-items", f.total_items))
                            .size(11.5)
                            .color(p.secondary),
                    );
                }
            });
        },
    );

    let press_origin = ui.ctx().input(|i| i.pointer.press_origin());
    let interact_pos = drag_resp.interact_pointer_pos();
    let other_pointer_active = ui.ctx().dragged_id().is_some_and(|id| id != drag_resp.id)
        || (ui.ctx().egui_is_using_pointer() && !drag_resp.dragged() && !drag_resp.is_pointer_button_down_on());
    let pointer_on_child = interactive_rects.iter().any(|r| {
        let expanded = r.expand(2.0);
        press_origin.is_some_and(|pt| expanded.contains(pt))
            || interact_pos.is_some_and(|pt| expanded.contains(pt))
    });
    if !pointer_on_child && !other_pointer_active && !Popup::is_any_open(ui.ctx()) {
        if drag_resp.drag_started() {
            out.actions.push(Action::StartWindowDrag);
        }
        if drag_resp.double_clicked() {
            out.actions.push(Action::ZoomWindow);
        }
    }

    if next_filter != *f.filter {
        out.actions.push(Action::SetFilter(next_filter));
    }
}

fn render_rating_filter_controls(ui: &mut Ui, p: &Palette, f: &Frame<'_>, next_filter: &mut GridFilter) {
    popover_section_label(ui, p, &f.tr.t("filter-rating"));
    if menu_check_row(ui, p, &f.tr.t("filter-rating-any"), next_filter.rating == RatingFilter::Any) {
        next_filter.rating = RatingFilter::Any;
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for n in 1u8..=5 {
            let active = next_filter.rating == RatingFilter::AtLeast(n);
            if compact_pill_toggle(ui, p, &format!("≥{n}★"), active) {
                next_filter.rating = if active { RatingFilter::Any } else { RatingFilter::AtLeast(n) };
            }
        }
    });
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let unrated = next_filter.rating == RatingFilter::Unrated;
        if compact_pill_toggle(ui, p, &f.tr.t("filter-rating-unrated"), unrated) {
            next_filter.rating = if unrated { RatingFilter::Any } else { RatingFilter::Unrated };
        }
        let rejected = next_filter.rating == RatingFilter::RejectedOnly;
        if compact_pill_toggle(ui, p, &f.tr.t("filter-rejected"), rejected) {
            next_filter.rating = if rejected { RatingFilter::Any } else { RatingFilter::RejectedOnly };
        }
    });
    if menu_check_row(ui, p, &f.tr.t("filter-hide-rejected"), next_filter.hide_rejected) {
        next_filter.hide_rejected = !next_filter.hide_rejected;
    }
}

fn render_kind_filter_controls(ui: &mut Ui, p: &Palette, f: &Frame<'_>, next_filter: &mut GridFilter) {
    popover_section_label(ui, p, &f.tr.t("filter-type"));
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
        for (choice, key) in [
            (KindFilter::All, "filter-type-all"),
            (KindFilter::PhotosOnly, "filter-type-photos"),
            (KindFilter::RawOnly, "filter-type-raw"),
            (KindFilter::VideosOnly, "filter-type-video"),
        ] {
            let active = next_filter.kind == choice;
            if compact_pill_toggle(ui, p, &f.tr.t(key), active) {
                next_filter.kind = choice;
            }
        }
    });
    if menu_check_row(ui, p, &f.tr.t("filter-edited-only"), next_filter.edited_only) {
        next_filter.edited_only = !next_filter.edited_only;
    }
}

fn render_color_filter_controls(
    ui: &mut Ui,
    p: &Palette,
    f: &Frame<'_>,
    lang: Language,
    next_filter: &mut GridFilter,
) {
    popover_section_label(ui, p, &f.tr.t("inspector-label"));
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for key in COLOR_LABEL_KEYS {
            let active = next_filter.labels.iter().any(|l| l.eq_ignore_ascii_case(key));
            if multi_color_dot(ui, p, key, display_color_label(key, lang), active) {
                next_filter.toggle_label(key);
            }
        }
    });
}

fn render_tags_filter_controls(ui: &mut Ui, p: &Palette, f: &Frame<'_>, next_filter: &mut GridFilter) {
    popover_section_label(ui, p, &f.tr.t("filter-tags"));
    if f.sidebar_data.tags.is_empty() && next_filter.tags.is_empty() {
        ui.label(RichText::new(f.tr.t("filter-none")).size(11.5).color(p.tertiary));
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt("grid-filter-tags-scroll")
        .max_height(132.0)
        .show(ui, |ui| {
            for (tag, count) in &f.sidebar_data.tags {
                let active = next_filter.tags.iter().any(|t| t.eq_ignore_ascii_case(tag));
                let row_text = format!("#{tag}  ({count})");
                if menu_check_row(ui, p, &row_text, active) {
                    next_filter.toggle_tag(tag);
                }
            }
        });
}

fn render_combined_filter_popover(
    ui: &mut Ui,
    p: &Palette,
    f: &Frame<'_>,
    lang: Language,
    next_filter: &mut GridFilter,
    non_search_filters_active: bool,
) {
    ui.spacing_mut().item_spacing.y = 4.0;
    render_rating_filter_controls(ui, p, f, next_filter);
    ui.separator();
    render_kind_filter_controls(ui, p, f, next_filter);
    ui.separator();
    render_color_filter_controls(ui, p, f, lang, next_filter);
    if !f.sidebar_data.tags.is_empty() || !next_filter.tags.is_empty() {
        ui.separator();
        render_tags_filter_controls(ui, p, f, next_filter);
    }
    if non_search_filters_active {
        ui.separator();
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.button(f.tr.t("filter-clear-all")).clicked() {
                let saved_search = next_filter.search.clone();
                next_filter.clear_filters();
                next_filter.search = saved_search;
            }
        });
    }
}

pub fn sort_mode_label(f: &Frame<'_>, mode: SortMode) -> String {
    match mode {
        SortMode::DateOldest => f.tr.t("filter-sort-oldest"),
        SortMode::DateNewest => f.tr.t("filter-sort-newest"),
        SortMode::Filename => f.tr.t("filter-sort-name"),
        SortMode::Size => {
            let raw = f.tr.t("filter-sort-size");
            if raw == "filter-sort-size" {
                match f.tr.language() {
                    Language::English => "Size".to_owned(),
                    Language::German => "Größe".to_owned(),
                }
            } else {
                raw
            }
        }
        SortMode::Rating => f.tr.t("filter-sort-rating"),
    }
}

fn render_sort_menu_rows(ui: &mut Ui, p: &Palette, f: &Frame<'_>, next_filter: &mut GridFilter) {
    for mode in [
        SortMode::DateOldest,
        SortMode::DateNewest,
        SortMode::Filename,
        SortMode::Size,
        SortMode::Rating,
    ] {
        let label = sort_mode_label(f, mode);
        if menu_check_row(ui, p, &label, next_filter.sort == mode) {
            next_filter.sort = mode;
            ui.close();
        }
    }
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

/// Tile-size factor of one `⌘+` / `⌘−` press.
const GRID_ZOOM_STEP: f32 = 1.2;

fn render_tile_size_row(ui: &mut Ui, p: &Palette, f: &Frame<'_>, out: &mut Output, slider_w: f32) -> Rect {
    let btn_w = 18.0;
    let gap = 4.0;
    let row_w = btn_w * 2.0 + gap * 2.0 + slider_w;
    let inner = ui.allocate_ui_with_layout(
        Vec2::new(row_w, 28.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = gap;
            let mut tile = f.grid_tile.clamp(64.0, 320.0);

            // Force strict LTR ordering so small grid sits on the left (`64`) and large grid on the right (`320`).
            let (sm_hit, sm_resp) = ui.allocate_exact_size(Vec2::new(btn_w, 28.0), Sense::click_and_drag());
            let sm_fg = if sm_resp.hovered() { p.text } else { p.secondary };
            icons::paint(
                ui.painter(),
                Rect::from_center_size(sm_hit.center(), Vec2::splat(11.0)),
                Icon::Grid,
                sm_fg,
            );
            if sm_resp.clicked() {
                let next = (tile - 24.0).clamp(64.0, 320.0);
                if (next - tile).abs() > 0.25 {
                    out.actions.push(Action::GridTileSize(next));
                    tile = next;
                }
            }

            if mini_tile_slider(ui, p, &mut tile, 64.0..=320.0, slider_w) {
                out.actions.push(Action::GridTileSize(tile));
            }

            let (lg_hit, lg_resp) = ui.allocate_exact_size(Vec2::new(btn_w, 28.0), Sense::click_and_drag());
            let lg_fg = if lg_resp.hovered() { p.text } else { p.secondary };
            icons::paint(
                ui.painter(),
                Rect::from_center_size(lg_hit.center(), Vec2::splat(14.0)),
                Icon::Grid,
                lg_fg,
            );
            if lg_resp.clicked() {
                let next = (tile + 24.0).clamp(64.0, 320.0);
                if (next - tile).abs() > 0.25 {
                    out.actions.push(Action::GridTileSize(next));
                }
            }
        },
    );
    inner.response.rect
}

// ============================================================================
// 4. Stacked Sub-Bars: ScopeChipRow, ForeignSettingsNotice, TeamClaimBar
// ============================================================================

/// Compact 26 pt active scope & filter chip row; hidden when viewing All Media
/// with no active filters.
pub fn scope_chip_row(ui: &mut Ui, f: &Frame<'_>, out: &mut Output) {
    scope_chip_row_inner(ui, None, f, out);
}

/// Compact 26 pt active scope & filter chip row rendering all active
/// `st.extra.multi_scopes` and resolving `ImmichAlbum(id)` to `ImmichAlbumUi.name`.
pub fn scope_chip_row_with_state(ui: &mut Ui, st: &WindowUi, f: &Frame<'_>, out: &mut Output) {
    scope_chip_row_inner(ui, Some(st), f, out);
}

fn collect_active_scopes(st: Option<&WindowUi>, f: &Frame<'_>) -> Vec<SidebarScope> {
    let mut scopes = Vec::new();
    if let Some(s) = st {
        for sc in &s.extra.multi_scopes {
            if *sc != SidebarScope::AllMedia && !scopes.contains(sc) {
                scopes.push(sc.clone());
            }
        }
    }
    if *f.scope != SidebarScope::AllMedia && !scopes.contains(f.scope) {
        scopes.insert(0, f.scope.clone());
    }
    scopes
}

fn scope_chip_row_inner(ui: &mut Ui, st: Option<&WindowUi>, f: &Frame<'_>, out: &mut Output) {
    let active_scopes = collect_active_scopes(st, f);
    let has_scope = !active_scopes.is_empty();
    let has_filter = f.filter.has_active_filters();
    if !has_scope && !has_filter {
        return;
    }

    let p = f.palette;
    let lang = f.tr.language();
    let width = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, SCOPE_CHIP_HEIGHT), Sense::hover());

    if ui.is_rect_visible(rect) {
        ui.painter().rect_filled(rect, CornerRadius::ZERO, p.bar);
        ui.painter().hline(rect.x_range(), rect.max.y - 0.5, Stroke::new(1.0, p.hairline));
    }

    let clear_label = f.tr.t("filter-clear-all");
    let clear_galley = ui.painter().layout_no_wrap(
        clear_label.clone(),
        FontId::new(11.5, FontFamily::Proportional),
        p.secondary,
    );
    let clear_w = clear_galley.size().x + 14.0;

    let inner = rect.shrink2(Vec2::new(10.0, 0.0));
    let clear_rect = Rect::from_min_max(
        Pos2::new((inner.right() - clear_w).max(inner.left()), inner.top()),
        inner.max,
    );
    let chips_rect = Rect::from_min_max(
        inner.min,
        Pos2::new((clear_rect.left() - 6.0).max(inner.left()), inner.bottom()),
    );

    let mut next_filter = f.filter.clone();
    let mut filter_changed = false;
    let multi_count = active_scopes.len();

    ui.scope_builder(UiBuilder::new().max_rect(chips_rect), |ui| {
        egui::ScrollArea::horizontal()
            .id_salt("scope-chip-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;

                    for sc in &active_scopes {
                        let scope_lbl = scope_label_for(sc, st, f);
                        if widgets::filter_chip(ui, p, &scope_lbl) {
                            if multi_count > 1 && st.is_some_and(|s| s.extra.multi_scopes.contains(sc)) {
                                out.actions.push(Action::ToggleMultiScope {
                                    scope: sc.clone(),
                                    range: false,
                                });
                            } else {
                                out.actions.push(Action::SetScope(SidebarScope::AllMedia));
                            }
                        }
                    }

                    match f.filter.rating {
                        RatingFilter::Any => {}
                        RatingFilter::AtLeast(n) => {
                            if widgets::filter_chip(ui, p, &format!("≥{n}★")) {
                                next_filter.rating = RatingFilter::Any;
                                filter_changed = true;
                            }
                        }
                        RatingFilter::Unrated => {
                            if widgets::filter_chip(ui, p, &f.tr.t("filter-rating-unrated")) {
                                next_filter.rating = RatingFilter::Any;
                                filter_changed = true;
                            }
                        }
                        RatingFilter::RejectedOnly => {
                            if widgets::filter_chip(ui, p, &f.tr.t("filter-rejected")) {
                                next_filter.rating = RatingFilter::Any;
                                filter_changed = true;
                            }
                        }
                    }

                    match f.filter.kind {
                        KindFilter::All => {}
                        KindFilter::PhotosOnly => {
                            if widgets::filter_chip(ui, p, &f.tr.t("filter-type-photos")) {
                                next_filter.kind = KindFilter::All;
                                filter_changed = true;
                            }
                        }
                        KindFilter::RawOnly => {
                            if widgets::filter_chip(ui, p, &f.tr.t("filter-type-raw")) {
                                next_filter.kind = KindFilter::All;
                                filter_changed = true;
                            }
                        }
                        KindFilter::VideosOnly => {
                            if widgets::filter_chip(ui, p, &f.tr.t("filter-type-video")) {
                                next_filter.kind = KindFilter::All;
                                filter_changed = true;
                            }
                        }
                    }

                    for lbl in &f.filter.labels {
                        let chip = format!("{}: {}", f.tr.t("filter-label"), display_color_label(lbl, lang));
                        if widgets::filter_chip(ui, p, &chip) {
                            next_filter.toggle_label(lbl);
                            filter_changed = true;
                        }
                    }

                    for tag in &f.filter.tags {
                        if widgets::filter_chip(ui, p, &format!("#{tag}")) {
                            next_filter.toggle_tag(tag);
                            filter_changed = true;
                        }
                    }

                    if f.filter.edited_only && widgets::filter_chip(ui, p, &f.tr.t("filter-edited-only")) {
                        next_filter.edited_only = false;
                        filter_changed = true;
                    }

                    if f.filter.hide_rejected && widgets::filter_chip(ui, p, &f.tr.t("filter-hide-rejected")) {
                        next_filter.hide_rejected = false;
                        filter_changed = true;
                    }

                    let trimmed = f.filter.search.trim();
                    if !trimmed.is_empty() && widgets::filter_chip(ui, p, &format!("“{trimmed}”")) {
                        next_filter.search.clear();
                        filter_changed = true;
                    }
                });
            });
    });

    if filter_changed {
        out.actions.push(Action::SetFilter(next_filter));
    }

    let clear_resp = ui.interact(clear_rect, ui.make_persistent_id("scope-clear-all"), Sense::click());
    if ui.is_rect_visible(clear_rect) {
        if clear_resp.hovered() {
            ui.painter()
                .rect_filled(clear_rect.shrink2(Vec2::new(2.0, 3.0)), CornerRadius::same(6), p.hover);
        }
        let fg = if clear_resp.hovered() { p.accent } else { p.secondary };
        ui.painter().text(
            clear_rect.center(),
            Align2::CENTER_CENTER,
            &clear_label,
            FontId::new(11.5, FontFamily::Proportional),
            fg,
        );
    }
    if clear_resp.clicked() {
        if has_scope {
            out.actions.push(Action::SetScope(SidebarScope::AllMedia));
        }
        if has_filter {
            let mut cleared = f.filter.clone();
            cleared.clear_filters();
            out.actions.push(Action::SetFilter(cleared));
        }
    }
}

/// Foreign XMP sidecar notice banner (`st.extra.foreign_xmp`):
/// *"Lightroom XMP sidecar detected"* with **Import Settings** & **Keep Mine**.
pub fn foreign_settings_notice(ui: &mut Ui, st: &WindowUi, f: &Frame<'_>, out: &mut Output) {
    let Some(banner) = st.extra.foreign_xmp.as_ref() else {
        return;
    };
    let p = f.palette;
    let app = if banner.source_app.trim().is_empty() { "Lightroom" } else { banner.source_app.as_str() };
    let title = format!("{app} XMP sidecar detected");
    crate::design::notice_bar(
        ui,
        p,
        NOTICE_BAR_HEIGHT,
        crate::design::SemanticTone::Warning,
        Icon::Sparkles,
        &title,
        None,
        |ui| {
            if crate::design::button(
                ui,
                p,
                "Keep Mine",
                crate::design::ButtonVariant::Secondary,
                crate::design::ButtonSize::Small,
            )
            .clicked()
            {
                out.actions.push(Action::ResolveForeignXmp {
                    item_key: banner.item_key,
                    import_theirs: false,
                });
            }
            if crate::design::button(
                ui,
                p,
                "Import Settings",
                crate::design::ButtonVariant::Primary,
                crate::design::ButtonSize::Small,
            )
            .clicked()
            {
                out.actions.push(Action::ResolveForeignXmp {
                    item_key: banner.item_key,
                    import_theirs: true,
                });
            }
        },
    );
}

/// Team claim bar (`st.extra.team_claim`): shows active team peers &
/// **Claim for Editing / Release Claim** button (`Action::TeamToggleClaim`).
pub fn team_claim_bar(ui: &mut Ui, st: &WindowUi, f: &Frame<'_>, out: &mut Output) {
    let Some(claim) = st.extra.team_claim.as_ref() else {
        return;
    };
    let p = f.palette;
    let tone = if claim.claimed_by_self {
        crate::design::SemanticTone::Accent
    } else if claim.claimed_by.is_some() {
        crate::design::SemanticTone::Warning
    } else {
        crate::design::SemanticTone::Neutral
    };
    let status = if claim.claimed_by_self {
        format!("Claimed by you ({})", claim.scope_label)
    } else if let Some(ref who) = claim.claimed_by {
        format!("Claimed by {who} ({})", claim.scope_label)
    } else {
        format!("Team scope: {}", claim.scope_label)
    };
    let detail = (!claim.active_peers.is_empty()).then(|| format!("· Active: {}", claim.active_peers.join(", ")));
    crate::design::notice_bar(
        ui,
        p,
        NOTICE_BAR_HEIGHT,
        tone,
        Icon::Person,
        &status,
        detail.as_deref(),
        |ui| {
            let btn_label = if claim.claimed_by_self { "Release Claim" } else { "Claim for Editing" };
            let variant = if claim.claimed_by_self {
                crate::design::ButtonVariant::Secondary
            } else {
                crate::design::ButtonVariant::Primary
            };
            if crate::design::button(ui, p, btn_label, variant, crate::design::ButtonSize::Small).clicked() {
                out.actions.push(Action::TeamToggleClaim);
            }
        },
    );
}

// ============================================================================
// 5. Flat Left-Edge `52 pt` `DateTimelineScroller` (`DateTimelineScroller.swift`)
// ============================================================================

/// Inline flat `.bar` notice shown in the Missing Files view so Relink stays 1 click away
/// without auto-popping the modal when selecting Missing Files in the sidebar.
fn missing_files_relink_banner(ui: &mut Ui, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;
    let title = format!("{} ({})", f.tr.t("sidebar-missing"), f.sidebar_data.missing_count);
    let locate_label = f.tr.t("ctx-locate-missing");
    crate::design::notice_bar(
        ui,
        p,
        NOTICE_BAR_HEIGHT,
        crate::design::SemanticTone::Warning,
        Icon::Warning,
        &title,
        None,
        |ui| {
            if crate::design::button(
                ui,
                p,
                &locate_label,
                crate::design::ButtonVariant::Primary,
                crate::design::ButtonSize::Small,
            )
            .clicked()
            {
                out.actions.push(Action::OpenRelinkSheet);
            }
        },
    );
}

/// Inline flat `.bar` confirmation banner for `"Empty Bin…"` (`st.confirm_empty_bin`).
fn empty_bin_confirm_banner(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;
    let cancel_label = f.tr.t("export-cancel");
    crate::design::notice_bar(
        ui,
        p,
        NOTICE_BAR_HEIGHT,
        crate::design::SemanticTone::Danger,
        Icon::Trash,
        "Permanently delete all items in the Bin?",
        None,
        |ui| {
            if crate::design::button(
                ui,
                p,
                "Empty Bin",
                crate::design::ButtonVariant::Destructive,
                crate::design::ButtonSize::Small,
            )
            .clicked()
            {
                st.confirm_empty_bin = false;
                out.actions.push(Action::EmptyBin);
            }
            if crate::design::button(
                ui,
                p,
                &cancel_label,
                crate::design::ButtonVariant::Secondary,
                crate::design::ButtonSize::Small,
            )
            .clicked()
            {
                st.confirm_empty_bin = false;
            }
        },
    );
}

/// Renders the `52 pt` left-edge flat `.bar` `DateTimelineScroller` (`DateTimelineScroller.swift` parity).
pub fn paint_date_timeline(ui: &mut Ui, scrubber_rect: Rect, f: &Frame<'_>, out: &mut Output) {
    paint_date_timeline_with_spans(ui, scrubber_rect, &[], false, f, out);
}

/// Renders the `52 pt` left-edge flat `.bar` `DateTimelineScroller` using exact laid-out
/// `day_spans` (`(day, start_frac, end_frac)`) when non-empty and falling back to
/// `f.day_bands` cumulative counts otherwise. Never emits a floating 3D `GlassCard`.
pub fn paint_date_timeline_with_spans(
    ui: &mut Ui,
    scrubber_rect: Rect,
    day_spans: &[(i32, f32, f32)],
    reduce_motion: bool,
    f: &Frame<'_>,
    out: &mut Output,
) {
    if scrubber_rect.width() < 8.0
        || scrubber_rect.height() < 24.0
        || (day_spans.is_empty() && f.day_bands.is_empty())
    {
        return;
    }

    let p = f.palette;
    let lang = f.tr.language();
    let resp = ui
        .interact(
            scrubber_rect,
            ui.make_persistent_id("date-timeline-scrubber"),
            Sense::click_and_drag(),
        )
        .on_hover_cursor(CursorIcon::Grab);
    if resp.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    }

    // Flat `.bar` / `p.panel` left track + crisp 1 pt right vertical hairline divider.
    if ui.is_rect_visible(scrubber_rect) {
        ui.painter().rect_filled(scrubber_rect, CornerRadius::ZERO, p.panel);
        ui.painter().vline(
            scrubber_rect.max.x - 0.5,
            scrubber_rect.y_range(),
            Stroke::new(1.0, p.hairline),
        );
    }

    let track_h = scrubber_rect.height().max(1.0);
    let vis = f.grid_visible_fraction.clamp(0.0, 1.0);
    let thumb_h = (vis * track_h).clamp(22.0, track_h);
    let travel = (track_h - thumb_h).max(0.0);

    let mut frac = f.grid_scroll_fraction.clamp(0.0, 1.0);
    // Scrub from the moment the button goes down (Swift `DragGesture(minimumDistance: 0)`),
    // not after egui's 6 pt drag threshold or on release.
    if resp.is_pointer_button_down_on()
        && let Some(pos) = resp.interact_pointer_pos().or_else(|| ui.ctx().input(|i| i.pointer.latest_pos()))
    {
        let ptr_frac = ((pos.y - scrubber_rect.top()) / track_h).clamp(0.0, 1.0);
        let next = if vis < 0.9999 {
            ((ptr_frac - vis * 0.5) / (1.0 - vis)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        frac = next;
        out.actions.push(Action::GridScrollFraction(next));
    }

    let painter = ui.painter().with_clip_rect(scrubber_rect);

    // Proportional day-density bands from `st.extra.day_spans` (or fallback `f.day_bands`).
    let even_fill = if p.dark { Color32::from_white_alpha(16) } else { Color32::from_black_alpha(13) };
    let odd_fill = if p.dark { Color32::from_white_alpha(7) } else { Color32::from_black_alpha(5) };

    let mut band_spans: Vec<(f32, f32, i32)> = Vec::new();
    let mut last_painted_y = f32::NEG_INFINITY;
    let mut band_parity = 0usize;
    if !day_spans.is_empty() {
        band_spans.reserve(day_spans.len());
        for &(day, s, e) in day_spans {
            let start_f = s.clamp(0.0, 1.0);
            let end_f = e.clamp(start_f, 1.0);
            let y0 = scrubber_rect.top() + start_f * track_h;
            let y1 = (scrubber_rect.top() + end_f * track_h).max(y0 + 1.0);
            // Coalesce sub-pixel bands on multi-year libraries so we never emit
            // thousands of overlapping 1 px rects per frame.
            if y1 - last_painted_y >= 1.5 {
                let draw_y0 = y0.max(last_painted_y);
                let fill = if band_parity.is_multiple_of(2) { even_fill } else { odd_fill };
                painter.rect_filled(
                    Rect::from_min_max(Pos2::new(scrubber_rect.left(), draw_y0), Pos2::new(scrubber_rect.right() - 1.0, y1)),
                    CornerRadius::ZERO,
                    fill,
                );
                last_painted_y = y1;
                band_parity += 1;
            }
            band_spans.push((start_f, end_f, day));
        }
    } else {
        let total_weight: f32 = f.day_bands.iter().map(|b| b.count.max(1) as f32).sum::<f32>().max(1.0);
        band_spans.reserve(f.day_bands.len());
        let mut acc = 0.0f32;
        for band in f.day_bands {
            let start_f = acc / total_weight;
            acc += band.count.max(1) as f32;
            let end_f = (acc / total_weight).min(1.0);
            let y0 = scrubber_rect.top() + start_f * track_h;
            let y1 = (scrubber_rect.top() + end_f * track_h).max(y0 + 1.0);
            if y1 - last_painted_y >= 1.5 {
                let draw_y0 = y0.max(last_painted_y);
                let fill = if band_parity.is_multiple_of(2) { even_fill } else { odd_fill };
                painter.rect_filled(
                    Rect::from_min_max(Pos2::new(scrubber_rect.left(), draw_y0), Pos2::new(scrubber_rect.right() - 1.0, y1)),
                    CornerRadius::ZERO,
                    fill,
                );
                last_painted_y = y1;
                band_parity += 1;
            }
            band_spans.push((start_f, end_f, band.day));
        }
    }

    // Horizontal month-turn rules + clean localized month & year labels (`p.secondary` / `p.muted`,
    // proper dark-mode AND light-mode contrast — never hardcoded white ink!).
    const MIN_LABEL_GAP: f32 = 30.0;
    const LABEL_INSET: f32 = 6.0;
    let mut prev_ym: Option<(i64, u32)> = None;
    let mut last_drawn_y: Option<f32> = None;
    let mut last_shown_year: Option<i64> = None;

    for &(start_f, _end_f, day) in &band_spans {
        let (year, month, _) = civil_from_days(day);
        if prev_ym == Some((year, month)) {
            continue;
        }
        prev_ym = Some((year, month));

        let y = scrubber_rect.top() + start_f * track_h;
        if last_drawn_y.is_some_and(|ly| y - ly < MIN_LABEL_GAP) {
            continue;
        }
        last_drawn_y = Some(y);

        painter.hline(
            (scrubber_rect.left() + LABEL_INSET)..=(scrubber_rect.right() - 2.0),
            y + 0.5,
            Stroke::new(1.0, p.muted.gamma_multiply(0.60)),
        );
        painter.text(
            Pos2::new(scrubber_rect.left() + LABEL_INSET, y + 2.0),
            Align2::LEFT_TOP,
            short_month(month, lang),
            FontId::new(10.0, semibold()),
            p.secondary,
        );
        if last_shown_year != Some(year) {
            last_shown_year = Some(year);
            painter.text(
                Pos2::new(scrubber_rect.left() + LABEL_INSET, y + 14.0),
                Align2::LEFT_TOP,
                year.to_string(),
                FontId::new(10.0, FontFamily::Proportional),
                p.muted,
            );
        }
    }

    // Active viewport-span thumb
    let thumb_y = scrubber_rect.top() + frac * travel;
    let thumb_rect = Rect::from_min_size(
        Pos2::new(scrubber_rect.left() + 2.0, thumb_y),
        Vec2::new((scrubber_rect.width() - 5.0).max(8.0), thumb_h),
    );
    let is_dragging = resp.dragged();
    let drag_t = theme::anim_bool(ui.ctx(), resp.id.with("drag"), is_dragging, 0.10, reduce_motion);
    painter.rect_filled(
        thumb_rect,
        CornerRadius::same(4),
        p.accent.gamma_multiply(0.20 + 0.10 * drag_t),
    );
    painter.rect_stroke(
        thumb_rect,
        CornerRadius::same(4),
        Stroke::new(1.5, p.accent.gamma_multiply(0.85)),
        StrokeKind::Inside,
    );

    // Hover date callout pill positioned just to the RIGHT of the 52 pt left track,
    // and HIDDEN while actively dragging (Swift `DateTimelineScroller.swift:80` parity).
    let pointer_down = ui.ctx().input(|i| i.pointer.any_down());
    let show_hover_callout = resp.hovered() && !is_dragging && !pointer_down;
    let pill_alpha = theme::anim_bool(
        ui.ctx(),
        resp.id.with("date_pill"),
        show_hover_callout,
        ChromeTiming::QUICK_FADE,
        reduce_motion,
    );
    let last_y_id = resp.id.with("date_pill_y");
    if let Some(pos) = resp.hover_pos() {
        ui.ctx().data_mut(|d| d.insert_temp(last_y_id, pos.y));
    }
    if pill_alpha > 0.01 {
        let pointer_y = resp
            .hover_pos()
            .map(|pos| pos.y)
            .or_else(|| ui.ctx().data(|d| d.get_temp::<f32>(last_y_id)))
            .unwrap_or_else(|| thumb_rect.center().y);
        let hover_frac = ((pointer_y - scrubber_rect.top()) / track_h).clamp(0.0, 1.0);
        let hovered_day = band_spans
            .iter()
            .find(|&&(s, e, _)| hover_frac >= s && hover_frac < e)
            .or_else(|| band_spans.iter().find(|&&(s, e, _)| hover_frac >= s && hover_frac <= e))
            .or_else(|| band_spans.last())
            .map(|&(_, _, d)| d);
        if let Some(day) = hovered_day {
            let (year, month, dom) = civil_from_days(day);
            let label = format!("{dom} {} {year}", short_month(month, lang));
            let fg_painter = ui
                .ctx()
                .layer_painter(LayerId::new(Order::Foreground, resp.id.with("hover_callout")));
            let galley = fg_painter.layout_no_wrap(
                label,
                FontId::new(11.0, semibold()),
                p.text.gamma_multiply(pill_alpha),
            );
            let pill_h = 24.0;
            let pill_w = (galley.size().x + 16.0).max(48.0);
            let py = (pointer_y - pill_h * 0.5)
                .clamp(scrubber_rect.top() + 2.0, (scrubber_rect.bottom() - pill_h - 2.0).max(scrubber_rect.top()));
            let pill_rect = Rect::from_min_size(Pos2::new(scrubber_rect.right() + 6.0, py), Vec2::new(pill_w, pill_h));
            fg_painter.rect_filled(
                pill_rect,
                CornerRadius::same(6),
                p.surface_elevated.gamma_multiply(pill_alpha),
            );
            fg_painter.rect_stroke(
                pill_rect,
                CornerRadius::same(6),
                Stroke::new(1.0, p.pill_stroke.gamma_multiply(pill_alpha)),
                StrokeKind::Inside,
            );
            fg_painter.galley(
                Pos2::new(
                    pill_rect.center().x - galley.size().x * 0.5,
                    pill_rect.center().y - galley.size().y * 0.5,
                ),
                galley,
                p.text.gamma_multiply(pill_alpha),
            );
        }
    }
}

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

            // Image removal / Move to Bin ONLY when the Grid itself owns keyboard focus:
            // - macOS: Cmd+Backspace (Finder convention; also accepts Cmd+Delete)
            // - Windows / Linux: Backspace or Delete
            if st.focus_area == KeyboardFocusArea::Grid {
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

fn request_grid_bin_selected(st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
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
    if !any_unbinned {
        // Restoring already-binned items is non-destructive.
        out.actions.push(Action::ToggleBin);
        return;
    }
    let single_name = if selected_count == 1 {
        f.selected_item
            .or_else(|| f.selected_items.first())
            .and_then(|it| it.path.file_name())
            .map(|n| n.to_string_lossy().into_owned())
    } else {
        None
    };
    st.confirm_bin_selected = Some(ConfirmBinState { count: selected_count, single_name });
}

/// Contextual empty collection states for Bin and filtered/scoped views.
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
                Icon::Trash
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

#[allow(clippy::too_many_arguments)]
fn paint_tile_overlay(
    ui: &Ui,
    p: &Palette,
    st: &WindowUi,
    all_items: &[SessionItem],
    item_idx: usize,
    cell: Rect,
    clipped_cell: Rect,
    item: &SessionItem,
    thumb_aspect: Option<f32>,
    selected: bool,
) {
    // 1. Filename caption cleanly BELOW the image, faded in across a size range
    //    (the image box shrinks by the same `caption_height`, so nothing pops).
    let caption_fade = caption_fade(cell.width());
    if caption_fade > 0.02 {
        let caption_strip = Rect::from_min_max(
            Pos2::new(cell.left() + 3.0, (cell.bottom() - 20.0).max(cell.top())),
            Pos2::new(cell.right() - 3.0, cell.bottom() - 2.0),
        );
        let clipped_cap = caption_strip.intersect(clipped_cell);
        if clipped_cap.width() >= 20.0 && clipped_cap.height() >= 8.0 {
            let filename = item
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if !filename.is_empty() {
                let painter = ui.painter().with_clip_rect(clipped_cap);
                let font = FontId::new(10.0, FontFamily::Proportional);
                let color = if item.is_rejected { p.tertiary } else { p.secondary };
                let color = color.gamma_multiply(caption_fade);
                let truncated = middle_truncate_to_width(&painter, &filename, &font, caption_strip.width());
                let galley = painter.layout_no_wrap(truncated, font, color);
                let tx = caption_strip.center().x - galley.size().x * 0.5;
                let ty = caption_strip.center().y - galley.size().y * 0.5;
                painter.galley(Pos2::new(tx, ty), galley, color);
            }
        }
    }

    // 2. Image-hugging badges matching `crates/grid/src/render.rs`'s exact geometry
    // (connected virtual-copy backdrop + 2.5 pt top accent rail are rendered directly by GPU `GridRenderer`).
    let img = fitted_image_rect(cell, item, thumb_aspect);
    let clipped_img = img.intersect(clipped_cell);
    if clipped_img.width() < 24.0 || clipped_img.height() < 24.0 {
        return;
    }
    let painter = ui.painter().with_clip_rect(clipped_img);

    if item.is_rejected {
        painter.rect_filled(img, CornerRadius::same(3), Color32::from_black_alpha(115));
    }

    let tile_hov_id = ui.make_persistent_id(("grid-tile-hov", item.key));
    let tile_hovered = ui.rect_contains_pointer(clipped_img);
    let tile_hov_t = theme::anim_bool(ui.ctx(), tile_hov_id, tile_hovered, TILE_HOVER_SECS, st.extra.reduce_motion);
    if tile_hov_t > 0.01 {
        // A soft lift: the photograph brightens a touch under the pointer.
        let lift = if p.dark { Color32::from_white_alpha((tile_hov_t * 16.0).round() as u8) } else { Color32::from_black_alpha((tile_hov_t * 9.0).round() as u8) };
        painter.rect_filled(img, CornerRadius::same(3), lift);
        let stroke_alpha = (tile_hov_t * if p.dark { 110.0 } else { 130.0 }).round().clamp(0.0, 255.0) as u8;
        let stroke_col = if p.dark {
            Color32::from_white_alpha(stroke_alpha)
        } else {
            Color32::from_black_alpha(stroke_alpha)
        };
        painter.rect_stroke(img, CornerRadius::same(3), Stroke::new(1.5, stroke_col), StrokeKind::Inside);
    }

    if img.width() < 46.0 || img.height() < 34.0 {
        return;
    }

    let badge_bg = Color32::from_black_alpha(152);
    let badge_h = 15.0;

    // Top-right `RAW+JPG` companion pill badge (shows `JPG` only on the selected tile when showing companion)
    let mut top_right_x = img.right() - 5.0;
    let is_raw_jpg_paired = st.extra.raw_jpg_paired_keys.contains(&item.key);
    if is_raw_jpg_paired {
        let lbl = if st.extra.showing_jpeg_companion && selected {
            "JPG"
        } else {
            "RAW+JPG"
        };
        let g = painter.layout_no_wrap(lbl.to_owned(), FontId::new(8.5, semibold()), Color32::WHITE);
        let bw = g.size().x + 8.0;
        let r = Rect::from_min_size(Pos2::new(top_right_x - bw, img.top() + 5.0), Vec2::new(bw, badge_h));
        painter.rect_filled(r, CornerRadius::same(3), badge_bg);
        painter.galley(Pos2::new(r.center().x - g.size().x * 0.5, r.center().y - g.size().y * 0.5), g, Color32::WHITE);
        top_right_x = r.left() - 4.0;
    }

    // Top-right Virtual-Copy group pill badge with dynamic 1-based position (1, 2, 3, …)
    if let Some(&role) = st.extra.copy_group_positions.get(&item.key)
        && role != CopyRailRole::Solo
    {
        let mut copy_num = 1usize;
        if role != CopyRailRole::Leading && item_idx < all_items.len() {
            let mut cursor = item_idx;
            while cursor > 0 {
                cursor -= 1;
                let prev_role = st.extra.copy_group_positions.get(&all_items[cursor].key).copied();
                match prev_role {
                    Some(CopyRailRole::Leading) => {
                        copy_num += 1;
                        break;
                    }
                    Some(CopyRailRole::Middle) => {
                        copy_num += 1;
                    }
                    _ => break,
                }
            }
        }
        let label = copy_num.to_string();
        let g = painter.layout_no_wrap(label, FontId::new(8.5, semibold()), Color32::WHITE);
        let bw = 11.0 + g.size().x + 6.0;
        let r = Rect::from_min_size(Pos2::new(top_right_x - bw, img.top() + 5.0), Vec2::new(bw, badge_h));
        painter.rect_filled(r, CornerRadius::same(3), p.accent.gamma_multiply(0.82));
        icons::paint(
            &painter,
            Rect::from_center_size(Pos2::new(r.left() + 7.0, r.center().y), Vec2::splat(9.0)),
            Icon::VirtualCopy,
            Color32::WHITE,
        );
        painter.galley(Pos2::new(r.left() + 13.0, r.center().y - g.size().y * 0.5), g, Color32::WHITE);
    }

    // Top-left badges: `\` original badge + `Offline` badge for unmounted volumes
    let mut top_left_x = img.left() + 5.0;
    if st.diagnostics.grid_show_original && item.has_edit {
        let g = painter.layout_no_wrap("ORIG".to_owned(), FontId::new(8.5, semibold()), Color32::WHITE);
        let bw = g.size().x + 8.0;
        let r = Rect::from_min_size(Pos2::new(top_left_x, img.top() + 5.0), Vec2::new(bw, badge_h));
        painter.rect_filled(r, CornerRadius::same(3), p.warning.gamma_multiply(0.88));
        painter.galley(Pos2::new(r.center().x - g.size().x * 0.5, r.center().y - g.size().y * 0.5), g, Color32::WHITE);
        top_left_x = r.right() + 4.0;
    }
    if item.root_key >= 0 && st.extra.offline_roots.contains(&item.root_key) {
        let g = painter.layout_no_wrap("Offline".to_owned(), FontId::new(8.5, semibold()), Color32::WHITE);
        let bw = g.size().x + 8.0;
        let r = Rect::from_min_size(Pos2::new(top_left_x, img.top() + 5.0), Vec2::new(bw, badge_h));
        painter.rect_filled(r, CornerRadius::same(3), p.warning.gamma_multiply(0.82));
        painter.galley(Pos2::new(r.center().x - g.size().x * 0.5, r.center().y - g.size().y * 0.5), g, Color32::WHITE);
    }

    let badge_bottom = img.bottom() - 5.0;
    let badge_top = badge_bottom - badge_h;

    // Bottom-right format badge (omit redundant `RAW` when top-right `RAW+JPG` / `JPG` companion pill is already shown)
    let mut format_left = img.right() - 5.0;
    if !is_raw_jpg_paired
        && let Some(fmt_label) = format_badge_label(item)
    {
        let galley = painter.layout_no_wrap(fmt_label, FontId::new(9.0, semibold()), Color32::WHITE);
        let bw = galley.size().x + 8.0;
        let badge_rect = Rect::from_min_size(Pos2::new(img.right() - 5.0 - bw, badge_top), Vec2::new(bw, badge_h));
        painter.rect_filled(badge_rect, CornerRadius::same(3), badge_bg);
        painter.galley(
            Pos2::new(
                badge_rect.center().x - galley.size().x * 0.5,
                badge_rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            Color32::WHITE,
        );
        format_left = badge_rect.left() - 4.0;
    }

    // Bottom-left user marks pill (color label dot, stars/reject, edited, note)
    let color_rgb = item.label.as_deref().and_then(color_label_rgb);
    let stars = item.rating.unwrap_or(0).min(5);
    let has_rating_mark = item.is_rejected || stars > 0;
    let has_any_mark = color_rgb.is_some() || has_rating_mark || item.has_edit || item.has_note;

    if has_any_mark {
        let star_galley = if !item.is_rejected && stars > 0 {
            Some(painter.layout_no_wrap(stars.to_string(), FontId::new(9.5, semibold()), Color32::WHITE))
        } else {
            None
        };

        let mut content_w = 0.0f32;
        let mut items_n = 0usize;
        let mut add_part = |w: f32| {
            if items_n > 0 {
                content_w += 4.0;
            }
            content_w += w;
            items_n += 1;
        };
        if color_rgb.is_some() {
            add_part(8.0);
        }
        if item.is_rejected {
            add_part(9.5);
        } else if let Some(ref g) = star_galley {
            add_part(9.5 + 2.0 + g.size().x);
        }
        if item.has_edit {
            add_part(9.5);
        }
        if item.has_note {
            add_part(9.0);
        }

        let pill_w = content_w + 8.0;
        let pill_left = img.left() + 5.0;
        if pill_left + pill_w <= format_left + 1.0 {
            let pill_rect = Rect::from_min_size(Pos2::new(pill_left, badge_top), Vec2::new(pill_w, badge_h));
            painter.rect_filled(pill_rect, CornerRadius::same(3), badge_bg);

            let cy = pill_rect.center().y;
            let mut x = pill_rect.left() + 4.0;
            let mut first = true;
            let mut advance = |x: &mut f32| {
                if !first {
                    *x += 4.0;
                }
                first = false;
            };

            if let Some(rgb) = color_rgb {
                advance(&mut x);
                let center = Pos2::new(x + 4.0, cy);
                painter.circle_filled(center, 3.8, rgb);
                painter.circle_stroke(center, 3.8, Stroke::new(0.6, Color32::from_white_alpha(150)));
                x += 8.0;
            }

            if item.is_rejected {
                advance(&mut x);
                icons::paint(
                    &painter,
                    Rect::from_center_size(Pos2::new(x + 4.75, cy), Vec2::splat(9.5)),
                    Icon::Reject,
                    p.danger,
                );
                x += 9.5;
            } else if let Some(g) = star_galley {
                advance(&mut x);
                icons::paint(
                    &painter,
                    Rect::from_center_size(Pos2::new(x + 4.75, cy), Vec2::splat(9.5)),
                    Icon::StarFilled,
                    p.star_gold,
                );
                x += 9.5 + 2.0;
                let gw = g.size().x;
                let gh = g.size().y;
                painter.galley(Pos2::new(x, cy - gh * 0.5), g, Color32::WHITE);
                x += gw;
            }

            if item.has_edit {
                advance(&mut x);
                icons::paint(
                    &painter,
                    Rect::from_center_size(Pos2::new(x + 4.75, cy), Vec2::splat(9.5)),
                    Icon::Sliders,
                    Color32::WHITE,
                );
                x += 9.5;
            }

            if item.has_note {
                advance(&mut x);
                let stroke = Stroke::new(1.05, Color32::WHITE);
                let cx = x + 4.5;
                painter.line_segment([Pos2::new(cx - 3.2, cy - 2.3), Pos2::new(cx + 3.2, cy - 2.3)], stroke);
                painter.line_segment([Pos2::new(cx - 3.2, cy), Pos2::new(cx + 3.2, cy)], stroke);
                painter.line_segment([Pos2::new(cx - 3.2, cy + 2.3), Pos2::new(cx + 1.2, cy + 2.3)], stroke);
            }
        }
    }
}

fn format_badge_label(item: &SessionItem) -> Option<String> {
    match item.kind {
        MediaKind::Raw => Some("RAW".to_owned()),
        MediaKind::Video => Some(match item.duration_seconds {
            Some(secs) if secs.is_finite() && secs >= 0.0 => format!("MOV {}", format_duration(secs)),
            _ => "VID".to_owned(),
        }),
        MediaKind::Image => {
            let ext = item
                .path
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_uppercase())
                .unwrap_or_default();
            let norm = match ext.as_str() {
                "JPEG" | "JPE" => "JPG",
                "TIFF" => "TIF",
                "HEIF" => "HEIC",
                "" => "IMG",
                other => other,
            };
            Some(norm.to_owned())
        }
        MediaKind::Sidecar => None,
    }
}

// ---- Rich Context Menu -----------------------------------------------------------

fn tile_hit_at(f: &Frame<'_>, local: [f32; 2]) -> Option<(usize, bool)> {
    for vt in f.visible_tiles {
        let r = Rect::from_min_size(Pos2::new(vt.rect[0], vt.rect[1]), Vec2::new(vt.rect[2], vt.rect[3]));
        if r.contains(Pos2::new(local[0], local[1])) {
            return Some((vt.index, vt.selected));
        }
    }
    None
}

fn grid_context_menu(
    ui: &mut Ui,
    st: &mut WindowUi,
    f: &Frame<'_>,
    target: Option<&SessionItem>,
    local_pos: Option<[f32; 2]>,
    new_album_modal_id: egui::Id,
    out: &mut Output,
) {
    let lang = f.tr.language();
    let cur_rating = target.and_then(|i| i.rating).unwrap_or(0);
    let cur_label = target.and_then(|i| i.label.as_deref());
    let in_bin_scope = *f.scope == SidebarScope::Bin;
    let is_binned = target.is_some_and(|i| i.is_binned) || in_bin_scope;

    if let Some(item) = target {
        if ctx_menu::item(ui, Lucide::Maximize2, f.tr.t("grid-open-full-view")).clicked() {
            out.actions.push(Action::Command(catalog::VIEW_OPEN_SELECTED, Vec::new()));
            ui.close();
        }
        if ctx_menu::item(ui, Lucide::AppWindowPlus, f.tr.t("sidebar-open-new-tab")).clicked() {
            out.actions.push(Action::OpenItemInNewTab(item.key));
            ui.close();
        }
        if ctx_menu::item(ui, Lucide::Columns2, f.tr.t("sidebar-open-split")).clicked() {
            out.actions.push(Action::OpenItemInSplit(item.key));
            ui.close();
        }
        if ctx_menu::item(ui, Lucide::AppWindowMac, f.tr.t("ctx-open-new-window")).clicked() {
            out.actions.push(Action::OpenItemInNewWindow(item.key));
            ui.close();
        }
        ctx_menu::separator(ui);
    }

    ctx_menu::submenu(ui, Lucide::Star, f.tr.t("ctx-rate"), |ui| {
        if ctx_menu::check(ui, f.tr.t("filter-none"), cur_rating == 0).clicked() {
            out.actions.push(Action::SetRating(0));
            ui.close();
        }
        for r in 1u8..=5 {
            let stars = "★".repeat(usize::from(r));
            if ctx_menu::check(ui, stars, cur_rating == r).clicked() {
                out.actions.push(Action::SetRating(r));
                ui.close();
            }
        }
    });

    ctx_menu::submenu(ui, Lucide::Palette, f.tr.t("ctx-label"), |ui| {
        if ctx_menu::check(ui, f.tr.t("filter-none"), cur_label.is_none()).clicked() {
            out.actions.push(Action::SetColorLabel(None));
            ui.close();
        }
        for key in COLOR_LABEL_KEYS {
            let selected = cur_label.is_some_and(|l| l.eq_ignore_ascii_case(key));
            let rgb = color_label_rgb(key).unwrap_or(f.palette.accent);
            if ctx_menu::swatch(ui, rgb, display_color_label(key, lang), selected).clicked() {
                out.actions.push(Action::SetColorLabel(Some(key.to_owned())));
                ui.close();
            }
        }
    });

    if ctx_menu::item(ui, Lucide::Ban, f.tr.t("ctx-reject")).clicked() {
        out.actions.push(Action::ToggleReject);
        ui.close();
    }

    if ctx_menu::item(ui, Lucide::StickyNote, f.tr.t("ctx-write-note")).clicked() {
        out.actions.push(Action::Command(catalog::ITEM_NOTE_POPOVER, Vec::new()));
        ui.close();
    }

    ctx_menu::separator(ui);

    ctx_menu::submenu(ui, Lucide::Images, f.tr.t("ctx-add-to-album"), |ui| {
        if f.sidebar_data.albums.is_empty() {
            ctx_menu::plain_enabled(ui, false, f.tr.t("filter-no-albums"));
        } else {
            for album in &f.sidebar_data.albums {
                if ctx_menu::plain(ui, &album.name).clicked() {
                    out.actions.push(Action::AddSelectedToAlbum(album.key));
                    ui.close();
                }
            }
        }
        ctx_menu::separator(ui);
        if ctx_menu::item(ui, Lucide::Plus, f.tr.t("ctx-new-album-selection")).clicked() {
            st.new_album_with_selection_open = true;
            ui.ctx().data_mut(|d| {
                d.insert_temp(
                    new_album_modal_id,
                    NewAlbumSelectionModal { open: true, name: String::new(), just_opened: true },
                );
            });
            ui.close();
        }
    });

    if let SidebarScope::Album(album_key) = f.scope
        && ctx_menu::item(ui, Lucide::ImageMinus, f.tr.t("ctx-remove-from-album")).clicked()
    {
        out.actions.push(Action::RemoveSelectedFromAlbum(*album_key));
        ui.close();
    }

    ctx_menu::separator(ui);

    if ctx_menu::item(ui, Lucide::CopyPlus, f.tr.t("ctx-create-copy")).clicked() {
        out.actions.push(Action::CreateVirtualCopy);
        ui.close();
    }
    if ctx_menu::item(ui, Lucide::ClipboardCopy, f.tr.t("inspector-copy-edits")).clicked() {
        out.actions.push(Action::CopyEdits);
        ui.close();
    }
    if ctx_menu::item_enabled(ui, f.has_copied_recipe, Lucide::ClipboardPaste, f.tr.t("ctx-paste-edits")).clicked() {
        out.actions.push(Action::Command(catalog::DEVELOP_PASTE_SELECTIVE, Vec::new()));
        ui.close();
    }
    if ctx_menu::item(ui, Lucide::Share, f.tr.t("ctx-export")).clicked() {
        out.actions.push(Action::OpenExportSheet);
        ui.close();
    }

    ctx_menu::separator(ui);

    if ctx_menu::item(ui, Lucide::Copy, f.tr.t("ctx-copy-media")).clicked() {
        out.actions.push(Action::CopyMediaToClipboard);
        ui.close();
    }
    if ctx_menu::item(ui, Lucide::Type, f.tr.t("cmd-edit-copy-filename")).clicked() {
        out.actions.push(Action::CopyFilenameToClipboard);
        ui.close();
    }
    if ctx_menu::item(ui, Lucide::Link, f.tr.t("cmd-edit-copy-path")).clicked() {
        out.actions.push(Action::CopyPathToClipboard);
        ui.close();
    }
    if ctx_menu::item(ui, Lucide::FolderSearch, f.tr.t("sidebar-reveal")).clicked() {
        if let Some(item) = target {
            out.actions.push(Action::Reveal(item.path.clone()));
        } else if let Some(pos) = local_pos {
            out.actions.push(Action::GridContextReveal { pos });
        }
        ui.close();
    }

    ctx_menu::separator(ui);

    if is_binned {
        if ctx_menu::item(ui, Lucide::Undo2, f.tr.t("ctx-put-back")).clicked() {
            out.actions.push(Action::ToggleBin);
            ui.close();
        }
        if ctx_menu::item(ui, Lucide::Trash, f.tr.t("ctx-move-to-trash")).clicked() {
            out.actions.push(Action::MoveSelectedToOsTrash);
            ui.close();
        }
        if in_bin_scope && ctx_menu::item(ui, Lucide::Trash, f.tr.t("ctx-empty-bin")).clicked() {
            st.confirm_empty_bin = true;
            ui.close();
        }
    } else if ctx_menu::item(ui, Lucide::Trash, f.tr.t("ctx-move-to-bin")).clicked() {
        out.actions.push(Action::ToggleBin);
        ui.close();
    }
}

fn new_album_with_selection_modal(
    ctx: &egui::Context,
    modal_id: egui::Id,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) {
    let Some(mut modal) = ctx.data(|d| d.get_temp::<NewAlbumSelectionModal>(modal_id)) else {
        st.new_album_with_selection_open = false;
        return;
    };
    if !modal.open {
        st.new_album_with_selection_open = false;
        return;
    }
    st.new_album_with_selection_open = true;

    let p = f.palette;
    let mut commit = false;
    let mut cancel = false;

    egui::Window::new(f.tr.t("ctx-new-album-selection"))
        .id(modal_id.with("window"))
        .collapsible(false)
        .resizable(false)
        .title_bar(false)
        .anchor(Align2::CENTER_CENTER, [0.0, -40.0])
        .fixed_size([300.0, 0.0])
        .show(ctx, |ui| {
            ui.add_space(4.0);
            ui.label(
                RichText::new(f.tr.t("ctx-new-album-selection"))
                    .font(FontId::new(14.0, semibold()))
                    .color(p.text),
            );
            ui.add_space(8.0);
            let edit_resp = ui.add(
                egui::TextEdit::singleline(&mut modal.name)
                    .id(modal_id.with("input"))
                    .hint_text(f.tr.t("sidebar-new-album"))
                    .desired_width(ui.available_width()),
            );
            if modal.just_opened {
                edit_resp.request_focus();
                modal.just_opened = false;
            }
            if (edit_resp.lost_focus() || edit_resp.has_focus()) && ui.input(|i| i.key_pressed(Key::Enter)) {
                commit = true;
            }
            ui.add_space(12.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let can_create = !modal.name.trim().is_empty();
                if ui
                    .add_enabled(can_create, egui::Button::new(f.tr.t("sidebar-new-album")))
                    .clicked()
                {
                    commit = true;
                }
                if ui.button(f.tr.t("export-cancel")).clicked() {
                    cancel = true;
                }
            });
            ui.add_space(2.0);
        });

    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
        cancel = true;
    }

    if commit && !modal.name.trim().is_empty() {
        out.actions.push(Action::NewAlbumWithSelected(modal.name.trim().to_owned()));
        st.new_album_with_selection_open = false;
        ctx.data_mut(|d| d.remove_temp::<NewAlbumSelectionModal>(modal_id));
    } else if cancel {
        st.new_album_with_selection_open = false;
        ctx.data_mut(|d| d.remove_temp::<NewAlbumSelectionModal>(modal_id));
    } else {
        ctx.data_mut(|d| d.insert_temp(modal_id, modal));
    }
}

// ---- Reusable header bar sub-controls --------------------------------------------

fn header_icon_button(
    ui: &mut Ui,
    p: &Palette,
    icon: Icon,
    active: bool,
    badge_dot: bool,
    tooltip: &str,
) -> egui::Response {
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(26.0, 24.0), Sense::click_and_drag());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let pressed = resp.is_pointer_button_down_on();
        let hov_t = ui.ctx().animate_bool_with_time(resp.id.with("hov"), hovered, 0.10);
        if pressed {
            let bg = if p.dark { Color32::from_white_alpha(24) } else { Color32::from_black_alpha(20) };
            ui.painter().rect_filled(rect, CornerRadius::same(6), bg);
        } else if hov_t > 0.01 {
            ui.painter().rect_filled(rect, CornerRadius::same(6), p.hover.gamma_multiply(hov_t));
        }
        let fg = if active {
            p.accent
        } else if hovered {
            p.text
        } else {
            p.secondary
        };
        let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(13.5));
        icons::paint(ui.painter(), icon_rect, icon, fg);
        if badge_dot {
            ui.painter()
                .circle_filled(Pos2::new(rect.right() - 4.5, rect.top() + 5.0), 2.5, p.accent);
        }
    }
    if !tooltip.is_empty() {
        resp = resp.on_hover_text(tooltip);
    }
    resp
}

fn popover_section_label(ui: &mut Ui, p: &Palette, text: &str) {
    ui.label(
        RichText::new(text)
            .font(FontId::new(11.0, semibold()))
            .color(p.secondary),
    );
}

fn compact_pill_toggle(ui: &mut Ui, p: &Palette, label: &str, active: bool) -> bool {
    let font = if active { FontId::new(11.5, semibold()) } else { FontId::new(11.5, FontFamily::Proportional) };
    let fg = if active { p.accent } else { p.secondary };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, fg);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(galley.size().x + 14.0, 21.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let bg = if active {
            p.accent.gamma_multiply(if p.dark { 0.24 } else { 0.16 })
        } else if resp.hovered() {
            p.hover
        } else if p.dark {
            Color32::from_white_alpha(14)
        } else {
            Color32::from_black_alpha(12)
        };
        ui.painter().rect_filled(rect, CornerRadius::same(10), bg);
        let text_color = if active {
            p.accent
        } else if resp.hovered() {
            p.text
        } else {
            p.secondary
        };
        ui.painter().galley(
            Pos2::new(rect.center().x - galley.size().x * 0.5, rect.center().y - galley.size().y * 0.5),
            galley,
            text_color,
        );
    }
    resp.clicked()
}

fn multi_color_dot(ui: &mut Ui, p: &Palette, key: &str, tooltip: &str, active: bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let fill = color_label_rgb(key).unwrap_or(p.accent);
        let r = if resp.hovered() { 7.0 } else { 6.3 };
        let center = rect.center();
        if active {
            ui.painter().circle_stroke(center, r + 2.2, Stroke::new(1.5, fill));
        } else if resp.hovered() {
            ui.painter().circle_stroke(center, r + 2.0, Stroke::new(1.0, p.pill_stroke));
        }
        ui.painter().circle_filled(center, r, fill);
        if active {
            icons::paint(ui.painter(), Rect::from_center_size(center, Vec2::splat(7.5)), Icon::Check, Color32::WHITE);
        }
    }
    resp.on_hover_text(tooltip).clicked()
}

fn menu_check_row(ui: &mut Ui, p: &Palette, label: &str, selected: bool) -> bool {
    let w = ui.available_width().max(120.0);
    let h = 22.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    if ui.is_rect_visible(rect) {
        if resp.hovered() {
            ui.painter().rect_filled(rect, CornerRadius::same(5), p.hover);
        }
        if selected {
            let ck = Rect::from_center_size(Pos2::new(rect.left() + 10.0, rect.center().y), Vec2::splat(10.0));
            icons::paint(ui.painter(), ck, Icon::Check, p.accent);
        }
        let font = if selected { FontId::new(12.0, semibold()) } else { FontId::new(12.0, FontFamily::Proportional) };
        let fg = if selected { p.text } else { p.text.gamma_multiply(0.92) };
        ui.painter()
            .text(Pos2::new(rect.left() + 22.0, rect.center().y), Align2::LEFT_CENTER, label, font, fg);
    }
    resp.clicked()
}

fn mini_tile_slider(
    ui: &mut Ui,
    p: &Palette,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    width: f32,
) -> bool {
    let min = *range.start();
    let max = *range.end();
    let span = (max - min).max(1e-6);

    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 28.0), Sense::click_and_drag());
    let thumb_r = 5.0;
    let left = rect.left() + thumb_r;
    let right = (rect.right() - thumb_r).max(left + 1.0);
    let track_w = (right - left).max(1.0);

    let mut changed = false;
    if (resp.dragged() || resp.clicked())
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let t = ((pos.x - left) / track_w).clamp(0.0, 1.0);
        let next = (min + t * span).clamp(min, max);
        if (next - *value).abs() > 0.25 {
            *value = next;
            changed = true;
        }
    }

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let cy = rect.center().y;
        let groove = Rect::from_min_max(Pos2::new(left, cy - 1.5), Pos2::new(right, cy + 1.5));
        painter.rect_filled(groove, CornerRadius::same(2), p.slider_track);

        let t = ((*value - min) / span).clamp(0.0, 1.0);
        let vx = left + t * track_w;
        if vx > left + 1.0 {
            let filled = Rect::from_min_max(Pos2::new(left, cy - 1.5), Pos2::new(vx, cy + 1.5));
            painter.rect_filled(filled, CornerRadius::same(2), p.accent.gamma_multiply(0.85));
        }

        let hover_t = ui
            .ctx()
            .animate_bool_with_time(resp.id.with("thumb"), resp.hovered() || resp.dragged(), 0.10);
        let r = thumb_r + 0.8 * hover_t;
        let center = Pos2::new(vx, cy);
        painter.circle_filled(
            Pos2::new(center.x, center.y + 0.8),
            r,
            Color32::from_black_alpha(if p.dark { 95 } else { 48 }),
        );
        let fill = if p.dark { Color32::from_rgb(0xf2, 0xf2, 0xf5) } else { Color32::WHITE };
        let stroke = if resp.dragged() {
            Stroke::new(1.2, p.accent)
        } else {
            Stroke::new(0.9, Color32::from_black_alpha(if p.dark { 115 } else { 60 }))
        };
        painter.circle_filled(center, r, fill);
        painter.circle_stroke(center, r, stroke);
    }

    changed
}

pub(crate) fn header_search_field(
    ui: &mut Ui,
    p: &Palette,
    text: &mut String,
    hint: &str,
    width: f32,
    request_focus: bool,
    focus_area: &mut KeyboardFocusArea,
) -> (bool, Rect) {
    let h = 23.0;
    let (rect, bg_resp) = ui.allocate_exact_size(Vec2::new(width, h), Sense::click_and_drag());
    let radius = CornerRadius::same(11);
    let fill = if p.dark { Color32::from_rgb(0x1c, 0x1c, 0x1f) } else { Color32::WHITE };

    let right_pad = if text.is_empty() { 8.0 } else { 20.0 };
    let input_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 24.0, rect.top() + 2.0),
        Pos2::new((rect.right() - right_pad).max(rect.left() + 30.0), rect.bottom() - 2.0),
    );

    let bg_idx = ui.painter().add(Shape::Noop);
    let stroke_idx = ui.painter().add(Shape::Noop);

    let edit_resp = {
        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(input_rect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        child.add(
            egui::TextEdit::singleline(text)
                .id_salt("grid-header-search")
                .frame(egui::Frame::NONE)
                .font(FontId::new(12.0, FontFamily::Proportional))
                .hint_text(RichText::new(hint).size(12.0).color(p.tertiary))
                .desired_width(input_rect.width()),
        )
    };

    if request_focus || bg_resp.clicked() {
        edit_resp.request_focus();
    }

    let focused = edit_resp.has_focus();
    let stroke = if focused {
        Stroke::new(1.25, p.accent.gamma_multiply(0.85))
    } else {
        Stroke::new(1.0, p.pill_stroke)
    };
    ui.painter().set(bg_idx, Shape::rect_filled(rect, radius, fill));
    ui.painter()
        .set(stroke_idx, Shape::rect_stroke(rect, radius, stroke, StrokeKind::Inside));

    let icon_rect = Rect::from_center_size(Pos2::new(rect.left() + 13.0, rect.center().y), Vec2::splat(11.5));
    icons::paint(ui.painter(), icon_rect, Icon::Search, if focused { p.accent } else { p.tertiary });

    let mut dismissed = false;
    // macOS search-field behaviour: Escape clears first, a second Escape (or
    // Return / ↓) hands keyboard focus back to the grid so arrows, 1–5 and
    // Space work again.
    let (esc, down, enter) = ui.input(|i| {
        (i.key_pressed(Key::Escape), i.key_pressed(Key::ArrowDown), i.key_pressed(Key::Enter))
    });
    if (focused || edit_resp.lost_focus()) && esc {
        if text.is_empty() {
            edit_resp.surrender_focus();
            *focus_area = KeyboardFocusArea::Grid;
        } else {
            text.clear();
            // egui drops focus on Escape; the first Escape only clears.
            edit_resp.request_focus();
        }
        dismissed = true;
    } else if (focused || edit_resp.lost_focus()) && (down || enter) {
        edit_resp.surrender_focus();
        *focus_area = KeyboardFocusArea::Grid;
    } else if edit_resp.clicked() || edit_resp.gained_focus() {
        *focus_area = KeyboardFocusArea::Grid;
    }

    if !text.is_empty() {
        let clear_rect = Rect::from_center_size(Pos2::new(rect.right() - 11.0, rect.center().y), Vec2::splat(16.0));
        let clear_resp = ui.interact(
            clear_rect,
            ui.make_persistent_id("grid-header-search-clear"),
            Sense::click_and_drag(),
        );
        if clear_resp.hovered() {
            ui.painter().circle_filled(clear_rect.center(), 6.5, p.hover);
        }
        icons::paint(
            ui.painter(),
            Rect::from_center_size(clear_rect.center(), Vec2::splat(8.5)),
            Icon::Close,
            if clear_resp.hovered() { p.text } else { p.secondary },
        );
        if clear_resp.clicked() {
            text.clear();
            dismissed = true;
        }
    }

    (dismissed, rect)
}

// ---- Geometry & Formatting helpers -----------------------------------------------

fn item_aspect(item: &SessionItem) -> f32 {
    match item.pixel_size {
        Some((w, h)) if w > 0 && h > 0 => {
            if matches!(item.orientation, Some(5..=8)) { h as f32 / w as f32 } else { w as f32 / h as f32 }
        }
        _ => 1.5,
    }
}

fn fitted_image_rect(cell: Rect, item: &SessionItem, thumb_aspect: Option<f32>) -> Rect {
    let aspect = thumb_aspect
        .filter(|a| a.is_finite() && *a > 0.05 && *a < 20.0)
        .unwrap_or_else(|| item_aspect(item));
    let tile_w = cell.width();
    let caption_h = CAPTION_STRIP * caption_fade(tile_w);
    let img_h_box = (cell.height() - caption_h).max(16.0);
    let (w, h) = if tile_w / img_h_box <= aspect {
        (tile_w, tile_w / aspect)
    } else {
        (img_h_box * aspect, img_h_box)
    };
    let x = cell.left() + (tile_w - w) * 0.5;
    let y = cell.top() + (img_h_box - h) * 0.5;
    Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, h))
}

pub fn scope_label_for(scope: &SidebarScope, st: Option<&WindowUi>, f: &Frame<'_>) -> String {
    match scope {
        SidebarScope::AllMedia => f.tr.t("sidebar-all-media"),
        SidebarScope::Root(key) => f
            .sidebar_data
            .roots
            .iter()
            .find(|r| r.key == *key)
            .map_or_else(|| f.tr.t("sidebar-sources"), |r| r.name.clone()),
        SidebarScope::Folder { rel_prefix, .. } => rel_prefix
            .rsplit('/')
            .find(|seg| !seg.is_empty())
            .unwrap_or(rel_prefix)
            .to_owned(),
        SidebarScope::Album(key) => f
            .sidebar_data
            .albums
            .iter()
            .find(|a| a.key == *key)
            .map_or_else(|| f.tr.t("sidebar-albums"), |a| a.name.clone()),
        SidebarScope::SmartAlbum(key) => f
            .sidebar_data
            .smart_albums
            .iter()
            .find(|a| a.key == *key)
            .map_or_else(|| f.tr.t("sidebar-albums"), |a| a.name.clone()),
        SidebarScope::Camera(model) => model.clone(),
        SidebarScope::UnknownCamera => f.tr.t("sidebar-unknown-camera"),
        SidebarScope::MissingFiles => f.tr.t("sidebar-missing"),
        SidebarScope::Bin => f.tr.t("sidebar-bin"),
        SidebarScope::CameraCard(p) => p
            .file_name()
            .map_or_else(|| "Card".to_owned(), |n| n.to_string_lossy().into_owned()),
        SidebarScope::ImmichAll => "Immich".to_owned(),
        SidebarScope::ImmichAlbum(id) => st
            .and_then(|s| s.extra.immich_albums.iter().find(|a| a.id == *id))
            .map_or_else(|| id.clone(), |a| a.name.clone()),
        SidebarScope::ImmichBin => "Immich Bin".to_owned(),
    }
}

pub fn display_color_label(raw: &str, lang: Language) -> &str {
    match (raw.to_ascii_lowercase().as_str(), lang) {
        ("red", Language::German) => "Rot",
        ("orange", Language::German) => "Orange",
        ("yellow", Language::German) => "Gelb",
        ("green", Language::German) => "Grün",
        ("blue", Language::German) => "Blau",
        ("purple", Language::German) => "Lila",
        ("pink", Language::German) => "Rosa",
        ("red", Language::English) => "Red",
        ("orange", Language::English) => "Orange",
        ("yellow", Language::English) => "Yellow",
        ("green", Language::English) => "Green",
        ("blue", Language::English) => "Blue",
        ("purple", Language::English) => "Purple",
        ("pink", Language::English) => "Pink",
        _ => raw,
    }
}

fn civil_from_days(days: i32) -> (i64, u32, u32) {
    let z = i64::from(days) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

fn short_month(month: u32, lang: Language) -> &'static str {
    const EN: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    const DE: [&str; 12] = ["Jan", "Feb", "Mär", "Apr", "Mai", "Jun", "Jul", "Aug", "Sep", "Okt", "Nov", "Dez"];
    let idx = month.saturating_sub(1).min(11) as usize;
    match lang {
        Language::English => EN[idx],
        Language::German => DE[idx],
    }
}

fn full_month(month: u32, lang: Language) -> &'static str {
    const EN: [&str; 12] = [
        "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November",
        "December",
    ];
    const DE: [&str; 12] = [
        "Januar", "Februar", "März", "April", "Mai", "Juni", "Juli", "August", "September", "Oktober", "November",
        "Dezember",
    ];
    let idx = month.saturating_sub(1).min(11) as usize;
    match lang {
        Language::English => EN[idx],
        Language::German => DE[idx],
    }
}

fn weekday_name(days: i32, lang: Language) -> &'static str {
    const EN: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    const DE: [&str; 7] = ["Sonntag", "Montag", "Dienstag", "Mittwoch", "Donnerstag", "Freitag", "Samstag"];
    let idx = (i64::from(days) + 4).rem_euclid(7) as usize;
    match lang {
        Language::English => EN[idx],
        Language::German => DE[idx],
    }
}

pub(crate) fn format_day_localized(days: i32, lang: Language) -> String {
    let (y, m, d) = civil_from_days(days);
    let wd = weekday_name(days, lang);
    let mo = full_month(m, lang);
    match lang {
        Language::English => format!("{wd}, {mo} {d}, {y}"),
        Language::German => format!("{wd}, {d}. {mo} {y}"),
    }
}

#[cfg(test)]
pub(crate) fn format_day(days: i32) -> String {
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

pub(crate) fn format_duration(secs: f64) -> String {
    let total = secs.max(0.0).round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

#[derive(Clone, Default)]
struct MiddleTruncateCache {
    map: std::collections::HashMap<(u16, u16, String), String>,
}

fn middle_truncate_to_width(painter: &egui::Painter, text: &str, font: &FontId, max_width: f32) -> String {
    let w_bucket = (max_width.max(0.0).round() as u32).min(u16::MAX as u32) as u16;
    let font_bucket = ((font.size * 10.0).round() as u32).min(u16::MAX as u32) as u16;
    let cache_id = egui::Id::unique("grid-middle-truncate-cache");
    let key = (w_bucket, font_bucket, text.to_owned());

    let cached = painter.ctx().data(|d| {
        d.get_temp::<std::sync::Arc<std::sync::Mutex<MiddleTruncateCache>>>(cache_id)
            .and_then(|c| c.lock().ok().and_then(|g| g.map.get(&key).cloned()))
    });
    if let Some(hit) = cached {
        return hit;
    }

    let computed = if painter.layout_no_wrap(text.to_owned(), font.clone(), Color32::WHITE).size().x <= max_width {
        text.to_owned()
    } else {
        let chars: Vec<char> = text.chars().collect();
        if chars.len() <= 3 {
            text.to_owned()
        } else {
            let mut lo = 1usize;
            let mut hi = chars.len() - 1;
            let mut best = "…".to_owned();
            while lo <= hi {
                let mid = (lo + hi) / 2;
                let head = mid.div_ceil(2);
                let tail = mid / 2;
                let mut candidate = String::with_capacity(mid + 3);
                for &c in &chars[..head] {
                    candidate.push(c);
                }
                candidate.push('…');
                if tail > 0 {
                    for &c in &chars[chars.len() - tail..] {
                        candidate.push(c);
                    }
                }
                let w = painter.layout_no_wrap(candidate.clone(), font.clone(), Color32::WHITE).size().x;
                if w <= max_width {
                    best = candidate;
                    lo = mid + 1;
                } else if mid == 1 {
                    break;
                } else {
                    hi = mid - 1;
                }
            }
            best
        }
    };

    painter.ctx().data_mut(|d| {
        let cache = d
            .get_temp_mut_or_insert_with(cache_id, || {
                std::sync::Arc::new(std::sync::Mutex::new(MiddleTruncateCache::default()))
            })
            .clone();
        if let Ok(mut g) = cache.lock() {
            if g.map.len() > 4096 {
                g.map.clear();
            }
            g.map.insert(key, computed.clone());
        }
    });
    computed
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;

    use super::*;
    use crate::i18n::{Language, Tr};
    use crate::state::{
        AlbumEntry, CompareChoice, DayBand, GridHeader, RootEntry, Settings, SidebarData, SurroundBg, VisibleTile,
    };
    use crate::theme::SystemLook;

    fn sample_items() -> Vec<SessionItem> {
        vec![
            SessionItem {
                key: 1,
                root_key: 1,
                path: PathBuf::from("/Photos/DSC_0042_Kyoto_Night.RAF"),
                rel_path: "DSC_0042_Kyoto_Night.RAF".into(),
                kind: MediaKind::Raw,
                size: 42_000_000,
                modified: None,
                modified_secs: None,
                pixel_size: Some((7728, 5152)),
                orientation: Some(1),
                rating: Some(4),
                is_rejected: false,
                label: Some("red".into()),
                camera_make: Some("FUJIFILM".into()),
                camera_model: Some("X-T5".into()),
                has_edit: true,
                has_note: true,
                is_binned: false,
                duration_seconds: None,
            },
            SessionItem {
                key: 2,
                root_key: 1,
                path: PathBuf::from("/Photos/CLIP_0019.MOV"),
                rel_path: "CLIP_0019.MOV".into(),
                kind: MediaKind::Video,
                size: 120_000_000,
                modified: None,
                modified_secs: None,
                pixel_size: Some((3840, 2160)),
                orientation: None,
                rating: None,
                is_rejected: true,
                label: Some("blue".into()),
                camera_make: None,
                camera_model: None,
                has_edit: false,
                has_note: false,
                is_binned: false,
                duration_seconds: Some(12.4),
            },
        ]
    }

    #[test]
    fn format_helpers_cover_days_localized_dates_and_durations() {
        assert_eq!(format_day(0), "1970-01-01");
        assert_eq!(format_day(20_434), "2025-12-12");
        assert_eq!(format_day_localized(20_370, Language::English), "Thursday, October 9, 2025");
        assert_eq!(format_day_localized(20_370, Language::German), "Donnerstag, 9. Oktober 2025");
        assert_eq!(format_duration(12.2), "0:12");
        assert_eq!(format_duration(75.0), "1:15");
        assert_eq!(format_duration(3661.0), "1:01:01");
    }

    #[test]
    fn grid_header_chips_timeline_overlay_and_empty_states_render_cleanly() {
        let tr = Tr::new(Language::English);
        let items = sample_items();
        let data = SidebarData {
            all_count: 120,
            binned_count: 2,
            missing_count: 1,
            roots: vec![RootEntry {
                key: 1,
                name: "Photos".into(),
                path: PathBuf::from("/Photos"),
                count: 120,
                folders: Vec::new(),
                partial: false,
            }],
            album_groups: Vec::new(),
            albums: vec![AlbumEntry { key: 5, name: "Selects".into(), parent_key: None, count: 14 }],
            smart_albums: Vec::new(),
            cameras: vec![("X-T5".into(), 120)],
            unknown_camera_count: 0,
            tags: vec![("night".into(), 9)],
        };
        let scope = SidebarScope::Album(5);
        let filter = crate::state::GridFilter {
            rating: RatingFilter::AtLeast(3),
            kind: KindFilter::RawOnly,
            labels: vec!["red".into(), "blue".into()],
            tags: vec!["night".into()],
            edited_only: true,
            hide_rejected: true,
            sort: SortMode::DateNewest,
            search: "kyoto".into(),
        };
        let headers = [GridHeader { day: 20_370, count: 7, rect: [0.0, 0.0, 900.0, 26.0] }];
        let bands = [
            DayBand { day: 20_370, count: 7 },
            DayBand { day: 20_400, count: 14 },
            DayBand { day: 20_434, count: 9 },
        ];
        let tiles = [
            VisibleTile { index: 0, rect: [10.0, 32.0, 160.0, 160.0], selected: true, aspect: None },
            VisibleTile { index: 1, rect: [180.0, 32.0, 160.0, 160.0], selected: false, aspect: Some(2.0 / 3.0) },
        ];
        let thumbs = HashMap::new();
        let thumb_sizes = HashMap::new();

        for dark in [true, false] {
            let palette = Palette::new(SystemLook { dark, accent: None });
            let ctx = egui::Context::default();
            crate::theme::apply(&ctx, &palette);
            let mut st = WindowUi::default();

            let frame = Frame {
                tr: &tr,
                palette: &palette,
                roots: &[],
                sidebar_data: &data,
                scope: &scope,
                filter: &filter,
                tabs: &[],
                items: &items,
                total_items: 120,
                selected_index: Some(0),
                selected_count: 2,
                selected_total_bytes: 162_000_000,
                selected_items: &items,
                selected_item: items.first(),
                selected_exif: None,
                selected_note: None,
                selected_tags: &[],
                selected_snapshots: &[],
                selected_copies: &[],
                active_copy_id: None,
                styles: &[],
                has_copied_recipe: true,
                history_entries: &[],
                history_cursor: 0,
                viewing: false,
                split_active: false,
                last_scan: None,
                progress: None,
                grid_headers: &headers,
                visible_tiles: &tiles,
                day_bands: &bands,
                grid_visible_fraction: 0.35,
                grid_tile: 160.0,
                grid_scroll_fraction: 0.35,
                grid_date_range: Some((20_370, 20_434)),
                filmstrip_thumbs: &thumbs,
                filmstrip_thumb_sizes: &thumb_sizes,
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
                headroom: None,
                fps: Some(120.0),
                cache_bytes: 0,
                team_status: None,
                updates_available: false,
                app_version: "0.1.0",
                settings: Settings::default(),
            };

            assert_eq!(scrubber_inset(&frame, 900.0), SCRUBBER_WIDTH);
            assert_eq!(scrubber_inset(&frame, 200.0), 0.0);

            let mut out = Output::default();
            let mut full = ctx.run_ui(egui::RawInput::default(), |ui| {
                header_bar(ui, &mut st, &frame, &mut out);
                scope_chip_row(ui, &frame, &mut out);
                let scrub = Rect::from_min_size(Pos2::new(0.0, 60.0), Vec2::new(SCRUBBER_WIDTH, 500.0));
                paint_date_timeline(ui, scrub, &frame, &mut out);
                let rect = Rect::from_min_size(Pos2::new(SCRUBBER_WIDTH, 60.0), Vec2::new(848.0, 500.0));
                grid_overlay(ui, rect, &frame, &mut out);
                empty_collection_state(ui, rect, &frame, &mut out);
            });
            full.textures_delta.clear();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn make_test_frame<'a>(
        tr: &'a Tr,
        palette: &'a Palette,
        data: &'a SidebarData,
        scope: &'a SidebarScope,
        filter: &'a GridFilter,
        items: &'a [SessionItem],
        tiles: &'a [VisibleTile],
        thumbs: &'a HashMap<i64, egui::TextureId>,
        thumb_sizes: &'a HashMap<i64, [u32; 2]>,
    ) -> Frame<'a> {
        Frame {
            tr,
            palette,
            roots: &[],
            sidebar_data: data,
            scope,
            filter,
            tabs: &[],
            items,
            total_items: items.len(),
            selected_index: items.first().map(|_| 0),
            selected_count: usize::from(!items.is_empty()),
            selected_total_bytes: items.first().map_or(0, |i| i.size),
            selected_items: items.get(..1).unwrap_or(&[]),
            selected_item: items.first(),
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
            visible_tiles: tiles,
            day_bands: &[],
            grid_visible_fraction: 1.0,
            grid_tile: 160.0,
            grid_scroll_fraction: 0.0,
            grid_date_range: None,
            filmstrip_thumbs: thumbs,
            filmstrip_thumb_sizes: thumb_sizes,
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
            headroom: None,
            fps: Some(120.0),
            cache_bytes: 0,
            team_status: None,
            updates_available: false,
            app_version: "0.1.0",
            settings: Settings::default(),
        }
    }

    #[test]
    fn header_slider_is_ltr_and_never_hijacked_by_window_drag() {
        let tr = Tr::new(Language::English);
        let palette = Palette::new(SystemLook { dark: true, accent: None });
        let data = SidebarData::default();
        let scope = SidebarScope::default();
        let filter = GridFilter::default();
        let items = sample_items();
        let tiles = [];
        let thumbs = HashMap::new();
        let thumb_sizes = HashMap::new();
        let f = make_test_frame(&tr, &palette, &data, &scope, &filter, &items, &tiles, &thumbs, &thumb_sizes);

        let ctx = egui::Context::default();
        let mut st = WindowUi::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 200.0));
        let header_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, GRID_HEADER_HEIGHT));

        let mut row_rect = Rect::NOTHING;
        let mut warm = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let mut o = Output::default();
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    row_rect = render_tile_size_row(ui, &palette, &f, &mut o, 86.0);
                });
            },
        );
        warm.textures_delta.clear();

        // Verify `render_tile_size_row` places small icon on LEFT (`min`) and large icon on RIGHT (`max`)
        // even inside an RTL parent! Clicking small icon steps down (-24), clicking large steps up (+24).
        let sm_click = Pos2::new(row_rect.left() + 9.0, row_rect.center().y);
        let lg_click = Pos2::new(row_rect.right() - 9.0, row_rect.center().y);
        for (click_pt, expected_tile) in [(sm_click, 136.0f32), (lg_click, 184.0f32)] {
            let mut click_out = Output::default();
            for (t, pressed) in [(0.02, true), (0.04, false)] {
                let mut f_step = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        time: Some(t),
                        events: vec![
                            egui::Event::PointerMoved(click_pt),
                            egui::Event::PointerButton {
                                pos: click_pt,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ],
                        ..Default::default()
                    },
                    |ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let _ = render_tile_size_row(ui, &palette, &f, &mut click_out, 86.0);
                        });
                    },
                );
                f_step.textures_delta.clear();
            }
            assert!(
                click_out
                    .actions
                    .iter()
                    .any(|a| matches!(a, Action::GridTileSize(v) if (*v - expected_tile).abs() < 0.5)),
                "clicking icon at {click_pt:?} should emit GridTileSize({expected_tile}), got {:?}",
                click_out.actions
            );
        }

        // Warm-up header_bar_with_insets and verify dragging across slider does NOT emit StartWindowDrag.
        let mut warm_hdr = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(0.045),
                ..Default::default()
            },
            |ui| {
                let mut o = Output::default();
                ui.scope_builder(UiBuilder::new().max_rect(header_rect), |ui| {
                    header_bar_with_insets(ui, 0.0, 0.0, &mut st, &f, &mut o);
                });
            },
        );
        warm_hdr.textures_delta.clear();

        // In 900 px header: trailing_pad = 10 -> x=890; search_w = 176 -> 714..890; item_spacing=6 -> row right at 708, width = 130 -> 578..708!
        let slider_start = Pos2::new(630.0, 17.0);
        let slider_drag_to = Pos2::new(665.0, 17.0);
        let mut drag_out = Output::default();
        for (t, events) in [
            (
                0.05,
                vec![
                    egui::Event::PointerMoved(slider_start),
                    egui::Event::PointerButton {
                        pos: slider_start,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            ),
            (0.10, vec![egui::Event::PointerMoved(slider_drag_to)]),
            (
                0.15,
                vec![egui::Event::PointerButton {
                    pos: slider_drag_to,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            ),
        ] {
            let mut full = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(t),
                    events,
                    ..Default::default()
                },
                |ui| {
                    ui.scope_builder(UiBuilder::new().max_rect(header_rect), |ui| {
                        header_bar_with_insets(ui, 0.0, 0.0, &mut st, &f, &mut drag_out);
                    });
                },
            );
            full.textures_delta.clear();
        }
        assert!(
            !drag_out.actions.contains(&Action::StartWindowDrag),
            "dragging tile-size slider must never emit StartWindowDrag: {:?}",
            drag_out.actions
        );
        assert!(
            drag_out.actions.iter().any(|a| matches!(a, Action::GridTileSize(_))),
            "dragging tile-size slider must emit GridTileSize: {:?}",
            drag_out.actions
        );

        // Dragging empty header space (e.g. x=350, y=17) DOES emit `StartWindowDrag`.
        let empty_start = Pos2::new(350.0, 17.0);
        let empty_end = Pos2::new(370.0, 17.0);
        let mut win_drag_out = Output::default();
        for (t, events) in [
            (
                0.20,
                vec![
                    egui::Event::PointerMoved(empty_start),
                    egui::Event::PointerButton {
                        pos: empty_start,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            ),
            (0.25, vec![egui::Event::PointerMoved(empty_end)]),
            (
                0.30,
                vec![egui::Event::PointerButton {
                    pos: empty_end,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            ),
        ] {
            let mut full = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(t),
                    events,
                    ..Default::default()
                },
                |ui| {
                    ui.scope_builder(UiBuilder::new().max_rect(header_rect), |ui| {
                        header_bar_with_insets(ui, 0.0, 0.0, &mut st, &f, &mut win_drag_out);
                    });
                },
            );
            full.textures_delta.clear();
        }
        assert!(
            win_drag_out.actions.contains(&Action::StartWindowDrag),
            "dragging empty header space should emit StartWindowDrag"
        );
    }

    #[test]
    fn grid_keyboard_focus_gating_unrate_label_toggle_day_nav_tabs_and_paired_badge() {
        let tr = Tr::new(Language::English);
        let palette = Palette::new(SystemLook { dark: true, accent: None });
        let data = SidebarData::default();
        let scope = SidebarScope::default();
        let filter = GridFilter::default();
        let items = sample_items(); // item[0] has label: Some("red")
        let tiles = [
            VisibleTile { index: 0, rect: [10.0, 20.0, 160.0, 160.0], selected: true, aspect: Some(1.5) },
            VisibleTile { index: 1, rect: [180.0, 20.0, 160.0, 160.0], selected: false, aspect: Some(1.5) },
        ];
        let thumbs = HashMap::new();
        let thumb_sizes = HashMap::new();
        let f = make_test_frame(&tr, &palette, &data, &scope, &filter, &items, &tiles, &thumbs, &thumb_sizes);
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));

        // 1. Unfocused pane (`rendering_pane_focused = false`) suppresses Grid keyboard shortcuts.
        let ctx = egui::Context::default();
        let mut st_unfocused = WindowUi {
            rendering_pane_focused: false,
            ..WindowUi::default()
        };
        let mut raw_u = egui::RawInput {
            screen_rect: Some(rect),
            ..Default::default()
        };
        raw_u.events.push(egui::Event::Key {
            key: Key::U,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let mut out_unfocused = Output::default();
        let mut full_u = ctx.run_ui(raw_u, |ui| {
            grid_overlay_with_state(ui, rect, &mut st_unfocused, &f, &mut out_unfocused);
        });
        full_u.textures_delta.clear();
        assert!(out_unfocused.actions.is_empty());

        // 2. Focused pane: `U` -> SetRating(0), `6` (matching "red") -> SetColorLabel(None),
        //    `⌥↑` -> NavigateDay(-1), `⌘9` -> SelectTabByIndex(usize::MAX).
        let mut st = WindowUi {
            rendering_pane_focused: true,
            ..WindowUi::default()
        };
        st.extra.raw_jpg_paired_keys.insert(1);
        st.extra.raw_jpg_paired_keys.insert(2);
        st.extra.showing_jpeg_companion = true;

        let mut raw = egui::RawInput {
            screen_rect: Some(rect),
            ..Default::default()
        };
        for (key, modifiers) in [
            (Key::U, egui::Modifiers::NONE),
            (Key::Num6, egui::Modifiers::NONE),
            (Key::ArrowUp, egui::Modifiers { alt: true, ..Default::default() }),
            (Key::Num9, egui::Modifiers { command: true, ..Default::default() }),
        ] {
            raw.events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            });
        }
        let mut out = Output::default();
        let mut full = ctx.run_ui(raw, |ui| {
            grid_overlay_with_state(ui, rect, &mut st, &f, &mut out);
        });
        full.textures_delta.clear();

        assert!(out.actions.contains(&Action::SetRating(0)));
        assert!(out.actions.contains(&Action::SetColorLabel(None)));
        assert!(out.actions.contains(&Action::NavigateDay(-1)));
        assert!(out.actions.contains(&Action::SelectTabByIndex(usize::MAX)));

        // 3. Bug 2 guard: unselected paired tile #2 must render "RAW+JPG" (never "JPG (↓)" leak).
        let mut texts = Vec::new();
        fn collect_texts(shape: &Shape, out: &mut Vec<String>) {
            match shape {
                Shape::Vec(v) => v.iter().for_each(|s| collect_texts(s, out)),
                Shape::Text(t) => out.push(t.galley.text().to_owned()),
                _ => {}
            }
        }
        for cs in &full.shapes {
            collect_texts(&cs.shape, &mut texts);
        }
        assert!(!texts.iter().any(|t| t == "JPG (↓)"));
        assert!(texts.iter().any(|t| t == "JPG"));
        assert!(texts.iter().any(|t| t == "RAW+JPG"));

        // 4. Marquee autoscroll visual rect tracks `-(grid_scroll_pts - grid_marquee_origin_scroll)`.
        let ctx_m = egui::Context::default();
        let mut st_m = WindowUi {
            grid_marquee_origin: Some(Pos2::new(100.0, 200.0)),
            grid_marquee_origin_scroll: 100.0,
            ..WindowUi::default()
        };
        st_m.extra.grid_scroll_pts = 160.0; // scrolled down 60 pt -> visual origin.y = 140.0
        let mut raw_m = egui::RawInput {
            screen_rect: Some(rect),
            events: vec![
                egui::Event::PointerMoved(Pos2::new(220.0, 300.0)),
                egui::Event::PointerButton {
                    pos: Pos2::new(220.0, 300.0),
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            ..Default::default()
        };
        let _ = &mut raw_m;
        let mut out_m = Output::default();
        let mut full_m = ctx_m.run_ui(raw_m, |ui| {
            grid_overlay_with_state(ui, rect, &mut st_m, &f, &mut out_m);
        });
        full_m.textures_delta.clear();
        let mut marquee_top = None;
        fn find_marquee_top(shape: &Shape, out: &mut Option<f32>) {
            match shape {
                Shape::Vec(v) => v.iter().for_each(|s| find_marquee_top(s, out)),
                Shape::Rect(rs) if (rs.rect.width() - 120.0).abs() < 1.0 && (rs.rect.height() - 160.0).abs() < 1.0 => {
                    *out = Some(rs.rect.top());
                }
                _ => {}
            }
        }
        for cs in &full_m.shapes {
            find_marquee_top(&cs.shape, &mut marquee_top);
        }
        assert_eq!(marquee_top, Some(140.0), "marquee visual top must shift by -(scroll - origin_scroll)");
    }

    #[test]
    fn grid_bin_requires_grid_focus_cmd_backspace_on_mac_and_opens_confirmation_dialog() {
        let tr = Tr::new(Language::English);
        let palette = Palette::new(SystemLook { dark: true, accent: None });
        let data = SidebarData::default();
        let scope = SidebarScope::AllMedia;
        let filter = GridFilter::default();
        let items = sample_items();
        let tiles = [
            VisibleTile { index: 0, rect: [10.0, 20.0, 160.0, 160.0], selected: true, aspect: Some(1.5) },
            VisibleTile { index: 1, rect: [180.0, 20.0, 160.0, 160.0], selected: false, aspect: Some(1.5) },
        ];
        let thumbs = HashMap::new();
        let thumb_sizes = HashMap::new();
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));

        let run_key = |mac: bool, focus_area: KeyboardFocusArea, key: Key, modifiers: egui::Modifiers, binned: bool| {
            let mut items_local = items.clone();
            if binned {
                for it in &mut items_local {
                    it.is_binned = true;
                }
            }
            let mut f = make_test_frame(&tr, &palette, &data, &scope, &filter, &items_local, &tiles, &thumbs, &thumb_sizes);
            f.mac = mac;
            let ctx = egui::Context::default();
            let mut st = WindowUi {
                rendering_pane_focused: true,
                focus_area,
                ..WindowUi::default()
            };
            let mut raw = egui::RawInput {
                screen_rect: Some(rect),
                ..Default::default()
            };
            raw.events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            });
            let mut out = Output::default();
            let mut full = ctx.run_ui(raw, |ui| {
                grid_overlay_with_state(ui, rect, &mut st, &f, &mut out);
            });
            full.textures_delta.clear();
            (st, out)
        };

        let none = egui::Modifiers::NONE;
        let cmd = egui::Modifiers { command: true, ..Default::default() };

        // 1. macOS in Grid: bare Backspace and Delete do NOT remove images or open dialog.
        for key in [Key::Backspace, Key::Delete] {
            let (st, out) = run_key(true, KeyboardFocusArea::Grid, key, none, false);
            assert!(st.confirm_bin_selected.is_none(), "macOS bare {key:?} must not prompt to bin");
            assert!(!out.actions.contains(&Action::ToggleBin), "macOS bare {key:?} must not bin");
        }

        // 2. macOS in Grid: Cmd+Backspace opens confirmation dialog (does not silently bin).
        let (st_mac, out_mac) = run_key(true, KeyboardFocusArea::Grid, Key::Backspace, cmd, false);
        assert_eq!(
            st_mac.confirm_bin_selected,
            Some(ConfirmBinState { count: 1, single_name: Some("DSC_0042_Kyoto_Night.RAF".to_owned()) })
        );
        assert!(st_mac.has_open_modal());
        assert!(!out_mac.actions.contains(&Action::ToggleBin));

        // 3. Non-macOS in Grid: bare Backspace and Delete both open confirmation dialog.
        for key in [Key::Backspace, Key::Delete] {
            let (st_win, out_win) = run_key(false, KeyboardFocusArea::Grid, key, none, false);
            assert_eq!(
                st_win.confirm_bin_selected,
                Some(ConfirmBinState { count: 1, single_name: Some("DSC_0042_Kyoto_Night.RAF".to_owned()) }),
                "non-macOS {key:?} in Grid must open confirmation dialog"
            );
            assert!(!out_win.actions.contains(&Action::ToggleBin));
        }

        // 4. Focus outside Grid (Sidebar, Inspector, Viewer): neither Backspace/Delete nor Cmd+Backspace removes images.
        for area in [KeyboardFocusArea::Sidebar, KeyboardFocusArea::Inspector, KeyboardFocusArea::Viewer] {
            let (st_m, out_m) = run_key(true, area, Key::Backspace, cmd, false);
            assert!(st_m.confirm_bin_selected.is_none(), "macOS Cmd+Backspace must be ignored in {area:?}");
            assert!(!out_m.actions.contains(&Action::ToggleBin));

            let (st_w, out_w) = run_key(false, area, Key::Backspace, none, false);
            assert!(st_w.confirm_bin_selected.is_none(), "non-macOS Backspace must be ignored in {area:?}");
            assert!(!out_w.actions.contains(&Action::ToggleBin));
        }

        // 5. Already-binned item restores directly without destructive confirmation.
        let (st_restore, out_restore) = run_key(true, KeyboardFocusArea::Grid, Key::Backspace, cmd, true);
        assert!(st_restore.confirm_bin_selected.is_none());
        assert!(out_restore.actions.contains(&Action::ToggleBin));
    }

    /// Grid selection acts on the button going down (AppKit collection-view behaviour): a press on
    /// an unselected tile selects at once and its release adds nothing; a press on a selected tile
    /// waits for the release so the selection can still be dragged.
    #[test]
    fn grid_selects_on_press_and_defers_presses_on_selected_tiles() {
        let tr = Tr::new(Language::English);
        let palette = Palette::new(SystemLook { dark: true, accent: None });
        let data = SidebarData::default();
        let scope = SidebarScope::default();
        let filter = GridFilter::default();
        let items = sample_items();
        assert!(items.len() >= 2);
        let tiles = [
            VisibleTile { index: 0, rect: [20.0, 20.0, 100.0, 100.0], selected: false, aspect: None },
            VisibleTile { index: 1, rect: [140.0, 20.0, 100.0, 100.0], selected: true, aspect: None },
        ];
        let thumbs = HashMap::new();
        let thumb_sizes = HashMap::new();
        let f = make_test_frame(&tr, &palette, &data, &scope, &filter, &items, &tiles, &thumbs, &thumb_sizes);
        let ctx = egui::Context::default();
        let mut st = WindowUi::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 300.0));

        let mut step = |t: f64, events: Vec<egui::Event>| -> Vec<Action> {
            let mut out = Output::default();
            let mut full = ctx.run_ui(
                egui::RawInput { screen_rect: Some(screen), time: Some(t), events, ..Default::default() },
                |ui| grid_overlay_with_state(ui, screen, &mut st, &f, &mut out),
            );
            full.textures_delta.clear();
            out.actions.into_iter().filter(|a| matches!(a, Action::GridClick { .. })).collect()
        };
        let button = |pos: Pos2, pressed: bool| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };

        let _ = step(0.0, vec![]);
        let unselected = Pos2::new(70.0, 70.0);
        let pressed = step(0.1, vec![egui::Event::PointerMoved(unselected), button(unselected, true)]);
        assert_eq!(pressed.len(), 1, "press on an unselected tile selects immediately: {pressed:?}");
        let released = step(0.2, vec![button(unselected, false)]);
        assert!(released.is_empty(), "its release must not click again: {released:?}");

        let selected = Pos2::new(190.0, 70.0);
        let pressed = step(1.0, vec![egui::Event::PointerMoved(selected), button(selected, true)]);
        assert!(pressed.is_empty(), "press on a selected tile waits: {pressed:?}");
        let released = step(1.1, vec![button(selected, false)]);
        assert_eq!(released.len(), 1, "release on a selected tile collapses the selection: {released:?}");
    }
}
