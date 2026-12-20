use std::collections::HashMap;
use std::path::PathBuf;

use egui::{Pos2, Rect, Vec2};
use mirume_core::smart_album::{
    ColorLabel, SmartAlbumField, SmartAlbumOperator, SmartAlbumPredicate, SmartAlbumRule, SmartAlbumValue,
};
use mirume_develop::LutDomain;

use super::*;
use crate::i18n::{Language, Tr};
use crate::state::{
    CompareChoice, DuplicateGroupUi, DuplicateMemberUi, GridFilter, Settings, SettingsTab, SidebarData, SidebarScope,
    SurroundBg, TeamPersonUi, TeamReviewUi, TeamSharedRootUi, TeamStatusUi,
};
use crate::theme::{Palette, SystemLook};

#[allow(clippy::too_many_arguments)]
fn make_test_frame<'a>(
    tr: &'a Tr,
    palette: &'a Palette,
    sidebar_data: &'a SidebarData,
    scope: &'a SidebarScope,
    filter: &'a GridFilter,
    thumbs: &'a HashMap<i64, egui::TextureId>,
    thumb_sizes: &'a HashMap<i64, [u32; 2]>,
    team: Option<&'a TeamStatusUi>,
) -> Frame<'a> {
    Frame {
        tr,
        palette,
        roots: &[],
        sidebar_data,
        scope,
        filter,
        tabs: &[],
        items: &[],
        total_items: 0,
        selected_index: None,
        selected_count: 1,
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
        leading_inset: 84.0,
        surface: "EDR",
        headroom: Some(2.0),
        fps: Some(120.0),
        cache_bytes: 64 * 1024 * 1024,
        team_status: team,
        updates_available: false,
        app_version: "0.2.0",
        settings: Settings::default(),
    }
}

#[test]
fn smart_album_preserves_rejected_rating_and_pink_label_and_live_matches() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let sidebar_data = SidebarData::default();
    let scope = SidebarScope::AllMedia;
    let filter = GridFilter::default();
    let thumbs = HashMap::new();
    let thumb_sizes = HashMap::new();
    let f = make_test_frame(&tr, &palette, &sidebar_data, &scope, &filter, &thumbs, &thumb_sizes, None);

    let ctx = egui::Context::default();
    let mut st = WindowUi::default();
    st.smart_album_sheet.open = true;
    st.smart_album_sheet.name = "Rejected Pink".to_owned();
    st.smart_album_sheet.live_match_count = Some(17);
    st.smart_album_sheet.predicate = SmartAlbumPredicate::all([
        SmartAlbumRule::new(SmartAlbumField::Rating, SmartAlbumOperator::Equals, SmartAlbumValue::Int(-1)),
        SmartAlbumRule::new(
            SmartAlbumField::ColorLabel,
            SmartAlbumOperator::Equals,
            SmartAlbumValue::Text(ColorLabel::Pink.xmp_name().to_owned()),
        ),
    ]);

    let mut raw = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
        ..Default::default()
    };
    raw.events.push(egui::Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });

    let mut out = Output::default();
    let mut full = ctx.run_ui(raw, |ui| {
        smart_album_editor_sheet(ui.ctx(), &mut st, &f, &mut out);
    });
    full.textures_delta.clear();

    // Pressing Enter saves and preserves `SmartAlbumValue::Int(-1)` (Rejected) and `"Pink"`!
    assert!(!st.smart_album_sheet.open);
    assert_eq!(out.actions.len(), 1);
    let Action::SaveSmartAlbum { name, predicate, .. } = &out.actions[0] else {
        panic!("expected SaveSmartAlbum, got {:?}", out.actions);
    };
    assert_eq!(name, "Rejected Pink");
    let SmartAlbumPredicate::Group { children, .. } = predicate else {
        panic!("expected Group predicate");
    };
    let SmartAlbumPredicate::Rule(r0) = &children[0] else {
        panic!("expected Rule at index 0");
    };
    assert_eq!((r0.field, r0.op, &r0.value), (SmartAlbumField::Rating, SmartAlbumOperator::Equals, &SmartAlbumValue::Int(-1)));
    let SmartAlbumPredicate::Rule(r1) = &children[1] else {
        panic!("expected Rule at index 1");
    };
    assert_eq!(
        (r1.field, r1.op, &r1.value),
        (SmartAlbumField::ColorLabel, SmartAlbumOperator::Equals, &SmartAlbumValue::Text("Pink".to_owned()))
    );
}

#[test]
fn export_lut_domain_and_capture_one_options_and_team_settings_render_and_dispatch() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let sidebar_data = SidebarData::default();
    let scope = SidebarScope::AllMedia;
    let filter = GridFilter::default();
    let thumbs = HashMap::new();
    let thumb_sizes = HashMap::new();
    let team = TeamStatusUi {
        connected: true,
        team_name: "Studio North".to_owned(),
        author: "Marco".to_owned(),
        folder: Some(PathBuf::from("/Volumes/Shared/.mirume-team")),
        pending_ops: 0,
        synced_roots: 2,
        last_message: None,
    };
    let f = make_test_frame(&tr, &palette, &sidebar_data, &scope, &filter, &thumbs, &thumb_sizes, Some(&team));

    // 1. ExportLutSheet emits `RunExportLutWithDomain` with `log_domain`.
    let ctx_lut = egui::Context::default();
    let mut st_lut = WindowUi::default();
    st_lut.export_lut_sheet.open = true;
    st_lut.export_lut_sheet.title = "V-Log Cinema".to_owned();
    st_lut.export_lut_sheet.lumix_photo_style = true;
    st_lut.export_lut_sheet.log_domain = LutDomain::PanasonicVLog;
    st_lut.export_lut_sheet.destination = Some(PathBuf::from("/tmp/vlog.cube"));
    let mut raw_lut = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
        ..Default::default()
    };
    raw_lut.events.push(egui::Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    let mut out_lut = Output::default();
    let mut d_lut = ctx_lut.run_ui(raw_lut, |ui| {
        export_lut_sheet(ui.ctx(), &mut st_lut, &f, &mut out_lut);
    });
    d_lut.textures_delta.clear();
    assert_eq!(
        out_lut.actions,
        vec![Action::RunExportLutWithDomain {
            cube_size: 33,
            lumix_photo_style: true,
            log_domain: LutDomain::PanasonicVLog,
            title: "V-Log Cinema".to_owned(),
            destination: PathBuf::from("/tmp/vlog.cube"),
        }]
    );

    // 2. CaptureOneImportSheet emits `RunCaptureOneImportWithOptions` with checkboxes & folder mappings.
    let ctx_c1 = egui::Context::default();
    let mut st_c1 = WindowUi::default();
    st_c1.capture_one_sheet.open = true;
    st_c1.capture_one_sheet.catalog_path = Some(PathBuf::from("/Catalogs/Shoot.cocatalogdb"));
    st_c1.capture_one_sheet.import_ratings = true;
    st_c1.capture_one_sheet.import_labels = true;
    st_c1.capture_one_sheet.import_albums = false;
    st_c1.capture_one_sheet.import_keywords = true;
    st_c1.capture_one_sheet.folder_mappings = vec![
        ("/Volumes/RAID/2026".to_owned(), Some(PathBuf::from("/Users/marco/Photos/2026"))),
        ("/Volumes/RAID/Offline".to_owned(), None),
    ];
    let mut raw_c1 = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
        ..Default::default()
    };
    raw_c1.events.push(egui::Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    let mut out_c1 = Output::default();
    let mut d_c1 = ctx_c1.run_ui(raw_c1, |ui| {
        capture_one_import_sheet(ui.ctx(), &mut st_c1, &f, &mut out_c1);
    });
    d_c1.textures_delta.clear();
    assert_eq!(
        out_c1.actions,
        vec![Action::RunCaptureOneImportWithOptions {
            catalog_path: PathBuf::from("/Catalogs/Shoot.cocatalogdb"),
            import_ratings: true,
            import_labels: true,
            import_albums: false,
            import_keywords: true,
            folder_mappings: vec![(
                "/Volumes/RAID/2026".to_owned(),
                PathBuf::from("/Users/marco/Photos/2026")
            )],
        }]
    );

    // 3. Settings (General confirm_clear_cache, Immich, Team shared roots / people / active reviews) + Duplicates render cleanly.
    let ctx_s = egui::Context::default();
    let mut st_s = WindowUi {
        settings_open: true,
        confirm_clear_cache: true,
        ..WindowUi::default()
    };
    st_s.extra.team_shared_roots = vec![
        TeamSharedRootUi {
            id: "root-1".to_owned(),
            label: "2026 Editorial".to_owned(),
            local_path: Some(PathBuf::from("/Photos/2026")),
        },
        TeamSharedRootUi { id: "root-2".to_owned(), label: "Archive".to_owned(), local_path: None },
    ];
    st_s.extra.team_people = vec![TeamPersonUi {
        author: "Elena".to_owned(),
        active_scope: Some("Selects".to_owned()),
        online: true,
    }];
    st_s.extra.team_reviews = vec![TeamReviewUi {
        scope_key: "album:10".to_owned(),
        scope_label: "Selects".to_owned(),
        claimed_by: "Marco".to_owned(),
        claimed_by_self: true,
    }];
    st_s.duplicates_sheet.open = true;
    st_s.duplicates_sheet.groups = vec![DuplicateGroupUi {
        hash_hex: "0123456789abcdef".to_owned(),
        members: vec![
            DuplicateMemberUi {
                key: 1,
                filename: "A.RAF".to_owned(),
                path: PathBuf::from("/A.RAF"),
                bytes: 1024,
                keeper: true,
            },
            DuplicateMemberUi {
                key: 2,
                filename: "A_copy.RAF".to_owned(),
                path: PathBuf::from("/A_copy.RAF"),
                bytes: 1024,
                keeper: false,
            },
        ],
    }];
    st_s.duplicates_sheet.selected_trash_keys.insert(2);

    for tab in [SettingsTab::General, SettingsTab::Immich, SettingsTab::Team] {
        st_s.settings_tab = tab;
        let mut out_s = Output::default();
        let raw_s = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 860.0))),
            ..Default::default()
        };
        let mut d_s = ctx_s.run_ui(raw_s, |ui| {
            show_all_dialogs(ui, &mut st_s, &f, &mut out_s);
        });
        d_s.textures_delta.clear();
    }
}

#[test]
fn confirm_trash_dialog_return_cancels_and_cmd_backspace_confirms() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let data = SidebarData::default();
    let scope = SidebarScope::AllMedia;
    let filter = GridFilter::default();
    let thumbs = HashMap::new();
    let thumb_sizes = HashMap::new();
    let f = make_test_frame(&tr, &palette, &data, &scope, &filter, &thumbs, &thumb_sizes, None);
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));

    // 1. Escape closes the dialog without emitting MoveSelectedToOsTrash.
    let ctx_esc = egui::Context::default();
    let mut st_esc = WindowUi {
        confirm_trash: Some(crate::state::ConfirmTrashState {
            target: crate::state::ConfirmTrashTarget::Selected,
            file_count: 1,
            virtual_copy_count: 0,
            total_bytes: 25_000_000,
            single_name: Some("DSCF0001.RAF".to_owned()),
        }),
        ..WindowUi::default()
    };
    assert!(st_esc.has_open_modal());
    let mut raw_esc = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
    raw_esc.events.push(egui::Event::Key {
        key: Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    let mut out_esc = Output::default();
    let mut full_esc = ctx_esc.run_ui(raw_esc, |ui| {
        show_all_dialogs(ui, &mut st_esc, &f, &mut out_esc);
    });
    full_esc.textures_delta.clear();
    assert!(st_esc.confirm_trash.is_none());
    assert!(!out_esc.actions.contains(&Action::MoveSelectedToOsTrash));

    // 2. Return is the *default* button = Cancel: it must never confirm a destructive action.
    let run = |key: Key, modifiers: Modifiers| {
        let ctx = egui::Context::default();
        let mut st = WindowUi {
            confirm_trash: Some(crate::state::ConfirmTrashState {
                target: crate::state::ConfirmTrashTarget::Selected,
                file_count: 3,
                virtual_copy_count: 0,
                total_bytes: 75_000_000,
                single_name: None,
            }),
            ..WindowUi::default()
        };
        // Frame 0: open the sheet at t=0.0 so ⌘⌫ arming timer starts cleanly.
        let mut out0 = Output::default();
        let mut full0 = ctx.run_ui(
            egui::RawInput { screen_rect: Some(screen), time: Some(0.0), ..Default::default() },
            |ui| {
                show_all_dialogs(ui, &mut st, &f, &mut out0);
            },
        );
        full0.textures_delta.clear();

        // Frame 1: send key at t=0.35 (>= 250 ms arming window).
        let mut raw = egui::RawInput { screen_rect: Some(screen), time: Some(0.35), ..Default::default() };
        raw.events.push(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers });
        let mut out = Output::default();
        let mut full = ctx.run_ui(raw, |ui| {
            show_all_dialogs(ui, &mut st, &f, &mut out);
        });
        full.textures_delta.clear();
        (st.confirm_trash.is_none(), out.actions.contains(&Action::MoveSelectedToOsTrash))
    };
    assert_eq!(run(Key::Enter, Modifiers::NONE), (true, false), "Return cancels, never trashes");

    // 3. Armed ⌘⌫ is the explicit keyboard confirmation.
    assert_eq!(run(Key::Backspace, Modifiers::COMMAND), (true, true));

    // 4. Plain Backspace/Delete does nothing.
    assert_eq!(run(Key::Backspace, Modifiers::NONE), (false, false));
}

#[test]
fn confirm_empty_bin_renders_at_window_level_in_viewer_mode() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let data = SidebarData { binned_count: 4, ..SidebarData::default() };
    let scope = SidebarScope::Bin;
    let filter = GridFilter::default();
    let thumbs = HashMap::new();
    let thumb_sizes = HashMap::new();
    let mut f = make_test_frame(&tr, &palette, &data, &scope, &filter, &thumbs, &thumb_sizes, None);
    f.viewing = true;
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0));

    let ctx = egui::Context::default();
    let mut st = WindowUi {
        confirm_trash: Some(crate::state::ConfirmTrashState {
            target: crate::state::ConfirmTrashTarget::AllCulled,
            file_count: 4,
            virtual_copy_count: 0,
            total_bytes: 100_000_000,
            single_name: None,
        }),
        ..WindowUi::default()
    };
    st.extra.reduce_motion = true;
    let mut last_shapes = Vec::new();
    for t in [0.0, 0.05] {
        let mut out0 = Output::default();
        let mut full0 = ctx.run_ui(
            egui::RawInput { screen_rect: Some(screen), time: Some(t), ..Default::default() },
            |ui| {
                show_all_dialogs(ui, &mut st, &f, &mut out0);
            },
        );
        full0.textures_delta.clear();
        last_shapes = full0.shapes;
    }
    assert!(st.confirm_trash.is_some(), "dialog stays pending until confirmed or cancelled");

    // Verify Trash confirmation title/button text rendered even though `f.viewing == true` (no Grid rendered!).
    fn collect_shape_texts(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(t) => out.push(t.galley.text().to_owned()),
            egui::Shape::Vec(v) => {
                for s in v {
                    collect_shape_texts(s, out);
                }
            }
            _ => {}
        }
    }
    let mut texts = Vec::new();
    for cs in &last_shapes {
        collect_shape_texts(&cs.shape, &mut texts);
    }
    assert!(
        texts.iter().any(|t| t == "Move to Trash"),
        "Trash confirmation must render in show_all_dialogs during Viewer mode, got: {texts:?}"
    );

    // Armed ⌘⌫ confirms and emits Action::EmptyBin for AllCulled target.
    let mut raw = egui::RawInput { screen_rect: Some(screen), time: Some(0.35), ..Default::default() };
    raw.events.push(egui::Event::Key {
        key: Key::Backspace,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::COMMAND,
    });
    let mut out1 = Output::default();
    let mut full1 = ctx.run_ui(raw, |ui| {
        show_all_dialogs(ui, &mut st, &f, &mut out1);
    });
    full1.textures_delta.clear();
    assert!(st.confirm_trash.is_none());
    assert!(out1.actions.contains(&Action::EmptyBin));
}

#[test]
fn standalone_settings_window_renders_all_tabs_and_closes_on_escape() {
    let tr = Tr::new(Language::English);
    let data = SidebarData::default();
    let scope = SidebarScope::AllMedia;
    let filter = GridFilter::default();
    let thumbs = HashMap::new();
    let thumb_sizes = HashMap::new();
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 560.0));

    for dark in [true, false] {
        let palette = Palette::new(SystemLook { dark, accent: None });
        let f = make_test_frame(&tr, &palette, &data, &scope, &filter, &thumbs, &thumb_sizes, None);
        let ctx = egui::Context::default();
        let mut st = WindowUi { settings_open: true, ..WindowUi::default() };

        for tab in [SettingsTab::General, SettingsTab::Immich, SettingsTab::Team] {
            st.settings_tab = tab;
            let raw = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            let mut out = Output::default();
            let mut full = ctx.run_ui(raw, |ui| {
                out = settings_window_ui(ui, &mut st, &f);
            });
            full.textures_delta.clear();
            assert!(st.settings_open);
            assert!(!full.shapes.is_empty());
        }

        let mut raw_esc = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
        raw_esc.events.push(egui::Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        let mut full = ctx.run_ui(raw_esc, |ui| {
            let _ = settings_window_ui(ui, &mut st, &f);
        });
        full.textures_delta.clear();
        assert!(!st.settings_open, "Escape should close standalone Settings window");
    }
}

/// Drives `header_search_field` through focus + one key press; returns
/// `(text, still_focused, focus_area)`.
fn search_field_after_key(initial: &str, key: Key) -> (String, bool, crate::state::KeyboardFocusArea) {
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 200.0));
    let mut text = initial.to_owned();
    let mut area = crate::state::KeyboardFocusArea::Sidebar;
    let mut frame = |events: Vec<egui::Event>, request: bool| {
        let raw = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
        let mut focused = false;
        let mut full = ctx.run_ui(raw, |ui| {
            crate::grid_ui::header_search_field(ui, &palette, &mut text, "Search", 160.0, request, &mut area);
            focused = ui.ctx().text_edit_focused();
        });
        full.textures_delta.clear();
        focused
    };
    frame(vec![], true);
    assert!(frame(vec![], false), "search field takes focus when requested");
    let press = egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
    frame(vec![press], false);
    let focused = frame(vec![], false);
    (text, focused, area)
}

#[test]
fn search_field_blurs_on_return_down_and_second_escape() {
    use crate::state::KeyboardFocusArea::Grid;
    let (_, focused, area) = search_field_after_key("sunset", Key::Enter);
    assert!(!focused && area == Grid, "Return blurs and hands focus to the grid");
    let (_, focused, area) = search_field_after_key("sunset", Key::ArrowDown);
    assert!(!focused && area == Grid, "Down moves focus to the grid");
    let (text, focused, _) = search_field_after_key("sunset", Key::Escape);
    assert!(text.is_empty() && focused, "first Escape clears but keeps focus");
    let (_, focused, area) = search_field_after_key("", Key::Escape);
    assert!(!focused && area == Grid, "Escape on an empty field blurs");
}

#[test]
fn open_sheets_block_menu_commands_but_popovers_and_activity_do_not() {
    let mut st = WindowUi::default();
    assert!(!st.blocks_commands());
    st.activity_sheet.open = true;
    st.note_popover_open = true;
    assert!(!st.blocks_commands(), "activity panel and popovers are non-modal");
    st.import_sheet.open = true;
    assert!(st.blocks_commands());
    st.import_sheet.open = false;
    st.confirm_trash = Some(crate::state::ConfirmTrashState {
        target: crate::state::ConfirmTrashTarget::Selected,
        file_count: 1,
        virtual_copy_count: 0,
        total_bytes: 1_000_000,
        single_name: None,
    });
    assert!(st.blocks_commands());
}

#[test]
fn sheet_dims_scrim_and_takes_initial_focus_in_first_text_field() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: false, accent: None });
    let data = SidebarData::default();
    let scope = SidebarScope::AllMedia;
    let filter = GridFilter::default();
    let thumbs = HashMap::new();
    let sizes = HashMap::new();
    let f = make_test_frame(&tr, &palette, &data, &scope, &filter, &thumbs, &sizes, None);
    let ctx = egui::Context::default();
    let mut st = WindowUi::default();
    st.smart_album_sheet.open = true;
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0));
    let mut run = || {
        let raw = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
        let mut out = Output::default();
        let mut full = ctx.run_ui(raw, |ui| show_all_dialogs(ui, &mut st, &f, &mut out));
        full.textures_delta.clear();
    };
    run();
    run();
    assert!(ctx.text_edit_focused(), "name field of the new sheet is focused initially");
}
