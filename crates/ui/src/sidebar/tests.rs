use std::collections::HashMap;
use std::path::PathBuf;

use super::albums::render_album_row;
use super::*;
use crate::i18n::{Language, Tr};
use crate::state::{
    AlbumEntry, AlbumGroupEntry, CompareChoice, GridFilter, RootEntry, Settings, SidebarData, SmartAlbumEntry,
    SurroundBg,
};
use crate::theme::SystemLook;

fn sample_sidebar_data() -> SidebarData {
    SidebarData {
        all_count: 142,
        binned_count: 3,
        binned_bytes: 75_000_000,
        os_trash_count: 2,
        os_trash_bytes: 40_000_000,
        missing_count: 2,
        roots: vec![RootEntry {
            key: 1,
            name: "Pictures".into(),
            path: PathBuf::from("/Users/test/Pictures"),
            count: 142,
            folders: vec![FolderNode {
                root_key: 1,
                name: "2026".into(),
                rel_prefix: "2026".into(),
                count: 88,
                children: vec![FolderNode {
                    root_key: 1,
                    name: "Kyoto".into(),
                    rel_prefix: "2026/Kyoto".into(),
                    count: 40,
                    children: Vec::new(),
                }],
            }],
            partial: false,
        }],
        album_groups: vec![AlbumGroupEntry { key: 100, name: "Trips".into(), parent_key: None }],
        albums: vec![
            AlbumEntry { key: 10, name: "Favorites".into(), parent_key: None, count: 12 },
            AlbumEntry { key: 11, name: "Japan".into(), parent_key: Some(100), count: 8 },
        ],
        smart_albums: vec![SmartAlbumEntry { key: 200, name: "5 Stars".into(), parent_key: None }],
        cameras: vec![("FUJIFILM X-T5".into(), 90), ("Leica Q3".into(), 50)],
        unknown_camera_count: 2,
        tags: vec![("street".into(), 14)],
    }
}

#[test]
fn sidebar_renders_in_dark_and_light_and_filters_search() {
    let tr = Tr::new(Language::English);
    let data = sample_sidebar_data();
    let scope = SidebarScope::AllMedia;
    let filter = GridFilter::default();
    let thumbs = HashMap::new();

    for dark in [true, false] {
        let palette = Palette::new(SystemLook { dark, accent: None });
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx, &palette);

        let mut st = WindowUi::default();
        st.expanded_folders.insert((1, String::new()));
        st.new_album_open = true;
        st.renaming_album = Some((10, "Favorites".into()));
        st.confirm_delete_album = Some((11, "Japan".into()));

        let frame = Frame {
            tr: &tr,
            palette: &palette,
            roots: &[],
            sidebar_data: &data,
            scope: &scope,
            filter: &filter,
            tabs: &[],
            items: &[],
            total_items: 142,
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
            grid_visible_fraction: 0.25,
            grid_tile: 160.0,
            grid_scroll_fraction: 0.0,
            grid_date_range: None,
            filmstrip_thumbs: &thumbs,
            filmstrip_thumb_sizes: &std::collections::HashMap::new(),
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
            cache_bytes: 0,
            team_status: None,
            updates_available: false,
            app_version: "0.1.0",
            settings: Settings::default(),
        };

        let mut out = Output::default();
        let mut full = ctx.run_ui(egui::RawInput::default(), |ui| {
            show(ui, &mut st, &frame, &mut out);
        });
        full.textures_delta.clear();
        assert!((180.0..=340.0).contains(&st.sidebar_width));

        st.sidebar_search = "kyoto".into();
        st.confirm_delete_album = None;
        st.renaming_album = None;
        let mut full2 = ctx.run_ui(egui::RawInput::default(), |ui| {
            show(ui, &mut st, &frame, &mut out);
        });
        full2.textures_delta.clear();
    }
}

#[test]
fn clicking_local_album_row_emits_set_scope_despite_drag_support() {
    let ctx = egui::Context::default();
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let thumbs = HashMap::new();
    let album = AlbumEntry { key: 42, name: "Istanbul".into(), parent_key: None, count: 17 };
    let data = SidebarData { albums: vec![album.clone()], ..Default::default() };
    let filter = GridFilter::default();
    let mut st = WindowUi::default();
    let frame = Frame {
        tr: &tr,
        palette: &palette,
        roots: &[],
        sidebar_data: &data,
        scope: &SidebarScope::AllMedia,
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
        grid_visible_fraction: 0.25,
        grid_tile: 160.0,
        grid_scroll_fraction: 0.0,
        grid_date_range: None,
        filmstrip_thumbs: &thumbs,
        filmstrip_thumb_sizes: &std::collections::HashMap::new(),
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
        cache_bytes: 0,
        team_status: None,
        updates_available: false,
        app_version: "0.2.0",
        settings: Settings::default(),
    };

    let mut row_center = Pos2::ZERO;
    let mut out = Output::default();
    let mut full = ctx.run_ui(egui::RawInput::default(), |ui| {
        let start = ui.cursor().min;
        render_album_row(ui, &mut st, &frame, &mut out, &album, 0.0);
        row_center = Pos2::new(start.x + 40.0, start.y + 13.0);
    });
    full.textures_delta.clear();

    // Simulate pointer press + release on the album row.
    for pressed in [true, false] {
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::PointerMoved(row_center));
        raw.events.push(egui::Event::PointerButton {
            pos: row_center,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        let mut step = ctx.run_ui(raw, |ui| {
            render_album_row(ui, &mut st, &frame, &mut out, &album, 0.0);
        });
        step.textures_delta.clear();
    }

    assert!(
        out.actions.contains(&Action::SetScope(SidebarScope::Album(42))),
        "clicking a local album row must emit SetScope(Album(42)), got {:?}",
        out.actions
    );
}

fn nav_entry(scope: Option<SidebarScope>, depth: u8, expand: Option<NavExpand>, expanded: bool) -> NavEntry {
    NavEntry { scope, depth, expand, expanded, rect: Rect::NOTHING }
}

#[test]
fn sidebar_arrow_navigation_follows_finder_source_list_rules() {
    // 0 All Media · 1 Root (open) · 2 Folder (closed, has children) · 3 Group (no scope) · 4 Album in group
    let root_key = (1, String::new());
    let entries = vec![
        nav_entry(Some(SidebarScope::AllMedia), 0, None, false),
        nav_entry(Some(SidebarScope::Root(1)), 0, Some(NavExpand::Folder(root_key)), true),
        nav_entry(
            Some(SidebarScope::Folder { root_key: 1, rel_prefix: "a".into() }),
            1,
            Some(NavExpand::Folder((1, "a".into()))),
            false,
        ),
        nav_entry(None, 0, Some(NavExpand::Group(9)), true),
        nav_entry(Some(SidebarScope::Album(5)), 1, None, false),
    ];
    // Down/Up skip the non-selectable group and stop at the ends.
    assert_eq!(nav_move(&entries, Some(0), NavKey::Down), NavMove::Select(1));
    assert_eq!(nav_move(&entries, Some(2), NavKey::Down), NavMove::Select(4));
    assert_eq!(nav_move(&entries, Some(4), NavKey::Up), NavMove::Select(2));
    assert_eq!(nav_move(&entries, Some(0), NavKey::Up), NavMove::None);
    assert_eq!(nav_move(&entries, Some(4), NavKey::Down), NavMove::None);
    assert_eq!(nav_move(&entries, None, NavKey::Down), NavMove::Select(0));
    assert_eq!(nav_move(&entries, None, NavKey::Up), NavMove::Select(4));
    // Right expands a closed row, then steps into the first child of an open one.
    assert_eq!(nav_move(&entries, Some(2), NavKey::Right), NavMove::SetExpanded(2, true));
    assert_eq!(nav_move(&entries, Some(1), NavKey::Right), NavMove::Select(2));
    assert_eq!(nav_move(&entries, Some(0), NavKey::Right), NavMove::None);
    // Left collapses an open row, otherwise goes to the parent.
    assert_eq!(nav_move(&entries, Some(1), NavKey::Left), NavMove::SetExpanded(1, false));
    assert_eq!(nav_move(&entries, Some(2), NavKey::Left), NavMove::Select(1));
    assert_eq!(nav_move(&entries, Some(4), NavKey::Left), NavMove::None, "parent group is not selectable");
    assert_eq!(nav_move(&entries, Some(0), NavKey::Left), NavMove::None);
}
