//! Regression tests for Wave 1 Track 1C (UI P0 Craft, Motion, HIG & Accessibility Fixes):
//! 1. Grid marquee selection `scroll_dy` adjustment consistency (live drag & release)
//! 2. Light-mode `Palette::window` / `surface_elevated` token polarity & `export_progress_pill` polarity
//! 3. `reduce_motion` & `reduce_transparency` global wiring (collapsible sections, panel slides,
//!    filmstrip edge-peek, drag-drop overlay)
//! 4. Sidebar keyboard nav completeness (Camera Cards, Missing Files, Immich, Bin) & Missing Files
//!    non-modal selection with 1-click Relink banner
//! 5. Viewer `Backspace` mask-layer deletion guard when Inspector is closed
//! 6. `WindowUi::blocks_commands()` audit (`new_album_with_selection_open`, `confirm_empty_bin`, etc.)
//! 7. `SliderLabelColumn` reset on locale switch (`DE -> EN`)

use std::collections::HashMap;
use std::path::PathBuf;

use egui::epaint::Shape;
use egui::{Color32, Event, Key, Modifiers, PointerButton, Pos2, Rect, Vec2};
use mirume_core::MediaKind;
use mirume_develop::{
    EditRecipe, MaskComponent, MaskLayer, MaskShape, NormalizedPoint, RadialFalloff, RadialGradient, SwiftMask,
};
use mirume_session::Item as SessionItem;
use mirume_ui::chrome;
use mirume_ui::dialogs;
use mirume_ui::grid_ui;
use mirume_ui::i18n::{Language, Tr};
use mirume_ui::sidebar;
use mirume_ui::state::{
    Action, CameraCardUi, CompareChoice, ConfirmTrashState, ConfirmTrashTarget, EditMode, FilmstripEdge, Frame, GridFilter, ImmichAlbumUi,
    InspectorFace, KeyboardFocusArea, Output, OverlayTool, RootEntry, Settings, SidebarData, SidebarScope, SurroundBg,
    TabHeader, TabKind, WindowUi,
};
use mirume_ui::theme::{self, Palette, SystemLook};
use mirume_ui::viewer_ui;
use mirume_ui::widgets;

fn sample_item(key: i64, name: &str) -> SessionItem {
    SessionItem {
        key,
        root_key: 1,
        path: PathBuf::from(format!("/photos/{name}")),
        rel_path: name.to_owned(),
        kind: MediaKind::Raw,
        size: 24_000_000,
        modified: None,
        modified_secs: Some(1_730_000_000.0),
        pixel_size: Some((6000, 4000)),
        orientation: Some(1),
        rating: Some(3),
        is_rejected: false,
        label: None,
        camera_make: Some("Fujifilm".to_owned()),
        camera_model: Some("X-T5".to_owned()),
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
    thumbs: &'a HashMap<i64, egui::TextureId>,
    thumb_sizes: &'a HashMap<i64, [u32; 2]>,
    recipe: Option<&'a EditRecipe>,
    viewing: bool,
    surround_bg: SurroundBg,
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
        filmstrip_thumb_sizes: thumb_sizes,
        viewer_zoom_pct: None,
        viewer_visible_rect: [0.0, 0.0, 1.0, 1.0],
        compare: CompareChoice::Off,
        surround_bg,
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
        surface: "EDR",
        headroom: None,
        fps: Some(120.0),
        cache_bytes: 0,
        team_status: None,
        updates_available: false,
        app_version: "0.2.1",
        settings: Settings::default(),
    }
}

fn collect_rect_fills(shape: &Shape, out: &mut Vec<(Rect, Color32)>) {
    match shape {
        Shape::Vec(v) => {
            for s in v {
                collect_rect_fills(s, out);
            }
        }
        Shape::Rect(r) if r.fill.a() > 0 => out.push((r.rect, r.fill)),
        _ => {}
    }
}

#[test]
fn light_mode_palette_tokens_and_export_progress_pill_viewer_surround_polarity() {
    let light = Palette::new(SystemLook { dark: false, accent: None });
    assert_eq!(light.window, Color32::from_rgb(0xf5, 0xf5, 0xf7));
    assert_eq!(light.surface_elevated, Color32::from_rgb(0xff, 0xff, 0xff));

    let tr = Tr::new(Language::English);
    let roots = [PathBuf::from("/photos")];
    let sidebar_data = SidebarData::default();
    let scope = SidebarScope::AllMedia;
    let filter = GridFilter::default();
    let tabs = [TabHeader { id: 1, title: "All".into(), kind: TabKind::Grid, active: true, filtered: false }];
    let items = [sample_item(1, "A.RAF")];
    let thumbs = HashMap::new();
    let thumb_sizes = HashMap::new();

    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0));
    let mut st = WindowUi::default();
    st.multi_export_sheet.running = true;
    st.multi_export_sheet.total_files = 10;
    st.multi_export_sheet.completed_files = 3;

    // Light app theme + Viewer mode on Dark surround -> pill must use dark-surround polarity (is_light = false).
    let f_dark_surround = make_frame(
        &tr,
        &light,
        &roots,
        &sidebar_data,
        &scope,
        &filter,
        &tabs,
        &items,
        &thumbs,
        &thumb_sizes,
        None,
        true,
        SurroundBg::Black,
    );
    let mut out_dark = Output::default();
    let mut full1 = ctx.run_ui(
        egui::RawInput { screen_rect: Some(screen), ..Default::default() },
        |ui| {
            dialogs::export_progress_pill(ui.ctx(), &st, &f_dark_surround, &mut out_dark);
        },
    );
    full1.textures_delta.clear();
    assert_eq!(out_dark.glass_primitives.len(), 1);
    assert!(
        !out_dark.glass_primitives[0].is_light_surround,
        "Viewer mode on Black surround must emit dark-surround glass pill even in Light app mode"
    );

    // Dark app theme + Viewer mode on White surround -> pill must use light-surround polarity (is_light = true).
    let dark = Palette::new(SystemLook { dark: true, accent: None });
    let f_light_surround = make_frame(
        &tr,
        &dark,
        &roots,
        &sidebar_data,
        &scope,
        &filter,
        &tabs,
        &items,
        &thumbs,
        &thumb_sizes,
        None,
        true,
        SurroundBg::White,
    );
    let mut out_light = Output::default();
    let mut full2 = ctx.run_ui(
        egui::RawInput { screen_rect: Some(screen), ..Default::default() },
        |ui| {
            dialogs::export_progress_pill(ui.ctx(), &st, &f_light_surround, &mut out_light);
        },
    );
    full2.textures_delta.clear();
    assert_eq!(out_light.glass_primitives.len(), 1);
    assert!(
        out_light.glass_primitives[0].is_light_surround,
        "Viewer mode on White surround must emit light-surround glass pill even in Dark app mode"
    );
}

#[test]
fn blocks_commands_covers_all_modals_including_new_album_with_selection() {
    let mut st = WindowUi::default();
    assert!(!st.blocks_commands());

    // Non-modal panels & popovers must NOT block commands.
    st.activity_sheet.open = true;
    st.note_popover_open = true;
    st.easy_customize_open = true;
    st.focus_peaking_popover_open = true;
    assert!(!st.blocks_commands());

    st = WindowUi::default();
    st.new_album_with_selection_open = true;
    assert!(
        st.blocks_commands(),
        "new_album_with_selection_open modal must block global commands"
    );

    st = WindowUi::default();
    st.confirm_trash = Some(ConfirmTrashState {
        target: ConfirmTrashTarget::AllCulled,
        file_count: 3,
        virtual_copy_count: 0,
        total_bytes: 30_000_000,
        single_name: None,
    });
    assert!(st.blocks_commands(), "confirm_trash confirmation must block global commands");

    st = WindowUi::default();
    st.confirm_delete_album = Some((1, "Trip".into()));
    assert!(st.blocks_commands());

    st = WindowUi::default();
    st.confirm_delete_smart_album = Some((2, "5 Stars".into()));
    assert!(st.blocks_commands());

    st = WindowUi::default();
    st.confirm_delete_album_group = Some((3, "Trips".into()));
    assert!(st.blocks_commands());

    st = WindowUi::default();
    st.confirm_remove_root = Some((4, "Photos".into()));
    assert!(st.blocks_commands());

    st = WindowUi::default();
    st.confirm_trash = Some(ConfirmTrashState {
        target: ConfirmTrashTarget::Selected,
        file_count: 2,
        virtual_copy_count: 0,
        total_bytes: 20_000_000,
        single_name: None,
    });
    assert!(st.blocks_commands());
}

#[test]
fn grid_marquee_emitted_rect_tracks_scroll_dy_identically_to_visual_box() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let roots = [PathBuf::from("/photos")];
    let sidebar_data = SidebarData::default();
    let scope = SidebarScope::AllMedia;
    let filter = GridFilter::default();
    let tabs = [TabHeader { id: 1, title: "All".into(), kind: TabKind::Grid, active: true, filtered: false }];
    let items = [sample_item(1, "A.RAF")];
    let thumbs = HashMap::new();
    let thumb_sizes = HashMap::new();
    let f = make_frame(
        &tr,
        &palette,
        &roots,
        &sidebar_data,
        &scope,
        &filter,
        &tabs,
        &items,
        &thumbs,
        &thumb_sizes,
        None,
        false,
        SurroundBg::Dark,
    );

    let ctx = egui::Context::default();
    let area = Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(800.0, 600.0));
    let mut st = WindowUi {
        grid_marquee_origin: Some(Pos2::new(100.0, 200.0)),
        grid_marquee_origin_scroll: 50.0,
        ..WindowUi::default()
    };
    // Grid autoscrolled down by 120 pt -> visual origin shifts up by 120 pt to y = 80.0.
    st.extra.grid_scroll_pts = 170.0;

    let cur = Pos2::new(300.0, 400.0);
    let mut out_drag = Output::default();
    let mut tiles_rect = Rect::NOTHING;
    let mut full_drag = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(area),
            events: vec![
                Event::PointerMoved(cur),
                Event::PointerButton {
                    pos: cur,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
            ..Default::default()
        },
        |ui| {
            tiles_rect = grid_ui::show_grid_pane_with_insets(ui, area, 0.0, 0.0, &mut st, &f, &mut out_drag);
        },
    );
    full_drag.textures_delta.clear();

    let expected_min = [100.0 - tiles_rect.min.x, (200.0 - 120.0) - tiles_rect.min.y];
    let expected_max = [300.0 - tiles_rect.min.x, 400.0 - tiles_rect.min.y];
    let emitted_drag = out_drag.actions.iter().find_map(|a| match a {
        Action::GridMarqueeSelect { min, max, .. } => Some((*min, *max)),
        _ => None,
    });
    assert_eq!(
        emitted_drag,
        Some((expected_min, expected_max)),
        "live marquee drag must adjust origin.y by scroll_dy"
    );

    // Release frame after scrolling another 30 pt (total scroll_dy = 150 pt -> visual origin y = 50.0).
    st.extra.grid_scroll_pts = 200.0;
    let mut out_rel = Output::default();
    let mut full_rel = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(area),
            events: vec![
                Event::PointerMoved(cur),
                Event::PointerButton {
                    pos: cur,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ],
            ..Default::default()
        },
        |ui| {
            let _ = grid_ui::show_grid_pane_with_insets(ui, area, 0.0, 0.0, &mut st, &f, &mut out_rel);
        },
    );
    full_rel.textures_delta.clear();

    let expected_rel_min = [100.0 - tiles_rect.min.x, (200.0 - 150.0) - tiles_rect.min.y];
    let emitted_rel = out_rel.actions.iter().find_map(|a| match a {
        Action::GridMarqueeSelect { min, max, .. } => Some((*min, *max)),
        _ => None,
    });
    assert_eq!(
        emitted_rel,
        Some((expected_rel_min, expected_max)),
        "marquee release frame must preserve scroll_dy adjustment"
    );
    assert!(st.grid_marquee_origin.is_none());
}

#[test]
fn viewer_backspace_guards_silent_mask_deletion_when_inspector_is_closed() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let roots = [PathBuf::from("/photos")];
    let sidebar_data = SidebarData::default();
    let scope = SidebarScope::AllMedia;
    let filter = GridFilter::default();
    let tabs = [TabHeader { id: 1, title: "Viewer".into(), kind: TabKind::Viewer, active: true, filtered: false }];
    let items = [sample_item(1, "A.RAF")];
    let thumbs = HashMap::new();
    let thumb_sizes = HashMap::new();

    let recipe = EditRecipe {
        mask_layers: Some(vec![MaskLayer::new(
            "Radial 1",
            SwiftMask {
                components: vec![MaskComponent::new(MaskShape::Radial(RadialGradient {
                    center: NormalizedPoint::new(0.5, 0.5),
                    radius_x: 0.25,
                    radius_y: 0.25,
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

    let f = make_frame(
        &tr,
        &palette,
        &roots,
        &sidebar_data,
        &scope,
        &filter,
        &tabs,
        &items,
        &thumbs,
        &thumb_sizes,
        Some(&recipe),
        true,
        SurroundBg::Dark,
    );
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0));

    let run_backspace = |inspector_open: bool, overlay_tool: OverlayTool| -> (WindowUi, Output) {
        let ctx = egui::Context::default();
        let mut st = WindowUi {
            inspector: inspector_open,
            inspector_face: InspectorFace::Edit,
            edit_mode: EditMode::Advanced,
            active_layer_idx: Some(0),
            overlay_tool,
            focus_area: KeyboardFocusArea::Viewer,
            rendering_pane_focused: true,
            ..WindowUi::default()
        };
        let mut out = Output::default();
        let mut full = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![Event::Key {
                    key: Key::Backspace,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let _ = viewer_ui::viewer_area(ui, ui.max_rect(), &mut st, &f, &mut out);
                });
            },
        );
        full.textures_delta.clear();
        (st, out)
    };

    // 1. Inspector closed + no mask canvas tool -> Backspace must NOT delete the mask layer!
    let (st_closed, out_closed) = run_backspace(false, OverlayTool::None);
    assert_eq!(st_closed.active_layer_idx, Some(0), "mask layer must survive Backspace when Inspector is closed");
    assert!(
        !out_closed.actions.iter().any(|a| matches!(a, Action::DevelopCommit(_))),
        "no DevelopCommit should fire when Inspector is closed and no mask tool is active"
    );

    // 2. Inspector closed + non-mask canvas tool (Crop) -> still guarded!
    let (st_crop, out_crop) = run_backspace(false, OverlayTool::Crop);
    assert_eq!(st_crop.active_layer_idx, Some(0));
    assert!(!out_crop.actions.iter().any(|a| matches!(a, Action::DevelopCommit(_))));

    // 3. Inspector open -> Backspace deletes the selected mask layer.
    let (st_open, out_open) = run_backspace(true, OverlayTool::None);
    assert_eq!(st_open.active_layer_idx, None);
    assert!(out_open.actions.iter().any(|a| matches!(a, Action::DevelopCommit(_))));

    // 4. Inspector closed + active mask canvas tool (MaskRadial) -> Backspace deletes the selected mask layer.
    let (st_mask_tool, out_mask_tool) = run_backspace(false, OverlayTool::MaskRadial);
    assert_eq!(st_mask_tool.active_layer_idx, None);
    assert!(out_mask_tool.actions.iter().any(|a| matches!(a, Action::DevelopCommit(_))));
}

#[test]
fn reduce_motion_and_reduce_transparency_wire_chrome_filmstrip_and_drop_overlay() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let roots = [PathBuf::from("/photos")];
    let sidebar_data = SidebarData::default();
    let scope = SidebarScope::AllMedia;
    let filter = GridFilter::default();
    let tabs = [TabHeader { id: 1, title: "All".into(), kind: TabKind::Grid, active: true, filtered: false }];
    let items = [sample_item(1, "A.RAF")];
    let thumbs = HashMap::new();
    let thumb_sizes = HashMap::new();
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));

    // 1. Sidebar & Inspector slides snap immediately under reduce_motion, and drop_overlay paints solid opaque fills under reduce_transparency.
    let ctx = egui::Context::default();
    let mut st = WindowUi {
        sidebar: false,
        inspector: false,
        hovered_files: 3,
        ..WindowUi::default()
    };
    st.extra.reduce_motion = true;
    st.extra.reduce_transparency = true;

    let f = make_frame(
        &tr,
        &palette,
        &roots,
        &sidebar_data,
        &scope,
        &filter,
        &tabs,
        &items,
        &thumbs,
        &thumb_sizes,
        None,
        false,
        SurroundBg::Dark,
    );

    // Toggle sidebar + inspector ON and verify full-width snap in 1 frame.
    st.sidebar = true;
    st.inspector = true;
    let mut out = Output::default();
    let mut full = ctx.run_ui(
        egui::RawInput { screen_rect: Some(screen), ..Default::default() },
        |ui| {
            out = chrome::show(ui, &mut st, f);
        },
    );
    full.textures_delta.clear();
    assert!(theme::is_reduce_motion(&ctx));
    assert!(theme::is_reduce_transparency(&ctx));
    let content = out.content.expect("content rect");
    assert!(
        content.min.x >= st.sidebar_width - 1.0,
        "sidebar should snap immediately to full width under reduce_motion, content={content:?}"
    );
    assert!(
        screen.max.x - content.max.x >= st.inspector_width - 1.0,
        "inspector should snap immediately to full width under reduce_motion, content={content:?}"
    );

    // Verify drop_overlay scrim & cards are opaque (`alpha == 255`) under reduce_transparency.
    let mut fills = Vec::new();
    for cs in &full.shapes {
        collect_rect_fills(&cs.shape, &mut fills);
    }
    let has_opaque_drop_card = fills
        .iter()
        .any(|(r, c)| r.width() > 200.0 && r.height() > 200.0 && *c == palette.surface_elevated && c.a() == 255);
    assert!(has_opaque_drop_card, "drop overlay cards must be strictly opaque under reduce_transparency");

    // 2. Filmstrip edge-peek paints strictly opaque `palette.panel` under reduce_transparency.
    let ctx_v = egui::Context::default();
    let mut st_v = WindowUi {
        filmstrip_pinned: false,
        filmstrip_peeked: true,
        filmstrip_edge: FilmstripEdge::Left,
        filmstrip_left_width: 120.0,
        ..WindowUi::default()
    };
    st_v.extra.reduce_motion = true;
    st_v.extra.reduce_transparency = true;
    let f_v = make_frame(
        &tr,
        &palette,
        &roots,
        &sidebar_data,
        &scope,
        &filter,
        &tabs,
        &items,
        &thumbs,
        &thumb_sizes,
        None,
        true,
        SurroundBg::Dark,
    );
    let mut out_v = Output::default();
    let mut full_v = ctx_v.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            events: vec![Event::PointerMoved(Pos2::new(30.0, 300.0))],
            ..Default::default()
        },
        |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = viewer_ui::viewer_area(ui, ui.max_rect(), &mut st_v, &f_v, &mut out_v);
            });
        },
    );
    full_v.textures_delta.clear();
    let mut v_fills = Vec::new();
    for cs in &full_v.shapes {
        collect_rect_fills(&cs.shape, &mut v_fills);
    }
    let has_opaque_fs = v_fills
        .iter()
        .any(|(r, c)| (r.width() - 120.0).abs() < 2.0 && r.height() > 600.0 && *c == palette.panel && c.a() == 255);
    assert!(has_opaque_fs, "edge-peek filmstrip must paint solid opaque p.panel under reduce_transparency");
}

#[test]
fn sidebar_keyboard_nav_reaches_cards_missing_immich_bin_and_missing_click_does_not_pop_relink() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let roots = [PathBuf::from("/photos")];
    let sidebar_data = SidebarData {
        all_count: 10,
        missing_count: 3,
        binned_count: 2,
        roots: vec![RootEntry {
            key: 1,
            name: "Photos".into(),
            path: PathBuf::from("/photos"),
            count: 10,
            folders: Vec::new(),
            partial: false,
        }],
        ..SidebarData::default()
    };
    let filter = GridFilter::default();
    let tabs = [TabHeader { id: 1, title: "All".into(), kind: TabKind::Grid, active: true, filtered: false }];
    let thumbs = HashMap::new();
    let thumb_sizes = HashMap::new();
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(260.0, 900.0));

    let card_path = PathBuf::from("/Volumes/SDCARD");
    let mut st = WindowUi {
        focus_area: KeyboardFocusArea::Sidebar,
        ..WindowUi::default()
    };
    st.extra.camera_cards = vec![CameraCardUi {
        mount_path: card_path.clone(),
        name: "SDCARD".into(),
        media_count: 14,
        removable: true,
    }];
    st.extra.immich_connected = true;
    st.extra.immich_all_count = 40;
    st.extra.immich_bin_count = 1;
    st.extra.immich_albums = vec![ImmichAlbumUi {
        id: "alb-1".into(),
        name: "Kyoto".into(),
        count: 12,
        shared: false,
        read_only_viewer: false,
    }];

    // Walk Down from AllMedia through EVERY registered sidebar row in exact order:
    // AllMedia -> CameraCard -> Root(1) -> MissingFiles -> ImmichAll -> ImmichAlbum -> ImmichBin -> Bin.
    let expected_order = [
        SidebarScope::CameraCard(card_path.clone()),
        SidebarScope::Root(1),
        SidebarScope::MissingFiles,
        SidebarScope::ImmichAll,
        SidebarScope::ImmichAlbum("alb-1".into()),
        SidebarScope::ImmichBin,
        SidebarScope::Bin,
    ];

    let ctx = egui::Context::default();
    let mut current_scope = SidebarScope::AllMedia;
    for expected_next in &expected_order {
        let f = make_frame(
            &tr,
            &palette,
            &roots,
            &sidebar_data,
            &current_scope,
            &filter,
            &tabs,
            &[],
            &thumbs,
            &thumb_sizes,
            None,
            false,
            SurroundBg::Dark,
        );
        let mut out = Output::default();
        let mut full = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![Event::Key {
                    key: Key::ArrowDown,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ui| {
                sidebar::show(ui, &mut st, &f, &mut out);
            },
        );
        full.textures_delta.clear();

        let next = out.actions.iter().find_map(|a| match a {
            Action::SetScope(s) => Some(s.clone()),
            _ => None,
        });
        assert_eq!(
            next.as_ref(),
            Some(expected_next),
            "ArrowDown from {current_scope:?} should reach {expected_next:?}, got {next:?}"
        );
        current_scope = expected_next.clone();
    }

    // Pressing Enter on CameraCard activates ImportSheet.
    let card_scope = SidebarScope::CameraCard(card_path.clone());
    let f_card = make_frame(
        &tr,
        &palette,
        &roots,
        &sidebar_data,
        &card_scope,
        &filter,
        &tabs,
        &[],
        &thumbs,
        &thumb_sizes,
        None,
        false,
        SurroundBg::Dark,
    );
    let mut out_enter = Output::default();
    let mut full_enter = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            events: vec![Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
            ..Default::default()
        },
        |ui| {
            sidebar::show(ui, &mut st, &f_card, &mut out_enter);
        },
    );
    full_enter.textures_delta.clear();
    assert!(
        out_enter.actions.contains(&Action::OpenImportSheet(Some(card_path))),
        "Enter on CameraCard should emit OpenImportSheet"
    );

    // Clicking Missing Files row in sidebar must select SidebarScope::MissingFiles WITHOUT emitting OpenRelinkSheet.
    let scope_all = SidebarScope::AllMedia;
    let f_all = make_frame(
        &tr,
        &palette,
        &roots,
        &sidebar_data,
        &scope_all,
        &filter,
        &tabs,
        &[],
        &thumbs,
        &thumb_sizes,
        None,
        false,
        SurroundBg::Dark,
    );
    let mut missing_pos = None;
    let mut full_find = ctx.run_ui(
        egui::RawInput { screen_rect: Some(screen), ..Default::default() },
        |ui| {
            let mut out_tmp = Output::default();
            sidebar::show(ui, &mut st, &f_all, &mut out_tmp);
        },
    );
    for cs in &full_find.shapes {
        fn find_text_pos(shape: &Shape, target: &str) -> Option<Pos2> {
            match shape {
                Shape::Vec(v) => v.iter().find_map(|s| find_text_pos(s, target)),
                Shape::Text(ts) if ts.galley.text() == target => Some(ts.pos + Vec2::new(10.0, 6.0)),
                _ => None,
            }
        }
        if let Some(pos) = find_text_pos(&cs.shape, &tr.t("sidebar-missing")) {
            missing_pos = Some(pos);
            break;
        }
    }
    full_find.textures_delta.clear();
    let click_pos = missing_pos.expect("Missing Files row should be rendered");

    let mut out_click = Output::default();
    let mut full_click = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            events: vec![
                Event::PointerMoved(click_pos),
                Event::PointerButton {
                    pos: click_pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
                Event::PointerButton {
                    pos: click_pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ],
            ..Default::default()
        },
        |ui| {
            sidebar::show(ui, &mut st, &f_all, &mut out_click);
        },
    );
    full_click.textures_delta.clear();
    assert!(
        out_click.actions.contains(&Action::SetScope(SidebarScope::MissingFiles)),
        "clicking Missing Files should select MissingFiles scope, got {:?}",
        out_click.actions
    );
    assert!(
        !out_click.actions.contains(&Action::OpenRelinkSheet),
        "clicking Missing Files must NOT auto-open the Relink modal"
    );

    // Selecting MissingFiles scope renders the 1-click "Locate Missing Files…" notice banner in grid_ui.
    let missing_scope = SidebarScope::MissingFiles;
    let f_missing = make_frame(
        &tr,
        &palette,
        &roots,
        &sidebar_data,
        &missing_scope,
        &filter,
        &tabs,
        &[],
        &thumbs,
        &thumb_sizes,
        None,
        false,
        SurroundBg::Dark,
    );
    let ctx_grid = egui::Context::default();
    let grid_area = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
    let mut full_grid = ctx_grid.run_ui(
        egui::RawInput { screen_rect: Some(grid_area), ..Default::default() },
        |ui| {
            let mut out_g = Output::default();
            let _ = grid_ui::show_grid_pane_with_insets(ui, grid_area, 0.0, 0.0, &mut st, &f_missing, &mut out_g);
        },
    );
    let locate_label = tr.t("ctx-locate-missing");
    let mut has_locate_btn = false;
    for cs in &full_grid.shapes {
        fn has_text(shape: &Shape, target: &str) -> bool {
            match shape {
                Shape::Vec(v) => v.iter().any(|s| has_text(s, target)),
                Shape::Text(ts) => ts.galley.text() == target,
                _ => false,
            }
        }
        if has_text(&cs.shape, &locate_label) {
            has_locate_btn = true;
            break;
        }
    }
    full_grid.textures_delta.clear();
    assert!(has_locate_btn, "Missing Files view must show 1-click Locate Missing Files button");
}

#[test]
fn slider_label_column_resets_via_public_widget_on_locale_switch() {
    let ctx = egui::Context::default();
    let p = Palette::new(SystemLook { dark: true, accent: None });
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 300.0));

    // Render wide German slider inside a collapsible section.
    theme::set_ui_language(&ctx, Language::German);
    theme::set_reduce_motion(&ctx, true);
    let mut v = 0.0_f32;
    for _ in 0..2 {
        let mut full = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            widgets::collapsible_section(ui, &p, "loc-sec", "Licht", true, None, |ui| {
                widgets::precision_slider(ui, &p, "s1", "Dynamische Helligkeit", &mut v, -1.0..=1.0, 0.0, 2, "");
            });
        });
        full.textures_delta.clear();
    }

    // Switch to English short label and verify track starts further left (narrower label column).
    theme::set_ui_language(&ctx, Language::English);
    let mut en_shapes = Vec::new();
    let mut full_en = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
        widgets::collapsible_section(ui, &p, "loc-sec", "Light", true, None, |ui| {
            widgets::precision_slider(ui, &p, "s1", "Tint", &mut v, -1.0..=1.0, 0.0, 2, "");
        });
    });
    for cs in &full_en.shapes {
        collect_rect_fills(&cs.shape, &mut en_shapes);
    }
    full_en.textures_delta.clear();

    // Find the slider track groove rect (height ~2.5 pt, width > 100 pt).
    let track_groove = en_shapes
        .iter()
        .find(|(r, _)| r.height() > 1.5 && r.height() < 5.0 && r.width() > 100.0)
        .map(|(r, _)| *r)
        .expect("expected slider track groove");
    // In English "Tint" (~26 pt + 4 pt, clamped to SLIDER_LABEL_MIN = 48 pt), groove starts near x <= 70 pt,
    // NOT stuck at the German 90 pt cap (~110 pt).
    assert!(
        track_groove.min.x < 80.0,
        "English slider track must reclaim width after DE -> EN switch, got groove={track_groove:?}"
    );
}

#[test]
fn finder_drop_overlay_spans_full_window_and_splits_at_exact_window_midpoint_with_inspector_open() {
    let ctx = egui::Context::default();
    let tr = Tr::new(Language::English);
    let p = Palette::new(SystemLook { dark: true, accent: None });
    let roots = [PathBuf::from("/photos")];
    let sidebar_data = SidebarData::default();
    let scope = SidebarScope::AllMedia;
    let filter = GridFilter::default();
    let tabs = [TabHeader { id: 1, title: "All".into(), kind: TabKind::Grid, active: true, filtered: false }];
    let items = [sample_item(1, "IMG_0001.JPG")];
    let thumbs = HashMap::new();
    let thumb_sizes = HashMap::new();
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0));
    let f = make_frame(
        &tr,
        &p,
        &roots,
        &sidebar_data,
        &scope,
        &filter,
        &tabs,
        &items,
        &thumbs,
        &thumb_sizes,
        None,
        false,
        SurroundBg::Dark,
    );

    // Sidebar closed (0 pt), Inspector open (320 pt): CentralPanel center would be 440 pt,
    // while full window center is 600 pt. Drop overlay MUST span full window so hovering
    // at x = 580 (< 600) highlights the LEFT card ("Copy & Import…") and hovering at
    // x = 620 (>= 600) highlights the RIGHT card ("Add in Place"), matching DroppedFile's
    // `last_cursor_x_frac < 0.5`.
    let mut st = WindowUi {
        sidebar: false,
        inspector: true,
        inspector_width: 320.0,
        hovered_files: 2,
        ..WindowUi::default()
    };
    st.extra.reduce_motion = true;

    let mut find_active_card = |hover_x: f32| -> Rect {
        let mut strokes: Vec<(Rect, egui::Stroke)> = Vec::new();
        let mut full = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![Event::PointerMoved(Pos2::new(hover_x, 400.0))],
                ..Default::default()
            },
            |ui| {
                let _ = chrome::show(ui, &mut st, f);
            },
        );
        fn collect_strokes(shape: &egui::Shape, out: &mut Vec<(Rect, egui::Stroke)>) {
            match shape {
                egui::Shape::Rect(r) if r.stroke.width >= 2.0 => out.push((r.rect, r.stroke)),
                egui::Shape::Vec(v) => v.iter().for_each(|s| collect_strokes(s, out)),
                _ => {}
            }
        }
        for cs in &full.shapes {
            collect_strokes(&cs.shape, &mut strokes);
        }
        full.textures_delta.clear();
        strokes
            .into_iter()
            .find(|(r, s)| r.width() > 200.0 && r.height() > 200.0 && s.color == p.accent)
            .map(|(r, _)| r)
            .expect("expected active accent-stroked drop zone card")
    };

    let left_card = find_active_card(580.0);
    let right_card = find_active_card(620.0);
    assert!(
        left_card.max.x <= screen.center().x,
        "hovering at 580 (< 600 window midpoint) must highlight left Copy & Import card, got {left_card:?}"
    );
    assert!(
        right_card.min.x >= screen.center().x,
        "hovering at 620 (>= 600 window midpoint) must highlight right Add in Place card, got {right_card:?}"
    );
}
