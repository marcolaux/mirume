use std::collections::HashMap;

use egui::{Pos2, Rect, Shape, Vec2};
use mirume_develop::{EditRecipe, MaskLayer, SwiftMask};

use super::layers::{NewLayerPreset, show_pinned_layers_panel};
use super::overview::{show_footer_pills, show_overview_section};
use super::tests::{sample_item, sample_recipe};
use super::*;
use crate::state::{Action, EditMode, Frame, InspectorFace, KeyboardFocusArea, Output, WindowUi};

#[test]
fn backspace_and_delete_remove_selected_layer_or_mask_without_removing_images() {
    use crate::i18n::{Language, Tr};
    use crate::state::{CompareChoice, GridFilter, Settings, SidebarData, SidebarScope, SurroundBg};
    use crate::theme::{Palette, SystemLook};

    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let sidebar_data = SidebarData::default();
    let scope = SidebarScope::AllMedia;
    let filter = GridFilter::default();
    let item = sample_item();
    let items = [item.clone()];
    let thumbs = std::collections::HashMap::new();
    let thumb_sizes = std::collections::HashMap::new();

    let make_two_layer_recipe = || {
        let mut r = EditRecipe::default();
        let comp_a = NewLayerPreset::Linear.create_component();
        let comp_b = NewLayerPreset::Radial.create_component();
        let layer0 = MaskLayer::new(
            "Layer 1".to_owned(),
            SwiftMask { components: vec![comp_a.clone(), comp_b], feather: 0.0 },
            EditRecipe::default(),
        );
        let layer1 = MaskLayer::new(
            "Layer 2".to_owned(),
            SwiftMask { components: vec![comp_a], feather: 0.0 },
            EditRecipe::default(),
        );
        r.mask_layers = Some(vec![layer0, layer1]);
        r
    };

    let run_inspector_key = |st: &mut WindowUi, recipe: &EditRecipe, key: Key| -> Output {
        let frame = Frame {
            tr: &tr,
            palette: &palette,
            roots: &[],
            sidebar_data: &sidebar_data,
            scope: &scope,
            filter: &filter,
            tabs: &[],
            items: &items,
            total_items: 1,
            selected_index: Some(0),
            selected_count: 1,
            selected_total_bytes: item.size,
            selected_items: &items,
            selected_item: Some(&items[0]),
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
            recipe: Some(recipe),
            can_undo_edit: false,
            can_redo_edit: false,
            full_screen: false,
            mac: true,
            leading_inset: 0.0,
            surface: "Rgba16Float",
            headroom: None,
            fps: None,
            cache_bytes: 0,
            team_status: None,
            updates_available: false,
            app_version: "0.4.0",
            settings: Settings::default(),
        };
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 900.0))),
            ..Default::default()
        };
        raw.events.push(egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let mut out = Output::default();
        let mut full = ctx.run_ui(raw, |ui| {
            show(ui, st, &frame, &mut out);
        });
        full.textures_delta.clear();
        out
    };

    // 1. Selected layer row + Backspace deletes that layer and commits recipe.
    let recipe = make_two_layer_recipe();
    let mut st = WindowUi {
        inspector: true,
        inspector_face: InspectorFace::Edit,
        edit_mode: EditMode::Advanced,
        layers_open: true,
        focus_area: KeyboardFocusArea::Inspector,
        active_layer_idx: Some(1),
        active_component_idx: 0,
        layer_component_selected: false,
        ..WindowUi::default()
    };
    let out = run_inspector_key(&mut st, &recipe, Key::Backspace);
    let committed = out.actions.iter().find_map(|a| match a {
        Action::DevelopCommit(r) => Some(r),
        _ => None,
    });
    let updated = committed.expect("Backspace with selected layer must emit DevelopCommit");
    assert_eq!(updated.effective_mask_layers().len(), 1);
    assert_eq!(updated.effective_mask_layers()[0].name, "Layer 1");
    assert_eq!(st.active_layer_idx, None);
    assert!(!out.actions.contains(&Action::ToggleBin));

    // 2. Selected mask component row on multi-component layer + Delete removes only that mask component.
    st.active_layer_idx = Some(0);
    st.active_component_idx = 1;
    st.layer_component_selected = true;
    let out_comp = run_inspector_key(&mut st, updated, Key::Delete);
    let updated_comp = out_comp
        .actions
        .iter()
        .find_map(|a| match a {
            Action::DevelopCommit(r) => Some(r),
            _ => None,
        })
        .expect("Delete with selected mask component must emit DevelopCommit");
    assert_eq!(updated_comp.effective_mask_layers().len(), 1);
    assert_eq!(updated_comp.effective_mask_layers()[0].mask.components.len(), 1);
    assert_eq!(st.active_layer_idx, Some(0));

    // 3. Deleting the sole remaining mask component deletes the layer itself.
    st.active_layer_idx = Some(0);
    st.active_component_idx = 0;
    st.layer_component_selected = true;
    let out_last = run_inspector_key(&mut st, updated_comp, Key::Backspace);
    let updated_last = out_last
        .actions
        .iter()
        .find_map(|a| match a {
            Action::DevelopCommit(r) => Some(r),
            _ => None,
        })
        .expect("Backspace on last remaining mask must delete the layer");
    assert!(updated_last.effective_mask_layers().is_empty());
    assert_eq!(st.active_layer_idx, None);

    // 4. Grid/Sidebar focus or active rename never deletes a layer.
    for focus_area in [KeyboardFocusArea::Grid, KeyboardFocusArea::Sidebar] {
        let mut st_other = WindowUi {
            inspector: true,
            inspector_face: InspectorFace::Edit,
            edit_mode: EditMode::Advanced,
            layers_open: true,
            focus_area,
            active_layer_idx: Some(1),
            ..WindowUi::default()
        };
        let out_other = run_inspector_key(&mut st_other, &recipe, Key::Backspace);
        assert!(
            !out_other.actions.iter().any(|a| matches!(a, Action::DevelopCommit(_))),
            "Backspace with focus in {focus_area:?} must not delete layer"
        );
    }

    let mut st_rename = WindowUi {
        inspector: true,
        inspector_face: InspectorFace::Edit,
        edit_mode: EditMode::Advanced,
        layers_open: true,
        focus_area: KeyboardFocusArea::Inspector,
        active_layer_idx: Some(1),
        renaming_layer_idx: Some(1),
        layer_rename_draft: "Layer 2".to_owned(),
        ..WindowUi::default()
    };
    let out_rename = run_inspector_key(&mut st_rename, &recipe, Key::Backspace);
    assert!(!out_rename.actions.iter().any(|a| matches!(a, Action::DevelopCommit(_))));
}

#[test]
fn overview_section_has_zero_height_jump_when_hovering_photo() {
    use crate::i18n::{Language, Tr};
    use crate::state::{CompareChoice, GridFilter, Settings, SidebarData, SidebarScope, SurroundBg};
    use crate::theme::{Palette, SystemLook};

    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let sidebar_data = SidebarData::default();
    let scope = SidebarScope::AllMedia;
    let filter = GridFilter::default();
    let item = sample_item();
    let items = [item.clone()];
    let thumbs = std::collections::HashMap::new();
    let thumb_sizes = std::collections::HashMap::new();
    let frame = Frame {
        tr: &tr,
        palette: &palette,
        roots: &[],
        sidebar_data: &sidebar_data,
        scope: &scope,
        filter: &filter,
        tabs: &[],
        items: &items,
        total_items: 1,
        selected_index: Some(0),
        selected_count: 1,
        selected_total_bytes: item.size,
        selected_items: &items,
        selected_item: Some(&items[0]),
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
        leading_inset: 0.0,
        surface: "Rgba16Float",
        headroom: None,
        fps: None,
        cache_bytes: 0,
        team_status: None,
        updates_available: false,
        app_version: "0.4.0",
        settings: Settings::default(),
    };

    let measure = |histogram_open: bool, navigator_open: bool, pointer: Option<([f32; 3], u8)>| -> f32 {
        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 600.0))),
            ..Default::default()
        };
        let mut st = WindowUi { histogram_open, navigator_open, ..WindowUi::default() };
        st.extra.pointer_rgb_zone = pointer;
        let mut out = Output::default();
        let mut height = 0.0;
        let mut full = ctx.run_ui(raw, |ui| {
            let start_y = ui.cursor().top();
            show_overview_section(ui, &palette, &mut st, &frame, &item, &mut out);
            height = ui.cursor().top() - start_y;
        });
        full.textures_delta.clear();
        height
    };

    for (hist_open, nav_open) in [(true, true), (true, false), (false, true), (false, false)] {
        let h_idle = measure(hist_open, nav_open, None);
        let h_hover = measure(hist_open, nav_open, Some(([0.17, 0.17, 0.17], 1)));
        assert!(
            (h_idle - h_hover).abs() < 0.01,
            "overview height shifted on photo hover (hist={hist_open}, nav={nav_open}): idle={h_idle}, hover={h_hover}"
        );
    }
}

#[test]
fn empty_layers_auto_collapse_to_compact_bar_and_labeled_pills_adapt_to_width() {
    use crate::i18n::{Language, Tr};
    use crate::state::{CompareChoice, GridFilter, Settings, SidebarData, SidebarScope, SurroundBg};
    use crate::theme::{Palette, SystemLook};

    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let sidebar_data = SidebarData::default();
    let scope = SidebarScope::AllMedia;
    let filter = GridFilter::default();
    let item = sample_item();
    let items = [item.clone()];
    let thumbs = HashMap::new();
    let thumb_sizes = HashMap::new();
    let empty_recipe = EditRecipe::default();
    let populated_recipe = sample_recipe();

    let base_frame = Frame {
        tr: &tr,
        palette: &palette,
        roots: &[],
        sidebar_data: &sidebar_data,
        scope: &scope,
        filter: &filter,
        tabs: &[],
        items: &items,
        total_items: 1,
        selected_index: Some(0),
        selected_count: 1,
        selected_total_bytes: item.size,
        selected_items: &items,
        selected_item: Some(&items[0]),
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
        recipe: Some(&empty_recipe),
        can_undo_edit: false,
        can_redo_edit: false,
        full_screen: false,
        mac: true,
        leading_inset: 0.0,
        surface: "Rgba16Float",
        headroom: None,
        fps: None,
        cache_bytes: 0,
        team_status: None,
        updates_available: false,
        app_version: "0.4.0",
        settings: Settings::default(),
    };

    let collect_texts = |shapes: &[egui::epaint::ClippedShape]| -> Vec<String> {
        fn visit(shape: &Shape, out: &mut Vec<String>) {
            match shape {
                Shape::Text(t) => out.push(t.galley.text().to_owned()),
                Shape::Vec(v) => {
                    for s in v {
                        visit(s, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for cs in shapes {
            visit(&cs.shape, &mut out);
        }
        out
    };

    // 1. Empty Layers auto-collapse to compact ~28 pt "Layers (0)" bar; populated Layers expand.
    let ctx = egui::Context::default();
    crate::theme::apply(&ctx, &palette);
    let mut st = WindowUi {
        inspector: true,
        inspector_width: 300.0,
        inspector_face: InspectorFace::Edit,
        edit_mode: EditMode::Advanced,
        ..WindowUi::default()
    };
    let f_empty = Frame { recipe: Some(&empty_recipe), ..base_frame };
    let mut out = Output::default();
    let mut empty_layers_h = 0.0_f32;
    let mut full_empty = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 760.0))),
            ..Default::default()
        },
        |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let y0 = ui.cursor().top();
            let mut r = empty_recipe.clone();
            let mut d = EditDelta::default();
            show_pinned_layers_panel(ui, &palette, &mut st, &f_empty, &mut r, &mut d, &mut out);
            empty_layers_h = ui.cursor().top() - y0;
        },
    );
    full_empty.textures_delta.clear();
    let empty_texts = collect_texts(&full_empty.shapes);
    assert!(!st.layers_open, "empty layers must auto-collapse by default");
    assert!(
        (empty_layers_h - 28.0).abs() <= 2.5,
        "compact empty layers summary bar should be ~28 pt, got {empty_layers_h}"
    );
    assert!(
        empty_texts.iter().any(|t| t == "Layers (0)"),
        "expected 'Layers (0)' in compact bar, got {empty_texts:?}"
    );

    let f_pop = Frame { recipe: Some(&populated_recipe), ..base_frame };
    let mut pop_layers_h = 0.0_f32;
    let mut full_pop = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 760.0))),
            ..Default::default()
        },
        |ui| {
            let y0 = ui.cursor().top();
            let mut r = populated_recipe.clone();
            let mut d = EditDelta::default();
            show_pinned_layers_panel(ui, &palette, &mut st, &f_pop, &mut r, &mut d, &mut out);
            pop_layers_h = ui.cursor().top() - y0;
        },
    );
    full_pop.textures_delta.clear();
    assert!(st.layers_open, "populated layers must expand automatically");
    assert!(pop_layers_h > empty_layers_h + 60.0);

    // 1b. Manual collapse on populated layers does NOT block subsequent external `st.layers_open = true`,
    // and initial `prefs.layers_open = true` is respected on an empty recipe.
    {
        let ctx_ext = egui::Context::default();
        crate::theme::apply(&ctx_ext, &palette);
        let mut st_pref = WindowUi {
            inspector: true,
            inspector_width: 300.0,
            inspector_face: InspectorFace::Edit,
            edit_mode: EditMode::Advanced,
            layers_open: true,
            ..WindowUi::default()
        };
        st_pref.extra.reduce_motion = true;
        let mut out_ext = Output::default();
        let mut full_pref = ctx_ext.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 760.0))),
                ..Default::default()
            },
            |ui| {
                let mut r = empty_recipe.clone();
                let mut d = EditDelta::default();
                show_pinned_layers_panel(ui, &palette, &mut st_pref, &f_empty, &mut r, &mut d, &mut out_ext);
            },
        );
        full_pref.textures_delta.clear();
        assert!(st_pref.layers_open, "initial prefs.layers_open = true must stay open on frame 0");

        // Simulate user manually collapsing on a populated recipe via header toggle, then external open.
        let ctx_man = egui::Context::default();
        crate::theme::apply(&ctx_man, &palette);
        let mut st_man = WindowUi {
            inspector: true,
            inspector_width: 300.0,
            inspector_face: InspectorFace::Edit,
            edit_mode: EditMode::Advanced,
            ..WindowUi::default()
        };
        st_man.extra.reduce_motion = true;
        // Frame 0: populated auto-opens.
        let mut full0 = ctx_man.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 760.0))),
                ..Default::default()
            },
            |ui| {
                let mut r = populated_recipe.clone();
                let mut d = EditDelta::default();
                show_pinned_layers_panel(ui, &palette, &mut st_man, &f_pop, &mut r, &mut d, &mut out_ext);
            },
        );
        full0.textures_delta.clear();
        assert!(st_man.layers_open);

        // Click header at (60, 14) to collapse manually.
        for pressed in [true, false] {
            let mut raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 760.0))),
                ..Default::default()
            };
            raw.events.push(egui::Event::PointerMoved(Pos2::new(60.0, 14.0)));
            raw.events.push(egui::Event::PointerButton {
                pos: Pos2::new(60.0, 14.0),
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            let mut f_click = ctx_man.run_ui(raw, |ui| {
                let mut r = populated_recipe.clone();
                let mut d = EditDelta::default();
                show_pinned_layers_panel(ui, &palette, &mut st_man, &f_pop, &mut r, &mut d, &mut out_ext);
            });
            f_click.textures_delta.clear();
        }
        assert!(!st_man.layers_open, "manual header click must collapse layers");

        // External open (e.g. Easy-mode "Show in Advanced" sets `st.layers_open = true`) must clear user_override!
        st_man.layers_open = true;
        let mut f_ext = ctx_man.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 760.0))),
                ..Default::default()
            },
            |ui| {
                let mut r = populated_recipe.clone();
                let mut d = EditDelta::default();
                show_pinned_layers_panel(ui, &palette, &mut st_man, &f_pop, &mut r, &mut d, &mut out_ext);
            },
        );
        f_ext.textures_delta.clear();
        assert!(st_man.layers_open, "external open must override manual collapse");
    }

    // 2. Segmented pills show crisp labels at width >= 280 pt and fall back to icons on narrow width (< 280 pt).
    let run_pills = |width: f32| -> Vec<String> {
        let pctx = egui::Context::default();
        crate::theme::apply(&pctx, &palette);
        let mut pst = WindowUi {
            inspector: true,
            inspector_width: width,
            inspector_face: InspectorFace::Edit,
            edit_mode: EditMode::Advanced,
            ..WindowUi::default()
        };
        pst.extra.reduce_motion = true;
        let mut full = pctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 200.0))),
                ..Default::default()
            },
            |ui| {
                let panel = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 200.0));
                show_footer_pills(ui, &palette, panel, &mut pst, &base_frame);
            },
        );
        full.textures_delta.clear();
        collect_texts(&full.shapes)
    };

    let wide_texts = run_pills(292.0);
    for expected in ["Info", "Edit", "Easy", "Pro"] {
        assert!(
            wide_texts.iter().any(|t| t == expected),
            "width 292 pt must show '{expected}' pill label, got {wide_texts:?}"
        );
    }
    let narrow_texts = run_pills(268.0);
    assert!(
        narrow_texts.is_empty(),
        "narrow width 268 pt must fall back to compact icon-only pills, got {narrow_texts:?}"
    );
}

#[test]
fn five_channel_tone_curve_single_click_inserts_point_and_light_mode_wheel_ticks_are_legible() {
    use crate::i18n::{Language, Tr};
    use crate::state::{CompareChoice, GridFilter, Settings, SidebarData, SidebarScope, SurroundBg};
    use crate::theme::{Palette, SystemLook};
    use mirume_develop::ColorBalanceZone;

    // 1. Single-clicking empty canvas on the 5-channel Tone Curve editor inserts and commits a control point.
    let tr = Tr::new(Language::English);
    let p_dark = Palette::new(SystemLook { dark: true, accent: None });
    let ctx = egui::Context::default();
    crate::theme::apply(&ctx, &p_dark);

    let sidebar_data = SidebarData::default();
    let scope = SidebarScope::AllMedia;
    let filter = GridFilter::default();
    let item = sample_item();
    let items = [item.clone()];
    let thumbs = HashMap::new();
    let thumb_sizes = HashMap::new();
    let mut st = WindowUi::default();
    let mut recipe = EditRecipe::default();
    let frame = Frame {
        tr: &tr,
        palette: &p_dark,
        roots: &[],
        sidebar_data: &sidebar_data,
        scope: &scope,
        filter: &filter,
        tabs: &[],
        items: &items,
        total_items: 1,
        selected_index: Some(0),
        selected_count: 1,
        selected_total_bytes: item.size,
        selected_items: &items,
        selected_item: Some(&items[0]),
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
        leading_inset: 0.0,
        surface: "Rgba16Float",
        headroom: None,
        fps: None,
        cache_bytes: 0,
        team_status: None,
        updates_available: false,
        app_version: "0.4.0",
        settings: Settings::default(),
    };

    let mut canvas_rect = Rect::NOTHING;
    let mut full0 = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(260.0, 320.0))),
            ..Default::default()
        },
        |ui| {
            let mut d = EditDelta::default();
            inspector_tabs::show_5ch_curve_editor(ui, &p_dark, &mut st, &frame, &mut recipe, &mut d);
        },
    );
    full0.textures_delta.clear();
    for cs in &full0.shapes {
        if let Shape::Rect(r) = &cs.shape
            && r.rect.width() >= 140.0
            && (r.rect.width() - r.rect.height()).abs() <= 2.0
        {
            canvas_rect = r.rect;
            break;
        }
    }
    assert!(canvas_rect.width() >= 140.0, "must locate square tone curve canvas rect");

    // Clicking >8 px off the spline must NOT insert a point or bend the curve.
    let off_spline_pos = Pos2::new(canvas_rect.center().x, canvas_rect.center().y - 24.0);
    for pressed in [true, false] {
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(260.0, 320.0))),
            ..Default::default()
        };
        raw.events.push(egui::Event::PointerMoved(off_spline_pos));
        raw.events.push(egui::Event::PointerButton {
            pos: off_spline_pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        let mut d_off = EditDelta::default();
        let mut full = ctx.run_ui(raw, |ui| {
            inspector_tabs::show_5ch_curve_editor(ui, &p_dark, &mut st, &frame, &mut recipe, &mut d_off);
        });
        full.textures_delta.clear();
        assert!(!d_off.commit, "clicking >8 px off the spline must not bend/commit the curve");
    }
    assert!(
        recipe.curves_all().is_none(),
        "clicking >8 px off the spline must leave the identity curve untouched"
    );

    // Single-click ON the spline (within 8 px band) inserts and commits a clean anchor point.
    let click_pos = canvas_rect.center();
    let mut press_raw = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(260.0, 320.0))),
        ..Default::default()
    };
    press_raw.events.push(egui::Event::PointerMoved(click_pos));
    press_raw.events.push(egui::Event::PointerButton {
        pos: click_pos,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    let mut d_press = EditDelta::default();
    let mut full1 = ctx.run_ui(press_raw, |ui| {
        inspector_tabs::show_5ch_curve_editor(ui, &p_dark, &mut st, &frame, &mut recipe, &mut d_press);
    });
    full1.textures_delta.clear();

    let mut rel_raw = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(260.0, 320.0))),
        ..Default::default()
    };
    rel_raw.events.push(egui::Event::PointerMoved(click_pos));
    rel_raw.events.push(egui::Event::PointerButton {
        pos: click_pos,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    let mut d_rel = EditDelta::default();
    let mut full2 = ctx.run_ui(rel_raw, |ui| {
        inspector_tabs::show_5ch_curve_editor(ui, &p_dark, &mut st, &frame, &mut recipe, &mut d_rel);
    });
    full2.textures_delta.clear();

    assert!(d_rel.commit, "single-click on tone curve spline must commit inserted point");
    let pts = recipe.curves_all().expect("curve must be populated after spline click").rgb;
    assert_eq!(pts.len(), 3, "expected 2 endpoints + 1 inserted point, got {pts:?}");

    // 2. Light-mode Color Balance wheel zero-ticks use dark legible ink (`p_light.secondary`) instead of white-on-light.
    let p_light = Palette::new(SystemLook { dark: false, accent: None });
    let lctx = egui::Context::default();
    crate::theme::apply(&lctx, &p_light);
    let mut zone = ColorBalanceZone::default();
    let mut full_light = lctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(220.0, 220.0))),
            ..Default::default()
        },
        |ui| {
            let _ = inspector_tabs::color_balance_wheel(ui, &p_light, "light-tick-wheel", None, &mut zone, 160.0);
        },
    );
    full_light.textures_delta.clear();

    let mut found_dark_tick = false;
    for cs in &full_light.shapes {
        if let Shape::LineSegment { stroke, .. } = cs.shape
            && stroke.color == p_light.secondary
        {
            found_dark_tick = true;
        }
    }
    assert!(
        found_dark_tick,
        "Light-mode Color Balance wheel zero-ticks must use legible dark ink (p.secondary)"
    );
}
