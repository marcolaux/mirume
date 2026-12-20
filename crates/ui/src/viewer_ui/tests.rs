use std::collections::HashMap;
use std::path::PathBuf;

use egui::Shape;
use mirume_core::catalog;

use super::*;
use crate::i18n::{Language, Tr};
use crate::state::{ExportResizeChoice, GridFilter, PasteToolGroup, Settings, SidebarData, SidebarScope};
use crate::theme::{Palette, SystemLook};

fn sample_item(key: i64, name: &str) -> SessionItem {
    SessionItem {
        key,
        root_key: 1,
        path: PathBuf::from(format!("/photos/{name}")),
        rel_path: name.to_owned(),
        kind: MediaKind::Raw,
        size: 24_000_000,
        modified: None,
        modified_secs: None,
        pixel_size: Some((6000, 4000)),
        orientation: Some(1),
        rating: Some(4),
        is_rejected: false,
        label: Some("blue".to_owned()),
        camera_make: Some("Fujifilm".to_owned()),
        camera_model: Some("X-T5".to_owned()),
        has_edit: true,
        has_note: false,
        is_binned: false,
        duration_seconds: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn test_frame<'a>(
    tr: &'a Tr,
    palette: &'a Palette,
    sidebar_data: &'a SidebarData,
    scope: &'a SidebarScope,
    filter: &'a GridFilter,
    tabs: &'a [TabHeader],
    items: &'a [SessionItem],
    thumbs: &'a HashMap<i64, egui::TextureId>,
) -> Frame<'a> {
    Frame {
        tr,
        palette,
        roots: &[],
        sidebar_data,
        scope,
        filter,
        tabs,
        items,
        total_items: items.len(),
        selected_index: items.first().map(|_| 0),
        selected_count: usize::from(!items.is_empty()),
        selected_total_bytes: items.first().map_or(0, |i| i.size),
        selected_items: items.get(..1).unwrap_or(&[]),
        selected_item: items.first(),
        selected_exif: None,
        selected_note: Some("Golden hour"),
        selected_tags: &[],
        selected_snapshots: &[],
        selected_copies: &[],
        active_copy_id: None,
        styles: &[],
        has_copied_recipe: true,
        history_entries: &[],
        history_cursor: 0,
        viewing: true,
        split_active: false,
        last_scan: None,
        progress: None,
        grid_headers: &[],
        visible_tiles: &[],
        day_bands: &[],
        grid_visible_fraction: 1.0,
        grid_tile: 160.0,
        grid_scroll_fraction: 0.0,
        grid_date_range: None,
        filmstrip_thumbs: thumbs,
        filmstrip_thumb_sizes: {
            static EMPTY: std::sync::OnceLock<HashMap<i64, [u32; 2]>> = std::sync::OnceLock::new();
            EMPTY.get_or_init(HashMap::new)
        },
        viewer_zoom_pct: Some(100),
        viewer_visible_rect: [0.0, 0.0, 1.0, 1.0],
        compare: CompareChoice::Split(0.5),
        surround_bg: SurroundBg::Dark,
        histogram: None,
        video_playing: Some(true),
        video_time: Some((14.0, 95.0)),
        video_muted: false,
        video_volume: 0.75,
        log_label: Some("S-Log3"),
        recipe: None,
        can_undo_edit: true,
        can_redo_edit: false,
        full_screen: false,
        mac: true,
        leading_inset: 84.0,
        surface: "Rgba16Float",
        headroom: Some(2.0),
        fps: Some(120.0),
        cache_bytes: 12_500_000,
        team_status: None,
        updates_available: false,
        app_version: "0.0.0",
        settings: Settings::default(),
    }
}

#[test]
fn extension_replacement_and_timecode_formatting() {
    assert_eq!(replace_extension("DSCF1234.jpg", "tiff"), "DSCF1234.tiff");
    assert_eq!(replace_extension("portrait", "png"), "portrait.png");
    assert_eq!(replace_extension(".hidden", "jpg"), ".hidden.jpg");
    assert_eq!(replace_extension("   ", "jpg"), "");
    assert_eq!(format_mm_ss(0.0), "00:00");
    assert_eq!(format_mm_ss(65.9), "01:05");
    assert_eq!(format_mm_ss(-4.0), "00:00");
}

#[test]
fn tab_strip_viewer_and_sheets_render_in_all_modes() {
    let tr = Tr::new(Language::English);
    let sidebar_data = SidebarData::default();
    let scope = SidebarScope::default();
    let filter = GridFilter::default();
    let items = vec![sample_item(1, "DSCF0001.RAF"), sample_item(2, "DSCF0002.RAF")];
    let mut thumbs = HashMap::new();
    thumbs.insert(1, egui::TextureId::Managed(1));
    let tabs = [
        TabHeader { id: 1, title: "All Media".into(), kind: TabKind::Grid, active: false, filtered: true },
        TabHeader { id: 2, title: "DSCF0001.RAF".into(), kind: TabKind::Viewer, active: true, filtered: false },
    ];

    for dark in [true, false] {
        let palette = Palette::new(SystemLook { dark, accent: None });
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx, &palette);

        for (edge, pinned, focus_mode, multi_tab) in [
            (FilmstripEdge::Left, false, false, false),
            (FilmstripEdge::Left, true, false, false),
            (FilmstripEdge::Bottom, true, false, true),
            (FilmstripEdge::Bottom, false, false, false),
            (FilmstripEdge::Left, false, true, false),
        ] {
            let mut st = WindowUi {
                filmstrip_edge: edge,
                filmstrip_pinned: pinned,
                focus_mode,
                ..WindowUi::default()
            };
            st.export_sheet.open = true;
            st.export_sheet.batch_count = if multi_tab { 4 } else { 1 };
            st.export_sheet.resize = ExportResizeChoice::LongEdge;
            st.export_sheet.filename = "DSCF0001.jpg".into();
            st.export_sheet.destination = Some(PathBuf::from("/tmp"));
            st.paste_sheet.open = true;
            st.note_popover_open = true;

            let tab_slice = if multi_tab { &tabs[..] } else { &tabs[..1] };
            let f = test_frame(&tr, &palette, &sidebar_data, &scope, &filter, tab_slice, &items, &thumbs);
            let mut out = Output::default();
            let mut photo_rect = Rect::NOTHING;

            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
                ..egui::RawInput::default()
            };
            let mut full = ctx.run_ui(raw, |ui| {
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let mut rect = ui.max_rect();
                    if multi_tab && !st.focus_mode {
                        let tab_rect = Rect::from_min_max(rect.min, Pos2::new(rect.max.x, rect.min.y + TAB_STRIP_HEIGHT));
                        workspace_tab_strip(ui, tab_rect, &st, &f, &mut out);
                        rect = Rect::from_min_max(Pos2::new(rect.min.x, tab_rect.max.y), rect.max);
                    }
                    photo_rect = viewer_area(ui, rect, &mut st, &f, &mut out);
                });
                note_popover(ui.ctx(), &mut st, &f, &mut out);
                export_sheet(ui.ctx(), &mut st, &f, &mut out);
                paste_edits_sheet(ui.ctx(), &mut st, &f, &mut out);
            });
            full.textures_delta.clear();

            assert!(photo_rect.width() > 100.0, "photo rect too narrow: {photo_rect:?}");
            assert!(photo_rect.height() > 100.0, "photo rect too short: {photo_rect:?}");
            if !pinned && !multi_tab {
                assert_eq!(photo_rect, Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0)));
            }
        }
    }
}

#[test]
fn filmstrip_edge_peek_overlays_without_resizing_and_pinned_docks() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let sidebar_data = SidebarData::default();
    let scope = SidebarScope::default();
    let filter = GridFilter::default();
    let items = vec![sample_item(1, "DSCF0001.RAF"), sample_item(2, "DSCF0002.RAF")];
    let thumbs = HashMap::new();
    let tabs = [TabHeader { id: 1, title: "All Media".into(), kind: TabKind::Viewer, active: true, filtered: false }];
    let f = test_frame(&tr, &palette, &sidebar_data, &scope, &filter, &tabs, &items, &thumbs);

    // Unpinned default: hovering inside Left EDGE_PEEK_ZONE triggers peek without resizing photo_rect.
    let ctx = egui::Context::default();
    let mut st = WindowUi::default();
    assert!(!st.filmstrip_pinned);
    assert!(!st.filmstrip_peeked);

    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));
    let mut raw = egui::RawInput { screen_rect: Some(screen), ..egui::RawInput::default() };
    raw.events.push(egui::Event::PointerMoved(Pos2::new(6.0, 400.0)));
    let mut out = Output::default();
    let mut photo_rect = Rect::NOTHING;
    let mut full = ctx.run_ui(raw, |ui| {
        egui::CentralPanel::no_frame().show(ui, |ui| {
            photo_rect = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut out);
        });
    });
    full.textures_delta.clear();
    assert!(st.filmstrip_peeked, "hovering near left edge should peek filmstrip");
    assert_eq!(photo_rect, screen, "edge-peek filmstrip must never resize photo_rect");

    // Pinned mode: docks beside photo and shrinks photo_rect cleanly by filmstrip_left_width.
    let ctx2 = egui::Context::default();
    let mut st2 = WindowUi { filmstrip_pinned: true, filmstrip_left_width: 140.0, ..WindowUi::default() };
    let mut out2 = Output::default();
    let mut photo_rect2 = Rect::NOTHING;
    let raw2 = egui::RawInput { screen_rect: Some(screen), ..egui::RawInput::default() };
    let mut full2 = ctx2.run_ui(raw2, |ui| {
        egui::CentralPanel::no_frame().show(ui, |ui| {
            photo_rect2 = viewer_area(ui, ui.max_rect(), &mut st2, &f, &mut out2);
        });
    });
    full2.textures_delta.clear();
    assert!((photo_rect2.min.x - 140.0).abs() < 1.5, "pinned left filmstrip should dock cleanly: {photo_rect2:?}");
    assert_eq!(photo_rect2.height(), screen.height(), "viewer photo should use full vertical height");
}

#[test]
fn note_popover_autosaves_on_return_esc_and_click_outside() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let sidebar_data = SidebarData::default();
    let scope = SidebarScope::default();
    let filter = GridFilter::default();
    let items = vec![sample_item(1, "DSCF0001.RAF")];
    let thumbs = HashMap::new();
    let tabs = [TabHeader { id: 1, title: "All Media".into(), kind: TabKind::Grid, active: true, filtered: false }];
    let f = test_frame(&tr, &palette, &sidebar_data, &scope, &filter, &tabs, &items, &thumbs);

    // 1. Return saves trimmed draft and closes.
    let ctx = egui::Context::default();
    let mut st = WindowUi { note_popover_open: true, ..WindowUi::default() };
    let mut out = Output::default();
    let mut raw = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
        ..egui::RawInput::default()
    };
    raw.events.push(egui::Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    let mut full = ctx.run_ui(raw, |ui| {
        note_popover(ui.ctx(), &mut st, &f, &mut out);
    });
    full.textures_delta.clear();
    assert!(!st.note_popover_open);
    assert_eq!(out.actions, vec![Action::SaveNote("Golden hour".to_owned())]);

    // 2. Escape autosaves trimmed draft (and empty draft clears note) instead of discarding!
    let mut st2 = WindowUi {
        note_popover_open: true,
        notes_item_key: Some(1),
        notes_draft: "  Keep exposure +0.7 EV  ".to_owned(),
        ..WindowUi::default()
    };
    let mut out2 = Output::default();
    let mut raw2 = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
        ..egui::RawInput::default()
    };
    raw2.events.push(egui::Event::Key {
        key: Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    let mut full2 = ctx.run_ui(raw2, |ui| {
        note_popover(ui.ctx(), &mut st2, &f, &mut out2);
    });
    full2.textures_delta.clear();
    assert!(!st2.note_popover_open);
    assert_eq!(out2.actions, vec![Action::SaveNote("Keep exposure +0.7 EV".to_owned())]);

    // 3. Clicking outside the popover autosaves (with whitespace-only clearing the note).
    let ctx3 = egui::Context::default();
    let mut st3 = WindowUi {
        note_popover_open: true,
        notes_item_key: Some(1),
        notes_draft: "   ".to_owned(),
        ..WindowUi::default()
    };
    let mut out3 = Output::default();
    let mut raw3 = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
        ..egui::RawInput::default()
    };
    let outside = Pos2::new(30.0, 30.0);
    raw3.events.push(egui::Event::PointerMoved(outside));
    raw3.events.push(egui::Event::PointerButton {
        pos: outside,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    let mut full3 = ctx3.run_ui(raw3, |ui| {
        note_popover(ui.ctx(), &mut st3, &f, &mut out3);
    });
    full3.textures_delta.clear();
    assert!(!st3.note_popover_open);
    assert_eq!(out3.actions, vec![Action::SaveNote(String::new())]);
}

#[test]
fn viewer_scroll_gestures_video_single_click_and_still_calm_canvas() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let sidebar_data = SidebarData::default();
    let scope = SidebarScope::default();
    let filter = GridFilter::default();
    let items = vec![sample_item(1, "DSCF0001.RAF"), sample_item(2, "DSCF0002.RAF")];
    let thumbs = HashMap::new();
    let tabs = [TabHeader { id: 1, title: "All Media".into(), kind: TabKind::Viewer, active: true, filtered: false }];
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));

    // 1. Zoomed in: two-finger trackpad scroll pans (`Action::ViewerPan`), while Cmd+scroll zooms (`Action::ViewerZoom`).
    let mut f_zoomed = test_frame(&tr, &palette, &sidebar_data, &scope, &filter, &tabs, &items, &thumbs);
    f_zoomed.video_playing = None;
    f_zoomed.viewer_zoom_pct = Some(200);
    f_zoomed.compare = CompareChoice::Off;

    let ctx = egui::Context::default();
    let mut st = WindowUi { inspector: true, ..WindowUi::default() };
    let mut raw_pan = egui::RawInput { screen_rect: Some(screen), ..egui::RawInput::default() };
    raw_pan.events.push(egui::Event::PointerMoved(Pos2::new(640.0, 400.0)));
    raw_pan.events.push(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: Vec2::new(-18.0, 24.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Trackpad,
        modifiers: Modifiers::NONE,
    });
    let mut out_pan = Output::default();
    let mut full = ctx.run_ui(raw_pan, |ui| {
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let _ = viewer_area(ui, ui.max_rect(), &mut st, &f_zoomed, &mut out_pan);
        });
    });
    full.textures_delta.clear();
    assert!(
        out_pan.actions.contains(&Action::ViewerPan { delta: [-18.0, 24.0] }),
        "zoomed two-finger scroll should pan, got {:?}",
        out_pan.actions
    );
    // Still-photo Viewer HUD & Two-Home Rule: on a still photo with `st.inspector = true`
    // and `compare = Off`, the StatusStrip lives in the open right Inspector header, so
    // only the Back pill + floating bottom pill emit 2 glass primitives over the photo.
    assert_eq!(out_pan.glass_primitives.len(), 2);

    // Cmd+scroll zooms even when zoomed in.
    let mut raw_cmd_zoom = egui::RawInput {
        screen_rect: Some(screen),
        ..egui::RawInput::default()
    };
    raw_cmd_zoom.events.push(egui::Event::PointerMoved(Pos2::new(640.0, 400.0)));
    raw_cmd_zoom.events.push(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: Vec2::new(0.0, 30.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Trackpad,
        modifiers: Modifiers { command: true, ..Modifiers::NONE },
    });
    let mut out_zoom = Output::default();
    let mut full_z = ctx.run_ui(raw_cmd_zoom, |ui| {
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let _ = viewer_area(ui, ui.max_rect(), &mut st, &f_zoomed, &mut out_zoom);
        });
    });
    full_z.textures_delta.clear();
    assert!(
        out_zoom.actions.iter().any(|a| matches!(a, Action::ViewerZoom { .. })),
        "Cmd+scroll should zoom, got {:?}",
        out_zoom.actions
    );

    // 2. At Fit on still photo: discrete vertical wheel step >= 12 pt navigates next/previous photo.
    let mut f_fit = f_zoomed;
    f_fit.viewer_zoom_pct = None;
    let mut raw_step = egui::RawInput { screen_rect: Some(screen), ..egui::RawInput::default() };
    raw_step.events.push(egui::Event::PointerMoved(Pos2::new(640.0, 400.0)));
    raw_step.events.push(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: Vec2::new(0.0, -24.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
        modifiers: Modifiers::NONE,
    });
    let mut out_step = Output::default();
    let mut full_s = ctx.run_ui(raw_step, |ui| {
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let _ = viewer_area(ui, ui.max_rect(), &mut st, &f_fit, &mut out_step);
        });
    });
    full_s.textures_delta.clear();
    assert!(
        out_step.actions.contains(&Action::Command(catalog::SELECT_NEXT, Vec::new())),
        "discrete downward wheel step at Fit should select next photo, got {:?}",
        out_step.actions
    );

    // 3. Video single-click on canvas toggles play/pause.
    let ctx_vid = egui::Context::default();
    let mut f_vid = f_fit;
    f_vid.video_playing = Some(true);
    let mut st_vid = WindowUi::default();
    let click_pos = Pos2::new(640.0, 400.0);
    // Warm-up layout pass so egui registers `viewer-canvas` before press + release.
    let mut d_warm = ctx_vid.run_ui(
        egui::RawInput { screen_rect: Some(screen), ..egui::RawInput::default() },
        |ui| {
            let mut o = Output::default();
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_area(ui, ui.max_rect(), &mut st_vid, &f_vid, &mut o);
            });
        },
    );
    d_warm.textures_delta.clear();

    let mut raw_down = egui::RawInput { screen_rect: Some(screen), ..egui::RawInput::default() };
    raw_down.events.push(egui::Event::PointerMoved(click_pos));
    raw_down.events.push(egui::Event::PointerButton {
        pos: click_pos,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    let mut d0 = ctx_vid.run_ui(raw_down, |ui| {
        let mut o = Output::default();
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let _ = viewer_area(ui, ui.max_rect(), &mut st_vid, &f_vid, &mut o);
        });
    });
    d0.textures_delta.clear();

    let mut raw_up = egui::RawInput { screen_rect: Some(screen), ..egui::RawInput::default() };
    raw_up.events.push(egui::Event::PointerButton {
        pos: click_pos,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    let mut out_click = Output::default();
    let mut d1 = ctx_vid.run_ui(raw_up, |ui| {
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let _ = viewer_area(ui, ui.max_rect(), &mut st_vid, &f_vid, &mut out_click);
        });
    });
    d1.textures_delta.clear();
    assert!(
        out_click.actions.contains(&Action::VideoTogglePlay),
        "single-clicking video canvas should toggle play/pause, got {:?}",
        out_click.actions
    );
}

#[test]
fn split_wipe_maps_through_viewer_image_rect_and_paste_sheet_exposes_28_tools() {
    assert_eq!(FILMSTRIP_PEEK_ZONE, 44.0);

    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let sidebar_data = SidebarData::default();
    let scope = SidebarScope::default();
    let filter = GridFilter::default();
    let items = vec![sample_item(1, "DSCF0001.RAF")];
    let thumbs = HashMap::new();
    let tabs = [TabHeader { id: 1, title: "All Media".into(), kind: TabKind::Viewer, active: true, filtered: false }];
    let mut f = test_frame(&tr, &palette, &sidebar_data, &scope, &filter, &tabs, &items, &thumbs);
    f.video_playing = None;
    f.compare = CompareChoice::Split(0.5);

    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));
    // Pillarbox portrait image rect: x in 440..840 (width = 400, center = 640).
    let img_rect = Rect::from_min_max(Pos2::new(440.0, 50.0), Pos2::new(840.0, 750.0));
    let mut st = WindowUi::default();
    st.extra.viewer_image_rect = Some(img_rect);

    // First verify 28-tool `paste_edits_sheet` activates `use_tool_mask` and defaults to `modified_mask`.
    st.paste_sheet.open = true;
    st.paste_sheet.modified_mask = PasteToolGroup::Exposure.bit() | PasteToolGroup::FilmLuts.bit();
    st.paste_sheet.use_tool_mask = false;
    let ctx_paste = egui::Context::default();
    let mut out_paste = Output::default();
    let mut dp = ctx_paste.run_ui(
        egui::RawInput { screen_rect: Some(screen), ..egui::RawInput::default() },
        |ui| {
            paste_edits_sheet(ui.ctx(), &mut st, &f, &mut out_paste);
        },
    );
    dp.textures_delta.clear();
    assert!(st.paste_sheet.use_tool_mask, "paste_edits_sheet must activate 28-tool mask mode");
    assert_eq!(
        st.paste_sheet.tool_mask,
        PasteToolGroup::Exposure.bit() | PasteToolGroup::FilmLuts.bit()
    );
    st.paste_sheet.open = false;

    // Now warm up `viewer_area` so `viewer-split-divider` hit rect is registered, then drag from x=640
    // to x=644 (raw_pos = 204/400 = 0.51 -> within ±0.015 snap -> 0.5), and to x=740 (300/400 = 0.75).
    let ctx = egui::Context::default();
    let mut dw = ctx.run_ui(
        egui::RawInput { screen_rect: Some(screen), ..egui::RawInput::default() },
        |ui| {
            let mut o = Output::default();
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut o);
            });
        },
    );
    dw.textures_delta.clear();

    let start = Pos2::new(640.0, 400.0);
    let mut r0 = egui::RawInput { screen_rect: Some(screen), ..egui::RawInput::default() };
    r0.events.push(egui::Event::PointerMoved(start));
    r0.events.push(egui::Event::PointerButton {
        pos: start,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    let mut out0 = Output::default();
    let mut d0 = ctx.run_ui(r0, |ui| {
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut out0);
        });
    });
    d0.textures_delta.clear();

    // Cross egui's 8 pt drag hysteresis first (`x=740` -> `0.75` in 440..840 image_rect, NOT `740/1280`!),
    // then drag back to `x=644` (`204/400 = 0.51`, within `±0.015` snap -> `0.5`).
    let three_quarter = Pos2::new(740.0, 400.0);
    let mut r1 = egui::RawInput { screen_rect: Some(screen), ..egui::RawInput::default() };
    r1.events.push(egui::Event::PointerMoved(three_quarter));
    let mut out1 = Output::default();
    let mut d1 = ctx.run_ui(r1, |ui| {
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut out1);
        });
    });
    d1.textures_delta.clear();
    assert!(
        out1.actions.iter().any(|a| matches!(a, Action::SetCompare(CompareChoice::Split(p)) if (*p - 0.75).abs() < 1e-3)),
        "split wipe at x=740 inside 440..840 image_rect must emit Split(0.75), got {:?}",
        out1.actions
    );

    let near_center = Pos2::new(644.0, 400.0);
    let mut r2 = egui::RawInput { screen_rect: Some(screen), ..egui::RawInput::default() };
    r2.events.push(egui::Event::PointerMoved(near_center));
    let mut out2 = Output::default();
    let mut d2 = ctx.run_ui(r2, |ui| {
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut out2);
        });
    });
    d2.textures_delta.clear();
    assert!(
        out2.actions.contains(&Action::SetCompare(CompareChoice::Split(0.5))),
        "split wipe within ±0.015 of center should snap to 0.5, got {:?}",
        out2.actions
    );
}

#[test]
fn trackpad_precise_scroll_ignored_at_fit_and_discrete_wheel_accumulates_detent() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let sidebar_data = SidebarData::default();
    let scope = SidebarScope::default();
    let filter = GridFilter::default();
    let items = vec![sample_item(1, "DSCF0001.RAF"), sample_item(2, "DSCF0002.RAF")];
    let thumbs = HashMap::new();
    let tabs = [TabHeader { id: 1, title: "All Media".into(), kind: TabKind::Viewer, active: true, filtered: false }];
    let mut f = test_frame(&tr, &palette, &sidebar_data, &scope, &filter, &tabs, &items, &thumbs);
    f.video_playing = None;
    f.viewer_zoom_pct = None;
    f.compare = CompareChoice::Off;
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));

    // 1. Trackpad / precise scroll at Fit NEVER triggers SELECT_NEXT / SELECT_PREVIOUS.
    let ctx = egui::Context::default();
    let mut st_precise = WindowUi::default();
    st_precise.extra.scroll_event_is_precise = true;
    let mut raw_t = egui::RawInput {
        screen_rect: Some(screen),
        time: Some(0.1),
        ..Default::default()
    };
    raw_t.events.push(egui::Event::PointerMoved(Pos2::new(640.0, 400.0)));
    raw_t.events.push(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: Vec2::new(0.0, -80.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Trackpad,
        modifiers: Modifiers::NONE,
    });
    let mut out_t = Output::default();
    let mut full_t = ctx.run_ui(raw_t, |ui| {
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let _ = viewer_area(ui, ui.max_rect(), &mut st_precise, &f, &mut out_t);
        });
    });
    full_t.textures_delta.clear();
    assert!(
        !out_t.actions.contains(&Action::Command(catalog::SELECT_NEXT, Vec::new()))
            && !out_t.actions.contains(&Action::Command(catalog::SELECT_PREVIOUS, Vec::new())),
        "precise trackpad scroll at Fit must not change photos: {:?}",
        out_t.actions
    );

    // 2. Discrete wheel (`scroll_event_is_precise = false`, `MouseWheelSource::Wheel`) accumulates to 24.0 detent.
    let mut st_disc = WindowUi::default();
    st_disc.extra.scroll_event_is_precise = false;
    let mut raw_1 = egui::RawInput {
        screen_rect: Some(screen),
        time: Some(0.2),
        ..Default::default()
    };
    raw_1.events.push(egui::Event::PointerMoved(Pos2::new(640.0, 400.0)));
    raw_1.events.push(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: Vec2::new(0.0, -14.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: Modifiers::NONE,
    });
    let mut out_1 = Output::default();
    let mut full_1 = ctx.run_ui(raw_1, |ui| {
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let _ = viewer_area(ui, ui.max_rect(), &mut st_disc, &f, &mut out_1);
        });
    });
    full_1.textures_delta.clear();
    assert!(
        !out_1.actions.contains(&Action::Command(catalog::SELECT_NEXT, Vec::new())),
        "sub-detent -14 pt discrete wheel should accumulate first"
    );

    let mut raw_2 = egui::RawInput {
        screen_rect: Some(screen),
        time: Some(0.25),
        ..Default::default()
    };
    raw_2.events.push(egui::Event::PointerMoved(Pos2::new(640.0, 400.0)));
    raw_2.events.push(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: Vec2::new(0.0, -14.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: Modifiers::NONE,
    });
    let mut out_2 = Output::default();
    let mut full_2 = ctx.run_ui(raw_2, |ui| {
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let _ = viewer_area(ui, ui.max_rect(), &mut st_disc, &f, &mut out_2);
        });
    });
    full_2.textures_delta.clear();
    assert_eq!(
        out_2
            .actions
            .iter()
            .filter(|a| **a == Action::Command(catalog::SELECT_NEXT, Vec::new()))
            .count(),
        1,
        "accumulated 28 pt discrete wheel should emit exactly 1 SELECT_NEXT"
    );
}

#[test]
fn viewer_shortcuts_swallow_tab_support_delete_video_skip_day_nav_and_tabs() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let sidebar_data = SidebarData::default();
    let scope = SidebarScope::default();
    let filter = GridFilter::default();
    let items = vec![sample_item(1, "CLIP_0001.MOV")];
    let thumbs = HashMap::new();
    let tabs = [TabHeader { id: 1, title: "All Media".into(), kind: TabKind::Viewer, active: true, filtered: false }];
    let f = test_frame(&tr, &palette, &sidebar_data, &scope, &filter, &tabs, &items, &thumbs);
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));

    // 1. Unfocused viewer pane suppresses all shortcuts.
    let ctx = egui::Context::default();
    let mut st_unfocused = WindowUi {
        rendering_pane_focused: false,
        ..WindowUi::default()
    };
    let mut raw_u = egui::RawInput {
        screen_rect: Some(screen),
        ..Default::default()
    };
    raw_u.events.push(egui::Event::Key {
        key: Key::Delete,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    let mut out_u = Output::default();
    let mut full_u = ctx.run_ui(raw_u, |ui| {
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let _ = viewer_area(ui, ui.max_rect(), &mut st_unfocused, &f, &mut out_u);
        });
    });
    full_u.textures_delta.clear();
    assert!(out_u.actions.is_empty());

    // 2. Focused video viewer: bare `,`/`.` and `⌘←`/`⌘→` emit ±5s VideoStepSecs,
    //    `Delete`/`Backspace` never emits ToggleBin (image removal is Grid-only),
    //    `⌥↑/↓` emits NavigateDay, `⌘2` emits SelectTabByIndex(1),
    //    and `Tab` is swallowed cleanly.
    let mut st = WindowUi {
        rendering_pane_focused: true,
        ..WindowUi::default()
    };
    let mut raw = egui::RawInput {
        screen_rect: Some(screen),
        ..Default::default()
    };
    for (key, modifiers) in [
        (Key::Comma, Modifiers::NONE),
        (Key::Period, Modifiers::NONE),
        (Key::ArrowLeft, Modifiers { command: true, ..Modifiers::NONE }),
        (Key::ArrowRight, Modifiers { command: true, ..Modifiers::NONE }),
        (Key::Delete, Modifiers::NONE),
        (Key::Backspace, Modifiers::NONE),
        (Key::Backspace, Modifiers { command: true, ..Modifiers::NONE }),
        (Key::ArrowUp, Modifiers { alt: true, ..Modifiers::NONE }),
        (Key::ArrowDown, Modifiers { alt: true, ..Modifiers::NONE }),
        (Key::Num2, Modifiers { command: true, ..Modifiers::NONE }),
        (Key::Tab, Modifiers::NONE),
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
    let mut tab_still_unconsumed = true;
    let mut full = ctx.run_ui(raw, |ui| {
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut out);
            tab_still_unconsumed = ui.ctx().input_mut(|i| i.consume_key(Modifiers::NONE, Key::Tab));
        });
    });
    full.textures_delta.clear();

    assert!(!tab_still_unconsumed, "Viewer must swallow Key::Tab so focus cycling does not steal keys");
    assert_eq!(
        out.actions.iter().filter(|a| **a == Action::VideoStepSecs(-5.0)).count(),
        2
    );
    assert_eq!(
        out.actions.iter().filter(|a| **a == Action::VideoStepSecs(5.0)).count(),
        2
    );
    assert!(
        !out.actions.contains(&Action::ToggleBin),
        "Backspace/Delete/Cmd+Backspace in Viewer must never remove images"
    );
    assert!(out.actions.contains(&Action::NavigateDay(-1)));
    assert!(out.actions.contains(&Action::NavigateDay(1)));
    assert!(out.actions.contains(&Action::SelectTabByIndex(1)));
}

#[test]
fn filmstrip_card_drag_populates_keys_and_tab_strip_never_hijacks_tab_drag() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let sidebar_data = SidebarData::default();
    let scope = SidebarScope::default();
    let filter = GridFilter::default();
    let items = vec![sample_item(42, "DSCF0042.RAF"), sample_item(43, "DSCF0043.RAF")];
    let thumbs = HashMap::new();
    let tabs = [
        TabHeader { id: 1, title: "All Media".into(), kind: TabKind::Grid, active: false, filtered: false },
        TabHeader { id: 2, title: "DSCF0042.RAF".into(), kind: TabKind::Viewer, active: true, filtered: false },
    ];
    let mut f = test_frame(&tr, &palette, &sidebar_data, &scope, &filter, &tabs, &items, &thumbs);
    f.video_playing = None;
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));

    // 1. Dragging a filmstrip card > 6 pt populates `st.filmstrip_drag_keys` with `item.key`.
    let ctx = egui::Context::default();
    let mut st = WindowUi {
        filmstrip_pinned: true,
        filmstrip_edge: FilmstripEdge::Left,
        filmstrip_left_width: 120.0,
        ..WindowUi::default()
    };
    let card_center = Pos2::new(60.0, 48.0);
    let drag_to = Pos2::new(180.0, 120.0);
    // Warm-up layout pass
    let mut dw = ctx.run_ui(
        egui::RawInput { screen_rect: Some(screen), ..Default::default() },
        |ui| {
            let mut o = Output::default();
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut o);
            });
        },
    );
    dw.textures_delta.clear();

    let mut d0 = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            events: vec![
                egui::Event::PointerMoved(card_center),
                egui::Event::PointerButton {
                    pos: card_center,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
            ..Default::default()
        },
        |ui| {
            let mut o = Output::default();
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut o);
            });
        },
    );
    d0.textures_delta.clear();

    let mut d1 = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            events: vec![egui::Event::PointerMoved(drag_to)],
            ..Default::default()
        },
        |ui| {
            let mut o = Output::default();
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut o);
            });
        },
    );
    d1.textures_delta.clear();
    assert_eq!(st.filmstrip_drag_keys, vec![42]);

    // 2. Dragging across a tab pill in `workspace_tab_strip` must NEVER trigger `StartWindowDrag`.
    let ctx_tab = egui::Context::default();
    let tab_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, TAB_STRIP_HEIGHT));
    let st_tab = WindowUi { sidebar: true, ..WindowUi::default() };
    let tab_pt = Pos2::new(60.0, 14.0);
    let tab_drag = Pos2::new(90.0, 14.0);
    let mut out_tab = Output::default();
    for events in [
        vec![],
        vec![
            egui::Event::PointerMoved(tab_pt),
            egui::Event::PointerButton {
                pos: tab_pt,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
        vec![egui::Event::PointerMoved(tab_drag)],
    ] {
        let mut full = ctx_tab.run_ui(
            egui::RawInput { screen_rect: Some(screen), events, ..Default::default() },
            |ui| {
                workspace_tab_strip(ui, tab_rect, &st_tab, &f, &mut out_tab);
            },
        );
        full.textures_delta.clear();
    }
    assert!(
        !out_tab.actions.contains(&Action::StartWindowDrag),
        "dragging a tab pill must never hijack into StartWindowDrag: {:?}",
        out_tab.actions
    );

    // 3. Filmstrip card context menu emits `OpenItemInNewTab(item.key)` and `OpenItemInSplit(item.key)`.
    let mut st_ctx = WindowUi {
        filmstrip_pinned: true,
        filmstrip_edge: FilmstripEdge::Left,
        filmstrip_left_width: 120.0,
        ..WindowUi::default()
    };
    let ctx_menu = egui::Context::default();
    let mut out_menu = Output::default();
    for (t, events) in [
        (0.0, vec![]),
        (
            0.05,
            vec![
                egui::Event::PointerMoved(card_center),
                egui::Event::PointerButton {
                    pos: card_center,
                    button: egui::PointerButton::Secondary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
        ),
        (
            0.08,
            vec![egui::Event::PointerButton {
                pos: card_center,
                button: egui::PointerButton::Secondary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
        ),
    ] {
        let mut full_cm = ctx_menu.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(t),
                events,
                ..Default::default()
            },
            |ui| {
                let mut o = Output::default();
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let _ = viewer_area(ui, ui.max_rect(), &mut st_ctx, &f, &mut o);
                });
            },
        );
        full_cm.textures_delta.clear();
    }
    // Render one frame to capture context menu shapes & locate "Open in New Tab".
    let mut full_open = ctx_menu.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            time: Some(0.10),
            ..Default::default()
        },
        |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_area(ui, ui.max_rect(), &mut st_ctx, &f, &mut out_menu);
            });
        },
    );
    full_open.textures_delta.clear();
    let mut menu_btn_pos = None;
    fn find_text_center(shape: &Shape, needle: &str, out: &mut Option<Pos2>) {
        match shape {
            Shape::Vec(v) => v.iter().for_each(|s| find_text_center(s, needle, out)),
            Shape::Text(ts) if ts.galley.text() == needle => {
                *out = Some(Pos2::new(ts.pos.x + ts.galley.size().x * 0.5, ts.pos.y + ts.galley.size().y * 0.5));
            }
            _ => {}
        }
    }
    let target_label = tr.t("sidebar-open-new-tab");
    for cs in &full_open.shapes {
        find_text_center(&cs.shape, &target_label, &mut menu_btn_pos);
    }
    if let Some(btn_pos) = menu_btn_pos {
        let mut click_out = Output::default();
        for (t, pressed) in [(0.12, true), (0.14, false)] {
            let mut f_click = ctx_menu.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(t),
                    events: vec![
                        egui::Event::PointerMoved(btn_pos),
                        egui::Event::PointerButton {
                            pos: btn_pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::no_frame().show(ui, |ui| {
                        let _ = viewer_area(ui, ui.max_rect(), &mut st_ctx, &f, &mut click_out);
                    });
                },
            );
            f_click.textures_delta.clear();
        }
        assert!(
            click_out.actions.contains(&Action::OpenItemInNewTab(42)),
            "filmstrip context menu should emit OpenItemInNewTab(42), got {:?}",
            click_out.actions
        );
    } else {
        panic!("expected filmstrip context menu item {target_label:?}");
    }
}

#[test]
fn status_strip_two_home_placement_and_wake_on_rating_or_switcher_change() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let sidebar_data = SidebarData::default();
    let scope = SidebarScope::default();
    let filter = GridFilter::default();
    let mut items = vec![sample_item(1, "DSCF0001.RAF")];
    items[0].rating = Some(0);
    let thumbs = HashMap::new();
    let tabs = [TabHeader { id: 1, title: "All Media".into(), kind: TabKind::Viewer, active: true, filtered: false }];
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));

    fn collect_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, Pos2)> {
        let mut out = Vec::new();
        fn walk(shape: &Shape, out: &mut Vec<(String, Pos2)>) {
            match shape {
                Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                Shape::Text(ts) => out.push((ts.galley.text().to_owned(), ts.pos)),
                _ => {}
            }
        }
        for cs in shapes {
            walk(&cs.shape, &mut out);
        }
        out
    }

    // 1. Right sidebar OPEN in full view -> JPG|RAW + rating live in Inspector top header (right edge),
    //    and are NOT duplicated in the floating top pill over the photo.
    let ctx_open = egui::Context::default();
    let mut st_open = WindowUi { sidebar: false, inspector: true, ..WindowUi::default() };
    st_open.extra.reduce_motion = true;
    st_open.extra.raw_jpg_paired_keys.insert(1);
    let mut f_open = test_frame(&tr, &palette, &sidebar_data, &scope, &filter, &tabs, &items, &thumbs);
    f_open.video_playing = None;
    let mut out_open = Output::default();
    let mut full_open = ctx_open.run_ui(
        egui::RawInput { screen_rect: Some(screen), time: Some(0.1), ..Default::default() },
        |ui| {
            out_open = crate::chrome::show(ui, &mut st_open, f_open);
        },
    );
    full_open.textures_delta.clear();
    let texts_open = collect_texts(&full_open.shapes);
    let jpg_top_positions: Vec<Pos2> =
        texts_open.iter().filter(|(t, p)| t == "JPG" && p.y < 34.0).map(|(_, p)| *p).collect();
    let raw_top_positions: Vec<Pos2> =
        texts_open.iter().filter(|(t, p)| t == "RAW" && p.y < 34.0).map(|(_, p)| *p).collect();
    assert_eq!(
        jpg_top_positions.len(),
        1,
        "JPG should appear once in the top band (in right sidebar header), got {jpg_top_positions:?}"
    );
    assert_eq!(
        raw_top_positions.len(),
        1,
        "RAW should appear once in the top band (in right sidebar header), got {raw_top_positions:?}"
    );
    assert!(
        jpg_top_positions[0].x > 950.0 && raw_top_positions[0].x > 950.0,
        "JPG|RAW switcher must sit in the top of the right sidebar, not over the photo: jpg={:?}, raw={:?}",
        jpg_top_positions[0],
        raw_top_positions[0]
    );

    // 2. Right sidebar COLLAPSED and pointer idle (chrome faded out):
    //    changing rating or JPG/RAW wakes the top status pill and starts animations!
    let ctx_idle = egui::Context::default();
    let mut st_idle = WindowUi { sidebar: false, inspector: false, ..WindowUi::default() };
    st_idle.extra.raw_jpg_paired_keys.insert(1);
    st_idle.viewer_chrome_last_active = Some(Instant::now() - Duration::from_secs(5));
    st_idle.viewer_last_pointer = Some(Pos2::new(640.0, 400.0));
    let pane_id = st_idle.extra.workspace_tree.focused_pane_id;

    // Establish baseline while idle so chrome_alpha reaches 0.0.
    let mut f_idle = test_frame(&tr, &palette, &sidebar_data, &scope, &filter, &tabs, &items, &thumbs);
    f_idle.video_playing = None;
    f_idle.compare = CompareChoice::Off;
    for t in [1.0, 2.0] {
        let mut out = Output::default();
        let mut full = ctx_idle.run_ui(
            egui::RawInput { screen_rect: Some(screen), time: Some(t), ..Default::default() },
            |ui| {
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let _ = viewer_area(ui, ui.max_rect(), &mut st_idle, &f_idle, &mut out);
                });
            },
        );
        full.textures_delta.clear();
        if t == 2.0 {
            assert!(
                out.glass_primitives.is_empty(),
                "idle collapsed viewer should hide chrome before rating change, got {}",
                out.glass_primitives.len()
            );
        }
    }

    // Now rate the item 4 stars -> top pill wakes (1 glass pill ONLY, bottom bar stays hidden!) & animates.
    items[0].rating = Some(4);
    let mut f_rated = test_frame(&tr, &palette, &sidebar_data, &scope, &filter, &tabs, &items, &thumbs);
    f_rated.video_playing = None;
    f_rated.compare = CompareChoice::Off;
    let mut out_rated = Output::default();
    let mut full_rated = ctx_idle.run_ui(
        egui::RawInput { screen_rect: Some(screen), time: Some(2.1), ..Default::default() },
        |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_area(ui, ui.max_rect(), &mut st_idle, &f_rated, &mut out_rated);
            });
        },
    );
    full_rated.textures_delta.clear();
    let rated_texts = collect_texts(&full_rated.shapes);
    assert!(
        rated_texts.iter().any(|(t, p)| t == "RAW" && p.y < 40.0),
        "woken top pill should display JPG/RAW switcher at top, got {rated_texts:?}"
    );
    assert_eq!(
        out_rated.glass_primitives.len(),
        1,
        "rating while idle should wake ONLY the top status pill (not bottom toolbar)"
    );
    assert!(
        crate::status_strip::has_active_animation(&ctx_idle, pane_id),
        "rating change must trigger active star celebration & glitter animation"
    );

    // Now toggle JPG/RAW while still collapsed -> switcher celebration triggers too.
    st_idle.extra.showing_jpeg_companion = true;
    let mut out_pair = Output::default();
    let mut full_pair = ctx_idle.run_ui(
        egui::RawInput { screen_rect: Some(screen), time: Some(3.6), ..Default::default() },
        |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_area(ui, ui.max_rect(), &mut st_idle, &f_rated, &mut out_pair);
            });
        },
    );
    full_pair.textures_delta.clear();
    assert!(
        crate::status_strip::has_active_animation(&ctx_idle, pane_id),
        "toggling JPG/RAW must trigger active switcher celebration & sparkle burst"
    );
    // After animation lifetime elapses, zero active animations remain (0% idle CPU).
    let mut out_done = Output::default();
    let mut full_done = ctx_idle.run_ui(
        egui::RawInput { screen_rect: Some(screen), time: Some(6.0), ..Default::default() },
        |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_area(ui, ui.max_rect(), &mut st_idle, &f_rated, &mut out_done);
            });
        },
    );
    full_done.textures_delta.clear();
    assert!(
        !crate::status_strip::has_active_animation(&ctx_idle, pane_id),
        "animations must expire cleanly for 0% idle CPU"
    );

    // 3. Video LOG | 709 switcher wakes & animates on LOG change in Focus Mode when sidebar is collapsed.
    let ctx_vid = egui::Context::default();
    let mut st_vid = WindowUi { sidebar: false, inspector: false, focus_mode: true, ..WindowUi::default() };
    st_vid.viewer_chrome_last_active = Some(Instant::now() - Duration::from_secs(5));
    st_vid.viewer_last_pointer = Some(Pos2::new(640.0, 400.0));
    let vid_pane_id = st_vid.extra.workspace_tree.focused_pane_id;
    let vid_items = vec![sample_item(9, "CLIP0001.MOV")];
    let mut f_vid = test_frame(&tr, &palette, &sidebar_data, &scope, &filter, &tabs, &vid_items, &thumbs);
    f_vid.video_playing = Some(true);
    f_vid.log_label = None;
    for t in [1.0, 2.0] {
        let mut out = Output::default();
        let mut full = ctx_vid.run_ui(
            egui::RawInput { screen_rect: Some(screen), time: Some(t), ..Default::default() },
            |ui| {
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let _ = viewer_area(ui, ui.max_rect(), &mut st_vid, &f_vid, &mut out);
                });
            },
        );
        full.textures_delta.clear();
    }
    f_vid.log_label = Some("V-Log");
    let mut out_vid = Output::default();
    let mut full_vid = ctx_vid.run_ui(
        egui::RawInput { screen_rect: Some(screen), time: Some(2.1), ..Default::default() },
        |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_area(ui, ui.max_rect(), &mut st_vid, &f_vid, &mut out_vid);
            });
        },
    );
    full_vid.textures_delta.clear();
    let vid_texts = collect_texts(&full_vid.shapes);
    assert!(
        vid_texts.iter().any(|(t, p)| t == "LOG" && p.y < 40.0)
            && vid_texts.iter().any(|(t, p)| t == "709" && p.y < 40.0),
        "Focus Mode top pill must wake with LOG|709 switcher when LOG changes, got {vid_texts:?}"
    );
    assert!(
        crate::status_strip::has_active_animation(&ctx_vid, vid_pane_id),
        "LOG -> 709 change must trigger switcher celebration animation"
    );

    // 4. Unpaired still (no JPG/RAW pair) still shows its current format badge in the status strip.
    let ctx_unpaired = egui::Context::default();
    let mut st_unpaired = WindowUi { sidebar: false, inspector: true, ..WindowUi::default() };
    st_unpaired.extra.reduce_motion = true;
    let mut jpg_item = sample_item(55, "IMG_5555.jpeg");
    jpg_item.kind = MediaKind::Image;
    let jpg_items = vec![jpg_item];
    let mut f_unpaired = test_frame(&tr, &palette, &sidebar_data, &scope, &filter, &tabs, &jpg_items, &thumbs);
    f_unpaired.video_playing = None;
    let mut full_unpaired = ctx_unpaired.run_ui(
        egui::RawInput { screen_rect: Some(screen), time: Some(0.1), ..Default::default() },
        |ui| {
            let _ = crate::chrome::show(ui, &mut st_unpaired, f_unpaired);
        },
    );
    full_unpaired.textures_delta.clear();
    let unpaired_texts = collect_texts(&full_unpaired.shapes);
    assert!(
        unpaired_texts.iter().any(|(t, p)| t == "JPG" && p.x > 950.0 && p.y < 34.0),
        "unpaired JPEG still should show JPG format badge in right sidebar header, got {unpaired_texts:?}"
    );
    assert!(
        !unpaired_texts.iter().any(|(t, p)| t == "RAW" && p.y < 34.0),
        "unpaired JPEG still must not show RAW switcher option, got {unpaired_texts:?}"
    );
}

#[test]
fn space_drag_and_middle_drag_pan_when_zoomed_in_even_during_mask_and_layer_editing() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let sidebar_data = SidebarData::default();
    let scope = SidebarScope::default();
    let filter = GridFilter::default();
    let tabs = vec![TabHeader { id: 1, title: "Viewer".into(), kind: TabKind::Viewer, active: true, filtered: false }];
    let items = vec![sample_item(1, "IMG_0001.jpg"), sample_item(2, "IMG_0002.jpg")];
    let thumbs = HashMap::new();
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));

    // 1) Zoomed in with MaskBrush active: Space + left-click drag pans without painting or advancing photo!
    let ctx = egui::Context::default();
    let mut st = WindowUi {
        sidebar: false,
        inspector: false,
        overlay_tool: OverlayTool::MaskBrush,
        active_layer_idx: Some(0),
        ..WindowUi::default()
    };
    st.extra.viewer_image_rect = Some(Rect::from_min_size(Pos2::new(-300.0, -200.0), Vec2::new(2000.0, 1400.0)));
    let mut f = test_frame(&tr, &palette, &sidebar_data, &scope, &filter, &tabs, &items, &thumbs);
    f.video_playing = None;
    f.viewer_zoom_pct = Some(200);
    f.viewer_visible_rect = [0.2, 0.2, 0.5, 0.5];

    // Warm-up layout pass.
    let mut w = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), time: Some(0.1), ..Default::default() }, |ui| {
        let mut o = Output::default();
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut o);
        });
    });
    w.textures_delta.clear();

    // Press Space + Primary at (640, 400) and drag to (700, 435).
    let mut raw_press = egui::RawInput { screen_rect: Some(screen), time: Some(0.2), ..Default::default() };
    raw_press.events.push(egui::Event::Key {
        key: Key::Space,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    raw_press.events.push(egui::Event::PointerMoved(Pos2::new(640.0, 400.0)));
    raw_press.events.push(egui::Event::PointerButton {
        pos: Pos2::new(640.0, 400.0),
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    let mut out_press = Output::default();
    let mut fp = ctx.run_ui(raw_press, |ui| {
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut out_press);
        });
    });
    fp.textures_delta.clear();
    assert!(
        !out_press.actions.iter().any(|a| matches!(a, Action::BrushDab { .. } | Action::Command(catalog::SELECT_NEXT, _))),
        "Space + Primary press in MaskBrush must not paint or step photo, got {:?}",
        out_press.actions
    );

    let mut raw_move = egui::RawInput { screen_rect: Some(screen), time: Some(0.25), ..Default::default() };
    raw_move.events.push(egui::Event::PointerMoved(Pos2::new(700.0, 435.0)));
    let mut out_move = Output::default();
    let mut fm = ctx.run_ui(raw_move, |ui| {
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut out_move);
        });
    });
    fm.textures_delta.clear();
    assert!(
        out_move.actions.contains(&Action::ViewerPan { delta: [60.0, 35.0] }),
        "Space + Primary drag in MaskBrush must emit ViewerPan, got {:?}",
        out_move.actions
    );
    assert!(
        !out_move.actions.iter().any(|a| matches!(a, Action::BrushDab { .. })),
        "Space + Primary drag in MaskBrush must not paint brush dabs, got {:?}",
        out_move.actions
    );

    // Release Space while STILL holding Primary and moving -> must keep panning without painting!
    let mut raw_cont = egui::RawInput { screen_rect: Some(screen), time: Some(0.30), ..Default::default() };
    raw_cont.events.push(egui::Event::Key {
        key: Key::Space,
        physical_key: None,
        pressed: false,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    raw_cont.events.push(egui::Event::PointerMoved(Pos2::new(720.0, 445.0)));
    let mut out_cont = Output::default();
    let mut fc = ctx.run_ui(raw_cont, |ui| {
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut out_cont);
        });
    });
    fc.textures_delta.clear();
    assert!(
        out_cont.actions.contains(&Action::ViewerPan { delta: [20.0, 10.0] }),
        "releasing Space mid-drag must continue panning until Primary release, got {:?}",
        out_cont.actions
    );
    assert!(
        !out_cont.actions.iter().any(|a| matches!(a, Action::BrushDab { .. })),
        "releasing Space mid-drag must not paint brush dabs, got {:?}",
        out_cont.actions
    );

    // Release Primary.
    let mut raw_rel = egui::RawInput { screen_rect: Some(screen), time: Some(0.35), ..Default::default() };
    raw_rel.events.push(egui::Event::PointerButton {
        pos: Pos2::new(720.0, 445.0),
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    let mut fr = ctx.run_ui(raw_rel, |ui| {
        let mut o = Output::default();
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut o);
        });
    });
    fr.textures_delta.clear();

    // 2) Middle-click drag in Crop and MaskLinear (WITHOUT Space) pans without editing!
    for tool in [OverlayTool::Crop, OverlayTool::MaskLinear, OverlayTool::MaskBrush] {
        st.overlay_tool = tool;
        let mut raw_mp = egui::RawInput { screen_rect: Some(screen), time: Some(0.5), ..Default::default() };
        raw_mp.events.push(egui::Event::PointerMoved(Pos2::new(600.0, 400.0)));
        raw_mp.events.push(egui::Event::PointerButton {
            pos: Pos2::new(600.0, 400.0),
            button: egui::PointerButton::Middle,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        let mut out_mp = Output::default();
        let mut fmp = ctx.run_ui(raw_mp, |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut out_mp);
            });
        });
        fmp.textures_delta.clear();

        let mut raw_mm = egui::RawInput { screen_rect: Some(screen), time: Some(0.55), ..Default::default() };
        raw_mm.events.push(egui::Event::PointerMoved(Pos2::new(645.0, 380.0)));
        let mut out_mm = Output::default();
        let mut fmm = ctx.run_ui(raw_mm, |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut out_mm);
            });
        });
        fmm.textures_delta.clear();
        assert!(
            out_mm.actions.contains(&Action::ViewerPan { delta: [45.0, -20.0] }),
            "Middle-click drag in {tool:?} must emit ViewerPan, got {:?}",
            out_mm.actions
        );
        assert!(
            !out_mm.actions.iter().any(|a| matches!(
                a,
                Action::BrushDab { .. } | Action::DevelopPreview { .. } | Action::DevelopCommit(_)
            )),
            "Middle-click drag in {tool:?} must not edit tool/mask, got {:?}",
            out_mm.actions
        );

        let mut raw_mr = egui::RawInput { screen_rect: Some(screen), time: Some(0.60), ..Default::default() };
        raw_mr.events.push(egui::Event::PointerButton {
            pos: Pos2::new(645.0, 380.0),
            button: egui::PointerButton::Middle,
            pressed: false,
            modifiers: Modifiers::NONE,
        });
        let mut fmr = ctx.run_ui(raw_mr, |ui| {
            let mut o = Output::default();
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut o);
            });
        });
        fmr.textures_delta.clear();
    }

    // 3) Zoomed in with OverlayTool::None: pressing Space must NOT advance to next photo;
    //    Cmd+- zooms out and Cmd+0 resets to Fit.
    st.overlay_tool = OverlayTool::None;
    let mut raw_sp = egui::RawInput { screen_rect: Some(screen), time: Some(0.70), ..Default::default() };
    raw_sp.events.push(egui::Event::Key {
        key: Key::Space,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    raw_sp.events.push(egui::Event::Key {
        key: Key::Minus,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers { command: true, ..Default::default() },
    });
    let mut out_sp = Output::default();
    let mut fsp = ctx.run_ui(raw_sp, |ui| {
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let _ = viewer_area(ui, ui.max_rect(), &mut st, &f, &mut out_sp);
        });
    });
    fsp.textures_delta.clear();
    assert!(
        !out_sp.actions.contains(&Action::Command(catalog::SELECT_NEXT, Vec::new())),
        "Space while zoomed in must not advance to next photo, got {:?}",
        out_sp.actions
    );
    assert!(
        out_sp.actions.iter().any(|a| matches!(a, Action::ViewerZoomStep { factor, .. } if *factor < 1.0)),
        "Cmd+- must emit zoom-out ViewerZoomStep action, got {:?}",
        out_sp.actions
    );
}
