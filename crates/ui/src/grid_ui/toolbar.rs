use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Key, Layout, Popup, PopupCloseBehavior, Pos2,
    Rect, RichText, Sense, Stroke, StrokeKind, Ui, Vec2,
};

use crate::i18n::Language;
use crate::icons::{self, Icon};
use crate::state::{
    Action, Frame, GridFilter, KindFilter, Output, RatingFilter, SidebarScope, SortMode, WindowUi,
};
use crate::theme::{Palette, color_label_rgb, semibold};
use crate::widgets;

use super::*;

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
                    .style(crate::design::macos_menu_style(p))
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
                    .style(crate::design::macos_menu_style(p))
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
                    .style(crate::design::macos_menu_style(p))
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
                    .style(crate::design::macos_menu_style(p))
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
                    .style(crate::design::macos_menu_style(p))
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
                    .style(crate::design::macos_menu_style(p))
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
                    .style(crate::design::macos_menu_style(p))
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
                        .style(crate::design::macos_menu_style(p))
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
                        .style(crate::design::macos_menu_style(p))
                        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                        .show(|ui| {
                            ui.set_min_width(188.0);
                            let _ = render_tile_size_row(ui, p, f, out, 140.0);
                        });
                }

                if layout.shows_item_count {
                    let count_val = if *f.scope == SidebarScope::OsTrash {
                        st.extra.trashed_items.len()
                    } else {
                        f.total_items
                    };
                    ui.label(
                        RichText::new(f.tr.count("status-items", count_val))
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


/// Tile-size factor of one `⌘+` / `⌘−` press.
pub(super) const GRID_ZOOM_STEP: f32 = 1.2;

pub(super) fn render_tile_size_row(ui: &mut Ui, p: &Palette, f: &Frame<'_>, out: &mut Output, slider_w: f32) -> Rect {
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
            if sm_resp.clicked() && tile > 64.25 {
                out.actions.push(Action::GridZoom { factor: 1.0 / GRID_ZOOM_STEP, pos: None });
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
            if lg_resp.clicked() && tile < 319.75 {
                out.actions.push(Action::GridZoom { factor: GRID_ZOOM_STEP, pos: None });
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
pub(super) fn missing_files_relink_banner(ui: &mut Ui, f: &Frame<'_>, out: &mut Output) {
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


pub(super) fn new_album_with_selection_modal(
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

    let outcome = crate::design::modal_sheet_frame(
        ctx,
        p,
        crate::design::ModalSheetConfig::fixed("grid-new-album-selection", None, 320.0),
        |ui, _handle| {
            ui.label(
                RichText::new(f.tr.t("ctx-new-album-selection"))
                    .font(FontId::new(14.0, semibold()))
                    .color(p.text),
            );
            ui.add_space(10.0);
            let field = crate::design::text_field_with_config(
                ui,
                p,
                modal_id.with("input"),
                &mut modal.name,
                crate::design::TextFieldConfig::new(&f.tr.t("sidebar-new-album"), ui.available_width()),
            );
            if modal.just_opened {
                field.response.request_focus();
                modal.just_opened = false;
            }
            if field.submitted {
                commit = true;
            }
            ui.add_space(14.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let can_create = !modal.name.trim().is_empty();
                if crate::design::button_primary_enabled(ui, p, &f.tr.t("sidebar-new-album"), can_create).clicked() {
                    commit = true;
                }
                if crate::design::button_secondary(ui, p, &f.tr.t("export-cancel")).clicked() {
                    cancel = true;
                }
            });
        },
    );

    if outcome.dismissed {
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
        SidebarScope::OsTrash => f.tr.t("sidebar-os-trash"),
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

