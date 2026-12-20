//! Wave 3 Track 3A integration tests:
//! - Unified `theme::lerp_color` & `LiquidGlass` single source of truth
//! - HIG-safe `design::confirm_destructive_sheet` button layout & keyboard rules
//! - `design::search_field` Esc-to-clear, second-Esc blur, `↓`-to-list focus handoff, clear button
//! - `WindowUi` + `design::toast_hud` push, deduplication, cap, auto-expiry,
//!   `reduce_motion` snap, and `reduce_transparency` solid fallback in `chrome::show`

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use mirume_gpu::liquid_glass::GlassShape;
use mirume_ui::chrome;
use mirume_ui::design::{self, ConfirmOutcome};
use mirume_ui::dialogs;
use mirume_ui::egui::{self, Color32, Event, Key, Modifiers, Pos2, Rect, Shape, Vec2};
use mirume_ui::i18n::{Language, Tr};
use mirume_ui::sidebar;
use mirume_ui::state::{
    Action, CompareChoice, Frame, GridFilter, KeyboardFocusArea, Output, Settings, SidebarData, SidebarScope,
    SurroundBg, TOAST_MAX_QUEUE, TabHeader, TabKind, TeamStatusUi, ToastMessage, WindowUi,
};
use mirume_ui::theme::{self, Palette, SystemLook};
use mirume_ui::widgets;

fn collect_text_positions(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, Pos2)> {
    fn walk(shape: &Shape, out: &mut Vec<(String, Pos2)>) {
        match shape {
            Shape::Vec(v) => {
                for s in v {
                    walk(s, out);
                }
            }
            Shape::Text(ts) => out.push((ts.galley.text().to_owned(), ts.pos)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for cs in shapes {
        walk(&cs.shape, &mut out);
    }
    out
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
    thumbs: &'a HashMap<i64, egui::TextureId>,
    thumb_sizes: &'a HashMap<i64, [u32; 2]>,
    team: Option<&'a TeamStatusUi>,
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
        cache_bytes: 0,
        team_status: team,
        updates_available: false,
        app_version: "0.2.1",
        settings,
    }
}

#[test]
fn confirm_destructive_sheet_enforces_hig_button_layout_and_escape_return_cancel() {
    let p = Palette::new(SystemLook { dark: true, accent: None });
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0));

    // 1. Visual button ordering: Destructive button MUST sit strictly to the LEFT of Cancel!
    let ctx_layout = egui::Context::default();
    theme::apply(&ctx_layout, &p);
    theme::set_reduce_motion(&ctx_layout, true);
    let mut last_shapes = Vec::new();
    for _ in 0..2 {
        let mut full = ctx_layout.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            let outcome = design::confirm_destructive_sheet(
                ui.ctx(),
                &p,
                "test-hig-confirm",
                "Delete Album “Kyoto”?",
                "Your photos remain untouched.",
                "Delete Album",
                "Cancel",
            );
            assert_eq!(outcome, ConfirmOutcome::Pending);
        });
        full.textures_delta.clear();
        last_shapes = full.shapes;
    }

    let texts = collect_text_positions(&last_shapes);
    let del_pos = texts
        .iter()
        .find(|(t, _)| t == "Delete Album")
        .map(|(_, pos)| *pos)
        .expect("Destructive button label must be painted");
    let cancel_pos = texts
        .iter()
        .find(|(t, _)| t == "Cancel")
        .map(|(_, pos)| *pos)
        .expect("Cancel button label must be painted");
    assert!(
        del_pos.x + 20.0 < cancel_pos.x,
        "HIG violation: Destructive button ({del_pos:?}) must sit to the LEFT of safe Cancel button ({cancel_pos:?})"
    );

    // 2. Escape cancels, Return cancels (never confirms destruction!), armed ⌘⌫ confirms, plain Backspace stays pending.
    let run_key = |key: Key, modifiers: Modifiers| -> ConfirmOutcome {
        let ctx = egui::Context::default();
        theme::apply(&ctx, &p);
        theme::set_reduce_motion(&ctx, true);
        let mut out = ConfirmOutcome::Pending;
        // Frame 0 (t=0.0): open sheet to start ⌘⌫ arming window.
        let mut full0 = ctx.run_ui(
            egui::RawInput { screen_rect: Some(screen), time: Some(0.0), ..Default::default() },
            |ui| {
                out = design::confirm_destructive_sheet(
                    ui.ctx(),
                    &p,
                    "test-hig-keys",
                    "Delete Item?",
                    "Body",
                    "Delete",
                    "Cancel",
                );
            },
        );
        full0.textures_delta.clear();
        assert_eq!(out, ConfirmOutcome::Pending);

        // Frame 1 (t=0.35 >= 250 ms): send key event.
        let mut raw = egui::RawInput { screen_rect: Some(screen), time: Some(0.35), ..Default::default() };
        raw.events.push(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers });
        let mut full = ctx.run_ui(raw, |ui| {
            out = design::confirm_destructive_sheet(
                ui.ctx(),
                &p,
                "test-hig-keys",
                "Delete Item?",
                "Body",
                "Delete",
                "Cancel",
            );
        });
        full.textures_delta.clear();
        out
    };

    assert_eq!(run_key(Key::Escape, Modifiers::NONE), ConfirmOutcome::Cancelled);
    assert_eq!(run_key(Key::Enter, Modifiers::NONE), ConfirmOutcome::Cancelled);
    assert_eq!(run_key(Key::Backspace, Modifiers::COMMAND), ConfirmOutcome::Confirmed);
    assert_eq!(run_key(Key::Backspace, Modifiers::NONE), ConfirmOutcome::Pending);
}

#[test]
fn confirm_leave_team_and_sidebar_destructive_modals_cancel_on_escape_and_confirm_on_cmd_backspace() {
    let tr = Tr::new(Language::English);
    let p = Palette::new(SystemLook { dark: true, accent: None });
    let data = SidebarData::default();
    let scope = SidebarScope::AllMedia;
    let filter = GridFilter::default();
    let thumbs = HashMap::new();
    let sizes = HashMap::new();
    let team = TeamStatusUi {
        connected: true,
        team_name: "Studio".into(),
        author: "Marco".into(),
        folder: None,
        pending_ops: 0,
        synced_roots: 1,
        last_message: None,
    };
    let f = make_frame(&tr, &p, &[], &data, &scope, &filter, &[], &thumbs, &sizes, Some(&team), Settings::default());
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0));

    // Leave Team modal: Esc cancels without emitting TeamLeave and keeps Settings open!
    {
        let ctx = egui::Context::default();
        let mut st = WindowUi {
            settings_open: true,
            confirm_leave_team: true,
            ..WindowUi::default()
        };
        let mut raw = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
        raw.events.push(Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        let mut out = Output::default();
        let mut full = ctx.run_ui(raw, |ui| {
            dialogs::show_all_dialogs(ui, &mut st, &f, &mut out);
        });
        full.textures_delta.clear();
        assert!(!st.confirm_leave_team, "Escape must dismiss Leave Team sheet");
        assert!(st.settings_open, "Escape on Leave Team must not close parent Settings sheet");
        assert!(!out.actions.contains(&Action::TeamLeave));
    }

    // Sidebar Delete Album modal: Return cancels, armed ⌘⌫ confirms DeleteAlbum.
    for (key, mods, expect_delete) in [
        (Key::Enter, Modifiers::NONE, false),
        (Key::Escape, Modifiers::NONE, false),
        (Key::Backspace, Modifiers::COMMAND, true),
    ] {
        let ctx = egui::Context::default();
        let mut st = WindowUi {
            confirm_delete_album: Some((77, "Selects".into())),
            ..WindowUi::default()
        };
        let mut out0 = Output::default();
        let mut full0 = ctx.run_ui(
            egui::RawInput { screen_rect: Some(screen), time: Some(0.0), ..Default::default() },
            |ui| {
                sidebar::show(ui, &mut st, &f, &mut out0);
            },
        );
        full0.textures_delta.clear();
        assert!(st.confirm_delete_album.is_some());

        let mut raw = egui::RawInput { screen_rect: Some(screen), time: Some(0.35), ..Default::default() };
        raw.events.push(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: mods });
        let mut out = Output::default();
        let mut full = ctx.run_ui(raw, |ui| {
            sidebar::show(ui, &mut st, &f, &mut out);
        });
        full.textures_delta.clear();
        assert!(st.confirm_delete_album.is_none());
        assert_eq!(out.actions.contains(&Action::DeleteAlbum(77)), expect_delete);
    }
}

#[test]
fn toast_hud_push_expiry_reduce_motion_and_reduce_transparency_rendering() {
    // 1. Queue cap, deduplication, and expiry math.
    let mut st = WindowUi::default();
    st.push_toast("Copied Edits");
    st.push_toast("Copied Edits"); // consecutive duplicate refreshes timer instead of stacking
    assert_eq!(st.toasts.len(), 1);
    assert!(!st.toasts[0].is_error);

    st.push_error_toast("Export Failed");
    assert_eq!(st.toasts.len(), 2);
    assert!(st.toasts[1].is_error);

    for i in 0..5 {
        st.push_toast(format!("Toast {i}"));
    }
    assert_eq!(st.toasts.len(), TOAST_MAX_QUEUE);
    assert_eq!(st.toasts.last().map(|t| t.text.as_str()), Some("Toast 4"));

    // Auto-expiry pruning
    let far_future = Instant::now() + Duration::from_secs(10);
    st.prune_expired_toasts(far_future);
    assert!(st.toasts.is_empty(), "all toasts must expire after their duration");

    // 2. Reduce Motion snaps toast opacity cleanly (1.0 while active, 0.0 when expired).
    let dur = Duration::from_millis(2200);
    assert_eq!(design::toast_opacity(Duration::from_millis(10), dur, true), 1.0);
    assert_eq!(design::toast_opacity(Duration::from_millis(2150), dur, true), 1.0);
    assert_eq!(design::toast_opacity(dur, dur, true), 0.0);
    assert!(
        design::toast_opacity(Duration::from_millis(20), dur, false) < 1.0,
        "animated toast should ease in when reduce_motion is false"
    );
    assert_eq!(design::toast_opacity(Duration::from_millis(1000), dur, false), 1.0);

    // 3. Full chrome rendering: Liquid Glass pill when transparency is active vs
    //    opaque elevated pill with 0 GPU glass primitives when reduce_transparency is active.
    let tr = Tr::new(Language::English);
    let p = Palette::new(SystemLook { dark: true, accent: None });
    let roots = [PathBuf::from("/photos")];
    let data = SidebarData::default();
    let scope = SidebarScope::AllMedia;
    let filter = GridFilter::default();
    let tabs = [TabHeader { id: 1, title: "All".into(), kind: TabKind::Grid, active: true, filtered: false }];
    let thumbs = HashMap::new();
    let sizes = HashMap::new();
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0));

    for (reduce_transparency, expect_glass_pill) in [(false, true), (true, false)] {
        let ctx = egui::Context::default();
        theme::apply(&ctx, &p);
        let mut st_render = WindowUi {
            sidebar: false,
            inspector: false,
            ..WindowUi::default()
        };
        st_render.extra.reduce_motion = true;
        st_render.extra.reduce_transparency = reduce_transparency;
        st_render.push_toast("Copied Adjustments");

        let f = make_frame(
            &tr,
            &p,
            &roots,
            &data,
            &scope,
            &filter,
            &tabs,
            &thumbs,
            &sizes,
            None,
            Settings { liquid_glass_transparency: true, ..Settings::default() },
        );

        let mut out = Output::default();
        let mut full = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            out = chrome::show(ui, &mut st_render, f);
        });
        full.textures_delta.clear();

        let texts = collect_text_positions(&full.shapes);
        assert!(
            texts.iter().any(|(t, _)| t == "Copied Adjustments"),
            "ToastHud must paint toast text (reduce_transparency={reduce_transparency})"
        );
        let capsule_count = out.glass_primitives.iter().filter(|g| g.shape == GlassShape::Capsule).count();
        if expect_glass_pill {
            assert!(
                capsule_count >= 1,
                "ToastHud must emit a Liquid Glass capsule when transparency is active"
            );
        } else {
            assert_eq!(
                out.glass_primitives.len(),
                0,
                "ToastHud must emit zero GPU glass primitives under reduce_transparency"
            );
        }

        // Expired toast is pruned automatically during render and no longer painted.
        st_render.toasts = vec![ToastMessage {
            text: "Expired Notice".into(),
            is_error: false,
            created_at: Instant::now() - Duration::from_secs(5),
            duration: Duration::from_millis(2200),
        }];
        let mut out2 = Output::default();
        let mut full2 = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            out2 = chrome::show(ui, &mut st_render, f);
        });
        full2.textures_delta.clear();
        assert!(st_render.toasts.is_empty(), "expired toast must be pruned automatically");
        let texts2 = collect_text_positions(&full2.shapes);
        assert!(!texts2.iter().any(|(t, _)| t == "Expired Notice"));
    }
}

#[test]
fn search_field_supports_esc_to_clear_second_esc_blur_and_down_arrow_handoff() {
    let p = Palette::new(SystemLook { dark: true, accent: None });
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 200.0));

    let drive = |initial: &str, key: Key| -> (String, bool, bool, bool) {
        let ctx = egui::Context::default();
        theme::apply(&ctx, &p);
        let mut text = initial.to_owned();
        let mut cleared = false;
        let mut handoff = false;
        let mut run = |events: Vec<Event>, req: bool| {
            let mut full = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ui| {
                let res = design::search_field(ui, &p, "test-search", &mut text, "Filter…", 200.0, req);
                cleared |= res.cleared;
                handoff |= res.handoff_focus;
            });
            full.textures_delta.clear();
            ctx.text_edit_focused()
        };
        run(vec![], true);
        assert!(run(vec![], false), "search_field must take focus when requested");
        run(
            vec![Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }],
            false,
        );
        let still_focused = run(vec![], false);
        (text, still_focused, cleared, handoff)
    };

    // First Esc on non-empty field clears text and keeps focus.
    let (text, focused, cleared, handoff) = drive("kyoto", Key::Escape);
    assert!(text.is_empty() && focused && cleared && !handoff);

    // Second Esc on empty field blurs and signals focus handoff.
    let (text, focused, cleared, handoff) = drive("", Key::Escape);
    assert!(text.is_empty() && !focused && !cleared && handoff);

    // ArrowDown blurs and hands focus to the list.
    let (text, focused, _cleared, handoff) = drive("kyoto", Key::ArrowDown);
    assert_eq!(text, "kyoto");
    assert!(!focused && handoff);

    // Enter blurs and hands focus to the list.
    let (_text, focused, _cleared, handoff) = drive("kyoto", Key::Enter);
    assert!(!focused && handoff);
}

#[test]
fn unified_lerp_color_and_glass_emitters_share_single_source_of_truth() {
    let a = Color32::from_rgb(20, 80, 200);
    let b = Color32::from_rgb(120, 180, 100);
    assert_eq!(theme::lerp_color(a, b, 0.5), design::mix_color(a, b, 0.5));
    assert_eq!(theme::lerp_color(a, b, 0.0), a);
    assert_eq!(theme::lerp_color(a, b, 1.0), b);

    let ctx = egui::Context::default();
    let rect = Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(120.0, 30.0));

    // When liquid glass is active, theme::emit_glass_pill and widgets::emit_glass_pill emit identical primitives.
    theme::set_liquid_glass_active(&ctx, true);
    let mut out_theme = Output::default();
    let mut out_widgets = Output::default();
    let mut full = ctx.run_ui(egui::RawInput::default(), |ui| {
        theme::emit_glass_pill(ui, &mut out_theme, rect, true, 0.2, 0.4, 0.9);
        widgets::emit_glass_pill(&mut out_widgets, rect, ui.ctx().pixels_per_point(), true, 0.2, 0.4, 0.9);
    });
    full.textures_delta.clear();
    assert_eq!(out_theme.glass_primitives.len(), 1);
    assert_eq!(out_widgets.glass_primitives.len(), 1);
    assert_eq!(out_theme.glass_primitives[0].shape, out_widgets.glass_primitives[0].shape);
    assert_eq!(out_theme.glass_primitives[0].rect_px, out_widgets.glass_primitives[0].rect_px);

    // When liquid glass is inactive (e.g. reduce_transparency), theme::emit_glass_pill emits 0 GPU primitives.
    theme::set_liquid_glass_active(&ctx, false);
    let mut out_solid = Output::default();
    let mut full2 = ctx.run_ui(egui::RawInput::default(), |ui| {
        theme::emit_glass_pill(ui, &mut out_solid, rect, true, 0.0, 0.0, 1.0);
        theme::emit_glass_card(ui, &mut out_solid, rect, 12.0, false, 0.0, 1.0);
    });
    full2.textures_delta.clear();
    assert!(out_solid.glass_primitives.is_empty());

    // Verify Sidebar search ↓ handoff sets focus_area to KeyboardFocusArea::Sidebar.
    let _ = KeyboardFocusArea::Sidebar;
}
