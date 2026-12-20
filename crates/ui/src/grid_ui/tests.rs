use std::collections::HashMap;
use std::path::PathBuf;

use mirume_core::MediaKind;
use mirume_session::Item as SessionItem;

use super::toolbar::render_tile_size_row;
use super::*;
use crate::i18n::{Language, Tr};
use crate::state::{
    AlbumEntry, CompareChoice, DayBand, GridFilter, GridHeader, KindFilter, RatingFilter, RootEntry, Settings,
    SidebarData, SortMode, SurroundBg, VisibleTile,
};
use crate::theme::{Palette, SystemLook};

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
        binned_bytes: 50_000_000,
        os_trash_count: 1,
        os_trash_bytes: 25_000_000,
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
    // even inside an RTL parent! Clicking small icon emits smooth `GridZoom` zoom-out (`1/GRID_ZOOM_STEP`),
    // clicking large icon emits smooth `GridZoom` zoom-in (`GRID_ZOOM_STEP`).
    let sm_click = Pos2::new(row_rect.left() + 9.0, row_rect.center().y);
    let lg_click = Pos2::new(row_rect.right() - 9.0, row_rect.center().y);
    for (click_pt, expected_factor) in [(sm_click, 1.0 / GRID_ZOOM_STEP), (lg_click, GRID_ZOOM_STEP)] {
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
            click_out.actions.iter().any(
                |a| matches!(a, Action::GridZoom { factor, pos: None } if (*factor - expected_factor).abs() < 1e-4)
            ),
            "clicking icon at {click_pt:?} should emit GridZoom {{ factor: {expected_factor}, pos: None }}, got {:?}",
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
    let opt_cmd = egui::Modifiers { command: true, alt: true, ..Default::default() };

    // 1. macOS in Grid: bare Backspace and Delete do NOT cull or trash images.
    for key in [Key::Backspace, Key::Delete] {
        let (st, out) = run_key(true, KeyboardFocusArea::Grid, key, none, false);
        assert!(st.confirm_trash.is_none(), "macOS bare {key:?} must not prompt to trash");
        assert!(!out.actions.contains(&Action::ToggleBin), "macOS bare {key:?} must not cull");
    }

    // 2. macOS in Library Grid: Cmd+Backspace performs instant non-destructive Move to Culled (zero modal friction).
    let (st_mac, out_mac) = run_key(true, KeyboardFocusArea::Grid, Key::Backspace, cmd, false);
    assert!(st_mac.confirm_trash.is_none());
    assert!(!st_mac.has_open_modal());
    assert!(out_mac.actions.contains(&Action::ToggleBin));

    // 3. Non-macOS in Library Grid: bare Backspace and Delete perform instant Move to Culled.
    for key in [Key::Backspace, Key::Delete] {
        let (st_win, out_win) = run_key(false, KeyboardFocusArea::Grid, key, none, false);
        assert!(st_win.confirm_trash.is_none());
        assert!(
            out_win.actions.contains(&Action::ToggleBin),
            "non-macOS {key:?} in Grid must cull immediately"
        );
    }

    // 4. Focus outside Grid (Sidebar, Inspector, Viewer): neither Backspace/Delete nor Cmd+Backspace acts.
    for area in [KeyboardFocusArea::Sidebar, KeyboardFocusArea::Inspector, KeyboardFocusArea::Viewer] {
        let (st_m, out_m) = run_key(true, area, Key::Backspace, cmd, false);
        assert!(st_m.confirm_trash.is_none(), "macOS Cmd+Backspace must be ignored in {area:?}");
        assert!(!out_m.actions.contains(&Action::ToggleBin));

        let (st_w, out_w) = run_key(false, area, Key::Backspace, none, false);
        assert!(st_w.confirm_trash.is_none(), "non-macOS Backspace must be ignored in {area:?}");
        assert!(!out_w.actions.contains(&Action::ToggleBin));
    }

    // 5. Already-culled item + Cmd+Backspace escalates to OS Trash confirmation (RequestConfirmTrashSelected).
    let (_st_esc, out_esc) = run_key(true, KeyboardFocusArea::Grid, Key::Backspace, cmd, true);
    assert!(out_esc.actions.contains(&Action::RequestConfirmTrashSelected));

    // 6. Option+Cmd+Backspace in Library Grid directly requests OS Trash confirmation.
    let (_st_direct, out_direct) = run_key(true, KeyboardFocusArea::Grid, Key::Backspace, opt_cmd, false);
    assert!(out_direct.actions.contains(&Action::RequestConfirmTrashSelected));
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
