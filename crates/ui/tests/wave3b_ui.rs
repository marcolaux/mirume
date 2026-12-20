//! Headless UI verification suite for Wave 3-B:
//! - Liquid Glass theme, `ChromeTiming`, `SurroundScheme`, and Color-Grading Guardrail
//! - Recursive Multi-Pane `WorkspaceTree`, `LeafTabBar`, `TabTitleFormatter`, `SplitDropGeometry`
//! - Multi-Scope `sidebar` (Project switcher, Camera Cards, Album Groups, Smart Albums, Immich)
//! - 6-Tier Responsive `GridHeaderBar`, Marquee, Notices, Copy Rails & Glass Timeline
//! - All 9 Modal Sheets + `ExportProgressPill` in `dialogs.rs`

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use egui::{Pos2, Rect, Vec2};
use mirume_core::MediaKind;
use mirume_core::smart_album::{
    MatchKind, SmartAlbumField, SmartAlbumPredicate, SmartAlbumRule, SmartAlbumValue,
};
use mirume_develop::export_plan::ExportPresetLibrary;
use mirume_gpu::liquid_glass::GlassShape;
use mirume_session::Item as SessionItem;
use mirume_ui::dialogs;
use mirume_ui::grid_ui::{self, GridToolbarLayout, GridToolbarTier};
use mirume_ui::i18n::{Language, Tr};
use mirume_ui::sidebar;
use mirume_ui::state::{
    Action, ActivityEntryUi, AlbumEntry, AlbumGroupEntry, CameraCardUi, CompareChoice, CopyRailRole, DayBand,
    DuplicateGroupUi, DuplicateMemberUi, FocusDirection, ForeignXmpBannerUi, Frame, GridFilter, GridHeader,
    ImmichAlbumUi, KindFilter, Output, PaneContentKind, RatingFilter, RootEntry, Settings, SettingsTab, SidebarData,
    SidebarScope, SmartAlbumEntry, SortMode, SurroundBg, TeamClaimBannerUi, TeamStatusUi, VisibleTile, WindowUi,
    WorkspaceLeafTab, WorkspaceNodeUi, WorkspaceSplitAxis, WorkspaceTreeUi,
};
use mirume_ui::theme::{self, ChromeTiming, Palette, SystemLook};
use mirume_ui::widgets;
use mirume_ui::workspace_ui::{
    self, DragKind, DropSizeLimits, DropZone, MIN_PANE_HEIGHT, MIN_PANE_WIDTH, SplitDropGeometry, TabTitleFormatter,
};

fn sample_items() -> Vec<SessionItem> {
    vec![
        SessionItem {
            key: 1,
            root_key: 1,
            path: PathBuf::from("/Photos/DSC_0042.RAF"),
            rel_path: "DSC_0042.RAF".into(),
            kind: MediaKind::Raw,
            size: 42_000_000,
            modified: None,
            modified_secs: None,
            pixel_size: Some((7728, 5152)),
            orientation: Some(1),
            rating: Some(5),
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
            path: PathBuf::from("/Photos/DSC_0043.RAF"),
            rel_path: "DSC_0043.RAF".into(),
            kind: MediaKind::Raw,
            size: 41_500_000,
            modified: None,
            modified_secs: None,
            pixel_size: Some((7728, 5152)),
            orientation: Some(1),
            rating: Some(4),
            is_rejected: false,
            label: Some("green".into()),
            camera_make: Some("FUJIFILM".into()),
            camera_model: Some("X-T5".into()),
            has_edit: true,
            has_note: false,
            is_binned: false,
            duration_seconds: None,
        },
        SessionItem {
            key: 3,
            root_key: 1,
            path: PathBuf::from("/Photos/DSC_0044.JPG"),
            rel_path: "DSC_0044.JPG".into(),
            kind: MediaKind::Image,
            size: 9_200_000,
            modified: None,
            modified_secs: None,
            pixel_size: Some((6000, 4000)),
            orientation: Some(1),
            rating: Some(3),
            is_rejected: false,
            label: None,
            camera_make: None,
            camera_model: None,
            has_edit: false,
            has_note: false,
            is_binned: false,
            duration_seconds: None,
        },
    ]
}

fn sample_sidebar_data() -> SidebarData {
    SidebarData {
        all_count: 420,
        binned_count: 5,
        binned_bytes: 120_000_000,
        os_trash_count: 2,
        os_trash_bytes: 50_000_000,
        missing_count: 3,
        roots: vec![
            RootEntry {
                key: 1,
                name: "2025".into(),
                path: PathBuf::from("/Photos/2025"),
                count: 200,
                folders: Vec::new(),
                partial: false,
            },
            RootEntry {
                key: 2,
                name: "2026".into(),
                path: PathBuf::from("/Photos/2026"),
                count: 220,
                folders: Vec::new(),
                partial: false,
            },
        ],
        album_groups: vec![AlbumGroupEntry { key: 100, name: "Trips".into(), parent_key: None }],
        albums: vec![
            AlbumEntry { key: 10, name: "Selects".into(), parent_key: None, count: 24 },
            AlbumEntry { key: 11, name: "Kyoto".into(), parent_key: Some(100), count: 18 },
        ],
        smart_albums: vec![SmartAlbumEntry { key: 200, name: "5-Star RAW".into(), parent_key: None }],
        cameras: vec![("FUJIFILM X-T5".into(), 320)],
        unknown_camera_count: 2,
        tags: vec![("street".into(), 18), ("night".into(), 9)],
    }
}

struct FrameFixtures {
    tr: Tr,
    palette: Palette,
    roots: Vec<PathBuf>,
    sidebar_data: SidebarData,
    scope: SidebarScope,
    filter: GridFilter,
    items: Vec<SessionItem>,
    headers: Vec<GridHeader>,
    tiles: Vec<VisibleTile>,
    day_bands: Vec<DayBand>,
    thumbs: HashMap<i64, egui::TextureId>,
    thumb_sizes: HashMap<i64, [u32; 2]>,
    team_status: TeamStatusUi,
    settings: Settings,
}

impl FrameFixtures {
    fn new(dark: bool) -> Self {
        Self {
            tr: Tr::new(Language::English),
            palette: Palette::new(SystemLook { dark, accent: None }),
            roots: vec![PathBuf::from("/Photos/2025")],
            sidebar_data: sample_sidebar_data(),
            scope: SidebarScope::AllMedia,
            filter: GridFilter {
                rating: RatingFilter::AtLeast(4),
                kind: KindFilter::RawOnly,
                labels: vec!["red".into()],
                tags: vec!["street".into()],
                edited_only: false,
                hide_rejected: true,
                sort: SortMode::DateNewest,
                search: String::new(),
            },
            items: sample_items(),
            headers: vec![GridHeader { day: 20_370, count: 3, rect: [0.0, 0.0, 800.0, 26.0] }],
            tiles: vec![
                VisibleTile { index: 0, rect: [10.0, 32.0, 160.0, 160.0], selected: true, aspect: Some(1.5) },
                VisibleTile { index: 1, rect: [180.0, 32.0, 160.0, 160.0], selected: false, aspect: Some(1.5) },
                VisibleTile { index: 2, rect: [350.0, 32.0, 160.0, 160.0], selected: false, aspect: Some(1.5) },
            ],
            day_bands: vec![
                DayBand { day: 20_370, count: 10 },
                DayBand { day: 20_400, count: 14 },
                DayBand { day: 20_434, count: 8 },
            ],
            thumbs: HashMap::new(),
            thumb_sizes: HashMap::new(),
            team_status: TeamStatusUi {
                connected: true,
                team_name: "Studio North".into(),
                author: "Marco".into(),
                folder: Some(PathBuf::from("/Volumes/Team/.mirume-team")),
                pending_ops: 2,
                synced_roots: 3,
                last_message: Some("Synced 1 minute ago".into()),
            },
            settings: Settings::default(),
        }
    }

    fn frame(&self) -> Frame<'_> {
        Frame {
            tr: &self.tr,
            palette: &self.palette,
            roots: &self.roots,
            sidebar_data: &self.sidebar_data,
            scope: &self.scope,
            filter: &self.filter,
            tabs: &[],
            items: &self.items,
            total_items: 420,
            selected_index: Some(0),
            selected_count: 1,
            selected_total_bytes: 42_000_000,
            selected_items: &self.items[..1],
            selected_item: self.items.first(),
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
            grid_headers: &self.headers,
            visible_tiles: &self.tiles,
            day_bands: &self.day_bands,
            grid_visible_fraction: 0.35,
            grid_tile: 160.0,
            grid_scroll_fraction: 0.25,
            grid_date_range: Some((20_370, 20_434)),
            filmstrip_thumbs: &self.thumbs,
            filmstrip_thumb_sizes: &self.thumb_sizes,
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
            cache_bytes: 256 * 1024 * 1024,
            team_status: Some(&self.team_status),
            updates_available: true,
            app_version: "0.2.0",
            settings: self.settings,
        }
    }
}

// ============================================================================
// 1. Theme, Liquid Glass & Color-Grading Guardrail Tests
// ============================================================================

#[test]
fn theme_timing_surround_guardrail_and_glass_emitters() {
    assert_eq!(ChromeTiming::QUICK_FADE, 0.15);
    assert_eq!(ChromeTiming::PANEL_SLIDE, 0.22);
    assert_eq!(ChromeTiming::REVEAL_HOLD, 2.0);
    assert_eq!(ChromeTiming::CURSOR_HOLD, 2.0);
    assert_eq!(ChromeTiming::TOOL_HINT_HOLD, 3.0);
    assert_eq!(ChromeTiming::PEEK_DWELL, 0.18);
    assert_eq!(ChromeTiming::PEEK_GRACE, 0.18);

    assert!(!theme::surround_is_light(SurroundBg::Black));
    assert!(!theme::surround_is_light(SurroundBg::Dark));
    assert!(theme::surround_is_light(SurroundBg::MidGrey));
    assert!(theme::surround_is_light(SurroundBg::LightGrey));
    assert!(theme::surround_is_light(SurroundBg::White));

    let settings_glass = Settings { liquid_glass_transparency: true, ..Settings::default() };
    let settings_solid = Settings { liquid_glass_transparency: false, ..Settings::default() };

    for dark in [true, false] {
        let p = Palette::new(SystemLook { dark, accent: None });
        // Strict Color-Grading Guardrail: Develop Inspector (`p.panel`) and Canvas (`p.content`) are ALWAYS 100% opaque.
        assert_eq!(p.panel.a(), 255);
        assert_eq!(p.content.a(), 255);
        assert_eq!(p.sidebar.a(), 255);

        let vibrant = theme::sidebar_surface_fill(&p, &settings_glass, false);
        assert!(vibrant.a() < 255, "sidebar should be translucent when Liquid Glass vibrancy is enabled");
        assert_eq!(vibrant.a(), if dark { 186 } else { 198 });

        let reduced = theme::sidebar_surface_fill(&p, &settings_glass, true);
        assert_eq!(reduced, p.panel);
        assert_eq!(reduced.a(), 255);

        let disabled = theme::sidebar_surface_fill(&p, &settings_solid, false);
        assert_eq!(disabled, p.panel);
        assert_eq!(disabled.a(), 255);
    }

    let ctx = egui::Context::default();
    let mut out = Output::default();
    let mut full = ctx.run_ui(egui::RawInput::default(), |ui| {
        // Reduce motion snaps immediately
        assert_eq!(theme::anim_bool(ui.ctx(), egui::Id::unique("rm-t"), true, 0.22, true), 1.0);
        assert_eq!(theme::anim_bool(ui.ctx(), egui::Id::unique("rm-f"), false, 0.22, true), 0.0);

        theme::emit_glass_pill(
            ui,
            &mut out,
            Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(100.0, 28.0)),
            true,
            0.5,
            0.25,
            0.9,
        );
        theme::emit_glass_card(
            ui,
            &mut out,
            Rect::from_min_size(Pos2::new(20.0, 50.0), Vec2::new(52.0, 300.0)),
            5.0,
            false,
            0.4,
            1.0,
        );
    });
    full.textures_delta.clear();

    assert_eq!(out.glass_primitives.len(), 2);
    assert_eq!(out.glass_primitives[0].shape, GlassShape::Capsule);
    assert!(out.glass_primitives[0].is_light_surround);
    assert!(matches!(out.glass_primitives[1].shape, GlassShape::Squircle { .. }));
    assert!(!out.glass_primitives[1].is_light_surround);
}

// ============================================================================
// 2. WorkspaceTree, TabTitleFormatter & SplitDropGeometry Tests
// ============================================================================

#[test]
fn workspace_tree_splitting_clamping_min_size_row_peers_and_navigation() {
    let mut tree = WorkspaceTreeUi::default();
    let tab2 = WorkspaceLeafTab {
        id: 2,
        title: "Viewer".into(),
        kind: PaneContentKind::Viewer,
        scope: SidebarScope::AllMedia,
        filtered: false,
    };
    assert!(workspace_ui::split_leaf(
        &mut tree,
        1,
        WorkspaceSplitAxis::Horizontal,
        false,
        2,
        10,
        tab2,
        0.02, // below 0.15 -> clamped to 0.15
    ));

    // NaN ratio resets to 0.5
    let bounds = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0));
    let rects = workspace_ui::leaf_rects(&tree.root, bounds);
    assert_eq!(rects.len(), 2);
    // Clamped 0.15 * 1000 = 150, then min_pane_width (280) enforces >= 280!
    assert!(rects[&1].width() >= MIN_PANE_WIDTH);
    assert!(rects[&2].width() >= MIN_PANE_WIDTH);

    assert!(workspace_ui::set_split_ratio(&mut tree.root, 10, f32::NAN));
    let rects_half = workspace_ui::leaf_rects(&tree.root, bounds);
    assert!((rects_half[&1].width() - 500.0).abs() < 1.0);
    assert!((rects_half[&2].width() - 500.0).abs() < 1.0);

    // Split pane 2 vertically so we have 3 panes: 1 (left), 2 (top-right), 3 (bottom-right)
    let tab3 = WorkspaceLeafTab {
        id: 3,
        title: "Selects".into(),
        kind: PaneContentKind::Grid,
        scope: SidebarScope::Album(10),
        filtered: true,
    };
    assert!(workspace_ui::split_leaf(
        &mut tree,
        2,
        WorkspaceSplitAxis::Vertical,
        false,
        3,
        11,
        tab3,
        0.95, // clamped to 0.85 -> then min_pane_height 220 enforced!
    ));
    let rects3 = workspace_ui::leaf_rects(&tree.root, bounds);
    assert!(rects3[&2].height() >= MIN_PANE_HEIGHT);
    assert!(rects3[&3].height() >= MIN_PANE_HEIGHT);

    // All single-tab leaves -> no tab strips shown!
    assert!(workspace_ui::leaves_showing_tab_strip(&tree.root, bounds).is_empty());

    // Add a 2nd tab to pane 2 (top-right); pane 1 (left) shares min_y == 0 -> row-peer also shows tab strip,
    // while pane 3 (bottom-right) is on a lower row -> hidden!
    if let WorkspaceNodeUi::Split { second, .. } = &mut tree.root
        && let WorkspaceNodeUi::Split { first, .. } = second.as_mut()
        && let WorkspaceNodeUi::Leaf { tabs, .. } = first.as_mut()
    {
        tabs.push(WorkspaceLeafTab {
            id: 4,
            title: "Extra".into(),
            kind: PaneContentKind::Grid,
            scope: SidebarScope::AllMedia,
            filtered: false,
        });
    }
    let shown = workspace_ui::leaves_showing_tab_strip(&tree.root, bounds);
    assert!(shown.contains(&2), "multi-tab leaf shows tab strip");
    assert!(shown.contains(&1), "row-aligned peer shows tab strip");
    assert!(!shown.contains(&3), "lower row single-tab leaf hides tab strip");

    // 4-way adjacent_leaf navigation
    assert_eq!(workspace_ui::adjacent_leaf(&tree.root, 1, FocusDirection::Right, bounds), Some(2));
    assert_eq!(workspace_ui::adjacent_leaf(&tree.root, 2, FocusDirection::Left, bounds), Some(1));
    assert_eq!(workspace_ui::adjacent_leaf(&tree.root, 2, FocusDirection::Down, bounds), Some(3));
    assert_eq!(workspace_ui::adjacent_leaf(&tree.root, 3, FocusDirection::Up, bounds), Some(2));
    assert_eq!(workspace_ui::adjacent_leaf(&tree.root, 1, FocusDirection::Left, bounds), None);
}

#[test]
fn tab_title_formatter_and_split_drop_geometry() {
    let data = sample_sidebar_data();
    let t1 = WorkspaceLeafTab {
        id: 1,
        title: "Japan".into(),
        kind: PaneContentKind::Grid,
        scope: SidebarScope::Folder { root_key: 1, rel_prefix: "Trips/Japan".into() },
        filtered: true,
    };
    let t2 = WorkspaceLeafTab {
        id: 2,
        title: "Japan".into(),
        kind: PaneContentKind::Grid,
        scope: SidebarScope::Folder { root_key: 2, rel_prefix: "2026/Japan".into() },
        filtered: false,
    };
    let titles = TabTitleFormatter::format_tabs(&[&t1, &t2], &data, Some(RatingFilter::AtLeast(4)), Some(1));
    assert_eq!(titles[&1].title, "Trips/Japan");
    assert_eq!(titles[&2].title, "2026/Japan");
    assert_eq!(titles[&1].filter_badge.as_deref(), Some("★4+"));
    assert!(titles[&1].filtered_dot);
    assert!(!titles[&2].filtered_dot);

    // SplitDropGeometry zones & minimum split gating
    let wide = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
    let limits = DropSizeLimits::default();
    assert_eq!(SplitDropGeometry::classify(Pos2::new(40.0, 300.0), wide, limits), Some(DropZone::Left));
    assert_eq!(SplitDropGeometry::classify(Pos2::new(760.0, 300.0), wide, limits), Some(DropZone::Right));
    assert_eq!(SplitDropGeometry::classify(Pos2::new(400.0, 30.0), wide, limits), Some(DropZone::Top));
    assert_eq!(SplitDropGeometry::classify(Pos2::new(400.0, 570.0), wide, limits), Some(DropZone::Bottom));
    assert_eq!(SplitDropGeometry::classify(Pos2::new(400.0, 300.0), wide, limits), Some(DropZone::Center));

    // Narrow pane (< 2 * 280 = 560) refuses Left/Right split -> Center
    let narrow = Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 600.0));
    assert_eq!(SplitDropGeometry::classify(Pos2::new(10.0, 300.0), narrow, limits), Some(DropZone::Center));

    // Preview rect 6 pt inset
    let prev = SplitDropGeometry::preview_rect(DropZone::Left, wide, 6.0);
    assert_eq!(prev, Rect::from_min_max(Pos2::new(6.0, 6.0), Pos2::new(394.0, 594.0)));

    // Self-drop guard: single-tab leaf cannot split or drop onto itself
    let mut rects = HashMap::new();
    rects.insert(1u64, wide);
    assert!(
        SplitDropGeometry::resolve_target(
            Pos2::new(40.0, 300.0),
            &rects,
            DragKind::Tab { source_pane_id: 1, source_pane_tab_count: 1 },
            limits,
            6.0,
        )
        .is_none()
    );
    // Multi-tab leaf CAN split off its own edge, but NOT its center
    assert!(
        SplitDropGeometry::resolve_target(
            Pos2::new(40.0, 300.0),
            &rects,
            DragKind::Tab { source_pane_id: 1, source_pane_tab_count: 2 },
            limits,
            6.0,
        )
        .is_some()
    );
    assert!(
        SplitDropGeometry::resolve_target(
            Pos2::new(400.0, 300.0),
            &rects,
            DragKind::Tab { source_pane_id: 1, source_pane_tab_count: 2 },
            limits,
            6.0,
        )
        .is_none()
    );

    // Tab pill insertion index & tear-off detection
    let pills = [
        Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(100.0, 22.0)),
        Rect::from_min_size(Pos2::new(102.0, 0.0), Vec2::new(100.0, 22.0)),
    ];
    assert_eq!(SplitDropGeometry::tab_insertion_index(20.0, &pills), 0);
    assert_eq!(SplitDropGeometry::tab_insertion_index(80.0, &pills), 1);
    assert_eq!(SplitDropGeometry::tab_insertion_index(190.0, &pills), 2);
    assert!(SplitDropGeometry::is_tear_off(Pos2::new(-40.0, 100.0), wide, 12.0));
    assert!(!SplitDropGeometry::is_tear_off(Pos2::new(100.0, 100.0), wide, 12.0));
}

#[test]
fn workspace_tree_renders_panes_tab_bars_link_pill_only_on_viewer_and_move_tab_at() {
    let fx = FrameFixtures::new(true);
    let ctx = egui::Context::default();
    theme::apply(&ctx, &fx.palette);
    let mut st = WindowUi::default();
    let tab2 = WorkspaceLeafTab {
        id: 2,
        title: "DSC_0042.RAF".into(),
        kind: PaneContentKind::Viewer,
        scope: SidebarScope::AllMedia,
        filtered: false,
    };
    workspace_ui::split_leaf(
        &mut st.extra.workspace_tree,
        1,
        WorkspaceSplitAxis::Horizontal,
        false,
        2,
        42,
        tab2,
        0.5,
    );
    if let WorkspaceNodeUi::Split { first, .. } = &mut st.extra.workspace_tree.root
        && let WorkspaceNodeUi::Leaf { tabs, linked_peer, .. } = first.as_mut()
    {
        *linked_peer = Some(2);
        tabs.push(WorkspaceLeafTab {
            id: 3,
            title: "Selects".into(),
            kind: PaneContentKind::Grid,
            scope: SidebarScope::Album(10),
            filtered: true,
        });
    }

    let mut out = Output::default();
    let frame = fx.frame();
    let bounds = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 720.0));
    let mut full = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(bounds),
            ..Default::default()
        },
        |ui| {
            workspace_ui::show_workspace_tree(ui, bounds, &mut st, &frame, &mut out);
        },
    );
    full.textures_delta.clear();

    assert_eq!(out.panes.len(), 2);
    assert!(out.content.is_some());
    assert!(out.split_secondary.is_some());
    assert_eq!(
        out.glass_primitives.len(),
        1,
        "floating Link GlassPill must render ONLY on the Viewer pane (never on Grid)"
    );

    // Drag tab 3 (`x = 208..408`, center ~308) from pane 1 onto the Left drop zone of pane 2 (`x = 580, y = 360`) ->
    // emits `Action::MoveTabToPaneAt` with `split: Some((Horizontal, true))` (`inserts_first = true`)!
    let start_pos = Pos2::new(300.0, 14.0);
    let left_edge_of_pane2 = Pos2::new(665.0, 360.0);
    for events in [
        vec![
            egui::Event::PointerMoved(start_pos),
            egui::Event::PointerButton {
                pos: start_pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ],
        vec![egui::Event::PointerMoved(left_edge_of_pane2)],
    ] {
        let mut step_out = Output::default();
        let mut f_step = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(bounds),
                events,
                ..Default::default()
            },
            |ui| {
                workspace_ui::show_workspace_tree(ui, bounds, &mut st, &frame, &mut step_out);
            },
        );
        f_step.textures_delta.clear();
    }
    let mut drop_out = Output::default();
    let mut f_drop = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(bounds),
            events: vec![egui::Event::PointerButton {
                pos: left_edge_of_pane2,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        },
        |ui| {
            workspace_ui::show_workspace_tree(ui, bounds, &mut st, &frame, &mut drop_out);
        },
    );
    f_drop.textures_delta.clear();
    assert!(
        drop_out.actions.contains(&Action::MoveTabToPaneAt {
            tab_id: 3,
            target_pane_id: 2,
            split: Some((WorkspaceSplitAxis::Horizontal, true)),
            index: None,
        }),
        "expected MoveTabToPaneAt with inserts_first = true, got {:?}",
        drop_out.actions
    );

    // Drag tab 3 onto pane 2's LeafTabBar -> emits `MoveTabToPaneAt { split: None, index: Some(_) }`
    let pane2_bar_pos = Pos2::new(665.0, 14.0);
    for events in [
        vec![
            egui::Event::PointerMoved(start_pos),
            egui::Event::PointerButton {
                pos: start_pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ],
        vec![egui::Event::PointerMoved(pane2_bar_pos)],
    ] {
        let mut step_out = Output::default();
        let mut f_step = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(bounds),
                events,
                ..Default::default()
            },
            |ui| {
                workspace_ui::show_workspace_tree(ui, bounds, &mut st, &frame, &mut step_out);
            },
        );
        f_step.textures_delta.clear();
    }
    let mut bar_drop_out = Output::default();
    let mut f_bar = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(bounds),
            events: vec![egui::Event::PointerButton {
                pos: pane2_bar_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        },
        |ui| {
            workspace_ui::show_workspace_tree(ui, bounds, &mut st, &frame, &mut bar_drop_out);
        },
    );
    f_bar.textures_delta.clear();
    assert!(
        bar_drop_out.actions.contains(&Action::MoveTabToPaneAt {
            tab_id: 3,
            target_pane_id: 2,
            split: None,
            index: Some(0),
        }),
        "expected tab bar MoveTabToPaneAt with insertion index, got {:?}",
        bar_drop_out.actions
    );

    // Drag tab 3 outside the window (`x = -40, y = 100`) -> emits `Action::TearOffTabAt`
    let outside_pos = Pos2::new(-40.0, 100.0);
    for events in [
        vec![
            egui::Event::PointerMoved(start_pos),
            egui::Event::PointerButton {
                pos: start_pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ],
        vec![egui::Event::PointerMoved(outside_pos)],
    ] {
        let mut step_out = Output::default();
        let mut f_step = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(bounds),
                events,
                ..Default::default()
            },
            |ui| {
                workspace_ui::show_workspace_tree(ui, bounds, &mut st, &frame, &mut step_out);
            },
        );
        f_step.textures_delta.clear();
    }
    let mut tear_out = Output::default();
    let mut f_tear = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(bounds),
            events: vec![egui::Event::PointerButton {
                pos: outside_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        },
        |ui| {
            workspace_ui::show_workspace_tree(ui, bounds, &mut st, &frame, &mut tear_out);
        },
    );
    f_tear.textures_delta.clear();
    assert!(
        tear_out.actions.contains(&Action::TearOffTabAt {
            tab_id: 3,
            local_pos: [-40.0, 100.0],
        }),
        "expected TearOffTabAt {{ tab_id: 3, local_pos: [-40.0, 100.0] }}, got {:?}",
        tear_out.actions
    );
}

// ============================================================================
// 3. 6-Tier Responsive Flat `.bar` GridHeaderBar, Left-Edge Timeline & Alignment
// ============================================================================

#[test]
fn grid_header_bar_covers_all_6_width_tiers_as_flat_bar_and_supports_pink_and_size_sort() {
    let cases = [
        (800.0f32, GridToolbarTier::FullWithCount),
        (680.0, GridToolbarTier::Full),
        (540.0, GridToolbarTier::CompactSearch),
        (420.0, GridToolbarTier::CompactSizeAndSearch),
        (320.0, GridToolbarTier::CollapsedFilters),
        (280.0, GridToolbarTier::Minimal),
    ];

    let fx = FrameFixtures::new(true);
    let frame = fx.frame();
    let ctx = egui::Context::default();
    theme::apply(&ctx, &fx.palette);

    // 7th color label `"pink"` & `SortMode::Size` checks
    assert_eq!(
        theme::color_label_rgb("pink"),
        Some(egui::Color32::from_rgb(244, 114, 182))
    );
    assert_eq!(grid_ui::COLOR_LABEL_KEYS.len(), 7);
    assert!(grid_ui::COLOR_LABEL_KEYS.contains(&"pink"));
    assert_eq!(widgets::COLOR_LABELS.len(), 7);
    assert!(widgets::COLOR_LABELS.contains(&"pink"));
    assert_eq!(grid_ui::display_color_label("pink", Language::English), "Pink");
    assert_eq!(grid_ui::display_color_label("pink", Language::German), "Rosa");
    assert!(!SortMode::Size.groups_by_day());
    assert!(SortMode::DateNewest.groups_by_day());
    assert_eq!(grid_ui::sort_mode_label(&frame, SortMode::Size), "Size");

    for (width, expected_tier) in cases {
        let layout = GridToolbarLayout::resolve(width);
        assert_eq!(layout.tier, expected_tier, "mismatch for width {width}");

        let mut st = WindowUi::default();
        let mut out = Output::default();
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 600.0))),
            ..Default::default()
        };
        let mut full = ctx.run_ui(raw, |ui| {
            let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, grid_ui::GRID_HEADER_HEIGHT));
            ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                grid_ui::header_bar(ui, &mut st, &frame, &mut out);
            });
        });
        full.textures_delta.clear();
        assert!(
            out.glass_primitives.is_empty(),
            "flat `.bar` header_bar must NOT emit any GlassPrimitive at width {width}"
        );
    }
}

#[test]
fn grid_pane_renders_left_edge_52pt_timeline_and_exact_gpu_overlay_alignment() {
    let fx = FrameFixtures::new(true);
    let ctx = egui::Context::default();
    theme::apply(&ctx, &fx.palette);
    let mut st = WindowUi {
        sidebar: false,
        inspector: false,
        ..WindowUi::default()
    };
    st.extra.reduce_motion = true;
    st.extra.day_spans = vec![
        (20_370, 0.0, 0.30),
        (20_400, 0.30, 0.75),
        (20_434, 0.75, 1.0),
    ];
    st.extra.immich_albums = vec![ImmichAlbumUi {
        id: "uuid-kyoto-2026".into(),
        name: "Kyoto 2026".into(),
        count: 18,
        shared: false,
        read_only_viewer: false,
    }];
    st.extra.multi_scopes = vec![SidebarScope::ImmichAlbum("uuid-kyoto-2026".into())];
    assert_eq!(
        grid_ui::scope_label_for(
            &SidebarScope::ImmichAlbum("uuid-kyoto-2026".into()),
            Some(&st),
            &fx.frame(),
        ),
        "Kyoto 2026"
    );
    st.extra.foreign_xmp = Some(ForeignXmpBannerUi {
        item_key: 1,
        source_app: "Lightroom".into(),
    });
    st.extra.team_claim = Some(TeamClaimBannerUi {
        scope_label: "2026/Kyoto".into(),
        claimed_by: Some("Elena".into()),
        claimed_by_self: false,
        active_peers: vec!["Elena".into(), "Kai".into()],
    });
    st.extra.raw_jpg_paired_keys = HashSet::from([1i64]);
    st.extra.copy_group_positions = HashMap::from([
        (1i64, CopyRailRole::Leading),
        (2i64, CopyRailRole::Middle),
        (3i64, CopyRailRole::Trailing),
    ]);
    st.diagnostics.grid_show_original = false;
    st.grid_marquee_origin = Some(Pos2::new(120.0, 180.0));

    let frame = fx.frame();
    let mut out = Output::default();
    let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0));
    let raw = egui::RawInput {
        screen_rect: Some(area),
        events: vec![egui::Event::PointerMoved(Pos2::new(300.0, 260.0))],
        ..Default::default()
    };

    let mut gpu_rect = Rect::NOTHING;
    let mut full = ctx.run_ui(raw, |ui| {
        // Even with collapsed sidebar/inspector header insets (`156.0`, `38.0`),
        // left timeline stays flush at `area.min.x` (52 pt) and `gpu_rect` spans to `area.max.x`!
        gpu_rect = grid_ui::show_grid_pane_with_insets(ui, area, 156.0, 38.0, &mut st, &frame, &mut out);
    });
    full.textures_delta.clear();

    assert_eq!(
        gpu_rect.min.x,
        area.min.x + grid_ui::SCRUBBER_WIDTH,
        "DateTimelineScroller must sit flush on the left edge (52 pt)"
    );
    assert_eq!(gpu_rect.max.x, area.max.x, "tiles_rect must span full right edge");
    assert!(
        gpu_rect.min.y > area.min.y,
        "tiles_rect must begin strictly below flat header and sub-bars"
    );
    assert!(
        out.glass_primitives.is_empty(),
        "flat `.bar` header, sub-bars, and left DateTimelineScroller must emit zero GlassCard primitives"
    );

    // Verify exact pixel-for-pixel click coordinate alignment between `gpu_rect` and `grid_overlay`:
    // clicking at `gpu_rect.min + (25, 45)` MUST emit `Action::GridClick { pos: [25.0, 45.0], .. }`!
    st.grid_marquee_origin = None;
    let click_pt = gpu_rect.min + Vec2::new(25.0, 45.0);
    for pressed in [true, false] {
        let mut click_out = Output::default();
        let mut f_click = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(area),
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
                let r = grid_ui::show_grid_pane_with_insets(ui, area, 156.0, 38.0, &mut st, &frame, &mut click_out);
                assert_eq!(r, gpu_rect);
            },
        );
        f_click.textures_delta.clear();
        if !pressed {
            assert!(
                click_out.actions.contains(&Action::GridClick {
                    pos: [25.0, 45.0],
                    shift: false,
                    toggle: false,
                    double: false,
                }),
                "expected exact local click [25.0, 45.0] relative to gpu_rect.min, got {:?}",
                click_out.actions
            );
        }
    }
}

// ============================================================================
// 4. Multi-Scope Sidebar, Offline Roots, Smart Album Counts & Drag-to-Album Tests
// ============================================================================

#[test]
fn sidebar_renders_project_cards_groups_smart_albums_immich_offline_and_team_claims() {
    assert_eq!(sidebar::team_scope_key(&SidebarScope::Root(1)).as_deref(), Some("root:1"));
    assert_eq!(
        sidebar::team_scope_key(&SidebarScope::Folder {
            root_key: 1,
            rel_prefix: "2026/Kyoto".into(),
        })
        .as_deref(),
        Some("folder:1:2026/Kyoto")
    );
    assert_eq!(sidebar::team_scope_key(&SidebarScope::Album(10)).as_deref(), Some("album:10"));

    for dark in [true, false] {
        let fx = FrameFixtures::new(dark);
        let ctx = egui::Context::default();
        theme::apply(&ctx, &fx.palette);
        let mut st = WindowUi::default();
        st.extra.project_name = Some("Autumn Monograph.mirume".into());
        st.extra.recent_projects = vec![PathBuf::from("/Users/marco/Autumn Monograph.mirume")];
        st.extra.multi_scopes = vec![SidebarScope::Root(1), SidebarScope::Album(10)];
        st.extra.smart_album_counts.insert(200, 37);
        st.extra.offline_roots.insert(1);
        st.extra.scanning_roots.insert(2);
        st.extra.team_scope_claims.insert("album:10".into(), "Marco".into());
        st.extra.camera_cards = vec![CameraCardUi {
            mount_path: PathBuf::from("/Volumes/FUJI_SD"),
            name: "FUJI_SD".into(),
            media_count: 148,
            removable: true,
        }];
        st.extra.immich_connected = true;
        st.extra.immich_all_count = 3200;
        st.extra.immich_bin_count = 12;
        st.extra.immich_albums = vec![
            ImmichAlbumUi {
                id: "alb-1".into(),
                name: "Japan 2026".into(),
                count: 64,
                shared: false,
                read_only_viewer: false,
            },
            ImmichAlbumUi {
                id: "alb-2".into(),
                name: "Shared Client Proofs".into(),
                count: 22,
                shared: true,
                read_only_viewer: true,
            },
        ];
        st.extra.can_put_back_trash = true;
        st.new_album_group_open = true;
        st.renaming_album_group = Some((100, "Trips 2026".into()));
        st.confirm_remove_root = Some((1, "2025".into()));

        let frame = fx.frame();
        let mut out = Output::default();
        let mut full = ctx.run_ui(egui::RawInput::default(), |ui| {
            sidebar::show(ui, &mut st, &frame, &mut out);
        });
        full.textures_delta.clear();
        assert!((180.0..=340.0).contains(&st.sidebar_width));
    }
}

// ============================================================================
// 5. All 9 Modal Sheets + ExportProgressPill Tests (`dialogs.rs`)
// ============================================================================

#[test]
fn all_dialogs_render_cleanly_in_dark_and_light_modes() {
    for dark in [true, false] {
        let fx = FrameFixtures::new(dark);
        let ctx = egui::Context::default();
        theme::apply(&ctx, &fx.palette);

        let mut st = WindowUi::default();

        // 1. Smart Album Editor with rules spanning all 14 fields & varied operators
        st.smart_album_sheet.open = true;
        st.smart_album_sheet.name = "Hero Selects".into();
        st.smart_album_sheet.predicate = SmartAlbumPredicate::Group {
            match_kind: MatchKind::All,
            children: SmartAlbumField::ALL
                .into_iter()
                .map(|field| {
                    let op = SmartAlbumRule::supported_operators(field)[0];
                    let val = match field {
                        SmartAlbumField::Rating => SmartAlbumValue::Int(4),
                        SmartAlbumField::Iso => SmartAlbumValue::Int(1600),
                        SmartAlbumField::FNumber => SmartAlbumValue::Double(2.8),
                        SmartAlbumField::FocalLengthMm => SmartAlbumValue::Double(35.0),
                        SmartAlbumField::CaptureDate => SmartAlbumValue::Date(1_735_689_600.0),
                        SmartAlbumField::IsEdited => SmartAlbumValue::Bool(true),
                        SmartAlbumField::ColorLabel => SmartAlbumValue::Text("Red".into()),
                        SmartAlbumField::MediaKind => SmartAlbumValue::Text("raw".into()),
                        _ => SmartAlbumValue::Text("test".into()),
                    };
                    SmartAlbumPredicate::Rule(SmartAlbumRule::new(field, op, val))
                })
                .collect(),
        };

        // 2. Multi-Recipe Export Sheet + Preset Group + ExportProgressPill
        let mut lib = ExportPresetLibrary::seeded();
        let first_two: Vec<_> = lib.presets.iter().take(2).map(|p| p.id).collect();
        lib.add_group("Client Delivery", first_two);
        st.multi_export_sheet.open = true;
        st.multi_export_sheet.library = lib;
        st.multi_export_sheet.batch_count = 4;
        st.multi_export_sheet.running = true;
        st.multi_export_sheet.completed_files = 2;
        st.multi_export_sheet.total_files = 4;

        // 3. Import Sheet
        st.import_sheet.open = true;
        st.import_sheet.source = Some(PathBuf::from("/Volumes/FUJI_SD/DCIM"));
        st.import_sheet.destination = Some(PathBuf::from("/Users/marco/Pictures"));
        st.import_sheet.discovered_count = 40;
        st.import_sheet.running = true;
        st.import_sheet.completed = 18;

        // 4. Relink Sheet
        st.relink_sheet.open = true;
        st.relink_sheet.missing_count = 7;
        st.relink_sheet.search_folder = Some(PathBuf::from("/Volumes/Archive"));
        st.relink_sheet.matched_count = 6;
        st.relink_sheet.ambiguous_count = 1;

        // 5. Duplicates Sheet
        st.duplicates_sheet.open = true;
        st.duplicates_sheet.groups = vec![DuplicateGroupUi {
            hash_hex: "abcdef0123456789abcdef0123456789".into(),
            members: vec![
                DuplicateMemberUi {
                    key: 1,
                    filename: "DSC_0042.RAF".into(),
                    path: PathBuf::from("/Photos/DSC_0042.RAF"),
                    bytes: 42_000_000,
                    keeper: true,
                },
                DuplicateMemberUi {
                    key: 2,
                    filename: "DSC_0042 copy.RAF".into(),
                    path: PathBuf::from("/Photos/Backup/DSC_0042 copy.RAF"),
                    bytes: 42_000_000,
                    keeper: false,
                },
            ],
        }];
        st.duplicates_sheet.selected_trash_keys.insert(2);

        // 6. Capture One Import Sheet
        st.capture_one_sheet.open = true;
        st.capture_one_sheet.catalog_path = Some(PathBuf::from("/Catalogs/Studio.cocatalogdb"));
        st.capture_one_sheet.imported_items = 128;
        st.capture_one_sheet.imported_recipes = 96;

        // 7. Export LUT Sheet (Lumix Photo Style 33³)
        st.export_lut_sheet.open = true;
        st.export_lut_sheet.lumix_photo_style = true;
        st.export_lut_sheet.cube_size = 33;
        st.export_lut_sheet.destination = Some(PathBuf::from("/Exports/ClassicChrome.cube"));

        // 8. Activity Sheet
        st.activity_sheet.open = true;
        st.activity_sheet.entries = vec![
            ActivityEntryUi {
                id: 1,
                title: "Generating 120 Hz Thumbnails".into(),
                detail: "34 / 120 RAW files".into(),
                fraction: Some(0.28),
                cancellable: true,
                finished: false,
            },
            ActivityEntryUi {
                id: 2,
                title: "Immich Sync".into(),
                detail: "Checking album deltas…".into(),
                fraction: None,
                cancellable: true,
                finished: false,
            },
        ];

        // 9. Settings Sheet across all 3 tabs (General, Immich, Team)
        st.settings_open = true;
        st.immich_settings.server_url = "https://immich.local".into();
        st.immich_settings.has_saved_key = true;
        st.immich_settings.connected = true;
        st.immich_settings.asset_count = 3200;
        st.immich_settings.path_mappings = vec![("/mnt/photos".into(), PathBuf::from("/Volumes/Photos"))];

        let frame = fx.frame();
        let mut out = Output::default();
        for tab in [SettingsTab::General, SettingsTab::Immich, SettingsTab::Team] {
            st.settings_tab = tab;
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 840.0))),
                ..Default::default()
            };
            let mut full = ctx.run_ui(raw, |ui| {
                dialogs::show_all_dialogs(ui, &mut st, &frame, &mut out);
            });
            full.textures_delta.clear();
        }

        assert!(
            !out.glass_primitives.is_empty(),
            "ExportProgressPill must emit a Liquid Glass primitive while export is running"
        );
    }
}
