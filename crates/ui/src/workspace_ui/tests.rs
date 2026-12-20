use std::collections::HashMap;
use std::path::PathBuf;

use egui::{Pos2, Rect, Vec2};

use super::tree::{CachedWorkspaceLayout, external_drag_kind_to_drag, last_layout_id};
use super::*;
use crate::i18n::{Language, Tr};
use crate::state::{
    Action, CompareChoice, ExternalWorkspaceDragKind, Frame, GridFilter, Output, PaneContentKind, Settings,
    SidebarData, SidebarScope, SurroundBg, WindowUi, WorkspaceLeafTab, WorkspaceNodeUi, WorkspaceSplitAxis,
    WorkspaceTreeUi,
};
use crate::theme::{self, Palette, SystemLook};

fn sample_tab(id: u64, title: &str, kind: PaneContentKind) -> WorkspaceLeafTab {
    WorkspaceLeafTab {
        id,
        title: title.to_owned(),
        kind,
        scope: SidebarScope::AllMedia,
        filtered: false,
    }
}

#[test]
fn tab_reorder_index_normalization_covers_rightward_and_leftward_moves() {
    // Pure normalization math on [A, B, C] (indices 0, 1, 2):
    // Dragging A (source 0) between B and C -> raw_index = 2 -> normalized = 1 -> [B, A, C].
    assert_eq!(normalize_tab_insertion_index(2, Some(0)), 1);
    // Dragging A (source 0) after C -> raw_index = 3 -> normalized = 2 -> [B, C, A].
    assert_eq!(normalize_tab_insertion_index(3, Some(0)), 2);
    // Dragging C (source 2) between A and B -> raw_index = 1 -> normalized = 1 -> [A, C, B].
    assert_eq!(normalize_tab_insertion_index(1, Some(2)), 1);
    // Dragging C (source 2) before A -> raw_index = 0 -> normalized = 0 -> [C, A, B].
    assert_eq!(normalize_tab_insertion_index(0, Some(2)), 0);
    // Cross-pane drop (source_index = None) keeps raw_index untouched.
    assert_eq!(normalize_tab_insertion_index(2, None), 2);

    // End-to-end UI test: 3-tab single-pane LeafTabBar (`[A, B, C]`)
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let sd = SidebarData::default();
    let scope = SidebarScope::AllMedia;
    let filter = GridFilter::default();
    let roots = [PathBuf::from("/photos")];
    let thumbs = HashMap::new();
    let thumb_sizes = HashMap::new();
    let ctx = egui::Context::default();
    theme::apply(&ctx, &palette);

    let mut st = WindowUi::default();
    st.extra.workspace_tree = WorkspaceTreeUi {
        root: WorkspaceNodeUi::Leaf {
            pane_id: 1,
            tabs: vec![
                sample_tab(10, "Alpha", PaneContentKind::Grid),
                sample_tab(20, "Beta", PaneContentKind::Grid),
                sample_tab(30, "Gamma", PaneContentKind::Grid),
            ],
            active_tab_id: 10,
            linked_peer: None,
        },
        focused_pane_id: 1,
        closed_tabs_count: 0,
    };

    let bounds = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0));
    let frame = Frame {
        tr: &tr,
        palette: &palette,
        roots: &roots,
        sidebar_data: &sd,
        scope: &scope,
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
        grid_visible_fraction: 1.0,
        grid_tile: 160.0,
        grid_scroll_fraction: 0.0,
        grid_date_range: None,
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
        leading_inset: 84.0,
        surface: "EDR",
        headroom: None,
        fps: Some(120.0),
        cache_bytes: 0,
        team_status: None,
        updates_available: false,
        app_version: "0.1.0",
        settings: Settings::default(),
    };

    // Warm up layout to record pill positions.
    let mut f0 = ctx.run_ui(egui::RawInput { screen_rect: Some(bounds), ..Default::default() }, |ui| {
        let mut out = Output::default();
        show_workspace_tree(ui, bounds, &mut st, &frame, &mut out);
    });
    f0.textures_delta.clear();

    let pills = ctx
        .data(|d| d.get_temp::<CachedWorkspaceLayout>(last_layout_id()))
        .and_then(|l| l.tab_pill_rects.get(&1).cloned())
        .expect("3 tab pill rects");
    assert_eq!(pills.len(), 3);

    // Rightward: drag Tab A (index 0) past B's center, between B and C -> index = 1 ([B, A, C]).
    let start_a = pills[0].center();
    let between_b_c = Pos2::new((pills[1].center().x + pills[2].center().x) * 0.5, pills[0].center().y);
    for events in [
        vec![
            egui::Event::PointerMoved(start_a),
            egui::Event::PointerButton {
                pos: start_a,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ],
        vec![egui::Event::PointerMoved(between_b_c)],
    ] {
        let mut step = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(bounds),
                events,
                ..Default::default()
            },
            |ui| {
                let mut out = Output::default();
                show_workspace_tree(ui, bounds, &mut st, &frame, &mut out);
            },
        );
        step.textures_delta.clear();
    }
    let mut right_out = Output::default();
    let mut f_right = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(bounds),
            events: vec![egui::Event::PointerButton {
                pos: between_b_c,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        },
        |ui| {
            show_workspace_tree(ui, bounds, &mut st, &frame, &mut right_out);
        },
    );
    f_right.textures_delta.clear();
    assert!(
        right_out.actions.contains(&Action::MoveTabToPaneAt {
            tab_id: 10,
            target_pane_id: 1,
            split: None,
            index: Some(1),
        }),
        "expected rightward reorder to index 1 ([B, A, C]), got {:?}",
        right_out.actions
    );
    assert!(!right_out.actions.contains(&Action::StartWindowDrag));

    // Leftward: drag Tab C (index 2) between A and B -> index = 1 ([A, C, B]).
    let start_c = pills[2].center();
    let between_a_b = Pos2::new((pills[0].center().x + pills[1].center().x) * 0.5, pills[2].center().y);
    for events in [
        vec![
            egui::Event::PointerMoved(start_c),
            egui::Event::PointerButton {
                pos: start_c,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ],
        vec![egui::Event::PointerMoved(between_a_b)],
    ] {
        let mut step = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(bounds),
                events,
                ..Default::default()
            },
            |ui| {
                let mut out = Output::default();
                show_workspace_tree(ui, bounds, &mut st, &frame, &mut out);
            },
        );
        step.textures_delta.clear();
    }
    let mut left_out = Output::default();
    let mut f_left = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(bounds),
            events: vec![egui::Event::PointerButton {
                pos: between_a_b,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        },
        |ui| {
            show_workspace_tree(ui, bounds, &mut st, &frame, &mut left_out);
        },
    );
    f_left.textures_delta.clear();
    assert!(
        left_out.actions.contains(&Action::MoveTabToPaneAt {
            tab_id: 30,
            target_pane_id: 1,
            split: None,
            index: Some(1),
        }),
        "expected leftward reorder to index 1 ([A, C, B]), got {:?}",
        left_out.actions
    );
    assert!(!left_out.actions.contains(&Action::StartWindowDrag));
}

#[test]
fn single_pane_split_drop_geometry_handles_asset_and_tab_drags_and_external_helper() {
    let single_tree = WorkspaceTreeUi::default();
    let bounds = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 720.0));
    let asset_drag = DragKind::Asset {
        source_pane_id: Some(1),
        target_shows_viewer: false,
    };

    // Single-pane Grid splits cleanly into Left, Right, Top, Bottom; Center self-drop is None.
    let left = resolve_drop_target_for_tree(Pos2::new(60.0, 360.0), &single_tree, bounds, asset_drag, None)
        .expect("left split");
    assert_eq!(left.target_pane_id(), 1);
    assert_eq!(left.split(), Some((WorkspaceSplitAxis::Horizontal, true)));

    let right = resolve_drop_target_for_tree(Pos2::new(1220.0, 360.0), &single_tree, bounds, asset_drag, None)
        .expect("right split");
    assert_eq!(right.split(), Some((WorkspaceSplitAxis::Horizontal, false)));

    let top = resolve_drop_target_for_tree(Pos2::new(640.0, 40.0), &single_tree, bounds, asset_drag, None)
        .expect("top split");
    assert_eq!(top.split(), Some((WorkspaceSplitAxis::Vertical, true)));

    let bottom = resolve_drop_target_for_tree(Pos2::new(640.0, 680.0), &single_tree, bounds, asset_drag, None)
        .expect("bottom split");
    assert_eq!(bottom.split(), Some((WorkspaceSplitAxis::Vertical, false)));

    assert!(
        resolve_drop_target_for_tree(Pos2::new(640.0, 360.0), &single_tree, bounds, asset_drag, None).is_none(),
        "dropping dragged grid asset onto its own grid center must be a no-op"
    );

    // Multi-tab single-pane allows splitting itself via DragKind::Tab onto any edge.
    let multi_tab_single = WorkspaceTreeUi {
        root: WorkspaceNodeUi::Leaf {
            pane_id: 1,
            tabs: vec![
                sample_tab(1, "All Media", PaneContentKind::Grid),
                sample_tab(2, "Selects", PaneContentKind::Grid),
            ],
            active_tab_id: 1,
            linked_peer: None,
        },
        focused_pane_id: 1,
        closed_tabs_count: 0,
    };
    let tab_drag = DragKind::Tab {
        source_pane_id: 1,
        source_pane_tab_count: 2,
    };
    let tab_right = resolve_drop_target_for_tree(Pos2::new(1220.0, 360.0), &multi_tab_single, bounds, tab_drag, None)
        .expect("single-pane multi-tab can split right");
    assert_eq!(tab_right.split(), Some((WorkspaceSplitAxis::Horizontal, false)));

    // External cross-window drag target resolution (works on single-pane Center too!).
    let ctx = egui::Context::default();
    let ext_tab = ExternalWorkspaceDragKind::Tab {
        title: "Other Window Tab".to_owned(),
    };
    let ext_center = resolve_external_drop_target(&ctx, &single_tree, Pos2::new(640.0, 360.0), &ext_tab);
    // Without cached bounds, falls back to ctx.content_rect(); let's test explicit bounds via resolve_drop_target_for_tree:
    let _ = ext_center;
    let ext_center_explicit = resolve_drop_target_for_tree(
        Pos2::new(640.0, 360.0),
        &single_tree,
        bounds,
        external_drag_kind_to_drag(&ext_tab),
        None,
    )
    .expect("external tab can merge onto center of another window's single pane");
    assert_eq!(ext_center_explicit.target_pane_id(), 1);
    assert_eq!(ext_center_explicit.split(), None);
    assert_eq!(ext_center_explicit.tab_index(), None);

    // Dropping onto a multi-tab single pane's LeafTabBar resolves to TabBar insertion slot.
    let bar_drop = resolve_drop_target_for_tree(
        Pos2::new(260.0, 14.0),
        &multi_tab_single,
        bounds,
        external_drag_kind_to_drag(&ExternalWorkspaceDragKind::Asset {
            keys: vec![42],
            label: "1 photo".to_owned(),
        }),
        None,
    )
    .expect("asset drop on LeafTabBar");
    assert!(matches!(
        bar_drop,
        WorkspaceDropTarget::TabBar { pane_id: 1, insert_index: 1, .. }
    ));
}

#[test]
fn in_window_asset_drag_splits_single_pane_respects_sidebar_and_tears_off() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let sd = SidebarData::default();
    let scope = SidebarScope::AllMedia;
    let filter = GridFilter::default();
    let roots = [PathBuf::from("/photos")];
    let thumbs = HashMap::new();
    let thumb_sizes = HashMap::new();
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 720.0));
    let workspace_bounds = Rect::from_min_max(Pos2::new(220.0, 0.0), Pos2::new(1280.0, 720.0));

    let frame = Frame {
        tr: &tr,
        palette: &palette,
        roots: &roots,
        sidebar_data: &sd,
        scope: &scope,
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
        grid_visible_fraction: 1.0,
        grid_tile: 160.0,
        grid_scroll_fraction: 0.0,
        grid_date_range: None,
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
        leading_inset: 84.0,
        surface: "EDR",
        headroom: None,
        fps: Some(120.0),
        cache_bytes: 0,
        team_status: None,
        updates_available: false,
        app_version: "0.1.0",
        settings: Settings::default(),
    };

    // 1. Hovering over Sidebar does NOT consume or clear grid_drag_keys on release.
    let ctx = egui::Context::default();
    theme::apply(&ctx, &palette);
    let mut st = WindowUi {
        grid_drag_keys: vec![101, 102],
        ..WindowUi::default()
    };
    let sidebar_pos = Pos2::new(110.0, 300.0);
    let mut sidebar_out = Output::default();
    let mut f_sb = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            events: vec![
                egui::Event::PointerMoved(sidebar_pos),
                egui::Event::PointerButton {
                    pos: sidebar_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            ..Default::default()
        },
        |ui| {
            show_workspace_tree(ui, workspace_bounds, &mut st, &frame, &mut sidebar_out);
        },
    );
    f_sb.textures_delta.clear();
    assert_eq!(st.grid_drag_keys, vec![101, 102]);
    assert!(sidebar_out.actions.is_empty());

    // 2. Dragging onto Right split edge of single-pane workspace emits CrossWindowAssetDragUpdate & DropAssetsOnPaneAt.
    let right_edge = Pos2::new(1220.0, 360.0);
    let mut drag_out = Output::default();
    let mut f_drag = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            events: vec![egui::Event::PointerMoved(right_edge)],
            ..Default::default()
        },
        |ui| {
            show_workspace_tree(ui, workspace_bounds, &mut st, &frame, &mut drag_out);
        },
    );
    f_drag.textures_delta.clear();
    assert!(drag_out.actions.iter().any(|a| matches!(
        a,
        Action::CrossWindowAssetDragUpdate { item_keys, label, .. }
        if item_keys == &[101, 102] && label == "2 photos"
    )));

    let mut drop_out = Output::default();
    let mut f_drop = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            events: vec![egui::Event::PointerButton {
                pos: right_edge,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        },
        |ui| {
            show_workspace_tree(ui, workspace_bounds, &mut st, &frame, &mut drop_out);
        },
    );
    f_drop.textures_delta.clear();
    assert!(drop_out.actions.contains(&Action::DropAssetsOnPaneAt {
        item_keys: vec![101, 102],
        target_pane_id: 1,
        split: Some((WorkspaceSplitAxis::Horizontal, false)),
        index: None,
    }));
    assert!(drop_out.actions.contains(&Action::CrossWindowDragEnd));
    assert!(st.grid_drag_keys.is_empty());

    // 3. Releasing Filmstrip asset outside window emits TearOffAssetsAt + CrossWindowDragEnd.
    st.filmstrip_drag_keys = vec![77];
    let outside = Pos2::new(1340.0, 200.0);
    let mut f_step = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            events: vec![
                egui::Event::PointerMoved(outside),
                egui::Event::PointerButton {
                    pos: outside,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            ..Default::default()
        },
        |ui| {
            let mut o = Output::default();
            show_workspace_tree(ui, workspace_bounds, &mut st, &frame, &mut o);
        },
    );
    f_step.textures_delta.clear();
    let mut tear_out = Output::default();
    let mut f_tear = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            events: vec![egui::Event::PointerButton {
                pos: outside,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        },
        |ui| {
            show_workspace_tree(ui, workspace_bounds, &mut st, &frame, &mut tear_out);
        },
    );
    f_tear.textures_delta.clear();
    assert!(tear_out.actions.contains(&Action::TearOffAssetsAt {
        item_keys: vec![77],
        local_pos: [1340.0, 200.0],
    }));
    assert!(tear_out.actions.contains(&Action::CrossWindowDragEnd));
    assert!(st.filmstrip_drag_keys.is_empty());
}

#[test]
fn unfocused_pane_new_tab_action_external_drag_overlay_and_window_drag_guard() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let sd = SidebarData::default();
    let scope = SidebarScope::AllMedia;
    let filter = GridFilter::default();
    let roots = [PathBuf::from("/photos")];
    let thumbs = HashMap::new();
    let thumb_sizes = HashMap::new();
    let bounds = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 720.0));

    let frame = Frame {
        tr: &tr,
        palette: &palette,
        roots: &roots,
        sidebar_data: &sd,
        scope: &scope,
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
        grid_visible_fraction: 1.0,
        grid_tile: 160.0,
        grid_scroll_fraction: 0.0,
        grid_date_range: None,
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
        leading_inset: 84.0,
        surface: "EDR",
        headroom: None,
        fps: Some(120.0),
        cache_bytes: 0,
        team_status: None,
        updates_available: false,
        app_version: "0.1.0",
        settings: Settings::default(),
    };

    // 2-pane split: Pane 1 (focused), Pane 2 (unfocused, 2 tabs -> shows LeafTabBar).
    let ctx = egui::Context::default();
    theme::apply(&ctx, &palette);
    let mut st = WindowUi {
        sidebar: true,
        inspector: true,
        ..WindowUi::default()
    };
    split_leaf(
        &mut st.extra.workspace_tree,
        1,
        WorkspaceSplitAxis::Horizontal,
        false,
        2,
        10,
        sample_tab(2, "Selects", PaneContentKind::Grid),
        0.5,
    );
    if let WorkspaceNodeUi::Split { second, .. } = &mut st.extra.workspace_tree.root
        && let WorkspaceNodeUi::Leaf { tabs, .. } = second.as_mut()
    {
        tabs.push(sample_tab(3, "Bin", PaneContentKind::Grid));
    }
    st.extra.workspace_tree.focused_pane_id = 1;

    // Warm-up pass + external cross-window drag overlay rendering.
    st.extra.external_workspace_drag = Some(crate::state::ExternalWorkspaceDragUi {
        kind: ExternalWorkspaceDragKind::Tab {
            title: "Remote Tab".into(),
        },
        pointer_pos: Pos2::new(1210.0, 360.0),
    });
    let mut full0 = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(bounds),
            ..Default::default()
        },
        |ui| {
            let mut o = Output::default();
            show_workspace_tree(ui, bounds, &mut st, &frame, &mut o);
        },
    );
    full0.textures_delta.clear();
    assert_eq!(last_workspace_bounds(&ctx), Some(bounds));
    let resolved = resolve_external_drop_target(
        &ctx,
        &st.extra.workspace_tree,
        Pos2::new(1210.0, 360.0),
        &ExternalWorkspaceDragKind::Tab {
            title: "Remote Tab".into(),
        },
    )
    .expect("external drop target resolves against cached layout");
    assert_eq!(resolved.target_pane_id(), 2);
    assert_eq!(resolved.split(), Some((WorkspaceSplitAxis::Horizontal, false)));
    st.extra.external_workspace_drag = None;

    // Clicking `+` on unfocused Pane 2 must emit `Action::NewTabInPane(2)` (not `NewTab` or `StartWindowDrag`).
    let pills_p2 = ctx
        .data(|d| d.get_temp::<CachedWorkspaceLayout>(last_layout_id()))
        .and_then(|l| l.tab_pill_rects.get(&2).cloned())
        .expect("pane 2 pills");
    let plus_center = Pos2::new(pills_p2.last().unwrap().max.x + 4.0 + 11.0, pills_p2[0].center().y);
    let mut plus_out = Output::default();
    for pressed in [true, false] {
        let mut o = Output::default();
        let mut f_p = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(bounds),
                events: vec![
                    egui::Event::PointerMoved(plus_center),
                    egui::Event::PointerButton {
                        pos: plus_center,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ui| {
                show_workspace_tree(ui, bounds, &mut st, &frame, &mut o);
            },
        );
        f_p.textures_delta.clear();
        plus_out.actions.extend(o.actions);
    }
    assert!(
        plus_out.actions.contains(&Action::NewTabInPane(2)),
        "unfocused pane `+` must emit NewTabInPane(2), got {:?}",
        plus_out.actions
    );
    assert!(!plus_out.actions.contains(&Action::NewTab));
    assert!(!plus_out.actions.contains(&Action::StartWindowDrag));

    // Dragging empty trailing space of top-edge tab bar (`x = 580, y = 14`) emits `StartWindowDrag`.
    let empty_start = Pos2::new(580.0, 14.0);
    let empty_move = Pos2::new(600.0, 20.0);
    let mut drag_win_actions = Vec::new();
    for events in [
        vec![
            egui::Event::PointerMoved(empty_start),
            egui::Event::PointerButton {
                pos: empty_start,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ],
        vec![egui::Event::PointerMoved(empty_move)],
        vec![egui::Event::PointerButton {
            pos: empty_move,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
    ] {
        let mut o = Output::default();
        let mut f_w = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(bounds),
                events,
                ..Default::default()
            },
            |ui| {
                show_workspace_tree(ui, bounds, &mut st, &frame, &mut o);
            },
        );
        f_w.textures_delta.clear();
        drag_win_actions.extend(o.actions);
    }
    assert!(
        drag_win_actions.contains(&Action::StartWindowDrag),
        "dragging empty trailing tab bar space should emit StartWindowDrag, got {drag_win_actions:?}"
    );
}
