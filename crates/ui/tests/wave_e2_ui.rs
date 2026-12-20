//! Regression tests for Wave E2 Swift parity fixes in `mirume-ui`:
//! 1. `DateTimelineScroller` true document-fraction scrub math (independent of 22 pt thumb floor)
//! 2. Removal of duplicate offset virtual-copy top accent rail in `grid_ui::paint_tile_overlay`
//! 3. Multi-pane split view ID isolation, click-to-focus on unfocused panes, and clickable
//!    `Link` pill clear of `StatusStrip` & pinned left filmstrip
//! 4. Elimination of double-painted solid glass fallback (`0` GPU `GlassPrimitive`s when
//!    `!liquid_glass_transparency || reduce_transparency`) & Light-Mode `"ORIGINAL"` pill ink
//! 5. Removal of spurious `"Balance"` slider in `Black & White -> Split Toning`
//! 6. Local mask layer White Balance neutral `(6500 K, 0)` baseline vs global `as_shot_wb`
//! 7. Radial mask & Control Point isotropic `long_edge` 64-segment geometry projection & handle drag
//! 8. Brush & Heal/Clone cursor ring & stored spot `source_long_edge_to_screen_px` radius scaling

use std::collections::HashMap;
use std::path::PathBuf;

use egui::epaint::Shape;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, Rect, Vec2};
use mirume_core::MediaKind;
use mirume_develop::{
    BlackAndWhite, EditRecipe, Geometry, MaskComponent, MaskLayer, MaskShape, NormalizedPoint, NormalizedRect,
    RadialFalloff, RadialGradient, SwiftMask,
};
use mirume_session::Item as SessionItem;
use mirume_ui::chrome;
use mirume_ui::grid_ui;
use mirume_ui::i18n::{Language, Tr};
use mirume_ui::inspector;
use mirume_ui::overlays;
use mirume_ui::state::{
    Action, AdvancedEditTab, CompareChoice, CopyRailRole, EditMode, FilmstripEdge, Frame, GridFilter, InspectorFace,
    Output, OverlayTool, PaneContentKind, Settings, SidebarData, SidebarScope, SurroundBg, TabHeader, TabKind,
    VisibleTile, WindowUi, WorkspaceLeafTab, WorkspaceNodeUi, WorkspaceSplitAxis, WorkspaceTreeUi,
};
use mirume_ui::theme::{self, Palette, SystemLook};
use mirume_ui::workspace_ui;

fn sample_item(key: i64, name: &str) -> SessionItem {
    SessionItem {
        key,
        root_key: 1,
        path: PathBuf::from(format!("/photos/{name}")),
        rel_path: name.to_owned(),
        kind: MediaKind::Raw,
        size: 32_000_000,
        modified: None,
        modified_secs: Some((1_730_000_000 + key * 3600) as f64),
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
fn base_frame<'a>(
    tr: &'a Tr,
    palette: &'a Palette,
    roots: &'a [PathBuf],
    sidebar_data: &'a SidebarData,
    scope: &'a SidebarScope,
    filter: &'a GridFilter,
    tabs: &'a [TabHeader],
    items: &'a [SessionItem],
    visible_tiles: &'a [VisibleTile],
    thumbs: &'a HashMap<i64, egui::TextureId>,
    thumb_sizes: &'a HashMap<i64, [u32; 2]>,
    recipe: Option<&'a EditRecipe>,
    viewing: bool,
    split_active: bool,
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
        selected_count: items.len().min(1),
        selected_total_bytes: items.first().map_or(0, |i| i.size),
        selected_items: if items.is_empty() { &[] } else { &items[..1] },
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
        viewing,
        split_active,
        last_scan: None,
        progress: None,
        grid_headers: &[],
        visible_tiles,
        day_bands: &[],
        grid_visible_fraction: 0.01,
        grid_tile: 160.0,
        grid_scroll_fraction: 0.0,
        grid_date_range: Some((20_370, 20_434)),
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
        recipe,
        can_undo_edit: false,
        can_redo_edit: false,
        full_screen: false,
        mac: true,
        leading_inset: 84.0,
        surface: "Rgba16Float",
        headroom: None,
        fps: None,
        cache_bytes: 0,
        team_status: None,
        updates_available: false,
        app_version: "0.1.0",
        settings,
    }
}

fn collect_shapes_flat(shapes: &[egui::epaint::ClippedShape], out: &mut Vec<Shape>) {
    for cs in shapes {
        flatten_shape(&cs.shape, out);
    }
}

fn flatten_shape(shape: &Shape, out: &mut Vec<Shape>) {
    match shape {
        Shape::Vec(list) => {
            for s in list {
                flatten_shape(s, out);
            }
        }
        other => out.push(other.clone()),
    }
}

fn collect_all_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, egui::Color32)> {
    let mut flat = Vec::new();
    collect_shapes_flat(shapes, &mut flat);
    let mut texts = Vec::new();
    for s in flat {
        if let Shape::Text(ts) = s {
            texts.push((ts.galley.text().to_owned(), ts.override_text_color.unwrap_or(ts.galley.job.sections.first().map_or(egui::Color32::TRANSPARENT, |sec| sec.format.color))));
        }
    }
    texts
}

#[test]
fn date_timeline_scroller_uses_true_document_fraction_math_and_tile_overlay_drops_duplicate_rail() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let roots = vec![PathBuf::from("/photos")];
    let sd = SidebarData::default();
    let scope = SidebarScope::default();
    let filter = GridFilter::default();
    let items = vec![
        sample_item(1, "DSCF0001.RAF"),
        sample_item(2, "DSCF0002.RAF"),
        sample_item(3, "DSCF0003.RAF"),
    ];
    let tiles = vec![
        VisibleTile { index: 0, rect: [16.0, 20.0, 160.0, 160.0], selected: false, aspect: Some(1.5) },
        VisibleTile { index: 1, rect: [184.0, 20.0, 160.0, 160.0], selected: false, aspect: Some(1.5) },
        VisibleTile { index: 2, rect: [352.0, 20.0, 160.0, 160.0], selected: false, aspect: Some(1.5) },
    ];
    let thumbs = HashMap::new();
    let sizes = HashMap::new();
    let f = base_frame(
        &tr,
        &palette,
        &roots,
        &sd,
        &scope,
        &filter,
        &[],
        &items,
        &tiles,
        &thumbs,
        &sizes,
        None,
        false,
        false,
        Settings::default(),
    );

    // 1. DateTimelineScroller: `vis = 0.01` on `track_h = 400.0` (`vis * track_h = 4.0 < 22.0` thumb floor).
    // Clicking at `y = 140.0` (`ptr_frac = 0.10`) must emit `(0.10 - 0.005) / 0.99 = 0.0959596`,
    // NOT `(40.0 - 11.0) / 378.0 = 0.0767196`!
    let ctx = egui::Context::default();
    theme::apply(&ctx, &palette);
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
    let scrubber_rect = Rect::from_min_size(Pos2::new(0.0, 100.0), Vec2::new(52.0, 400.0));
    let spans = vec![(20_370, 0.0, 0.5), (20_400, 0.5, 1.0)];
    let click_pos = Pos2::new(26.0, 140.0);

    // Warm-up layout pass + initial press (eased jump) + drag (direct 1:1) + release.
    let drag_pos = Pos2::new(26.0, 260.0); // 40% down the 400 px scrubber (100..500)
    let mut saw_eased_press = false;
    let mut saw_direct_drag = false;
    for (t, events) in [
        (0.0, vec![]),
        (
            0.05,
            vec![
                Event::PointerMoved(click_pos),
                Event::PointerButton {
                    pos: click_pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
        ),
        (0.08, vec![Event::PointerMoved(drag_pos)]),
        (
            0.10,
            vec![Event::PointerButton {
                pos: drag_pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
        ),
    ] {
        let mut out = Output::default();
        let mut full = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(t),
                events,
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    grid_ui::paint_date_timeline_with_spans(ui, scrubber_rect, &spans, true, &f, &mut out);
                });
            },
        );
        full.textures_delta.clear();
        if (t - 0.05).abs() < 1e-4 {
            let next = out
                .actions
                .iter()
                .find_map(|a| match a {
                    Action::GridScrollFractionEased(v) => Some(*v),
                    _ => None,
                })
                .expect("initial press on date timeline must emit GridScrollFractionEased");
            let expected = (0.10_f32 - 0.01 * 0.5) / (1.0 - 0.01);
            assert!(
                (next - expected).abs() < 1e-4,
                "expected true document-fraction eased press {expected:.6}, got {next:.6}"
            );
            assert!(
                !out.actions.iter().any(|a| matches!(a, Action::GridScrollFraction(_))),
                "initial press must not emit un-eased GridScrollFraction"
            );
            saw_eased_press = true;
        } else if (t - 0.08).abs() < 1e-4 {
            let next = out
                .actions
                .iter()
                .find_map(|a| match a {
                    Action::GridScrollFraction(v) => Some(*v),
                    _ => None,
                })
                .expect("continuous drag on date timeline must emit direct GridScrollFraction");
            let expected = (0.40_f32 - 0.01 * 0.5) / (1.0 - 0.01);
            assert!(
                (next - expected).abs() < 1e-4,
                "expected true document-fraction drag {expected:.6}, got {next:.6}"
            );
            saw_direct_drag = true;
        }
    }
    assert!(saw_eased_press && saw_direct_drag);

    // 2. Virtual-copy top accent rail must NOT be double-painted in `grid_overlay_with_state` at `cell.top() + 1.5`.
    let mut st = WindowUi::default();
    st.extra.copy_group_positions = HashMap::from([
        (1, CopyRailRole::Leading),
        (2, CopyRailRole::Middle),
        (3, CopyRailRole::Trailing),
    ]);
    let grid_rect = Rect::from_min_size(Pos2::new(52.0, 40.0), Vec2::new(700.0, 500.0));
    let mut out_grid = Output::default();
    let mut full_grid = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                grid_ui::grid_overlay_with_state(ui, grid_rect, &mut st, &f, &mut out_grid);
            });
        },
    );
    full_grid.textures_delta.clear();

    let mut flat = Vec::new();
    collect_shapes_flat(&full_grid.shapes, &mut flat);
    let cell_top_rail_y = grid_rect.min.y + 20.0 + 1.5; // 61.5
    let has_duplicate_rail = flat.iter().any(|s| match s {
        Shape::LineSegment { points, stroke } => {
            (points[0].y - cell_top_rail_y).abs() < 1.0
                && (points[1].y - cell_top_rail_y).abs() < 1.0
                && (points[1].x - points[0].x).abs() > 80.0
                && stroke.width >= 2.0
        }
        _ => false,
    });
    assert!(!has_duplicate_rail, "egui must not paint duplicate offset virtual-copy top accent rail");

    // Copy badges use dynamic 1-based numbering ("1", "2", "3").
    let texts: Vec<String> = collect_all_texts(&full_grid.shapes).into_iter().map(|(t, _)| t).collect();
    assert!(texts.iter().any(|t| t == "1") && texts.iter().any(|t| t == "2") && texts.iter().any(|t| t == "3"));
}

#[test]
fn multi_pane_split_isolates_ids_focuses_on_click_and_positions_clickable_link_pill_clear_of_status_strip() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let roots = vec![PathBuf::from("/photos")];
    let sd = SidebarData::default();
    let scope = SidebarScope::default();
    let filter = GridFilter::default();
    let items = vec![sample_item(1, "DSCF0001.RAF"), sample_item(2, "DSCF0002.RAF")];
    let thumbs = HashMap::new();
    let sizes = HashMap::new();

    let ctx = egui::Context::default();
    theme::apply(&ctx, &palette);
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));

    // Pane 1 (left, focused) = Grid; Pane 2 (right, unfocused, unlinked) = Viewer with pinned Left filmstrip (120 pt).
    let mut st = WindowUi {
        sidebar: false,
        inspector: true,
        filmstrip_pinned: true,
        filmstrip_edge: FilmstripEdge::Left,
        filmstrip_left_width: 120.0,
        ..WindowUi::default()
    };
    st.extra.reduce_motion = true;
    workspace_ui::split_leaf(
        &mut st.extra.workspace_tree,
        1,
        WorkspaceSplitAxis::Horizontal,
        false,
        2,
        10,
        WorkspaceLeafTab {
            id: 2,
            title: "DSCF0001.RAF".into(),
            kind: PaneContentKind::Viewer,
            scope: SidebarScope::AllMedia,
            filtered: false,
        },
        0.5,
    );
    st.extra.workspace_tree.focused_pane_id = 1;

    // Warm-up layout pass: check Link pill vs StatusStrip positions & pinned left filmstrip clearance.
    let mut out0 = Output::default();
    let mut full0 = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            time: Some(0.0),
            ..Default::default()
        },
        |ui| {
            let f = base_frame(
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
                None,
                false,
                true,
                Settings::default(),
            );
            out0 = chrome::show(ui, &mut st, f);
        },
    );
    full0.textures_delta.clear();

    assert_eq!(out0.panes.len(), 2);
    let viewer_pane = out0.panes.iter().find(|p| p.pane_id == 2).expect("viewer pane");
    // Single-tab Viewer pane renders the 54x24 combined `[Grip | Link]` GlassPill at the upper-right
    // of `photo_rect`, cleanly to the right of `StatusStrip` (zero collision with left filmstrip).
    let link_prim = out0
        .glass_primitives
        .iter()
        .find(|g| (g.rect_px[2] - 54.0).abs() < 1.0 && (g.rect_px[3] - 24.0).abs() < 1.0)
        .expect("expected 54x24 [Grip | Link] GlassPill on single-tab Viewer pane");
    assert!(
        link_prim.rect_px[0] + link_prim.rect_px[2] <= viewer_pane.rect.max.x - 9.0,
        "Viewer controls pill right ({}) must sit inside photo_rect (max.x = {})",
        link_prim.rect_px[0] + link_prim.rect_px[2],
        viewer_pane.rect.max.x
    );
    let status_prim = out0
        .glass_primitives
        .iter()
        .find(|g| g.rect_px[2] > 100.0 && (g.rect_px[1] - 5.0).abs() < 30.0)
        .expect("expected StatusStrip GlassPill on Viewer pane");
    let status_right = status_prim.rect_px[0] + status_prim.rect_px[2];
    assert!(
        link_prim.rect_px[0] >= status_right + 4.0,
        "Viewer controls pill left ({}) must sit cleanly to the right of StatusStrip right ({})",
        link_prim.rect_px[0],
        status_right
    );

    // Clicking the Link half of the pill on unfocused Pane 2 emits `ToggleLinkPanes(2)`
    // WITHOUT stealing focus from Grid Pane 1!
    let link_center = Pos2::new(
        link_prim.rect_px[0] + 26.0 + 14.0,
        link_prim.rect_px[1] + link_prim.rect_px[3] * 0.5,
    );
    let mut saw_focus_pane_2 = false;
    let mut saw_toggle_link_2 = false;
    for (t, pressed) in [(0.05, true), (0.08, false)] {
        let mut out_click = Output::default();
        let mut full_click = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(t),
                events: vec![
                    Event::PointerMoved(link_center),
                    Event::PointerButton {
                        pos: link_center,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ui| {
                let f = base_frame(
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
                    None,
                    false,
                    true,
                    Settings::default(),
                );
                out_click = chrome::show(ui, &mut st, f);
            },
        );
        full_click.textures_delta.clear();
        saw_focus_pane_2 |= out_click.actions.contains(&Action::FocusPane(2));
        saw_toggle_link_2 |= out_click.actions.contains(&Action::ToggleLinkPanes(2));
    }
    assert!(
        !saw_focus_pane_2,
        "clicking Link pill on unfocused Viewer pane must NOT steal focus from Grid"
    );
    assert!(saw_toggle_link_2, "clicking Link pill must emit Action::ToggleLinkPanes(2)");

    // Clicking inside unfocused Pane 2's Viewer canvas body DOES emit `Action::FocusPane(2)`.
    let viewer_body = viewer_pane.rect.center();
    let mut out_viewer_focus = Output::default();
    let mut full_vf = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            time: Some(0.12),
            events: vec![
                Event::PointerMoved(viewer_body),
                Event::PointerButton {
                    pos: viewer_body,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
            ..Default::default()
        },
        |ui| {
            let f = base_frame(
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
                None,
                false,
                true,
                Settings::default(),
            );
            out_viewer_focus = chrome::show(ui, &mut st, f);
        },
    );
    full_vf.textures_delta.clear();
    assert!(
        out_viewer_focus.actions.contains(&Action::FocusPane(2)),
        "clicking inside unfocused Viewer split pane body must emit Action::FocusPane(2)"
    );

    // Release pointer before next focus test.
    let mut full_rel = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            time: Some(0.13),
            events: vec![Event::PointerButton {
                pos: viewer_body,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
            ..Default::default()
        },
        |ui| {
            let f = base_frame(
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
                None,
                false,
                true,
                Settings::default(),
            );
            let _ = chrome::show(ui, &mut st, f);
        },
    );
    full_rel.textures_delta.clear();

    // Clicking inside unfocused Pane 1's Grid canvas when Pane 2 is focused emits `Action::FocusPane(1)`.
    st.extra.workspace_tree.focused_pane_id = 2;
    let grid_click = Pos2::new(220.0, 320.0);
    let mut out_grid_focus = Output::default();
    let mut full_gf = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            time: Some(0.15),
            events: vec![
                Event::PointerMoved(grid_click),
                Event::PointerButton {
                    pos: grid_click,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
            ..Default::default()
        },
        |ui| {
            let f = base_frame(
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
                None,
                false,
                true,
                Settings::default(),
            );
            out_grid_focus = chrome::show(ui, &mut st, f);
        },
    );
    full_gf.textures_delta.clear();
    assert!(
        out_grid_focus.actions.contains(&Action::FocusPane(1)),
        "clicking inside unfocused Grid split pane must emit Action::FocusPane(1)"
    );
}

#[test]
fn split_divider_drag_resizes_panes_above_leaf_widgets_without_stealing_focus() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let roots = vec![PathBuf::from("/photos")];
    let sd = SidebarData::default();
    let scope = SidebarScope::AllMedia;
    let filter = GridFilter::default();
    let items = vec![sample_item(1, "DSCF0001.RAF")];
    let thumbs = HashMap::new();
    let sizes = HashMap::new();

    let ctx = egui::Context::default();
    theme::apply(&ctx, &palette);
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));

    let mut st = WindowUi {
        sidebar: false,
        inspector: false,
        ..WindowUi::default()
    };
    st.extra.reduce_motion = true;
    workspace_ui::split_leaf(
        &mut st.extra.workspace_tree,
        1,
        WorkspaceSplitAxis::Horizontal,
        false,
        2,
        10,
        WorkspaceLeafTab {
            id: 2,
            title: "DSCF0001.RAF".into(),
            kind: PaneContentKind::Viewer,
            scope: SidebarScope::AllMedia,
            filtered: false,
        },
        0.5,
    );
    st.extra.workspace_tree.focused_pane_id = 1;

    // Warm-up layout frame.
    let mut out0 = Output::default();
    let mut full0 = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            time: Some(0.0),
            ..Default::default()
        },
        |ui| {
            let f = base_frame(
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
                None,
                false,
                true,
                Settings::default(),
            );
            out0 = chrome::show(ui, &mut st, f);
        },
    );
    full0.textures_delta.clear();

    // Divider sits at x = 640.0 (50% of 1280.0). Dragging it right to x = 800.0
    // must NOT be shadowed by Grid or Viewer leaf widgets and must emit `SetSplitRatio`.
    let div_start = Pos2::new(640.0, 400.0);
    let div_end = Pos2::new(800.0, 400.0);
    let mut resized_ratio: Option<f32> = None;
    let mut stole_focus = false;
    for (t, events) in [
        (
            0.05,
            vec![
                Event::PointerMoved(div_start),
                Event::PointerButton {
                    pos: div_start,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
        ),
        (0.08, vec![Event::PointerMoved(div_end)]),
        (
            0.12,
            vec![Event::PointerButton {
                pos: div_end,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
        ),
    ] {
        let mut out_step = Output::default();
        let mut full_step = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(t),
                events,
                ..Default::default()
            },
            |ui| {
                let f = base_frame(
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
                    None,
                    false,
                    true,
                    Settings::default(),
                );
                out_step = chrome::show(ui, &mut st, f);
            },
        );
        full_step.textures_delta.clear();
        for act in out_step.actions {
            if let Action::SetSplitRatio { split_id: 10, ratio } = act {
                resized_ratio = Some(ratio);
            }
            if matches!(act, Action::FocusPane(2)) {
                stole_focus = true;
            }
        }
    }
    let ratio = resized_ratio.expect("dragging split divider through chrome::show must emit Action::SetSplitRatio");
    assert!(
        (ratio - 800.0 / 1280.0).abs() < 0.03,
        "expected dragged split ratio near 0.625, got {ratio}"
    );
    assert!(!stole_focus, "dragging split divider must not steal focus to unfocused pane 2");
}

#[test]
fn solid_glass_fallback_emits_zero_gpu_primitives_and_grid_original_pill_adapts_to_light_mode() {
    let tr = Tr::new(Language::English);
    let dark_palette = Palette::new(SystemLook { dark: true, accent: None });
    let light_palette = Palette::new(SystemLook { dark: false, accent: None });
    let roots = vec![PathBuf::from("/photos")];
    let sd = SidebarData::default();
    let scope = SidebarScope::default();
    let filter = GridFilter::default();
    let items = vec![sample_item(1, "DSCF0001.RAF")];
    let thumbs = HashMap::new();
    let sizes = HashMap::new();
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));

    // 1. Viewer + floating leading/trailing chrome + Compare badges + ControlPoint card:
    //    - glass active => >= 5 GPU GlassPrimitives
    //    - glass disabled or reduce_transparency => 0 GPU GlassPrimitives (no double-painted fallback!)
    for (glass_setting, reduce_transparency, expect_primitives) in [
        (true, false, true),
        (false, false, false),
        (true, true, false),
    ] {
        let ctx = egui::Context::default();
        theme::apply(&ctx, &dark_palette);
        let mut st = WindowUi {
            sidebar: false,
            inspector: false,
            overlay_tool: OverlayTool::MaskControlPoint,
            ..WindowUi::default()
        };
        st.extra.reduce_transparency = reduce_transparency;
        let mut f = base_frame(
            &tr,
            &dark_palette,
            &roots,
            &sd,
            &scope,
            &filter,
            &[],
            &items,
            &[],
            &thumbs,
            &sizes,
            None,
            true,
            false,
            Settings {
                liquid_glass_transparency: glass_setting,
                ..Settings::default()
            },
        );
        f.compare = CompareChoice::SideBySide;

        let mut out = Output::default();
        let mut full = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                out = chrome::show(ui, &mut st, f);
            },
        );
        full.textures_delta.clear();

        if expect_primitives {
            assert!(
                out.glass_primitives.len() >= 5,
                "expected >= 5 GPU GlassPrimitives when Liquid Glass is active, got {}",
                out.glass_primitives.len()
            );
        } else {
            assert!(
                out.glass_primitives.is_empty(),
                "expected 0 GPU GlassPrimitives when glass_setting={glass_setting}, reduce_transparency={reduce_transparency}; got {}",
                out.glass_primitives.len()
            );
        }
    }

    // 2. Grid `"ORIGINAL"` pill in Light Mode uses `is_light_surround = true` and dark ink (not white),
    //    and emits 0 GPU primitives when Liquid Glass is disabled.
    let ctx_light = egui::Context::default();
    theme::apply(&ctx_light, &light_palette);
    let mut st_orig = WindowUi::default();
    st_orig.diagnostics.grid_show_original = true;

    let f_light_glass = base_frame(
        &tr,
        &light_palette,
        &roots,
        &sd,
        &scope,
        &filter,
        &[],
        &items,
        &[],
        &thumbs,
        &sizes,
        None,
        false,
        false,
        Settings {
            liquid_glass_transparency: true,
            ..Settings::default()
        },
    );
    let mut out_lg = Output::default();
    let mut full_lg = ctx_light.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                grid_ui::grid_overlay_with_state(ui, screen, &mut st_orig, &f_light_glass, &mut out_lg);
            });
        },
    );
    full_lg.textures_delta.clear();
    assert_eq!(out_lg.glass_primitives.len(), 1);
    assert!(out_lg.glass_primitives[0].is_light_surround, "Light Mode ORIGINAL pill must mark is_light_surround");
    let orig_color = collect_all_texts(&full_lg.shapes)
        .into_iter()
        .find(|(t, _)| t == "ORIGINAL")
        .map(|(_, c)| c)
        .expect("ORIGINAL label must render");
    assert!(orig_color.r() < 50, "Light Mode ORIGINAL pill text must use dark ink, got {orig_color:?}");

    let mut f_light_solid = f_light_glass;
    f_light_solid.settings.liquid_glass_transparency = false;
    let mut out_ls = Output::default();
    let mut full_ls = ctx_light.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                grid_ui::grid_overlay_with_state(ui, screen, &mut st_orig, &f_light_solid, &mut out_ls);
            });
        },
    );
    full_ls.textures_delta.clear();
    assert!(out_ls.glass_primitives.is_empty(), "solid fallback ORIGINAL pill must emit 0 GPU GlassPrimitives");
}

#[test]
fn bw_split_toning_omits_spurious_balance_and_local_layer_wb_uses_neutral_6500k_baseline() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let roots = vec![PathBuf::from("/photos")];
    let sd = SidebarData::default();
    let scope = SidebarScope::default();
    let filter = GridFilter::default();
    let items = vec![sample_item(1, "DSCF0001.RAF")];
    let thumbs = HashMap::new();
    let sizes = HashMap::new();
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 2400.0));

    let mut recipe = EditRecipe {
        black_and_white: Some(BlackAndWhite {
            enabled: true,
            highlight_saturation: 20.0,
            ..BlackAndWhite::default()
        }),
        mask_layers: Some(vec![MaskLayer::new(
            "Radial 1",
            SwiftMask {
                components: vec![MaskComponent::new(MaskShape::Subject)],
                feather: 0.0,
            },
            EditRecipe::default(),
        )]),
        ..EditRecipe::default()
    };

    // 1. Local Mask Layer (`active_layer_idx = Some(0)`): even when RAW `as_shot_wb = (3200 K, -18)`,
    //    unmodified layer WB MUST display `Mode: Neutral` and `6500 K` (never `3200 K` or `As Shot`).
    let ctx_layer = egui::Context::default();
    theme::apply(&ctx_layer, &palette);
    let mut st_layer = WindowUi {
        inspector: true,
        inspector_face: InspectorFace::Edit,
        edit_mode: EditMode::Advanced,
        advanced_tab: AdvancedEditTab::Tone,
        active_layer_idx: Some(0),
        ..WindowUi::default()
    };
    st_layer.extra.as_shot_wb = Some((3200.0, -18.0));

    let f_layer = base_frame(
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
        Some(&recipe),
        true,
        false,
        Settings::default(),
    );
    let mut out_layer = Output::default();
    let mut full_layer = ctx_layer.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| {
            inspector::show(ui, &mut st_layer, &f_layer, &mut out_layer);
        },
    );
    full_layer.textures_delta.clear();
    let layer_texts: Vec<String> = collect_all_texts(&full_layer.shapes).into_iter().map(|(t, _)| t).collect();
    assert!(
        layer_texts.iter().any(|t| t == "Mode: Neutral"),
        "local mask layer WB must display 'Mode: Neutral', got {layer_texts:?}"
    );
    assert!(
        layer_texts.iter().any(|t| t.contains("6500")),
        "local mask layer WB must baseline Kelvin at 6500 K, got {layer_texts:?}"
    );
    assert!(
        !layer_texts.iter().any(|t| t.contains("3200")),
        "local mask layer WB must NOT leak global 3200 K as_shot_wb"
    );

    // 2. Global WB (`active_layer_idx = None`, `AdvancedEditTab::Tone`) keeps `Mode: As Shot` + `3200 K`, and
    //    `Black & White -> Split Toning` (`AdvancedEditTab::Color`, Monochrome collapsed) has NO spurious `"Balance"` slider!
    let ctx_global = egui::Context::default();
    theme::apply(&ctx_global, &palette);
    let mut st_global_tone = WindowUi {
        inspector: true,
        inspector_face: InspectorFace::Edit,
        edit_mode: EditMode::Advanced,
        advanced_tab: AdvancedEditTab::Tone,
        active_layer_idx: None,
        ..WindowUi::default()
    };
    st_global_tone.extra.as_shot_wb = Some((3200.0, -18.0));
    let mut out_gt = Output::default();
    let mut full_gt = ctx_global.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| {
            let f_gt = base_frame(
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
                Some(&recipe),
                true,
                false,
                Settings::default(),
            );
            inspector::show(ui, &mut st_global_tone, &f_gt, &mut out_gt);
        },
    );
    full_gt.textures_delta.clear();
    let tone_texts: Vec<String> = collect_all_texts(&full_gt.shapes).into_iter().map(|(t, _)| t).collect();
    assert!(tone_texts.iter().any(|t| t == "Mode: As Shot"));
    assert!(tone_texts.iter().any(|t| t.contains("3200")));

    let mut st_global = WindowUi {
        inspector: true,
        inspector_face: InspectorFace::Edit,
        edit_mode: EditMode::Advanced,
        advanced_tab: AdvancedEditTab::Color,
        active_layer_idx: None,
        ..WindowUi::default()
    };
    st_global.extra.as_shot_wb = Some((3200.0, -18.0));

    // Pass 1: locate "Black & White" collapsible header and click it open (keeping Monochrome closed).
    let f_g1 = base_frame(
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
        Some(&recipe),
        true,
        false,
        Settings::default(),
    );
    let mut out_g1 = Output::default();
    let mut full_g1 = ctx_global.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| {
            inspector::show(ui, &mut st_global, &f_g1, &mut out_g1);
        },
    );
    full_g1.textures_delta.clear();

    let mut flat_g1 = Vec::new();
    collect_shapes_flat(&full_g1.shapes, &mut flat_g1);
    let bw_header_pos = flat_g1
        .iter()
        .find_map(|s| match s {
            Shape::Text(ts) if ts.galley.text() == "Black & White" => {
                Some(Pos2::new(ts.pos.x + 20.0, ts.pos.y + ts.galley.size().y * 0.5))
            }
            _ => None,
        })
        .expect("Black & White section header");

    for (t, pressed) in [(0.05, true), (0.08, false)] {
        let mut out_step = Output::default();
        let mut full_step = ctx_global.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(t),
                events: vec![
                    Event::PointerMoved(bw_header_pos),
                    Event::PointerButton {
                        pos: bw_header_pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ui| {
                let fg = base_frame(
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
                    Some(&recipe),
                    true,
                    false,
                    Settings::default(),
                );
                inspector::show(ui, &mut st_global, &fg, &mut out_step);
            },
        );
        full_step.textures_delta.clear();
    }

    let mut out_g2 = Output::default();
    let mut full_g2 = ctx_global.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            time: Some(0.15),
            ..Default::default()
        },
        |ui| {
            let fg = base_frame(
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
                Some(&recipe),
                true,
                false,
                Settings::default(),
            );
            inspector::show(ui, &mut st_global, &fg, &mut out_g2);
        },
    );
    full_g2.textures_delta.clear();

    let mut global_texts: Vec<String> = collect_all_texts(&full_g2.shapes).into_iter().map(|(t, _)| t).collect();
    assert!(global_texts.iter().any(|t| t == "Split Toning"), "Black & White Split Toning sub-tab must be present");

    // Click the "Split Toning" segmented sub-tab so its sliders render.
    let split_pos = full_g2
        .shapes
        .iter()
        .find_map(|cs| match &cs.shape {
            Shape::Text(ts) if ts.galley.text() == "Split Toning" => {
                Some(Pos2::new(ts.pos.x + ts.galley.size().x * 0.5, ts.pos.y + ts.galley.size().y * 0.5))
            }
            _ => None,
        })
        .expect("Split Toning sub-tab button");
    for (pressed, t) in [(true, 0.20), (false, 0.25)] {
        let mut out_s = Output::default();
        let mut full_s = ctx_global.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(t),
                events: vec![
                    Event::PointerMoved(split_pos),
                    Event::PointerButton {
                        pos: split_pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ui| {
                let fg = base_frame(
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
                    Some(&recipe),
                    true,
                    false,
                    Settings::default(),
                );
                inspector::show(ui, &mut st_global, &fg, &mut out_s);
            },
        );
        full_s.textures_delta.clear();
        if !pressed {
            global_texts = collect_all_texts(&full_s.shapes).into_iter().map(|(t, _)| t).collect();
        }
    }
    assert!(global_texts.iter().any(|t| t == "Shadow Sat"));
    assert!(
        !global_texts.iter().any(|t| t == "Balance"),
        "Black & White Split Toning must NOT render spurious 'Balance' slider, got {global_texts:?}"
    );
    let _ = &mut recipe;
}

#[test]
fn radial_mask_control_point_projects_isotropic_long_edge_ellipse_and_brush_retouch_use_long_edge_scale() {
    // 1. Direct math checks on `source_long_edge_to_screen_px` (`6000x4000` source frame).
    let rect_3_2 = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0));
    let frame_3_2 = (6000.0, 4000.0);
    // Uncropped: `long_src = 6000`, `px_scale = 900 / 6000 = 0.15` => `0.05 * 6000 * 0.15 = 45.0 pt`!
    let r_uncropped = overlays::source_long_edge_to_screen_px(0.05, rect_3_2, None, frame_3_2);
    assert!((r_uncropped - 45.0).abs() < 1e-3, "expected 45.0 pt, got {r_uncropped}");

    // 4x cropped (`crop.width = 0.25`): `crop_w_px = 1500`, `px_scale = 900 / 1500 = 0.60` => `180.0 pt`!
    let geom_crop4 = Geometry {
        crop: Some(NormalizedRect::new(0.25, 0.25, 0.25, 0.25)),
        ..Geometry::default()
    };
    let r_cropped = overlays::source_long_edge_to_screen_px(0.05, rect_3_2, Some(&geom_crop4), frame_3_2);
    assert!((r_cropped - 180.0).abs() < 1e-3, "expected 180.0 pt, got {r_cropped}");

    // Quarter-turned 90 deg (`quarter_turns = 1`, portrait `600x900` viewport): `turned_w = 4000`, `px_scale = 600 / 4000 = 0.15` => `45.0 pt`!
    let rect_2_3 = Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 900.0));
    let geom_turn = Geometry {
        quarter_turns: 1,
        ..Geometry::default()
    };
    let r_turned = overlays::source_long_edge_to_screen_px(0.05, rect_2_3, Some(&geom_turn), frame_3_2);
    assert!((r_turned - 45.0).abs() < 1e-3, "expected 45.0 pt, got {r_turned}");

    // 2. ControlPoint (`radius_x = 0.16, radius_y = 0.16`) on 3:2 `6000x4000` in `900x600`:
    //    must project to an ISOTROPIC circle (`144.0 pt x 144.0 pt`), NOT a squashed `144 x 96` oval!
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let roots = vec![PathBuf::from("/photos")];
    let sd = SidebarData::default();
    let scope = SidebarScope::default();
    let filter = GridFilter::default();
    let items = vec![sample_item(1, "DSCF0001.RAF")];
    let thumbs = HashMap::new();
    let sizes = HashMap::new();

    let ctx = egui::Context::default();
    theme::apply(&ctx, &palette);
    let recipe_cp = EditRecipe {
        mask_layers: Some(vec![MaskLayer::new(
            "Control Point",
            SwiftMask {
                components: vec![MaskComponent::new(MaskShape::Radial(RadialGradient {
                    center: NormalizedPoint::new(0.5, 0.5),
                    radius_x: 0.16,
                    radius_y: 0.16,
                    angle: 0.0,
                    feather: 50.0,
                    falloff: RadialFalloff::Bell,
                    tone: 50.0,
                    color: 50.0,
                }))],
                feather: 0.0,
            },
            EditRecipe::default(),
        )]),
        ..EditRecipe::default()
    };
    let mut st_cp = WindowUi {
        overlay_tool: OverlayTool::MaskControlPoint,
        active_layer_idx: Some(0),
        active_component_idx: 0,
        ..WindowUi::default()
    };
    let f_cp = base_frame(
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
        Some(&recipe_cp),
        true,
        false,
        Settings::default(),
    );
    let mut out_cp = Output::default();
    let mut full_cp = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(rect_3_2),
            ..Default::default()
        },
        |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = overlays::show_canvas_overlays(ui, rect_3_2, &mut st_cp, &f_cp, &mut out_cp);
            });
        },
    );
    full_cp.textures_delta.clear();

    let mut flat_cp = Vec::new();
    collect_shapes_flat(&full_cp.shapes, &mut flat_cp);
    let outer_poly = flat_cp
        .iter()
        .find_map(|s| match s {
            Shape::Path(ps) if ps.points.len() == 65 => Some(&ps.points),
            _ => None,
        })
        .expect("expected 64-segment projected radial outer polyline (65 points)");
    let min_x = outer_poly.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
    let max_x = outer_poly.iter().map(|p| p.x).fold(f32::NEG_INFINITY, f32::max);
    let min_y = outer_poly.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
    let max_y = outer_poly.iter().map(|p| p.y).fold(f32::NEG_INFINITY, f32::max);
    let half_w = (max_x - min_x) * 0.5;
    let half_h = (max_y - min_y) * 0.5;
    assert!((half_w - 144.0).abs() < 1.0, "expected horizontal radius 144.0 pt, got {half_w}");
    assert!(
        (half_h - 144.0).abs() < 1.0,
        "ControlPoint on 3:2 photo must be isotropic circle (144.0 pt vertical radius), got {half_h}"
    );

    // 3. Dragging ControlPoint `h_rx` handle under a 2x crop (`crop = 0.25..0.75`):
    //    `center = (0.5, 0.5)` -> `(450, 300)`, `radius = 0.16` -> `h_rx = (450 + 288, 300) = (738, 300)`.
    //    Dragging `h_rx` to `(450 + 180, 300) = (630, 300)` (`180 pt / 0.30 pt/px = 600 px = 0.10 * 6000`)
    //    must commit `radius_x ≈ 0.10` and `radius_y ≈ 0.10`!
    let recipe_cropped = EditRecipe {
        geometry: Some(Geometry {
            crop: Some(NormalizedRect::new(0.25, 0.25, 0.5, 0.5)),
            ..Geometry::default()
        }),
        mask_layers: Some(vec![MaskLayer::new(
            "Control Point",
            SwiftMask {
                components: vec![MaskComponent::new(MaskShape::Radial(RadialGradient {
                    center: NormalizedPoint::new(0.5, 0.5),
                    radius_x: 0.16,
                    radius_y: 0.16,
                    angle: 0.0,
                    feather: 50.0,
                    falloff: RadialFalloff::Bell,
                    tone: 35.0,
                    color: 35.0,
                }))],
                feather: 0.0,
            },
            EditRecipe::default(),
        )]),
        ..EditRecipe::default()
    };
    let start_hx = Pos2::new(738.0, 300.0);
    let target_hx = Pos2::new(630.0, 300.0);
    let mut st_drag = WindowUi {
        overlay_tool: OverlayTool::MaskControlPoint,
        active_layer_idx: Some(0),
        active_component_idx: 0,
        ..WindowUi::default()
    };
    let mut saw_fast_drag_preview = false;
    let mut committed_grad: Option<RadialGradient> = None;
    for (t, events) in [
        (0.2, vec![]),
        (
            0.25,
            vec![
                Event::PointerMoved(start_hx),
                Event::PointerButton {
                    pos: start_hx,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
        ),
        (0.30, vec![Event::PointerMoved(target_hx)]),
        (
            0.35,
            vec![Event::PointerButton {
                pos: target_hx,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
        ),
    ] {
        let mut out_d = Output::default();
        let f_d = base_frame(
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
            Some(&recipe_cropped),
            true,
            false,
            Settings::default(),
        );
        let mut full_d = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(rect_3_2),
                time: Some(t),
                events,
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let _ = overlays::show_canvas_overlays(ui, rect_3_2, &mut st_drag, &f_d, &mut out_d);
                });
            },
        );
        full_d.textures_delta.clear();
        for act in out_d.actions {
            if let Action::DevelopPreview { wb_dragging, .. } = &act {
                assert!(*wb_dragging, "radial handle drag preview must enable fast-path (wb_dragging = true)");
                saw_fast_drag_preview = true;
            }
            if let Action::DevelopCommit(r) | Action::DevelopPreview { recipe: r, .. } = act
                && let Some(layers) = r.mask_layers
                && let MaskShape::Radial(g) = &layers[0].mask.components[0].shape
            {
                committed_grad = Some(*g);
            }
        }
    }
    assert!(saw_fast_drag_preview, "expected interactive drag preview with wb_dragging = true");
    let g = committed_grad.expect("expected radial handle drag to update recipe");
    assert!((g.radius_x - 0.10).abs() < 0.005, "expected radius_x ~ 0.10 under 2x crop, got {}", g.radius_x);
    assert!((g.radius_y - 0.10).abs() < 0.005, "expected radius_y ~ 0.10 under 2x crop, got {}", g.radius_y);

    // 4. Brush & Heal cursor rings paint with `45.0 pt` radius (`0.05 * long_edge * px_scale`) on `900x600`.
    let hover = Pos2::new(450.0, 300.0);
    for tool in [OverlayTool::MaskBrush, OverlayTool::Heal] {
        let mut st_tool = WindowUi {
            overlay_tool: tool,
            brush_radius_norm: 0.05,
            ..WindowUi::default()
        };
        let mut out_t = Output::default();
        let mut full_t = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(rect_3_2),
                time: Some(0.5),
                events: vec![Event::PointerMoved(hover)],
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let _ = overlays::show_canvas_overlays(ui, rect_3_2, &mut st_tool, &f_cp, &mut out_t);
                });
            },
        );
        full_t.textures_delta.clear();
        let mut flat_t = Vec::new();
        collect_shapes_flat(&full_t.shapes, &mut flat_t);
        let has_45pt_ring = flat_t.iter().any(|s| match s {
            Shape::Circle(cs) => (cs.radius - 45.0).abs() < 0.5,
            _ => false,
        });
        assert!(has_45pt_ring, "{tool:?} cursor ring must use 45.0 pt long-edge radius (not 30.0 pt short-side)");
    }
}

#[test]
fn multi_tab_viewer_keeps_leaf_tab_bar_visible_clickable_and_without_duplicate_inspector_btn() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let roots = vec![PathBuf::from("/photos")];
    let sd = SidebarData::default();
    let scope = SidebarScope::default();
    let filter = GridFilter::default();
    let items = vec![sample_item(1, "DSCF0001.RAF"), sample_item(2, "DSCF0002.RAF")];
    let thumbs = HashMap::new();
    let sizes = HashMap::new();
    let tab_headers = vec![
        TabHeader { id: 1, title: "All Media".into(), kind: TabKind::Grid, active: false, filtered: false },
        TabHeader { id: 2, title: "DSCF0001.RAF".into(), kind: TabKind::Viewer, active: true, filtered: false },
    ];

    let ctx = egui::Context::default();
    theme::apply(&ctx, &palette);
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));

    // Single pane with 2 tabs: Tab 1 = Grid, Tab 2 = Viewer (active), focus_mode = false, inspector = false.
    let mut st = WindowUi {
        sidebar: false,
        inspector: false,
        focus_mode: false,
        ..WindowUi::default()
    };
    st.extra.reduce_motion = true;
    st.extra.workspace_tree = WorkspaceTreeUi {
        root: WorkspaceNodeUi::Leaf {
            pane_id: 1,
            tabs: vec![
                WorkspaceLeafTab {
                    id: 1,
                    title: "All Media".into(),
                    kind: PaneContentKind::Grid,
                    scope: SidebarScope::AllMedia,
                    filtered: false,
                },
                WorkspaceLeafTab {
                    id: 2,
                    title: "DSCF0001.RAF".into(),
                    kind: PaneContentKind::Viewer,
                    scope: SidebarScope::AllMedia,
                    filtered: false,
                },
            ],
            active_tab_id: 2,
            linked_peer: None,
        },
        focused_pane_id: 1,
        ..WorkspaceTreeUi::default()
    };

    // 1. Warm-up pass: Full View content must sit strictly below the 29 pt LeafTabBar,
    //    and the viewer's top-right floating capsule must render ONLY [Info][Edit] (72x26),
    //    NOT a duplicate [Inspector] button (104x26), because the window's floating [Inspector]
    //    pill already sits at the top-right corner.
    let mut out0 = Output::default();
    let mut full0 = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            time: Some(0.0),
            ..Default::default()
        },
        |ui| {
            let f = base_frame(
                &tr,
                &palette,
                &roots,
                &sd,
                &scope,
                &filter,
                &tab_headers,
                &items,
                &[],
                &thumbs,
                &sizes,
                None,
                true,
                false,
                Settings::default(),
            );
            out0 = chrome::show(ui, &mut st, f);
        },
    );
    full0.textures_delta.clear();

    let content_rect = out0.content.expect("expected viewer content rect");
    assert!(
        content_rect.min.y >= workspace_ui::LEAF_TAB_BAR_HEIGHT,
        "Full View content min.y ({}) must sit strictly below LeafTabBar ({})",
        content_rect.min.y,
        workspace_ui::LEAF_TAB_BAR_HEIGHT
    );

    let has_two_btn_capsule = out0.glass_primitives.iter().any(|g| {
        (g.rect_px[2] - 72.0).abs() < 1.0
            && (g.rect_px[3] - 26.0).abs() < 1.0
            && g.rect_px[1] >= workspace_ui::LEAF_TAB_BAR_HEIGHT
    });
    let has_three_btn_capsule = out0.glass_primitives.iter().any(|g| {
        (g.rect_px[2] - 104.0).abs() < 1.0
            && (g.rect_px[3] - 26.0).abs() < 1.0
            && g.rect_px[1] >= workspace_ui::LEAF_TAB_BAR_HEIGHT
    });
    assert!(
        has_two_btn_capsule && !has_three_btn_capsule,
        "expected 72x26 [Info][Edit] viewer capsule without duplicate [Inspector] button; glass_primitives={:?}",
        out0.glass_primitives
    );

    // 2. Click Tab 1's pill ("All Media") in the top LeafTabBar -> must emit Action::SelectTab(1).
    let tab1_pos = Pos2::new(84.0 + 64.0 + 48.0, workspace_ui::LEAF_TAB_BAR_HEIGHT * 0.5);
    let mut emitted_select_tab_1 = false;
    for (t, events) in [
        (
            0.05,
            vec![
                Event::PointerMoved(tab1_pos),
                Event::PointerButton {
                    pos: tab1_pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
        ),
        (
            0.10,
            vec![Event::PointerButton {
                pos: tab1_pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
        ),
    ] {
        let mut out_click = Output::default();
        let mut full_c = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(t),
                events,
                ..Default::default()
            },
            |ui| {
                let f = base_frame(
                    &tr,
                    &palette,
                    &roots,
                    &sd,
                    &scope,
                    &filter,
                    &tab_headers,
                    &items,
                    &[],
                    &thumbs,
                    &sizes,
                    None,
                    true,
                    false,
                    Settings::default(),
                );
                out_click = chrome::show(ui, &mut st, f);
            },
        );
        full_c.textures_delta.clear();
        if out_click.actions.contains(&Action::SelectTab(1)) {
            emitted_select_tab_1 = true;
        }
    }
    assert!(emitted_select_tab_1, "clicking Tab 1 pill in LeafTabBar must emit Action::SelectTab(1)");

    // 3. Centralized Cmd+1..9 fallback in chrome::show works even on an empty Grid tab!
    if let WorkspaceNodeUi::Leaf { active_tab_id, .. } = &mut st.extra.workspace_tree.root {
        *active_tab_id = 1;
    }
    let mut out_empty_key = Output::default();
    let mut full_k = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            time: Some(0.15),
            events: vec![Event::Key {
                key: Key::Num2,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers { command: true, ..Modifiers::NONE },
            }],
            ..Default::default()
        },
        |ui| {
            let f = base_frame(
                &tr,
                &palette,
                &roots,
                &sd,
                &scope,
                &filter,
                &tab_headers,
                &[],
                &[],
                &thumbs,
                &sizes,
                None,
                false,
                false,
                Settings::default(),
            );
            out_empty_key = chrome::show(ui, &mut st, f);
        },
    );
    full_k.textures_delta.clear();
    assert!(
        out_empty_key.actions.contains(&Action::SelectTabByIndex(1)),
        "Cmd+2 on an empty Grid tab must emit Action::SelectTabByIndex(1)"
    );
}
