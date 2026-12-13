//! Authentic macOS Mirume Grid Header Bar, Scope Chip Row, Asset Tile Overlays,
//! Date Timeline Scrubber, and Grid Input / Context Menu.

use egui::epaint::{Mesh, Vertex};
use egui::{
    Align, Align2, Color32, CornerRadius, FontFamily, FontId, Layout, Popup, PopupCloseBehavior, Pos2, Rect, RichText,
    Sense, Shape, Stroke, StrokeKind, Ui, Vec2,
};
use mirume_core::MediaKind;
use mirume_session::Item as SessionItem;

use crate::icons::{self, Icon};
use crate::state::{
    Action, Frame, GridKey, KindFilter, Output, RatingFilter, SidebarScope, SortMode, WindowUi,
};
use crate::theme::{Palette, color_label_rgb, semibold};
use crate::widgets;

pub const GRID_HEADER_HEIGHT: f32 = 34.0;
const SCOPE_CHIP_HEIGHT: f32 = 26.0;
const SCRUBBER_WIDTH: f32 = 14.0;

const COLOR_LABEL_CHOICES: [(&str, &str); 6] = [
    ("red", "Red"),
    ("orange", "Orange"),
    ("yellow", "Yellow"),
    ("green", "Green"),
    ("blue", "Blue"),
    ("purple", "Purple"),
];

/// Compact 34 pt grid header bar with filter/sort popovers, inline thumbnail
/// size slider, tabular item/selection count, and rounded search field.
pub fn header_bar(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;
    let width = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, GRID_HEADER_HEIGHT), Sense::hover());

    if ui.is_rect_visible(rect) {
        ui.painter().rect_filled(rect, CornerRadius::ZERO, p.toolbar);
        ui.painter().hline(rect.x_range(), rect.max.y - 0.5, Stroke::new(1.0, p.hairline));
    }

    let mut next_filter = f.filter.clone();
    let inner = rect.shrink2(Vec2::new(10.0, 0.0));
    // Responsive tiers (narrow Split panes, small windows): icon-only pills,
    // then no size slider, then no item count, so nothing ever overlaps.
    let show_labels = inner.width() >= 700.0;
    let show_slider = inner.width() >= 560.0;
    let show_count = inner.width() >= 780.0;
    let pill_text = |text: String, active: bool| if show_labels || active { text } else { String::new() };

    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;

            // ── Rating menu ────────────────────────────────────────────────────
            let rating_active = next_filter.rating != RatingFilter::Any || next_filter.hide_rejected;
            let rating_label = match next_filter.rating {
                RatingFilter::Any if next_filter.hide_rejected => format!("{} · -×", f.tr.t("filter-rating")),
                RatingFilter::Any => f.tr.t("filter-rating"),
                RatingFilter::AtLeast(n) => format!("≥{n}★"),
                RatingFilter::Unrated => f.tr.t("filter-rating-unrated"),
                RatingFilter::RejectedOnly => f.tr.t("filter-rejected"),
            };
            let rating_icon = if rating_active { Icon::StarFilled } else { Icon::StarOutline };
            let rating_label = pill_text(rating_label, rating_active);
            let rating_btn = widgets::toolbar_pill_button(ui, p, Some(rating_icon), &rating_label, rating_active);
            Popup::menu(&rating_btn)
                .id(ui.make_persistent_id("grid-filter-rating-menu"))
                .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| {
                    ui.set_min_width(156.0);
                    if menu_check_row(ui, p, &f.tr.t("filter-rating-any"), next_filter.rating == RatingFilter::Any) {
                        next_filter.rating = RatingFilter::Any;
                        ui.close();
                    }
                    for n in 1u8..=5 {
                        let stars = "★".repeat(usize::from(n));
                        let lbl = format!("≥ {stars}");
                        if menu_check_row(ui, p, &lbl, next_filter.rating == RatingFilter::AtLeast(n)) {
                            next_filter.rating = RatingFilter::AtLeast(n);
                            ui.close();
                        }
                    }
                    if menu_check_row(
                        ui,
                        p,
                        &f.tr.t("filter-rating-unrated"),
                        next_filter.rating == RatingFilter::Unrated,
                    ) {
                        next_filter.rating = RatingFilter::Unrated;
                        ui.close();
                    }
                    if menu_check_row(
                        ui,
                        p,
                        &f.tr.t("filter-rejected"),
                        next_filter.rating == RatingFilter::RejectedOnly,
                    ) {
                        next_filter.rating = RatingFilter::RejectedOnly;
                        ui.close();
                    }
                    ui.separator();
                    if menu_check_row(ui, p, "Hide Rejected", next_filter.hide_rejected) {
                        next_filter.hide_rejected = !next_filter.hide_rejected;
                        ui.close();
                    }
                });

            // ── Type menu ──────────────────────────────────────────────────────
            let kind_active = next_filter.kind != KindFilter::All || next_filter.edited_only;
            let kind_label = match next_filter.kind {
                KindFilter::All if next_filter.edited_only => f.tr.t("filter-edited"),
                KindFilter::All => f.tr.t("filter-type"),
                KindFilter::PhotosOnly => f.tr.t("filter-type-photos"),
                KindFilter::RawOnly => f.tr.t("filter-type-raw"),
                KindFilter::VideosOnly => f.tr.t("filter-type-video"),
            };
            let kind_label = pill_text(kind_label, kind_active);
            let kind_btn = widgets::toolbar_pill_button(ui, p, Some(Icon::Filter), &kind_label, kind_active);
            Popup::menu(&kind_btn)
                .id(ui.make_persistent_id("grid-filter-type-menu"))
                .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| {
                    ui.set_min_width(148.0);
                    for (choice, key) in [
                        (KindFilter::All, "filter-type-all"),
                        (KindFilter::PhotosOnly, "filter-type-photos"),
                        (KindFilter::RawOnly, "filter-type-raw"),
                        (KindFilter::VideosOnly, "filter-type-video"),
                    ] {
                        if menu_check_row(ui, p, &f.tr.t(key), next_filter.kind == choice) {
                            next_filter.kind = choice;
                            ui.close();
                        }
                    }
                    ui.separator();
                    let edited_lbl = format!("{} Only", f.tr.t("filter-edited"));
                    if menu_check_row(ui, p, &edited_lbl, next_filter.edited_only) {
                        next_filter.edited_only = !next_filter.edited_only;
                        ui.close();
                    }
                });

            // ── Label & Tag menu ───────────────────────────────────────────────
            let label_tag_active = next_filter.label.is_some() || next_filter.tag.is_some();
            let label_tag_text = match (&next_filter.label, &next_filter.tag) {
                (Some(lbl), Some(tag)) => format!("{} · #{tag}", display_color_label(lbl)),
                (Some(lbl), None) => display_color_label(lbl).to_owned(),
                (None, Some(tag)) => format!("#{tag}"),
                (None, None) => f.tr.t("filter-label"),
            };
            let label_tag_text = pill_text(label_tag_text, label_tag_active);
            let label_btn =
                widgets::toolbar_pill_button(ui, p, Some(Icon::Palette), &label_tag_text, label_tag_active);
            Popup::menu(&label_btn)
                .id(ui.make_persistent_id("grid-filter-label-menu"))
                .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| {
                    ui.set_min_width(172.0);
                    if menu_check_row(ui, p, &f.tr.t("filter-label-any"), next_filter.label.is_none()) {
                        next_filter.label = None;
                        ui.close();
                    }
                    for (key, display) in COLOR_LABEL_CHOICES {
                        let is_selected = next_filter.label.as_deref().is_some_and(|l| l.eq_ignore_ascii_case(key));
                        if menu_color_label_row(ui, p, key, display, is_selected) {
                            next_filter.label = if is_selected { None } else { Some(key.to_owned()) };
                            ui.close();
                        }
                    }
                    if !f.sidebar_data.tags.is_empty() || next_filter.tag.is_some() {
                        ui.separator();
                        ui.label(
                            RichText::new(f.tr.t("filter-tags").to_uppercase())
                                .font(FontId::new(10.5, semibold()))
                                .color(p.secondary),
                        );
                        if menu_check_row(ui, p, &f.tr.t("filter-tags-any"), next_filter.tag.is_none()) {
                            next_filter.tag = None;
                            ui.close();
                        }
                        for (tag, count) in &f.sidebar_data.tags {
                            let selected = next_filter.tag.as_deref() == Some(tag.as_str());
                            let row_text = format!("#{tag}  ({count})");
                            if menu_check_row(ui, p, &row_text, selected) {
                                next_filter.tag = if selected { None } else { Some(tag.clone()) };
                                ui.close();
                            }
                        }
                    }
                });

            // ── Sort menu ──────────────────────────────────────────────────────
            let sort_label = match next_filter.sort {
                SortMode::DateOldest => f.tr.t("filter-sort-oldest"),
                SortMode::DateNewest => f.tr.t("filter-sort-newest"),
                SortMode::Filename => f.tr.t("filter-sort-name"),
                SortMode::Rating => f.tr.t("filter-sort-rating"),
            };
            let sort_label = pill_text(sort_label, f.filter.sort != SortMode::DateOldest);
            let sort_btn = widgets::toolbar_pill_button(
                ui,
                p,
                Some(Icon::Sort),
                &sort_label,
                next_filter.sort != SortMode::DateOldest,
            );
            Popup::menu(&sort_btn)
                .id(ui.make_persistent_id("grid-filter-sort-menu"))
                .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| {
                    ui.set_min_width(148.0);
                    for (mode, key) in [
                        (SortMode::DateOldest, "filter-sort-oldest"),
                        (SortMode::DateNewest, "filter-sort-newest"),
                        (SortMode::Filename, "filter-sort-name"),
                        (SortMode::Rating, "filter-sort-rating"),
                    ] {
                        if menu_check_row(ui, p, &f.tr.t(key), next_filter.sort == mode) {
                            next_filter.sort = mode;
                            ui.close();
                        }
                    }
                });

            // ── Middle: sleek inline thumbnail size slider (84 pt wide) ────────
            ui.add_space(6.0);
            let mut tile = f.grid_tile.clamp(64.0, 320.0);
            if show_slider && mini_tile_slider(ui, p, &mut tile, 64.0..=320.0, 84.0) {
                out.actions.push(Action::GridTileSize(tile));
            }

            // ── Right cluster: Search field + tabular item/selection count ─────
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let search_w = (ui.available_width() - if show_count { 96.0 } else { 4.0 }).clamp(96.0, 180.0);
                header_search_field(ui, p, &mut next_filter.search, &f.tr.t("toolbar-search"), search_w);
                st.search.clone_from(&next_filter.search);

                ui.add_space(10.0);
                if !show_count {
                    return;
                }
                let count_text = if f.selected_count > 1 {
                    format!("{} / {}", f.selected_count, f.total_items)
                } else {
                    f.tr.count("status-items", f.total_items)
                };
                ui.label(
                    RichText::new(count_text)
                        .font(FontId::new(11.5, FontFamily::Monospace))
                        .color(p.secondary),
                );
            });
        },
    );

    if next_filter != *f.filter {
        out.actions.push(Action::SetFilter(next_filter));
    }
}

/// Compact 26 pt active scope & filter chip row; hidden when viewing All Media
/// with no active filters.
pub fn scope_chip_row(ui: &mut Ui, f: &Frame<'_>, out: &mut Output) {
    let has_scope = *f.scope != SidebarScope::AllMedia;
    let has_filter = f.filter.has_active_filters();
    if !has_scope && !has_filter {
        return;
    }

    let p = f.palette;
    let width = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, SCOPE_CHIP_HEIGHT), Sense::hover());

    if ui.is_rect_visible(rect) {
        let row_fill = if p.dark { Color32::from_rgb(0x21, 0x21, 0x24) } else { Color32::from_rgb(0xf0, 0xf0, 0xf3) };
        ui.painter().rect_filled(rect, CornerRadius::ZERO, row_fill);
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

    ui.scope_builder(egui::UiBuilder::new().max_rect(chips_rect), |ui| {
        egui::ScrollArea::horizontal()
            .id_salt("scope-chip-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;

                    // Active scope chip
                    if has_scope {
                        let scope_lbl = scope_chip_label(f);
                        if widgets::filter_chip(ui, p, &scope_lbl) {
                            out.actions.push(Action::SetScope(SidebarScope::AllMedia));
                        }
                    }

                    // Active rating chip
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

                    // Active media kind chip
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

                    // Active color label chip
                    if let Some(lbl) = &f.filter.label {
                        let chip = format!("{}: {}", f.tr.t("filter-label"), display_color_label(lbl));
                        if widgets::filter_chip(ui, p, &chip) {
                            next_filter.label = None;
                            filter_changed = true;
                        }
                    }

                    // Active tag chip
                    if let Some(tag) = &f.filter.tag
                        && widgets::filter_chip(ui, p, &format!("#{tag}"))
                    {
                        next_filter.tag = None;
                        filter_changed = true;
                    }

                    // Edited-only chip
                    if f.filter.edited_only && widgets::filter_chip(ui, p, &f.tr.t("filter-edited")) {
                        next_filter.edited_only = false;
                        filter_changed = true;
                    }

                    // Hide-rejected chip
                    if f.filter.hide_rejected && widgets::filter_chip(ui, p, "Hide Rejected") {
                        next_filter.hide_rejected = false;
                        filter_changed = true;
                    }

                    // Search query chip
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

    // Subtle right-pinned "Clear All" button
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

/// Transparent overlay over `GridLayer`: draws crisp day section headers,
/// Swift `AssetCell`-style tile badges/stars/filenames, the trailing Date
/// Timeline Scrubber, and handles all grid pointer, scroll, keyboard culling,
/// and rich right-click context menu interactions.
pub fn grid_overlay(ui: &mut Ui, rect: Rect, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;
    let has_scrubber = f.total_items > 40 && rect.width() > 60.0;
    let grid_interact_rect = if has_scrubber {
        Rect::from_min_max(rect.min, Pos2::new(rect.max.x - SCRUBBER_WIDTH, rect.max.y))
    } else {
        rect
    };

    // 1. Day section headers + subtle horizontal hairline
    {
        let painter = ui.painter().with_clip_rect(rect);
        let head_font = FontId::new(12.0, semibold());
        let right_inset = if has_scrubber { SCRUBBER_WIDTH + 8.0 } else { 12.0 };
        for h in f.grid_headers {
            let x = rect.min.x + h.rect[0] + 10.0;
            let y = rect.min.y + h.rect[1] + h.rect[3] * 0.5;
            let label = format_day(h.day);
            let galley = painter.layout_no_wrap(label, head_font.clone(), p.secondary);
            let text_w = galley.size().x;
            let text_h = galley.size().y;
            painter.galley(Pos2::new(x, y - text_h * 0.5), galley, p.secondary);

            let line_start = x + text_w + 10.0;
            let line_end = (rect.min.x + h.rect[0] + h.rect[2] - right_inset).min(rect.max.x - right_inset);
            if line_end > line_start + 8.0 {
                painter.hline(line_start..=line_end, y, Stroke::new(1.0, p.hairline));
            }
        }
    }

    // 2. Pointer-pass-through tile overlays (RAW/Video pill, micro-badges, stars + filename bar)
    for vt in f.visible_tiles {
        let Some(item) = f.items.get(vt.index) else {
            continue;
        };
        let tile = Rect::from_min_size(
            Pos2::new(rect.min.x + vt.rect[0], rect.min.y + vt.rect[1]),
            Vec2::new(vt.rect[2], vt.rect[3]),
        );
        let clipped = tile.intersect(rect);
        if clipped.width() < 20.0 || clipped.height() < 20.0 {
            continue;
        }
        paint_tile_overlay(ui, p, tile, clipped, item);
    }

    // 3. Date Timeline Scrubber on the trailing 14 pt strip
    if has_scrubber {
        let scrubber_rect = Rect::from_min_max(Pos2::new(rect.max.x - SCRUBBER_WIDTH, rect.min.y), rect.max);
        date_timeline_scrubber(ui, rect, scrubber_rect, f, out);
    }

    // 4. Grid pointer, drag, scroll/zoom, keyboard nav/culling, and context menu
    let grid_id = ui.make_persistent_id("gpu-grid");
    let resp = ui.interact(grid_interact_rect, grid_id, Sense::click_and_drag());
    let modifiers = ui.ctx().input(|i| i.modifiers);
    let to_local = |pos: Pos2| [pos.x - rect.min.x, pos.y - rect.min.y];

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

    // Capture right-click pointer position so context menu actions target the clicked tile.
    let ctx_pos_id = grid_id.with("ctx_local_pos");
    if resp.secondary_clicked()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        ui.ctx().data_mut(|d| d.insert_temp(ctx_pos_id, to_local(pos)));
    }
    let stored_ctx_pos: Option<[f32; 2]> = ui.ctx().data(|d| d.get_temp(ctx_pos_id));

    resp.context_menu(|ui| {
        let target_item = stored_ctx_pos
            .and_then(|local| tile_item_at(f, local))
            .or(f.selected_item);
        grid_context_menu(ui, f, target_item, stored_ctx_pos, out);
    });

    // Scroll wheel / trackpad scroll & pinch / Cmd+scroll zoom
    if resp.hovered() {
        let (scroll_y, zoom_delta, cmd_down) =
            ui.ctx().input(|i| (i.smooth_scroll_delta.y, i.zoom_delta(), i.modifiers.command));
        if (zoom_delta - 1.0).abs() > 0.001 {
            out.actions.push(Action::GridScroll { delta_y: (zoom_delta - 1.0) * 120.0, zoom: true });
        } else if scroll_y.abs() > 0.1 {
            out.actions.push(Action::GridScroll { delta_y: scroll_y, zoom: cmd_down });
        }
    }

    // 2D keyboard navigation & culling shortcuts when not typing in a text field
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

            if !m.command && !m.ctrl && !m.alt && !m.shift {
                for (k, rating) in [
                    (egui::Key::Num0, 0u8),
                    (egui::Key::Num1, 1),
                    (egui::Key::Num2, 2),
                    (egui::Key::Num3, 3),
                    (egui::Key::Num4, 4),
                    (egui::Key::Num5, 5),
                ] {
                    if input.consume_key(egui::Modifiers::NONE, k) {
                        out.actions.push(Action::SetRating(rating));
                    }
                }
                for (k, label) in [
                    (egui::Key::Num6, "red"),
                    (egui::Key::Num7, "orange"),
                    (egui::Key::Num8, "yellow"),
                    (egui::Key::Num9, "green"),
                ] {
                    if input.consume_key(egui::Modifiers::NONE, k) {
                        out.actions.push(Action::SetColorLabel(Some(label.to_owned())));
                    }
                }
                if input.consume_key(egui::Modifiers::NONE, egui::Key::X) {
                    out.actions.push(Action::ToggleReject);
                }
                if input.consume_key(egui::Modifiers::NONE, egui::Key::Backspace)
                    || input.consume_key(egui::Modifiers::NONE, egui::Key::Delete)
                {
                    out.actions.push(Action::ToggleBin);
                }
            }
        });
    }
}

// ---- Tile overlays ---------------------------------------------------------------

fn paint_tile_overlay(ui: &Ui, p: &Palette, cell: Rect, clipped: Rect, item: &SessionItem) {
    // The GPU grid aspect-fits each thumbnail centred in its square cell
    // (`mirume_grid::render`), so badges and captions hug the image, not the cell.
    let tile = fitted_image_rect(cell, item);
    let clipped = tile.intersect(clipped);
    if clipped.width() < 12.0 || clipped.height() < 12.0 {
        return;
    }
    let painter = ui.painter().with_clip_rect(clipped);

    // Rejected dim scrim over the thumbnail
    if item.is_rejected {
        painter.rect_filled(tile, CornerRadius::same(4), Color32::from_black_alpha(115));
    }

    // Top-left badge: RAW or MOV duration / VID
    let top_left_text = match item.kind {
        MediaKind::Raw => Some("RAW".to_owned()),
        MediaKind::Video => Some(match item.duration_seconds {
            Some(secs) if secs.is_finite() && secs >= 0.0 => format!("MOV {}", format_duration(secs)),
            _ => "VID".to_owned(),
        }),
        MediaKind::Image | MediaKind::Sidecar => None,
    };
    if let Some(badge) = top_left_text {
        let galley = painter.layout_no_wrap(badge, FontId::new(9.0, semibold()), Color32::WHITE);
        let bw = galley.size().x + 8.0;
        let bh = (galley.size().y + 3.0).max(14.0);
        let badge_rect = Rect::from_min_size(Pos2::new(tile.left() + 5.0, tile.top() + 5.0), Vec2::new(bw, bh));
        painter.rect_filled(badge_rect, CornerRadius::same(3), p.badge_bg);
        painter.galley(
            Pos2::new(
                badge_rect.center().x - galley.size().x * 0.5,
                badge_rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            Color32::WHITE,
        );
    }

    // Top-right micro-badges laid out right-to-left
    let mut rx = tile.right() - 5.0;
    let ry = tile.top() + 5.0;
    let badge_h = 15.0;

    if item.is_rejected {
        let r = Rect::from_min_size(Pos2::new(rx - badge_h, ry), Vec2::splat(badge_h));
        painter.rect_filled(r, CornerRadius::same(3), p.danger);
        icons::paint(&painter, Rect::from_center_size(r.center(), Vec2::splat(8.5)), Icon::Close, Color32::WHITE);
        rx = r.left() - 3.0;
    }

    if let Some(lbl) = item.label.as_deref()
        && let Some(rgb) = color_label_rgb(lbl)
    {
        let dot_r = 4.5;
        let center = Pos2::new(rx - dot_r - 1.0, ry + badge_h * 0.5);
        painter.circle_filled(center, dot_r + 1.0, Color32::from_black_alpha(150));
        painter.circle_filled(center, dot_r, rgb);
        painter.circle_stroke(center, dot_r, Stroke::new(0.8, Color32::from_white_alpha(175)));
        rx = center.x - dot_r - 4.0;
    }

    if item.has_edit {
        let r = Rect::from_min_size(Pos2::new(rx - badge_h, ry), Vec2::splat(badge_h));
        painter.rect_filled(r, CornerRadius::same(3), p.badge_bg);
        icons::paint(
            &painter,
            Rect::from_center_size(r.center(), Vec2::splat(10.0)),
            Icon::Sliders,
            Color32::WHITE,
        );
        rx = r.left() - 3.0;
    }

    if item.has_note {
        let nw = 13.0;
        let r = Rect::from_min_size(Pos2::new(rx - nw, ry), Vec2::new(nw, badge_h));
        painter.rect_filled(r, CornerRadius::same(3), p.badge_bg);
        let stroke = Stroke::new(1.1, Color32::WHITE);
        let cx = r.center().x;
        let cy = r.center().y;
        painter.line_segment([Pos2::new(cx - 3.2, cy - 2.0), Pos2::new(cx + 3.2, cy - 2.0)], stroke);
        painter.line_segment([Pos2::new(cx - 3.2, cy + 0.5), Pos2::new(cx + 3.2, cy + 0.5)], stroke);
        painter.line_segment([Pos2::new(cx - 3.2, cy + 3.0), Pos2::new(cx + 1.2, cy + 3.0)], stroke);
    }

    // Bottom overlay (when tile height >= 96 pt, and stars > 0 or tile >= 120 pt)
    let stars = item.rating.unwrap_or(0).min(5);
    if tile.height() >= 96.0 && (stars > 0 || tile.height() >= 120.0) {
        let bar_h = 22.0;
        let bar = Rect::from_min_max(Pos2::new(tile.left(), tile.bottom() - bar_h), tile.max);
        paint_vertical_scrim(&painter, bar, Color32::from_black_alpha(0), Color32::from_black_alpha(185));

        let mut left_x = bar.left() + 6.0;
        let cy = bar.bottom() - 9.0;

        if stars > 0 {
            let star_s = 9.5;
            let gap = 1.5;
            for i in 0..usize::from(stars) {
                let cx = left_x + star_s * 0.5 + (i as f32) * (star_s + gap);
                let sr = Rect::from_center_size(Pos2::new(cx, cy), Vec2::splat(star_s));
                icons::paint(&painter, sr, Icon::StarFilled, p.star_gold);
            }
            left_x += (stars as f32) * (star_s + gap) + 5.0;
        }

        let name_space = (bar.right() - 6.0 - left_x).max(0.0);
        if name_space >= 28.0 && (tile.height() >= 120.0 || stars == 0) {
            let filename = item
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if !filename.is_empty() {
                let font = FontId::new(10.0, FontFamily::Proportional);
                let text_color = Color32::from_white_alpha(232);
                let truncated = middle_truncate_to_width(&painter, &filename, &font, name_space);
                let galley = painter.layout_no_wrap(truncated, font, text_color);
                let tx = (bar.right() - 6.0 - galley.size().x).max(left_x);
                let ty = cy - galley.size().y * 0.5;
                painter.galley(Pos2::new(tx, ty), galley, text_color);
            }
        }
    }
}

fn paint_vertical_scrim(painter: &egui::Painter, rect: Rect, top: Color32, bottom: Color32) {
    let mut mesh = Mesh::default();
    mesh.vertices.push(Vertex { pos: rect.left_top(), uv: egui::epaint::WHITE_UV, color: top });
    mesh.vertices.push(Vertex { pos: rect.right_top(), uv: egui::epaint::WHITE_UV, color: top });
    mesh.vertices.push(Vertex { pos: rect.right_bottom(), uv: egui::epaint::WHITE_UV, color: bottom });
    mesh.vertices.push(Vertex { pos: rect.left_bottom(), uv: egui::epaint::WHITE_UV, color: bottom });
    mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
    painter.add(Shape::mesh(mesh));
}

// ---- Date Timeline Scrubber ------------------------------------------------------

fn date_timeline_scrubber(ui: &mut Ui, grid_rect: Rect, scrubber_rect: Rect, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;
    let resp = ui.interact(
        scrubber_rect,
        ui.make_persistent_id("date-timeline-scrubber"),
        Sense::click_and_drag(),
    );
    let active = resp.hovered() || resp.dragged();

    let pad_y = 8.0;
    let thumb_h = 28.0_f32.min((scrubber_rect.height() - pad_y * 2.0).max(12.0));
    let track_top = scrubber_rect.top() + pad_y;
    let track_bottom = (scrubber_rect.bottom() - pad_y).max(track_top + thumb_h);
    let travel = (track_bottom - track_top - thumb_h).max(1.0);

    let mut frac = f.grid_scroll_fraction.clamp(0.0, 1.0);
    if (resp.dragged() || resp.clicked())
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let next = ((pos.y - track_top - thumb_h * 0.5) / travel).clamp(0.0, 1.0);
        frac = next;
        out.actions.push(Action::GridScrollFraction(next));
    }

    let painter = ui.painter().with_clip_rect(grid_rect);
    let rail_x = scrubber_rect.center().x;

    // Subtle vertical rail
    let rail_color = if active { p.tertiary } else { p.hairline };
    let rail_rect = Rect::from_min_max(Pos2::new(rail_x - 1.0, track_top), Pos2::new(rail_x + 1.0, track_bottom));
    painter.rect_filled(rail_rect, CornerRadius::same(1), rail_color);

    // Thumb capsule positioned at `frac`
    let thumb_w = if active { 6.0 } else { 4.0 };
    let thumb_y = track_top + frac * travel;
    let thumb_rect = Rect::from_min_size(
        Pos2::new(rail_x - thumb_w * 0.5, thumb_y),
        Vec2::new(thumb_w, thumb_h),
    );
    let thumb_color = if resp.dragged() {
        p.accent
    } else if active {
        p.text.gamma_multiply(0.85)
    } else {
        p.secondary.gamma_multiply(0.75)
    };
    painter.rect_filled(thumb_rect, CornerRadius::same(3), thumb_color);

    // Floating date pill beside cursor when hovering or dragging
    if active {
        let pointer_y = resp
            .interact_pointer_pos()
            .or_else(|| resp.hover_pos())
            .map_or(thumb_rect.center().y, |pos| pos.y);
        let pill_frac = if resp.dragged() {
            frac
        } else {
            ((pointer_y - track_top - thumb_h * 0.5) / travel).clamp(0.0, 1.0)
        };
        if let Some(day) = scrubber_day_for_fraction(f, pill_frac) {
            let text = format_day(day);
            let font = FontId::new(11.5, semibold());
            let galley = painter.layout_no_wrap(text, font, Color32::WHITE);
            let pill_w = galley.size().x + 16.0;
            let pill_h = 22.0;
            let py = pointer_y.clamp(grid_rect.top() + pill_h * 0.5 + 4.0, grid_rect.bottom() - pill_h * 0.5 - 4.0);
            let pill_rect = Rect::from_min_size(
                Pos2::new((scrubber_rect.left() - pill_w - 6.0).max(grid_rect.left() + 4.0), py - pill_h * 0.5),
                Vec2::new(pill_w, pill_h),
            );
            painter.rect_filled(pill_rect, CornerRadius::same(6), p.hud);
            painter.rect_stroke(pill_rect, CornerRadius::same(6), Stroke::new(1.0, p.pill_stroke), StrokeKind::Inside);
            painter.galley(
                Pos2::new(
                    pill_rect.center().x - galley.size().x * 0.5,
                    pill_rect.center().y - galley.size().y * 0.5,
                ),
                galley,
                Color32::WHITE,
            );
        }
    }
}

fn scrubber_day_for_fraction(f: &Frame<'_>, frac: f32) -> Option<i32> {
    if let Some((start_day, end_day)) = f.grid_date_range {
        let (first, last) = match f.filter.sort {
            SortMode::DateNewest => (start_day.max(end_day), start_day.min(end_day)),
            _ => (start_day.min(end_day), start_day.max(end_day)),
        };
        let span = f64::from(last - first);
        return Some((f64::from(first) + span * f64::from(frac.clamp(0.0, 1.0))).round() as i32);
    }
    f.grid_headers.first().map(|h| h.day)
}

// ---- Rich Context Menu -----------------------------------------------------------

fn tile_item_at<'a>(f: &Frame<'a>, local: [f32; 2]) -> Option<&'a SessionItem> {
    for vt in f.visible_tiles {
        let r = Rect::from_min_size(Pos2::new(vt.rect[0], vt.rect[1]), Vec2::new(vt.rect[2], vt.rect[3]));
        if r.contains(Pos2::new(local[0], local[1])) {
            return f.items.get(vt.index);
        }
    }
    None
}

fn grid_context_menu(
    ui: &mut Ui,
    f: &Frame<'_>,
    target: Option<&SessionItem>,
    local_pos: Option<[f32; 2]>,
    out: &mut Output,
) {
    let p = f.palette;
    let cur_rating = target.and_then(|i| i.rating).unwrap_or(0);
    let cur_label = target.and_then(|i| i.label.as_deref());
    let is_binned = target.is_some_and(|i| i.is_binned) || *f.scope == SidebarScope::Bin;

    ui.set_min_width(184.0);

    // Rating 0..=5 submenu
    ui.menu_button(f.tr.t("filter-rating"), |ui| {
        ui.set_min_width(136.0);
        if menu_check_row(ui, p, "None (0)", cur_rating == 0) {
            out.actions.push(Action::SetRating(0));
            ui.close();
        }
        for r in 1u8..=5 {
            let stars = "★".repeat(usize::from(r));
            if menu_check_row(ui, p, &stars, cur_rating == r) {
                out.actions.push(Action::SetRating(r));
                ui.close();
            }
        }
    });

    // Color Label submenu
    ui.menu_button(f.tr.t("inspector-label"), |ui| {
        ui.set_min_width(148.0);
        if menu_check_row(ui, p, "None", cur_label.is_none()) {
            out.actions.push(Action::SetColorLabel(None));
            ui.close();
        }
        for (key, display) in COLOR_LABEL_CHOICES {
            let selected = cur_label.is_some_and(|l| l.eq_ignore_ascii_case(key));
            if menu_color_label_row(ui, p, key, display, selected) {
                out.actions.push(Action::SetColorLabel(Some(key.to_owned())));
                ui.close();
            }
        }
    });

    // Reject / Unreject
    if ui.button(f.tr.t("ctx-reject")).clicked() {
        out.actions.push(Action::ToggleReject);
        ui.close();
    }

    ui.separator();

    // Add to Album submenu
    ui.menu_button(f.tr.t("ctx-add-to-album"), |ui| {
        ui.set_min_width(156.0);
        if f.sidebar_data.albums.is_empty() {
            ui.add_enabled(false, egui::Button::new("No Albums"));
        } else {
            for album in &f.sidebar_data.albums {
                if ui.button(&album.name).clicked() {
                    out.actions.push(Action::AddSelectedToAlbum(album.key));
                    ui.close();
                }
            }
        }
    });

    // Create Virtual Copy / Copy Edits / Export…
    if ui.button(f.tr.t("ctx-create-copy")).clicked() {
        out.actions.push(Action::CreateVirtualCopy);
        ui.close();
    }
    if ui.button(f.tr.t("inspector-copy-edits")).clicked() {
        out.actions.push(Action::CopyEdits);
        ui.close();
    }
    if ui.button(f.tr.t("ctx-export")).clicked() {
        out.actions.push(Action::OpenExportSheet);
        ui.close();
    }

    ui.separator();

    // Move to Bin / Restore from Bin
    let bin_label = if is_binned {
        f.tr.t("ctx-restore-from-bin")
    } else {
        f.tr.t("ctx-move-to-bin")
    };
    if ui.button(bin_label).clicked() {
        out.actions.push(Action::ToggleBin);
        ui.close();
    }

    // Show in Finder
    if ui.button(f.tr.t("sidebar-reveal")).clicked() {
        if let Some(pos) = local_pos {
            out.actions.push(Action::GridContextReveal { pos });
        } else if let Some(item) = target {
            out.actions.push(Action::Reveal(item.path.clone()));
        }
        ui.close();
    }
}

// ---- Reusable header bar sub-controls --------------------------------------------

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

fn menu_color_label_row(ui: &mut Ui, p: &Palette, color_key: &str, display: &str, selected: bool) -> bool {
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
        let dot_center = Pos2::new(rect.left() + 26.0, rect.center().y);
        let rgb = color_label_rgb(color_key).unwrap_or(p.accent);
        ui.painter().circle_filled(dot_center, 4.5, rgb);
        ui.painter()
            .circle_stroke(dot_center, 4.5, Stroke::new(0.75, Color32::from_black_alpha(70)));
        let font = if selected { FontId::new(12.0, semibold()) } else { FontId::new(12.0, FontFamily::Proportional) };
        ui.painter()
            .text(Pos2::new(rect.left() + 38.0, rect.center().y), Align2::LEFT_CENTER, display, font, p.text);
    }
    resp.clicked()
}

/// Sleek inline macOS thumbnail size slider (3 px track groove + circular thumb).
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

    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 20.0), Sense::click_and_drag());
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

        let r = if resp.hovered() || resp.dragged() { 5.5 } else { thumb_r };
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

/// Sleek inline rounded search input for the grid header bar.
fn header_search_field(ui: &mut Ui, p: &Palette, text: &mut String, hint: &str, width: f32) {
    let h = 24.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, h), Sense::hover());
    let radius = CornerRadius::same(12);
    let fill = if p.dark { Color32::from_rgb(0x1c, 0x1c, 0x1f) } else { Color32::WHITE };

    let has_text = !text.is_empty();
    let clear_w = if has_text { 20.0 } else { 8.0 };
    let input_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 24.0, rect.top() + 2.0),
        Pos2::new((rect.right() - clear_w).max(rect.left() + 30.0), rect.bottom() - 2.0),
    );

    let bg_idx = ui.painter().add(Shape::Noop);
    let stroke_idx = ui.painter().add(Shape::Noop);

    let edit_resp = {
        // A child Ui (not `scope_builder`) so the inset text field never advances
        // the parent's right-to-left cursor past the field's leading edge.
        let mut child = ui.new_child(
            egui::UiBuilder::new()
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

    if has_text {
        let clear_rect = Rect::from_center_size(Pos2::new(rect.right() - 11.0, rect.center().y), Vec2::splat(16.0));
        let clear_resp = ui.interact(clear_rect, ui.make_persistent_id("grid-header-search-clear"), Sense::click());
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
        }
    }
}

// ---- Formatting helpers ----------------------------------------------------------

/// Item aspect ratio matching `to_grid_item` in the app (orientation-aware, `1.5` when unknown).
fn item_aspect(item: &SessionItem) -> f32 {
    match item.pixel_size {
        Some((w, h)) if w > 0 && h > 0 => {
            if matches!(item.orientation, Some(5..=8)) { h as f32 / w as f32 } else { w as f32 / h as f32 }
        }
        _ => 1.5,
    }
}

/// The image rectangle the GPU grid draws inside `cell` (aspect-fit, centred).
fn fitted_image_rect(cell: Rect, item: &SessionItem) -> Rect {
    let aspect = item_aspect(item);
    let side = cell.width();
    let (w, h) = if aspect >= 1.0 { (side, side / aspect) } else { (side * aspect, side) };
    Rect::from_center_size(cell.center(), Vec2::new(w, h))
}

fn scope_chip_label(f: &Frame<'_>) -> String {
    match f.scope {
        SidebarScope::AllMedia => f.tr.t("sidebar-all-media"),
        SidebarScope::Root(key) => f
            .sidebar_data
            .roots
            .iter()
            .find(|r| r.key == *key)
            .map_or_else(|| "Folder".to_owned(), |r| r.name.clone()),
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
        SidebarScope::Camera(model) => model.clone(),
        SidebarScope::UnknownCamera => f.tr.t("sidebar-unknown-camera"),
        SidebarScope::Bin => f.tr.t("sidebar-bin"),
    }
}

fn display_color_label(raw: &str) -> &str {
    for (key, display) in COLOR_LABEL_CHOICES {
        if raw.eq_ignore_ascii_case(key) {
            return display;
        }
    }
    raw
}

/// Formats a day number (days since 1970-01-01) as `YYYY-MM-DD`.
pub(crate) fn format_day(days: i32) -> String {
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

/// Formats a duration in seconds as `M:SS` or `H:MM:SS`.
pub(crate) fn format_duration(secs: f64) -> String {
    let total = secs.max(0.0).round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

/// UTF-8-safe middle truncation so filenames keep both prefix and extension.
fn middle_truncate_to_width(painter: &egui::Painter, text: &str, font: &FontId, max_width: f32) -> String {
    if painter.layout_no_wrap(text.to_owned(), font.clone(), Color32::WHITE).size().x <= max_width {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= 3 {
        return text.to_owned();
    }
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

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::i18n::{Language, Tr};
    use crate::state::{
        AlbumEntry, CompareChoice, GridHeader, RootEntry, Settings, SidebarData, SurroundBg, VisibleTile,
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
    fn format_helpers_cover_days_and_durations() {
        assert_eq!(format_day(0), "1970-01-01");
        assert_eq!(format_day(20_434), "2025-12-12");
        assert_eq!(format_duration(12.2), "0:12");
        assert_eq!(format_duration(75.0), "1:15");
        assert_eq!(format_duration(3661.0), "1:01:01");
    }

    #[test]
    fn grid_header_chips_and_overlay_render_cleanly() {
        let tr = Tr::new(Language::English);
        let items = sample_items();
        let data = SidebarData {
            all_count: 120,
            binned_count: 2,
            roots: vec![RootEntry {
                key: 1,
                name: "Photos".into(),
                path: PathBuf::from("/Photos"),
                count: 120,
                folders: Vec::new(),
            }],
            albums: vec![AlbumEntry { key: 5, name: "Selects".into(), count: 14 }],
            cameras: vec![("X-T5".into(), 120)],
            unknown_camera_count: 0,
            tags: vec![("night".into(), 9)],
        };
        let scope = SidebarScope::Album(5);
        let filter = crate::state::GridFilter {
            rating: RatingFilter::AtLeast(3),
            kind: KindFilter::RawOnly,
            label: Some("red".into()),
            tag: Some("night".into()),
            edited_only: true,
            hide_rejected: true,
            sort: SortMode::DateNewest,
            search: "kyoto".into(),
        };
        let headers = [GridHeader { day: 20_434, rect: [0.0, 0.0, 900.0, 26.0] }];
        let tiles = [
            VisibleTile { index: 0, rect: [10.0, 32.0, 160.0, 160.0], selected: true },
            VisibleTile { index: 1, rect: [180.0, 32.0, 160.0, 160.0], selected: false },
        ];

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
                selected_item: items.first(),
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
                grid_headers: &headers,
                visible_tiles: &tiles,
                grid_tile: 160.0,
                grid_scroll_fraction: 0.35,
                grid_date_range: Some((20_000, 20_500)),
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
                headroom: None,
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
                header_bar(ui, &mut st, &frame, &mut out);
                scope_chip_row(ui, &frame, &mut out);
                let rect = Rect::from_min_size(Pos2::new(0.0, 60.0), Vec2::new(900.0, 500.0));
                grid_overlay(ui, rect, &frame, &mut out);
            });
            full.textures_delta.clear();
        }
    }
}
