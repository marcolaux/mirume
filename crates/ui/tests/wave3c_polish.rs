//! Wave 3 — Track 3C regression tests:
//! 1. Liquid Glass Active Canvas Tool HUD (`Brush`, `Heal`, `Linear`, `Eyedropper`, etc.):
//!    renders tool name, hints, Liquid Glass pill (honoring `reduce_transparency` and
//!    surround luminance), and 1-click `Done` button that exits cleanly without triggering
//!    an underlying canvas dab or sample.
//! 2. Survey View parity (`ad9b104`) + canonical `mirume_viewer::multi_grid_rects` identity:
//!    rejected `✕` badge, hover `×` "Remove from selection" button emitting toggle click.
//! 3. Empty Bin HIG confirmation sheet in `grid_ui`: Destructive on LEFT, default Cancel
//!    on RIGHT, `Enter`/`Esc` cancel safely, `⌘⌫` confirms.
//! 4. Viewer bottom pill narrow (`< 460 px`) compact `•••` overflow menu + surround-aware
//!    Side-by-Side divider + Crop dark halo + DateTimelineScroller drag callout + vector
//!    `paste_edits_sheet` checkboxes.

use std::collections::HashMap;
use std::path::PathBuf;

use mirume_core::MediaKind;
use mirume_gpu::liquid_glass::GlassShape;
use mirume_session::Item as SessionItem;
use mirume_ui::dialogs;
use mirume_ui::egui::{self, Color32, Event, Key, Modifiers, PointerButton, Pos2, Rect, Shape, Vec2};
use mirume_ui::grid_ui;
use mirume_ui::i18n::{Language, Tr};
use mirume_ui::overlays;
use mirume_ui::state::{
    Action, CompareChoice, DayBand, Frame, GridFilter, Output, OverlayTool, PasteToolGroup, Settings,
    SidebarData, SidebarScope, SortMode, SurroundBg, TabHeader, TabKind, WindowUi,
};
use mirume_ui::theme::{self, Palette, SystemLook};
use mirume_ui::viewer_ui;

fn sample_item(key: i64, name: &str, rejected: bool) -> SessionItem {
    SessionItem {
        key,
        root_key: 1,
        path: PathBuf::from(format!("/Photos/{name}")),
        rel_path: name.to_owned(),
        kind: MediaKind::Raw,
        size: 32_000_000,
        modified: None,
        modified_secs: None,
        pixel_size: Some((6000, 4000)),
        orientation: Some(1),
        rating: Some(3),
        is_rejected: rejected,
        label: None,
        camera_make: Some("FUJIFILM".into()),
        camera_model: Some("X-T5".into()),
        has_edit: true,
        has_note: false,
        is_binned: false,
        duration_seconds: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn make_frame<'a>(
    tr: &'a Tr,
    palette: &'a Palette,
    roots: &'a [PathBuf],
    sidebar_data: &'a SidebarData,
    scope: &'a SidebarScope,
    filter: &'a GridFilter,
    tabs: &'a [TabHeader],
    items: &'a [SessionItem],
    day_bands: &'a [DayBand],
    thumbs: &'a HashMap<i64, egui::TextureId>,
    thumb_sizes: &'a HashMap<i64, [u32; 2]>,
    viewing: bool,
    surround_bg: SurroundBg,
    compare: CompareChoice,
    settings: Settings,
) -> Frame<'a> {
    Frame {
        tr,
        palette,
        roots,
        sidebar_data,
        scope,
        filter,
        tabs,
        items,
        total_items: items.len(),
        selected_index: items.first().map(|_| 0),
        selected_count: items.len(),
        selected_total_bytes: items.iter().map(|i| i.size).sum(),
        selected_items: items,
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
        viewing,
        split_active: false,
        last_scan: None,
        progress: None,
        grid_headers: &[],
        visible_tiles: &[],
        day_bands,
        grid_visible_fraction: 0.25,
        grid_tile: 160.0,
        grid_scroll_fraction: 0.2,
        grid_date_range: None,
        filmstrip_thumbs: thumbs,
        filmstrip_thumb_sizes: thumb_sizes,
        viewer_zoom_pct: None,
        viewer_visible_rect: [0.0, 0.0, 1.0, 1.0],
        compare,
        surround_bg,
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
        leading_inset: 84.0,
        surface: "Rgba16Float",
        headroom: None,
        fps: Some(120.0),
        cache_bytes: 0,
        team_status: None,
        updates_available: false,
        app_version: "0.2.1",
        settings,
    }
}

fn collect_text_boxes(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, Rect)> {
    fn walk(shape: &Shape, out: &mut Vec<(String, Rect)>) {
        match shape {
            Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
            Shape::Text(ts) => {
                let rect = Rect::from_min_size(ts.pos, ts.galley.size());
                out.push((ts.galley.text().to_owned(), rect));
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for cs in shapes {
        walk(&cs.shape, &mut out);
    }
    out
}

fn collect_shapes_flat(shapes: &[egui::epaint::ClippedShape]) -> Vec<Shape> {
    fn walk(shape: &Shape, out: &mut Vec<Shape>) {
        match shape {
            Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
            other => out.push(other.clone()),
        }
    }
    let mut out = Vec::new();
    for cs in shapes {
        walk(&cs.shape, &mut out);
    }
    out
}

#[test]
fn active_canvas_tool_hud_renders_and_exits_on_done_click_for_brush_heal_linear_eyedropper() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let roots = vec![PathBuf::from("/Photos")];
    let sd = SidebarData::default();
    let scope = SidebarScope::AllMedia;
    let filter = GridFilter::default();
    let tabs = [TabHeader { id: 1, title: "Viewer".into(), kind: TabKind::Viewer, active: true, filtered: false }];
    let items = [sample_item(1, "DSC0001.RAF", false)];
    let thumbs = HashMap::new();
    let sizes = HashMap::new();
    let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 760.0));

    let cases = [
        (OverlayTool::MaskBrush, "Brush", "Erase"),
        (OverlayTool::Heal, "Heal", "Source"),
        (OverlayTool::MaskLinear, "Linear Gradient", "Drag to place"),
        (OverlayTool::EyedropperWb, "WB Eyedropper", "Click neutral area"),
    ];

    for (tool, expected_name, expected_hint_substr) in cases {
        let ctx = egui::Context::default();
        theme::apply(&ctx, &palette);
        let f = make_frame(
            &tr,
            &palette,
            &roots,
            &sd,
            &scope,
            &filter,
            &tabs,
            &items,
            &[],
            &thumbs,
            &sizes,
            true,
            SurroundBg::LightGrey,
            CompareChoice::Off,
            Settings { liquid_glass_transparency: true, ..Settings::default() },
        );
        let mut st = WindowUi {
            overlay_tool: tool,
            rendering_pane_focused: true,
            ..WindowUi::default()
        };

        // Frame 1: render Active Canvas Tool HUD and verify Liquid Glass capsule + tool name + hint + Done button.
        let mut out_warm = Output::default();
        let mut full_warm = ctx.run_ui(
            egui::RawInput { screen_rect: Some(viewport), time: Some(0.1), ..Default::default() },
            |ui| {
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let _ = overlays::show_canvas_overlays(ui, viewport, &mut st, &f, &mut out_warm);
                });
            },
        );
        full_warm.textures_delta.clear();

        assert!(
            out_warm
                .glass_primitives
                .iter()
                .any(|g| g.shape == GlassShape::Capsule && g.is_light_surround),
            "{tool:?} HUD must emit a surround-aware Liquid Glass capsule"
        );

        let texts = collect_text_boxes(&full_warm.shapes);
        assert!(
            texts.iter().any(|(t, _)| t == expected_name),
            "{tool:?} HUD must display tool name {expected_name:?}, got {:?}",
            texts.iter().map(|(t, _)| t).collect::<Vec<_>>()
        );
        assert!(
            texts.iter().any(|(t, _)| t.contains(expected_hint_substr)),
            "{tool:?} HUD must display hint containing {expected_hint_substr:?}, got {:?}",
            texts.iter().map(|(t, _)| t).collect::<Vec<_>>()
        );
        let done_pos = texts
            .iter()
            .find(|(t, _)| t == "Done")
            .map(|(_, r)| r.center())
            .expect("Active Canvas Tool HUD must render a Done button");

        // Frame 2 & 3: click `Done` -> exits cleanly with `SetOverlayTool(OverlayTool::None)`
        // and NEVER fires an underlying brush dab or eyedropper sample!
        let mut click_out = Output::default();
        for (t, pressed) in [(0.15, true), (0.18, false)] {
            let mut raw = egui::RawInput { screen_rect: Some(viewport), time: Some(t), ..Default::default() };
            raw.events.push(Event::PointerMoved(done_pos));
            raw.events.push(Event::PointerButton {
                pos: done_pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
            let mut full = ctx.run_ui(raw, |ui| {
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let _ = overlays::show_canvas_overlays(ui, viewport, &mut st, &f, &mut click_out);
                });
            });
            full.textures_delta.clear();
        }

        assert_eq!(st.overlay_tool, OverlayTool::None, "clicking Done must exit {tool:?}");
        assert!(
            click_out.actions.contains(&Action::SetOverlayTool(OverlayTool::None)),
            "clicking Done on {tool:?} must emit SetOverlayTool(None), got {:?}",
            click_out.actions
        );
        assert!(
            !click_out.actions.iter().any(|a| matches!(
                a,
                Action::BrushDab { .. }
                    | Action::PickWhiteBalanceAt(_)
                    | Action::EnsureRetouchLayer { .. }
                    | Action::DevelopCommit(_)
            )),
            "clicking Done on {tool:?} must not trigger canvas tool action underneath: {:?}",
            click_out.actions
        );
    }

    // Verify `reduce_transparency` suppresses GPU GlassPrimitives while keeping HUD readable.
    let ctx_rt = egui::Context::default();
    theme::apply(&ctx_rt, &palette);
    let f_rt = make_frame(
        &tr,
        &palette,
        &roots,
        &sd,
        &scope,
        &filter,
        &tabs,
        &items,
        &[],
        &thumbs,
        &sizes,
        true,
        SurroundBg::Dark,
        CompareChoice::Off,
        Settings { liquid_glass_transparency: true, ..Settings::default() },
    );
    let mut st_rt = WindowUi {
        overlay_tool: OverlayTool::MaskBrush,
        rendering_pane_focused: true,
        ..WindowUi::default()
    };
    st_rt.extra.reduce_transparency = true;
    let mut out_rt = Output::default();
    let mut full_rt = ctx_rt.run_ui(
        egui::RawInput { screen_rect: Some(viewport), time: Some(0.1), ..Default::default() },
        |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = overlays::show_canvas_overlays(ui, viewport, &mut st_rt, &f_rt, &mut out_rt);
            });
        },
    );
    full_rt.textures_delta.clear();
    assert!(
        out_rt.glass_primitives.is_empty(),
        "reduce_transparency must emit 0 GPU GlassPrimitives for Active Canvas Tool HUD"
    );
}

#[test]
fn survey_view_rejected_badge_hover_remove_action_and_canonical_multi_grid_rects() {
    // 1. Canonical `mirume_viewer::multi_grid_rects` identity (re-exported via `viewer_ui`).
    assert_eq!(viewer_ui::MULTI_PAD_TOP_PTS, mirume_viewer::MULTI_PAD_TOP_PTS);
    assert_eq!(viewer_ui::MULTI_PAD_BOTTOM_PTS, mirume_viewer::MULTI_PAD_BOTTOM_PTS);
    assert_eq!(viewer_ui::MULTI_PAD_SIDE_PTS, mirume_viewer::MULTI_PAD_SIDE_PTS);
    assert_eq!(viewer_ui::MULTI_GAP_PTS, mirume_viewer::MULTI_GAP_PTS);
    assert_eq!(viewer_ui::MULTI_MIN_CELL_PTS, mirume_viewer::MULTI_MIN_CELL_PTS);
    let vp = [0.0, 0.0, 1200.0, 800.0];
    let from_ui = viewer_ui::multi_grid_rects(
        3,
        vp,
        viewer_ui::MULTI_PAD_TOP_PTS,
        viewer_ui::MULTI_PAD_BOTTOM_PTS,
        viewer_ui::MULTI_PAD_SIDE_PTS,
        viewer_ui::MULTI_GAP_PTS,
        viewer_ui::MULTI_MIN_CELL_PTS,
        0.0,
    );
    let from_viewer = mirume_viewer::multi_grid_rects(
        3,
        vp,
        mirume_viewer::MULTI_PAD_TOP_PTS,
        mirume_viewer::MULTI_PAD_BOTTOM_PTS,
        mirume_viewer::MULTI_PAD_SIDE_PTS,
        mirume_viewer::MULTI_GAP_PTS,
        mirume_viewer::MULTI_MIN_CELL_PTS,
        0.0,
    );
    assert_eq!(from_ui, from_viewer);

    // 2. Survey View rejected `✕` badge + hover `×` "Remove from selection" action.
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let roots = vec![PathBuf::from("/Photos")];
    let sd = SidebarData::default();
    let scope = SidebarScope::AllMedia;
    let filter = GridFilter::default();
    let tabs = [TabHeader { id: 1, title: "Survey".into(), kind: TabKind::Viewer, active: true, filtered: false }];
    let items = vec![
        sample_item(10, "KEEP_001.RAF", false),
        sample_item(20, "REJECT_002.RAF", true),
    ];
    let thumbs = HashMap::new();
    let sizes = HashMap::new();
    let f = make_frame(
        &tr,
        &palette,
        &roots,
        &sd,
        &scope,
        &filter,
        &tabs,
        &items,
        &[],
        &thumbs,
        &sizes,
        true,
        SurroundBg::Dark,
        CompareChoice::Off,
        Settings::default(),
    );

    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0));
    let ctx = egui::Context::default();
    theme::apply(&ctx, &palette);
    let mut st = WindowUi {
        rendering_pane_focused: true,
        ..WindowUi::default()
    };
    st.extra.reduce_motion = true;
    st.extra.focused_multi_viewer_items = items.clone();

    let layout = viewer_ui::multi_grid_rects(
        2,
        [0.0, 0.0, 1200.0, 800.0],
        viewer_ui::MULTI_PAD_TOP_PTS,
        viewer_ui::MULTI_PAD_BOTTOM_PTS,
        viewer_ui::MULTI_PAD_SIDE_PTS,
        viewer_ui::MULTI_GAP_PTS,
        viewer_ui::MULTI_MIN_CELL_PTS,
        0.0,
    );
    let cell1 = layout.cells[1];
    let cell1_rect = Rect::from_min_size(Pos2::new(cell1[0], cell1[1]), Vec2::new(cell1[2], cell1[3]));
    let remove_btn_center = Pos2::new(cell1_rect.max.x - 16.0, cell1_rect.min.y + 16.0);

    // Warm-up hover over rejected tile #2 -> verify crimson reject badge & hover `×` button render.
    let mut out_hov = Output::default();
    let mut full_hov = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            time: Some(0.1),
            events: vec![Event::PointerMoved(remove_btn_center)],
            ..Default::default()
        },
        |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_ui::viewer_area(ui, screen, &mut st, &f, &mut out_hov);
            });
        },
    );
    full_hov.textures_delta.clear();

    let shapes = collect_shapes_flat(&full_hov.shapes);
    let top_left_rej_zone = Rect::from_min_size(cell1_rect.min, Vec2::splat(36.0));
    let has_danger_reject_badge = shapes.iter().any(|s| match s {
        Shape::LineSegment { points, stroke } => {
            stroke.color == palette.danger
                && top_left_rej_zone.contains(points[0])
                && top_left_rej_zone.contains(points[1])
        }
        Shape::Path(ps) => {
            ps.stroke.color == egui::epaint::ColorMode::Solid(palette.danger)
                && ps.points.iter().any(|pt| top_left_rej_zone.contains(*pt))
        }
        _ => false,
    });
    assert!(
        has_danger_reject_badge,
        "rejected Survey View tile must render a crimson ✕ badge in its top-left corner"
    );

    // Click the hover `×` corner button on tile #2 -> emits toggle deselect for file_key 20!
    let mut out_click = Output::default();
    for (t, pressed) in [(0.15, true), (0.18, false)] {
        let mut full = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(t),
                events: vec![
                    Event::PointerMoved(remove_btn_center),
                    Event::PointerButton {
                        pos: remove_btn_center,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let _ = viewer_ui::viewer_area(ui, screen, &mut st, &f, &mut out_click);
                });
            },
        );
        full.textures_delta.clear();
    }

    assert!(
        out_click.actions.iter().any(|a| matches!(
            a,
            Action::ViewerMultiClick { file_key: 20, double: false, toggle: true, .. }
        )),
        "clicking Survey View hover × must emit ViewerMultiClick toggle-deselect for file_key 20, got {:?}",
        out_click.actions
    );
}

#[test]
fn empty_bin_confirmation_enforces_hig_ordering_and_safe_keyboard_defaults() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let roots = vec![PathBuf::from("/Photos")];
    let sd = SidebarData { binned_count: 4, ..SidebarData::default() };
    let scope = SidebarScope::Bin;
    let filter = GridFilter::default();
    let items = [sample_item(1, "TRASH_001.RAF", false)];
    let thumbs = HashMap::new();
    let sizes = HashMap::new();
    let f = make_frame(
        &tr,
        &palette,
        &roots,
        &sd,
        &scope,
        &filter,
        &[],
        &items,
        &[],
        &thumbs,
        &sizes,
        false,
        SurroundBg::Dark,
        CompareChoice::Off,
        Settings::default(),
    );
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0));

    // 1. Visual HIG layout: Destructive "Move to Trash" button strictly to the LEFT of default "Cancel",
    // rendered at window level in `dialogs::show_all_dialogs` (works even when Viewer mode is active!).
    let ctx = egui::Context::default();
    theme::apply(&ctx, &palette);
    let confirm_state = mirume_ui::state::ConfirmTrashState {
        target: mirume_ui::state::ConfirmTrashTarget::AllCulled,
        file_count: 4,
        virtual_copy_count: 0,
        total_bytes: 64_000_000,
        single_name: None,
    };
    let mut st = WindowUi {
        confirm_trash: Some(confirm_state.clone()),
        rendering_pane_focused: true,
        ..WindowUi::default()
    };
    st.extra.reduce_motion = true;
    let mut last_shapes = Vec::new();
    for _ in 0..2 {
        let mut out = Output::default();
        let mut full = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                dialogs::show_all_dialogs(ui, &mut st, &f, &mut out);
            });
        });
        full.textures_delta.clear();
        last_shapes = full.shapes;
    }

    let texts = collect_text_boxes(&last_shapes);
    let empty_pos = texts
        .iter()
        .find(|(t, _)| t == "Move to Trash")
        .map(|(_, r)| r.center())
        .expect("Move to Trash destructive button must render");
    let cancel_pos = texts
        .iter()
        .find(|(t, _)| t == "Cancel")
        .map(|(_, r)| r.center())
        .expect("Cancel button must render");
    assert!(
        empty_pos.x + 20.0 < cancel_pos.x,
        "HIG violation: Move to Trash ({empty_pos:?}) must be strictly LEFT of Cancel ({cancel_pos:?})"
    );

    // 2. Return cancels safely; armed ⌘⌫ confirms `Action::EmptyBin`.
    for (key, mods, expect_empty_action) in [
        (Key::Enter, Modifiers::NONE, false),
        (Key::Escape, Modifiers::NONE, false),
        (Key::Backspace, Modifiers::COMMAND, true),
    ] {
        let ctx_k = egui::Context::default();
        theme::apply(&ctx_k, &palette);
        let mut st_k = WindowUi {
            confirm_trash: Some(confirm_state.clone()),
            rendering_pane_focused: true,
            ..WindowUi::default()
        };
        st_k.extra.reduce_motion = true;
        let mut out0 = Output::default();
        let mut full0 = ctx_k.run_ui(
            egui::RawInput { screen_rect: Some(screen), time: Some(0.0), ..Default::default() },
            |ui| {
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    dialogs::show_all_dialogs(ui, &mut st_k, &f, &mut out0);
                });
            },
        );
        full0.textures_delta.clear();
        assert!(st_k.confirm_trash.is_some());

        let mut raw = egui::RawInput { screen_rect: Some(screen), time: Some(0.35), ..Default::default() };
        raw.events.push(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: mods });
        let mut out_k = Output::default();
        let mut full_k = ctx_k.run_ui(raw, |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                dialogs::show_all_dialogs(ui, &mut st_k, &f, &mut out_k);
            });
        });
        full_k.textures_delta.clear();
        assert!(st_k.confirm_trash.is_none(), "{key:?} must dismiss confirm_trash sheet");
        assert_eq!(
            out_k.actions.contains(&Action::EmptyBin),
            expect_empty_action,
            "unexpected EmptyBin emission for {key:?} ({mods:?}): {:?}",
            out_k.actions
        );
    }
}

#[test]
fn viewer_bottom_pill_narrow_overflow_menu_and_surround_divider_crop_halo_timeline_drag_and_paste_checkboxes() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let roots = vec![PathBuf::from("/Photos")];
    let sd = SidebarData::default();
    let scope = SidebarScope::AllMedia;
    let filter = GridFilter { sort: SortMode::DateNewest, ..GridFilter::default() };
    let tabs = [TabHeader { id: 1, title: "Viewer".into(), kind: TabKind::Viewer, active: true, filtered: false }];
    let items = [sample_item(1, "SNOW_PEAK.RAF", false)];
    let thumbs = HashMap::new();
    let sizes = HashMap::new();

    // 1. Narrow viewer (< 460 px) renders compact `•••` overflow menu without clipping & opens diagnostics.
    {
        let narrow = Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 620.0));
        let ctx = egui::Context::default();
        theme::apply(&ctx, &palette);
        let f = make_frame(
            &tr,
            &palette,
            &roots,
            &sd,
            &scope,
            &filter,
            &tabs,
            &items,
            &[],
            &thumbs,
            &sizes,
            true,
            SurroundBg::Dark,
            CompareChoice::Off,
            Settings::default(),
        );
        let mut st = WindowUi {
            rendering_pane_focused: true,
            ..WindowUi::default()
        };
        st.extra.reduce_motion = true;

        let mut out_w = Output::default();
        let mut full_w = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(narrow),
                time: Some(0.1),
                events: vec![Event::PointerMoved(Pos2::new(200.0, 600.0))],
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let _ = viewer_ui::viewer_area(ui, narrow, &mut st, &f, &mut out_w);
                });
            },
        );
        full_w.textures_delta.clear();

        let texts = collect_text_boxes(&full_w.shapes);
        let overflow_pos = texts
            .iter()
            .find(|(t, _)| t == "•••")
            .map(|(_, r)| r.center())
            .expect("narrow (<460 px) viewer bottom pill must render compact ••• overflow button");
        // Verify the bottom pill capsule fits strictly inside the narrow 400 px viewport.
        assert!(
            out_w.glass_primitives.iter().all(|g| g.rect_px[2] <= narrow.width() + 1.0),
            "narrow viewer bottom pill must never overflow viewport width"
        );

        // Click `•••` to open the macOS overflow menu.
        let mut open_shapes = Vec::new();
        for (t, pressed) in [(0.15, true), (0.18, false)] {
            let mut o = Output::default();
            let mut full = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(narrow),
                    time: Some(t),
                    events: vec![
                        Event::PointerMoved(overflow_pos),
                        Event::PointerButton {
                            pos: overflow_pos,
                            button: PointerButton::Primary,
                            pressed,
                            modifiers: Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::no_frame().show(ui, |ui| {
                        let _ = viewer_ui::viewer_area(ui, narrow, &mut st, &f, &mut o);
                    });
                },
            );
            full.textures_delta.clear();
            open_shapes = full.shapes;
        }
        // One extra frame so popup renders its contents.
        let mut o_menu = Output::default();
        let mut full_menu = ctx.run_ui(
            egui::RawInput { screen_rect: Some(narrow), time: Some(0.20), ..Default::default() },
            |ui| {
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let _ = viewer_ui::viewer_area(ui, narrow, &mut st, &f, &mut o_menu);
                });
            },
        );
        full_menu.textures_delta.clear();
        let _ = open_shapes;
        let menu_texts = collect_text_boxes(&full_menu.shapes);
        let peaking_pos = menu_texts
            .iter()
            .find(|(t, _)| t == "Focus Peaking (P)")
            .map(|(_, r)| r.center())
            .expect("overflow ••• menu must expose Focus Peaking (P)");

        // Click "Focus Peaking (P)" inside the overflow menu -> emits `Action::SetDiagnostics`.
        let mut out_diag = Output::default();
        for (t, pressed) in [(0.22, true), (0.24, false)] {
            let mut full = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(narrow),
                    time: Some(t),
                    events: vec![
                        Event::PointerMoved(peaking_pos),
                        Event::PointerButton {
                            pos: peaking_pos,
                            button: PointerButton::Primary,
                            pressed,
                            modifiers: Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::no_frame().show(ui, |ui| {
                        let _ = viewer_ui::viewer_area(ui, narrow, &mut st, &f, &mut out_diag);
                    });
                },
            );
            full.textures_delta.clear();
        }
        assert!(
            out_diag
                .actions
                .iter()
                .any(|a| matches!(a, Action::SetDiagnostics(d) if d.focus_peaking)),
            "clicking Focus Peaking in ••• overflow menu must emit SetDiagnostics(focus_peaking=true), got {:?}",
            out_diag.actions
        );
    }

    // 2. Side-by-Side Compare divider switches color on Light vs Dark surround.
    {
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0));
        for (bg, expected_col) in [
            (SurroundBg::White, Color32::from_black_alpha(120)),
            (SurroundBg::Black, Color32::from_white_alpha(120)),
        ] {
            let ctx = egui::Context::default();
            theme::apply(&ctx, &palette);
            let f = make_frame(
                &tr,
                &palette,
                &roots,
                &sd,
                &scope,
                &filter,
                &tabs,
                &items,
                &[],
                &thumbs,
                &sizes,
                true,
                bg,
                CompareChoice::SideBySide,
                Settings::default(),
            );
            let mut st = WindowUi::default();
            let mut out = Output::default();
            let mut full = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let _ = viewer_ui::viewer_area(ui, screen, &mut st, &f, &mut out);
                });
            });
            full.textures_delta.clear();
            let shapes = collect_shapes_flat(&full.shapes);
            let has_divider = shapes.iter().any(|s| match s {
                Shape::LineSegment { points, stroke } => {
                    (points[0].x - 450.0).abs() < 1.0
                        && (points[1].x - 450.0).abs() < 1.0
                        && (points[1].y - points[0].y).abs() > 400.0
                        && stroke.color == expected_col
                }
                _ => false,
            });
            assert!(has_divider, "Side-by-Side divider on {bg:?} must use surround-aware color {expected_col:?}");
        }
    }

    // 3. Crop overlay paints dark halo (`from_black_alpha(150)`) behind white lines & handles.
    {
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0));
        let ctx = egui::Context::default();
        theme::apply(&ctx, &palette);
        let f = make_frame(
            &tr,
            &palette,
            &roots,
            &sd,
            &scope,
            &filter,
            &tabs,
            &items,
            &[],
            &thumbs,
            &sizes,
            true,
            SurroundBg::White,
            CompareChoice::Off,
            Settings::default(),
        );
        let mut st = WindowUi {
            overlay_tool: OverlayTool::Crop,
            rendering_pane_focused: true,
            ..WindowUi::default()
        };
        let mut out = Output::default();
        let mut full = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = overlays::show_canvas_overlays(ui, screen, &mut st, &f, &mut out);
            });
        });
        full.textures_delta.clear();
        let shapes = collect_shapes_flat(&full.shapes);
        let halo_col = Color32::from_black_alpha(150);
        let halo_lines = shapes
            .iter()
            .filter(|s| matches!(s, Shape::LineSegment { stroke, .. } if stroke.color == halo_col))
            .count();
        let halo_rects = shapes
            .iter()
            .filter(|s| matches!(s, Shape::Rect(r) if r.stroke.color == halo_col))
            .count();
        assert!(halo_lines >= 4, "rule-of-thirds grid must paint dark halo behind all 4 lines, got {halo_lines}");
        assert!(halo_rects >= 9, "crop border + 8 handles must paint dark halo, got {halo_rects}");
    }

    // 4. DateTimelineScroller keeps its date callout pill visible continuously while dragging.
    {
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        let scrubber_rect = Rect::from_min_size(Pos2::new(0.0, 80.0), Vec2::new(52.0, 440.0));
        let bands = [DayBand { day: 20_370, count: 10 }, DayBand { day: 20_400, count: 12 }];
        let spans = [(20_370, 0.0, 0.5), (20_400, 0.5, 1.0)];
        let f = make_frame(
            &tr,
            &palette,
            &roots,
            &sd,
            &scope,
            &filter,
            &[],
            &items,
            &bands,
            &thumbs,
            &sizes,
            false,
            SurroundBg::Dark,
            CompareChoice::Off,
            Settings::default(),
        );
        let ctx = egui::Context::default();
        theme::apply(&ctx, &palette);

        let press_pt = Pos2::new(26.0, 180.0);
        let drag_pt = Pos2::new(96.0, 390.0); // dragged downward AND horizontally outside the 52 pt track
        let mut drag_shapes = Vec::new();
        for (t, events) in [
            (0.0, vec![]),
            (
                0.05,
                vec![
                    Event::PointerMoved(press_pt),
                    Event::PointerButton {
                        pos: press_pt,
                        button: PointerButton::Primary,
                        pressed: true,
                        modifiers: Modifiers::NONE,
                    },
                ],
            ),
            (0.10, vec![Event::PointerMoved(drag_pt)]),
        ] {
            let mut out = Output::default();
            let mut full = ctx.run_ui(
                egui::RawInput { screen_rect: Some(screen), time: Some(t), events, ..Default::default() },
                |ui| {
                    egui::CentralPanel::no_frame().show(ui, |ui| {
                        grid_ui::paint_date_timeline_with_spans(ui, scrubber_rect, &spans, true, &f, &mut out);
                    });
                },
            );
            full.textures_delta.clear();
            drag_shapes = full.shapes;
        }
        let texts = collect_text_boxes(&drag_shapes);
        assert!(
            texts.iter().any(|(t, r)| r.min.x > scrubber_rect.right() && t.contains("Nov")),
            "DateTimelineScroller callout pill must remain visible continuously while dragging, got {texts:?}"
        );
    }

    // 5. `paste_edits_sheet` uses vector tri-state checkboxes (zero Unicode ☑/☐/⊟ glyphs) & Escape dismissal.
    {
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0));
        let ctx = egui::Context::default();
        theme::apply(&ctx, &palette);
        let f = make_frame(
            &tr,
            &palette,
            &roots,
            &sd,
            &scope,
            &filter,
            &tabs,
            &items,
            &[],
            &thumbs,
            &sizes,
            true,
            SurroundBg::Dark,
            CompareChoice::Off,
            Settings::default(),
        );
        let mut st = WindowUi::default();
        st.extra.reduce_motion = true;
        st.paste_sheet.open = true;
        st.paste_sheet.modified_mask = PasteToolGroup::Exposure.bit();
        st.paste_sheet.use_tool_mask = false;

        let mut out = Output::default();
        let mut full = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            viewer_ui::paste_edits_sheet(ui.ctx(), &mut st, &f, &mut out);
        });
        full.textures_delta.clear();
        let texts = collect_text_boxes(&full.shapes);
        assert!(
            !texts.iter().any(|(t, _)| t.contains('☑') || t.contains('☐') || t.contains('⊟')),
            "paste_edits_sheet must use vector tri-state checkboxes, never Unicode ☑/☐/⊟ glyphs: {texts:?}"
        );

        let mut raw_esc = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
        raw_esc.events.push(Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        let mut full_esc = ctx.run_ui(raw_esc, |ui| {
            viewer_ui::paste_edits_sheet(ui.ctx(), &mut st, &f, &mut out);
        });
        full_esc.textures_delta.clear();
        assert!(!st.paste_sheet.open, "Escape must dismiss migrated paste_edits_sheet");
    }
}

#[test]
fn review3_track_c_filmstrip_peek_suppression_single_opacity_survey_cooldown_and_german_i18n() {
    let tr_en = Tr::new(Language::English);
    let tr_de = Tr::new(Language::German);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let roots = vec![PathBuf::from("/Photos")];
    let sd = SidebarData { binned_count: 2, ..SidebarData::default() };
    let scope = SidebarScope::AllMedia;
    let filter = GridFilter::default();
    let tabs = [TabHeader { id: 1, title: "Viewer".into(), kind: TabKind::Viewer, active: true, filtered: false }];
    let items = [
        sample_item(1, "A.RAF", false),
        sample_item(2, "B.RAF", false),
        sample_item(3, "C.RAF", false),
    ];
    let thumbs = HashMap::new();
    let sizes = HashMap::new();
    let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0));

    // 1. Bottom filmstrip edge-peek is suppressed while an overlay tool is active (so Active Tool HUD Done button is never overlapped).
    {
        let ctx = egui::Context::default();
        theme::apply(&ctx, &palette);
        let f = make_frame(
            &tr_en,
            &palette,
            &roots,
            &sd,
            &scope,
            &filter,
            &tabs,
            &items,
            &[],
            &thumbs,
            &sizes,
            true,
            SurroundBg::Dark,
            CompareChoice::Off,
            Settings::default(),
        );
        let mut st = WindowUi {
            filmstrip_edge: mirume_ui::state::FilmstripEdge::Bottom,
            filmstrip_pinned: false,
            overlay_tool: OverlayTool::MaskBrush,
            rendering_pane_focused: true,
            ..WindowUi::default()
        };
        st.extra.reduce_motion = true;

        let bottom_hover = Pos2::new(viewport.center().x, viewport.max.y - 12.0);
        for t in [0.0, 0.25, 0.50] {
            let mut out = Output::default();
            let mut full = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(viewport),
                    time: Some(t),
                    events: vec![Event::PointerMoved(bottom_hover)],
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::no_frame().show(ui, |ui| {
                        let _ = viewer_ui::viewer_area(ui, viewport, &mut st, &f, &mut out);
                    });
                },
            );
            full.textures_delta.clear();
            assert!(
                !st.filmstrip_peeked,
                "bottom filmstrip edge-peek must stay suppressed while overlay tool is active (t={t})"
            );
        }
    }

    // 2. Active Tool HUD bare-photo judging solid-fallback opacity is applied ONCE (~0.25), never squared (~0.06).
    {
        let ctx = egui::Context::default();
        theme::apply(&ctx, &palette);
        let f = make_frame(
            &tr_en,
            &palette,
            &roots,
            &sd,
            &scope,
            &filter,
            &tabs,
            &items,
            &[],
            &thumbs,
            &sizes,
            true,
            SurroundBg::Dark,
            CompareChoice::Off,
            Settings { liquid_glass_transparency: false, ..Settings::default() },
        );
        let mut st = WindowUi {
            overlay_tool: OverlayTool::MaskBrush,
            bare_photo_judging: true,
            rendering_pane_focused: true,
            ..WindowUi::default()
        };
        st.extra.reduce_transparency = true;
        let mut out = Output::default();
        let mut full = ctx.run_ui(egui::RawInput { screen_rect: Some(viewport), ..Default::default() }, |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = overlays::show_canvas_overlays(ui, viewport, &mut st, &f, &mut out);
            });
        });
        full.textures_delta.clear();
        assert!(out.glass_primitives.is_empty(), "reduce_transparency must emit zero GPU glass primitives");
        let mut pill_alpha = None;
        fn find_pill_alpha(shapes: &[egui::epaint::ClippedShape], min_y: f32, out_a: &mut Option<u8>) {
            for cs in shapes {
                match &cs.shape {
                    Shape::Rect(r) if r.rect.height() >= 30.0 && r.rect.height() <= 38.0 && r.rect.min.y >= min_y && r.fill.a() > 0 => {
                        *out_a = Some(r.fill.a());
                    }
                    Shape::Vec(v) => {
                        for s in v {
                            if let Shape::Rect(r) = s
                                && r.rect.height() >= 30.0
                                && r.rect.height() <= 38.0
                                && r.rect.min.y >= min_y
                                && r.fill.a() > 0
                            {
                                *out_a = Some(r.fill.a());
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        find_pill_alpha(&full.shapes, viewport.max.y - 80.0, &mut pill_alpha);
        let alpha = pill_alpha.expect("solid fallback HUD pill rect must be painted");
        assert!(
            alpha >= 45,
            "HUD pill alpha during bare-photo judging must be ~25% (>= 45/255), not double-multiplied 6% (got {alpha})"
        );
    }

    // 3. Survey View suppresses `double_clicked()` for 300 ms right after clicking hover `×`.
    {
        let ctx = egui::Context::default();
        theme::apply(&ctx, &palette);
        let multi = vec![items[0].clone(), items[1].clone()];
        let f = make_frame(
            &tr_en,
            &palette,
            &roots,
            &sd,
            &scope,
            &filter,
            &tabs,
            &items,
            &[],
            &thumbs,
            &sizes,
            true,
            SurroundBg::Dark,
            CompareChoice::Off,
            Settings::default(),
        );
        let mut st = WindowUi { rendering_pane_focused: true, ..WindowUi::default() };
        st.extra.reduce_motion = true;
        st.extra.focused_multi_viewer_items = multi;

        // First layout pass to compute cell 0's `×` center.
        let layout = viewer_ui::multi_grid_rects(
            2,
            [viewport.min.x, viewport.min.y, viewport.width(), viewport.height()],
            viewer_ui::MULTI_PAD_TOP_PTS,
            viewer_ui::MULTI_PAD_BOTTOM_PTS,
            viewer_ui::MULTI_PAD_SIDE_PTS,
            viewer_ui::MULTI_GAP_PTS,
            viewer_ui::MULTI_MIN_CELL_PTS,
            0.0,
        );
        let cell0 = layout.cells[0];
        let x_btn_pos = Pos2::new(cell0[0] + cell0[2] - 16.0, cell0[1] + 16.0);

        // Warm-up frame at t=0.0.
        let mut out = Output::default();
        let mut full = ctx.run_ui(egui::RawInput { screen_rect: Some(viewport), time: Some(0.0), ..Default::default() }, |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_ui::viewer_area(ui, viewport, &mut st, &f, &mut out);
            });
        });
        full.textures_delta.clear();

        // Click 1 at t=0.10 on `×` removes tile 1 (emits toggle=true, double=false).
        let click_at = |t: f64, pos: Pos2, f_cur: &Frame<'_>, st_cur: &mut WindowUi| -> Vec<Action> {
            let mut actions = Vec::new();
            for pressed in [true, false] {
                let mut o = Output::default();
                let mut res = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(viewport),
                        time: Some(t + if pressed { 0.0 } else { 0.01 }),
                        events: vec![
                            Event::PointerMoved(pos),
                            Event::PointerButton {
                                pos,
                                button: PointerButton::Primary,
                                pressed,
                                modifiers: Modifiers::NONE,
                            },
                        ],
                        ..Default::default()
                    },
                    |ui| {
                        egui::CentralPanel::no_frame().show(ui, |ui| {
                            let _ = viewer_ui::viewer_area(ui, viewport, st_cur, f_cur, &mut o);
                        });
                    },
                );
                res.textures_delta.clear();
                actions.extend(o.actions);
            }
            actions
        };

        let acts1 = click_at(0.10, x_btn_pos, &f, &mut st);
        assert!(
            acts1.iter().any(|a| matches!(a, Action::ViewerMultiClick { file_key: 1, double: false, toggle: true, .. })),
            "first click on × must remove tile 1, got {acts1:?}"
        );

        // Fast 2nd click 80 ms later at the same point (now hitting reflowed tile body) must NOT emit `double: true`.
        let cell0_body = Pos2::new(cell0[0] + cell0[2] * 0.5, cell0[1] + cell0[3] * 0.5);
        let acts2 = click_at(0.18, cell0_body, &f, &mut st);
        assert!(
            !acts2.iter().any(|a| matches!(a, Action::ViewerMultiClick { double: true, .. })),
            "Survey View must suppress double_clicked within 300 ms of clicking ×, got {acts2:?}"
        );
    }

    // 4. German localization parity: inspector-pill-edit == "Bearb.", HUD & Empty Bin localized cleanly.
    {
        assert_eq!(tr_de.t("inspector-pill-edit"), "Bearb.");
        assert_eq!(tr_de.t("hud-done"), "Fertig");
        assert_eq!(tr_de.t("hud-tool-brush"), "Pinsel");
        assert!(tr_de.t("hud-hint-brush").contains('E'));
        assert_eq!(tr_de.t("confirm-empty-bin-title"), "In den Papierkorb legen?");
        assert_eq!(tr_de.t("sidebar-bin"), "Aussortiert");
        assert_eq!(tr_de.t("sidebar-os-trash"), "Papierkorb");
        assert_eq!(tr_de.t("toast-copied-edits"), "Bearbeitungen kopiert");
    }
}
