//! Headless UI tests for Wave 3-C:
//! - Pro `EditSlider` v2 (mired Kelvin conversion, zero-layout-jump fixed readout width, double-click reset)
//! - All 7 `AdvancedEditTab`s and 6 `EasySection`s (`"In use"` auto-reveal & `"In Advanced"` banner)
//! - Unlimited `Layers & Masks` (12+ layers, multi-component boolean stack, scoped layer editing)
//! - `MultiSelectionInspectorView` & strict opaque neutral Inspector grading surface (`alpha == 255`)
//! - All `OverlayTool` modes in `overlays.rs` (`Crop`, `Keystone`, `Linear`/`Radial`/`ControlPoint` + `LayerSliderStack`,
//!   `Brush`, `Heal`/`Clone`, `EyedropperWb`/`EyedropperColorRange`, `MaskAiSelect`)
//! - Liquid Glass `GlassPrimitive` emission, `SurroundBg::is_light()` ink switching, and Focus Mode EdgePeek.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use egui::{Event, Key, Modifiers, PointerButton, Pos2, Rect, Vec2};
use mirume_core::{FileMetadata, MediaKind, catalog};
use mirume_develop::portrait::PortraitSliders;
use mirume_develop::{
    AiSelection, ColorBalance, ColorBalanceZone, ColorEditor, CurvePoint, EditRecipe, Exposure, Geometry,
    Histogram, Keystone, LinearGradient, LutEntry, MaskComponent, MaskLayer, MaskShape, Monochrome,
    NormalizedPoint, RadialFalloff, RadialGradient, Retouch, RetouchMode, SwiftMask, ToneCurve,
};
use mirume_session::Item as SessionItem;
use mirume_ui::chrome;
use mirume_ui::i18n::{Language, Tr};
use mirume_ui::inspector;
use mirume_ui::inspector_tabs;
use mirume_ui::overlays;
use mirume_ui::shortcuts::{self, ShortcutContext};
use mirume_ui::state::{
    Action, AdvancedEditTab, CompareChoice, EasySection, EditMode, FilmLutUi, Frame, GridFilter,
    InspectorFace, Output, OverlayTool, ReferenceLookUi, Settings, SidebarData, SidebarScope, SurroundBg,
    TabHeader, TabKind, WindowUi,
};
use mirume_ui::theme::{Palette, SystemLook};
use mirume_ui::viewer_ui;
use mirume_ui::widgets::{
    self, SLIDER_READOUT_WIDTH, SliderGradient, SliderScale, edit_slider_v2, format_slider_value, mired_to_unit,
    parse_slider_input, unit_to_mired,
};

fn run_frame(ctx: &egui::Context, raw: egui::RawInput, body: impl FnMut(&mut egui::Ui)) {
    let mut full = ctx.run_ui(raw, body);
    full.textures_delta.clear();
}

fn sample_item(key: i64, name: &str, label: Option<&str>, rating: Option<u8>) -> SessionItem {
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
        rating,
        is_rejected: false,
        label: label.map(str::to_owned),
        camera_make: Some("Fujifilm".to_owned()),
        camera_model: Some("X-T5".to_owned()),
        has_edit: true,
        has_note: false,
        is_binned: false,
        duration_seconds: None,
    }
}

fn sample_exif() -> FileMetadata {
    FileMetadata {
        pixel_width: Some(6000),
        pixel_height: Some(4000),
        orientation: Some(1),
        camera_make: Some("Fujifilm".to_owned()),
        camera_model: Some("X-T5".to_owned()),
        lens_model: Some("XF 35mm f/1.4 R".to_owned()),
        focal_length_mm: Some(35.0),
        f_number: Some(2.0),
        exposure_time_seconds: Some(1.0 / 500.0),
        iso: Some(160),
        capture_date: Some(1_730_000_000.0),
        ..FileMetadata::default()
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
    selected_items: &'a [SessionItem],
    exif: Option<&'a FileMetadata>,
    thumbs: &'a HashMap<i64, egui::TextureId>,
    thumb_sizes: &'a HashMap<i64, [u32; 2]>,
    histogram: Option<&'a Arc<Histogram>>,
    recipe: Option<&'a EditRecipe>,
    surround_bg: SurroundBg,
    compare: CompareChoice,
    video_playing: Option<bool>,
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
        selected_count: selected_items.len(),
        selected_total_bytes: selected_items.iter().map(|i| i.size).sum(),
        selected_items,
        selected_item: selected_items.first(),
        selected_exif: exif,
        selected_note: Some("Sunset test"),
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
        filmstrip_thumb_sizes: thumb_sizes,
        viewer_zoom_pct: Some(100),
        viewer_visible_rect: [0.0, 0.0, 1.0, 1.0],
        compare,
        surround_bg,
        histogram,
        video_playing,
        video_time: video_playing.map(|_| (12.0, 60.0)),
        video_muted: false,
        video_volume: 0.8,
        log_label: video_playing.map(|_| "S-Log3"),
        recipe,
        can_undo_edit: true,
        can_redo_edit: false,
        full_screen: false,
        mac: true,
        leading_inset: 84.0,
        surface: "Rgba16Float",
        headroom: Some(2.0),
        fps: Some(120.0),
        cache_bytes: 1_024_000,
        team_status: None,
        updates_available: false,
        app_version: "0.0.0",
        settings: Settings::default(),
    }
}

#[test]
fn edit_slider_v2_mired_formatting_fixed_width_and_double_click_reset() {
    // 1. Fixed readout width >= 56 pt guarantees zero layout jump.
    const { assert!(SLIDER_READOUT_WIDTH >= 56.0) };

    // 2. Formatting & parsing (supports both `.` and `,`).
    assert_eq!(format_slider_value(0.25, 2, " EV", true), "+0.25 EV");
    assert_eq!(format_slider_value(-1.5, 2, " EV", true), "-1.50 EV");
    assert_eq!(format_slider_value(5500.0, 0, " K", false), "5500 K");
    assert_eq!(parse_slider_input("5600 K", " K"), Some(5600.0));
    assert_eq!(parse_slider_input("-1,25 EV", " EV"), Some(-1.25));
    assert_eq!(parse_slider_input("+0.50", ""), Some(0.5));

    // 3. Mired perceptual Kelvin conversion round-trip & monotonicity (2000..=50000 K).
    for k in [2000.0f32, 3200.0, 5500.0, 6500.0, 10000.0, 25000.0, 50000.0] {
        let u = mired_to_unit(k, 2000.0, 50000.0);
        let back = unit_to_mired(u, 2000.0, 50000.0);
        assert!((back - k).abs() < 2.0, "mired roundtrip failed for {k} K -> {u} -> {back} K");
    }
    // 5500 K should sit near the middle of the perceptual mired scale (not crammed at 7% like linear!).
    let u_5500 = mired_to_unit(5500.0, 2000.0, 50000.0);
    assert!(u_5500 > 0.55 && u_5500 < 0.85, "expected perceptual mired midpoint for 5500 K, got {u_5500}");

    // 4. Double-click resets slider to default in a single clean undo step.
    let ctx = egui::Context::default();
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let mut val = 1.75f32;
    let mut slider_rect = Rect::NOTHING;

    // Frame 1: measure slider rect.
    let raw1 = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 120.0))),
        ..egui::RawInput::default()
    };
    run_frame(&ctx, raw1, |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            let inner = ui.scope(|ui| {
                edit_slider_v2(
                    ui,
                    &palette,
                    "test-ev",
                    "Exposure",
                    &mut val,
                    -4.0..=4.0,
                    0.0,
                    2,
                    " EV",
                    SliderGradient::None,
                    SliderScale::Linear,
                )
            });
            slider_rect = inner.response.rect;
        });
    });

    // Simulate double-click on the track center.
    let center = slider_rect.center();
    let mut reset_stopped = false;
    for click_i in 0..2 {
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 120.0))),
            time: Some(0.1 * (click_i as f64 + 1.0)),
            ..egui::RawInput::default()
        };
        raw.events.push(Event::PointerMoved(center));
        raw.events.push(Event::PointerButton {
            pos: center,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        run_frame(&ctx, raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let r = edit_slider_v2(
                    ui,
                    &palette,
                    "test-ev",
                    "Exposure",
                    &mut val,
                    -4.0..=4.0,
                    0.0,
                    2,
                    " EV",
                    SliderGradient::None,
                    SliderScale::Linear,
                );
                reset_stopped |= r.stopped;
            });
        });
        let mut raw_up = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 120.0))),
            time: Some(0.1 * (click_i as f64 + 1.0) + 0.02),
            ..egui::RawInput::default()
        };
        raw_up.events.push(Event::PointerButton {
            pos: center,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        });
        run_frame(&ctx, raw_up, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let r = edit_slider_v2(
                    ui,
                    &palette,
                    "test-ev",
                    "Exposure",
                    &mut val,
                    -4.0..=4.0,
                    0.0,
                    2,
                    " EV",
                    SliderGradient::None,
                    SliderScale::Linear,
                );
                reset_stopped |= r.stopped;
            });
        });
    }
    assert!((val - 0.0).abs() < 1e-4, "double-click should reset value to default 0.0, got {val}");
    assert!(reset_stopped, "double-click reset should emit stopped=true for single undo commit");
}

#[test]
fn all_7_advanced_tabs_and_6_easy_sections_render_cleanly_with_in_use_and_in_advanced() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    assert_eq!(inspector::opaque_inspector_bg(&palette).a(), 255, "inspector background must be strictly opaque");

    let light_palette = Palette::new(SystemLook { dark: false, accent: None });
    assert_eq!(inspector::opaque_inspector_bg(&light_palette).a(), 255, "light inspector bg must be strictly opaque");

    let roots = vec![PathBuf::from("/photos")];
    let sidebar_data = SidebarData::default();
    let scope = SidebarScope::default();
    let filter = GridFilter::default();
    let tabs = vec![TabHeader { id: 1, title: "All".into(), kind: TabKind::Viewer, active: true, filtered: false }];
    let items = vec![sample_item(1, "DSCF0001.RAF", Some("blue"), Some(4))];
    let exif = sample_exif();
    let thumbs = HashMap::new();
    let thumb_sizes = HashMap::new();
    let hist = Arc::new(Histogram::default());

    // Recipe with active Easy + Advanced-only controls (curves, color balance, multi-LUT, keystone, monochrome).
    let recipe = EditRecipe {
        exposure: Some(Exposure { exposure: 0.45, contrast: 12.0, brightness: 0.0, saturation: 8.0 }),
        curves: Some(ToneCurve {
            points: vec![CurvePoint::new(0.0, 0.0), CurvePoint::new(0.5, 0.62), CurvePoint::new(1.0, 1.0)],
        }),
        color_balance: Some(ColorBalance {
            master: ColorBalanceZone { hue: 210.0, amount: 18.0, ..ColorBalanceZone::default() },
            ..ColorBalance::default()
        }),
        color_editor: Some(ColorEditor::default()),
        luts: Some(vec![
            LutEntry::new("sha256:film1", "Film LUT 1"),
            LutEntry::new("sha256:film2", "Film LUT 2"),
        ]),
        keystone: Some(Keystone { vertical: 15.0, horizontal: -5.0, aspect: 100.0 }),
        monochrome: Some(Monochrome { structure: 18.0, ..Monochrome::default() }),
        geometry: Some(Geometry { angle: 1.5, ..Geometry::default() }),
        ..EditRecipe::default()
    };

    // Verify Easy `"In use"` detection and `"In Advanced"` summary detection.
    let ps = PortraitSliders::default();
    assert!(inspector_tabs::easy_section_in_use(EasySection::Light, &recipe, &ps));
    assert!(inspector_tabs::easy_section_in_use(EasySection::Crop, &recipe, &ps));
    let adv_used = inspector_tabs::advanced_only_tools_in_use(&recipe);
    assert!(adv_used.contains(&"Curves"));
    assert!(adv_used.contains(&"Color Balance"));
    assert!(adv_used.contains(&"Multi-LUT Stack"));
    assert!(adv_used.contains(&"Keystone"));

    let ctx = egui::Context::default();
    let mut st = WindowUi {
        inspector: true,
        inspector_face: InspectorFace::Edit,
        edit_mode: EditMode::Advanced,
        ..WindowUi::default()
    };
    st.extra.has_faces = true;
    st.extra.film_luts = vec![FilmLutUi {
        id: "kodak-portra-400".into(),
        name: "Kodak Portra 400".into(),
        category: "Color Negative".into(),
        path: PathBuf::from("/luts/portra400.cube"),
    }];
    st.extra.reference_looks = vec![ReferenceLookUi {
        id: "look-1".into(),
        name: "Golden Dusk".into(),
    }];

    // Render all 7 Advanced tabs without panicking.
    for tab in AdvancedEditTab::ALL {
        st.advanced_tab = tab;
        let f = make_frame(
            &tr,
            &palette,
            &roots,
            &sidebar_data,
            &scope,
            &filter,
            &tabs,
            &items,
            &items,
            Some(&exif),
            &thumbs,
            &thumb_sizes,
            Some(&hist),
            Some(&recipe),
            SurroundBg::Dark,
            CompareChoice::Off,
            None,
        );
        let mut out = Output::default();
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 900.0))),
            ..egui::RawInput::default()
        };
        run_frame(&ctx, raw, |ui| {
            inspector::show(ui, &mut st, &f, &mut out);
        });
    }

    // Render Easy Mode with hidden sections (verifying auto-reveal `"In use"` & `"In Advanced"` banner).
    st.edit_mode = EditMode::Easy;
    st.hidden_easy_sections.insert(EasySection::Light);
    st.hidden_easy_sections.insert(EasySection::Crop);
    st.hidden_easy_sections.insert(EasySection::Effects);
    let f = make_frame(
        &tr,
        &palette,
        &roots,
        &sidebar_data,
        &scope,
        &filter,
        &tabs,
        &items,
        &items,
        Some(&exif),
        &thumbs,
        &thumb_sizes,
        Some(&hist),
        Some(&recipe),
        SurroundBg::Dark,
        CompareChoice::Off,
        None,
    );
    let mut out = Output::default();
    let raw = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 900.0))),
        ..egui::RawInput::default()
    };
    run_frame(&ctx, raw, |ui| {
        inspector::show(ui, &mut st, &f, &mut out);
    });
}

#[test]
fn unlimited_layers_and_multi_selection_inspector_render_cleanly() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let roots = vec![PathBuf::from("/photos")];
    let sidebar_data = SidebarData::default();
    let scope = SidebarScope::default();
    let filter = GridFilter::default();
    let tabs = vec![TabHeader { id: 1, title: "All".into(), kind: TabKind::Grid, active: true, filtered: false }];
    let items = vec![
        sample_item(1, "IMG_0001.DNG", Some("red"), Some(5)),
        sample_item(2, "IMG_0002.DNG", Some("blue"), Some(3)),
        sample_item(3, "IMG_0003.DNG", Some("red"), Some(4)),
    ];
    let exif = sample_exif();
    let thumbs = HashMap::new();
    let thumb_sizes = HashMap::new();

    // 1. Unlimited Layers: populate 12 distinct MaskLayers and select layer #7 for scoped editing.
    let mut recipe = EditRecipe::default();
    let mut layers = Vec::new();
    for i in 0..12 {
        let shape = match i % 3 {
            0 => MaskShape::Linear(LinearGradient {
                start: NormalizedPoint::new(0.5, 0.2),
                end: NormalizedPoint::new(0.5, 0.8),
                tone: 20.0,
                color: 10.0,
            }),
            1 => MaskShape::Radial(RadialGradient {
                center: NormalizedPoint::new(0.5, 0.5),
                radius_x: 0.2,
                radius_y: 0.2,
                angle: 0.0,
                feather: 50.0,
                falloff: RadialFalloff::Bell,
                tone: 30.0,
                color: 30.0,
            }),
            _ => MaskShape::Subject,
        };
        let mut l = MaskLayer::new(
            format!("Layer {}", i + 1),
            SwiftMask { components: vec![MaskComponent::new(shape)], feather: 0.0 },
            EditRecipe::default(),
        );
        l.mask.components.push(MaskComponent::new(MaskShape::LuminanceRange(Default::default())));
        layers.push(l);
    }
    recipe.mask_layers = Some(layers);
    assert_eq!(recipe.effective_mask_layers().len(), 12);

    let ctx = egui::Context::default();
    let mut st = WindowUi {
        inspector: true,
        inspector_face: InspectorFace::Edit,
        edit_mode: EditMode::Advanced,
        layers_open: true,
        active_layer_idx: Some(7),
        ..WindowUi::default()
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
        &items[..1],
        Some(&exif),
        &thumbs,
        &thumb_sizes,
        None,
        Some(&recipe),
        SurroundBg::Dark,
        CompareChoice::Off,
        None,
    );
    let mut out = Output::default();
    let raw = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 900.0))),
        ..egui::RawInput::default()
    };
    run_frame(&ctx, raw, |ui| {
        inspector::show(ui, &mut st, &f, &mut out);
    });

    // 2. Multi-Selection Inspector (3 items with mixed labels, shared & partial tags).
    st.inspector_face = InspectorFace::Info;
    let sidebar_multi = SidebarData {
        tags: vec![("landscape".into(), 3), ("golden-hour".into(), 2)],
        ..SidebarData::default()
    };
    let f_multi = make_frame(
        &tr,
        &palette,
        &roots,
        &sidebar_multi,
        &scope,
        &filter,
        &tabs,
        &items,
        &items,
        Some(&exif),
        &thumbs,
        &thumb_sizes,
        None,
        Some(&recipe),
        SurroundBg::Dark,
        CompareChoice::Off,
        None,
    );
    let mut out_multi = Output::default();
    let raw2 = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 900.0))),
        ..egui::RawInput::default()
    };
    run_frame(&ctx, raw2, |ui| {
        inspector::show(ui, &mut st, &f_multi, &mut out_multi);
    });
}

#[test]
fn all_overlay_tools_and_geometry_roundtrip_work() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let roots = vec![PathBuf::from("/photos")];
    let sidebar_data = SidebarData::default();
    let scope = SidebarScope::default();
    let filter = GridFilter::default();
    let tabs = vec![TabHeader { id: 1, title: "All".into(), kind: TabKind::Viewer, active: true, filtered: false }];
    let items = vec![sample_item(1, "DSCF0001.RAF", None, Some(4))];
    let thumbs = HashMap::new();
    let thumb_sizes = HashMap::new();

    // Screen <-> source roundtrip through GeometryMath.
    let photo_rect = Rect::from_min_size(Pos2::new(40.0, 20.0), Vec2::new(900.0, 600.0));
    let geom = Geometry { angle: 3.0, ..Geometry::default() };
    let p_in = Pos2::new(490.0, 320.0);
    let src = overlays::screen_to_source(p_in, photo_rect, Some(&geom), None, (6000.0, 4000.0));
    let p_back = overlays::source_to_screen(src, photo_rect, Some(&geom), None, (6000.0, 4000.0));
    assert!(p_in.distance(p_back) < 1.0, "screen<->source roundtrip drifted: {p_in:?} -> {p_back:?}");

    let mut recipe = EditRecipe::default();
    let mut l_retouch = MaskLayer::new(
        "Retouch",
        SwiftMask { components: vec![MaskComponent::new(MaskShape::Brush(Default::default()))], feather: 0.0 },
        EditRecipe::default(),
    );
    l_retouch.retouch = Some(Retouch { mode: RetouchMode::Heal, offset: NormalizedPoint::new(0.1, 0.0) });
    recipe.mask_layers = Some(vec![
        MaskLayer::new(
            "Linear",
            SwiftMask {
                components: vec![MaskComponent::new(MaskShape::Linear(LinearGradient {
                    start: NormalizedPoint::new(0.5, 0.2),
                    end: NormalizedPoint::new(0.5, 0.8),
                    tone: 0.0,
                    color: 0.0,
                }))],
                feather: 0.0,
            },
            EditRecipe::default(),
        ),
        MaskLayer::new(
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
        ),
        l_retouch,
        MaskLayer::new(
            "AI Select",
            SwiftMask { components: vec![MaskComponent::new(MaskShape::Select(AiSelection::default()))], feather: 0.0 },
            EditRecipe::default(),
        ),
    ]);

    let ctx = egui::Context::default();
    let all_tools = [
        (OverlayTool::Crop, None),
        (OverlayTool::Keystone, None),
        (OverlayTool::MaskLinear, Some(0)),
        (OverlayTool::MaskRadial, Some(1)),
        (OverlayTool::MaskControlPoint, Some(1)),
        (OverlayTool::MaskBrush, Some(2)),
        (OverlayTool::Heal, Some(2)),
        (OverlayTool::Clone, Some(2)),
        (OverlayTool::EyedropperWb, None),
        (OverlayTool::EyedropperColorRange, Some(0)),
        (OverlayTool::MaskAiSelect, Some(3)),
    ];

    for (tool, layer_idx) in all_tools {
        let mut st = WindowUi {
            overlay_tool: tool,
            active_layer_idx: layer_idx,
            show_mask_overlay: true,
            ..WindowUi::default()
        };
        st.diagnostics.loupe_100 = true;

        let f = make_frame(
            &tr,
            &palette,
            &roots,
            &sidebar_data,
            &scope,
            &filter,
            &tabs,
            &items,
            &items,
            None,
            &thumbs,
            &thumb_sizes,
            None,
            Some(&recipe),
            SurroundBg::Dark,
            CompareChoice::Off,
            None,
        );
        let mut out = Output::default();
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
            ..egui::RawInput::default()
        };
        raw.events.push(Event::PointerMoved(photo_rect.center()));
        if tool == OverlayTool::MaskBrush {
            raw.events.push(Event::Key {
                key: Key::CloseBracket,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            });
        }
        let mut blocked = false;
        run_frame(&ctx, raw, |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                blocked = overlays::show_canvas_overlays(ui, photo_rect, &mut st, &f, &mut out);
            });
        });
        assert!(blocked, "active overlay tool {tool:?} should consume canvas pointer events");
        if tool == OverlayTool::MaskBrush {
            assert!(st.brush_radius_norm > 0.04, "`]` key should increase brush radius");
        }
        if tool == OverlayTool::MaskControlPoint {
            assert!(
                !out.glass_primitives.is_empty(),
                "ControlPoint floating LayerSliderStack must emit a Liquid Glass card primitive"
            );
        }
    }
}

#[test]
fn viewer_and_chrome_emit_liquid_glass_primitives_and_switch_ink_on_light_surrounds() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let roots = vec![PathBuf::from("/photos")];
    let sidebar_data = SidebarData::default();
    let scope = SidebarScope::default();
    let filter = GridFilter::default();
    let tabs = vec![TabHeader { id: 1, title: "All".into(), kind: TabKind::Viewer, active: true, filtered: false }];
    let items = vec![sample_item(1, "DSCF0001.RAF", Some("green"), Some(5))];
    let thumbs = HashMap::new();
    let thumb_sizes = HashMap::new();

    // 1. Ink palette switches cleanly between dark surrounds and light surrounds.
    let dark_ink = widgets::glass_ink_palette(&palette, SurroundBg::Dark.is_light());
    let light_ink = widgets::glass_ink_palette(&palette, SurroundBg::White.is_light());
    assert!(dark_ink.dark, "dark surround should use light ink on dark frost");
    assert!(!light_ink.dark, "light surround should use dark ink on light frost");
    assert!(dark_ink.text.r() > 200, "dark surround text must be luminous");
    assert!(light_ink.text.r() < 40, "light surround text must be crisp dark ink");

    // 2. Viewer + Chrome emit GlassPrimitives when floating pills are visible.
    let ctx = egui::Context::default();
    let mut st = WindowUi {
        sidebar: false,
        inspector: false,
        ..WindowUi::default()
    };
    st.extra.raw_jpg_paired_keys.insert(1);

    let f = make_frame(
        &tr,
        &palette,
        &roots,
        &sidebar_data,
        &scope,
        &filter,
        &tabs,
        &items,
        &items,
        None,
        &thumbs,
        &thumb_sizes,
        None,
        None,
        SurroundBg::LightGrey,
        CompareChoice::SideBySide,
        Some(true),
    );
    let raw = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
        ..egui::RawInput::default()
    };
    let mut out = Output::default();
    run_frame(&ctx, raw, |ui| {
        out = chrome::show(ui, &mut st, f);
    });
    assert!(
        out.glass_primitives.len() >= 4,
        "expected Liquid Glass primitives for top chrome, back pill, status strip, compare badges, and bottom HUD; got {}",
        out.glass_primitives.len()
    );

    // 3. Focus Mode right-edge 16 pt hover opens Edge-Peek Inspector after 180 ms dwell (`PEEK_DWELL`).
    let ctx_focus = egui::Context::default();
    let mut st_focus = WindowUi {
        sidebar: false,
        inspector: false,
        focus_mode: true,
        ..WindowUi::default()
    };
    let mut raw_focus_0 = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
        time: Some(1.0),
        ..egui::RawInput::default()
    };
    raw_focus_0.events.push(Event::PointerMoved(Pos2::new(1274.0, 400.0)));
    run_frame(&ctx_focus, raw_focus_0, |ui| {
        let _ = chrome::show(ui, &mut st_focus, f);
    });
    assert!(!st_focus.inspector_peeked, "right-edge peek must respect 180 ms PEEK_DWELL before opening");

    let mut raw_focus_1 = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
        time: Some(1.22),
        ..egui::RawInput::default()
    };
    raw_focus_1.events.push(Event::PointerMoved(Pos2::new(1274.0, 400.0)));
    run_frame(&ctx_focus, raw_focus_1, |ui| {
        let _ = chrome::show(ui, &mut st_focus, f);
    });
    assert!(st_focus.inspector_peeked, "hovering within 16 pt of right edge for >=180 ms in Focus Mode should peek Inspector");

    // Moving pointer away holds open during 180 ms PEEK_GRACE, then closes after grace elapses.
    let mut raw_focus_2 = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
        time: Some(1.30),
        ..egui::RawInput::default()
    };
    raw_focus_2.events.push(Event::PointerMoved(Pos2::new(400.0, 400.0)));
    run_frame(&ctx_focus, raw_focus_2, |ui| {
        let _ = chrome::show(ui, &mut st_focus, f);
    });
    assert!(st_focus.inspector_peeked, "Edge-Peek Inspector must remain open during 180 ms PEEK_GRACE");

    let mut raw_focus_3 = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
        time: Some(1.55),
        ..egui::RawInput::default()
    };
    raw_focus_3.events.push(Event::PointerMoved(Pos2::new(400.0, 400.0)));
    run_frame(&ctx_focus, raw_focus_3, |ui| {
        let _ = chrome::show(ui, &mut st_focus, f);
    });
    assert!(!st_focus.inspector_peeked, "Edge-Peek Inspector should close after 180 ms PEEK_GRACE elapses");

    // 4. Video J/K/L shuttle & `<`/`>` single-frame step go through `shortcuts::collect_with_context`,
    //    while bare `,`/`.` in focused `viewer_area` emit `Action::VideoStepSecs(±5.0)` (Swift parity).
    let vid_sc = ShortcutContext { viewer: true, is_video: true, ..ShortcutContext::default() };
    let ctx_sc = egui::Context::default();
    let mut raw_sc = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
        ..egui::RawInput::default()
    };
    for (key, modifiers) in [
        (Key::J, Modifiers::NONE),
        (Key::K, Modifiers::NONE),
        (Key::L, Modifiers::NONE),
        (Key::Comma, Modifiers::SHIFT),
        (Key::Period, Modifiers::SHIFT),
    ] {
        raw_sc.events.push(Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        });
    }
    let mut cmds = Vec::new();
    run_frame(&ctx_sc, raw_sc, |ui| {
        cmds = shortcuts::collect_with_context(ui.ctx(), true, vid_sc);
    });
    assert!(cmds.contains(&catalog::VIDEO_SHUTTLE_REVERSE), "J should emit VIDEO_SHUTTLE_REVERSE");
    assert!(cmds.contains(&catalog::VIDEO_SHUTTLE_PAUSE), "K should emit VIDEO_SHUTTLE_PAUSE");
    assert!(cmds.contains(&catalog::VIDEO_SHUTTLE_FORWARD), "L should emit VIDEO_SHUTTLE_FORWARD");
    assert!(cmds.contains(&catalog::VIDEO_STEP_BACK), "`<` should emit VIDEO_STEP_BACK");
    assert!(cmds.contains(&catalog::VIDEO_STEP_FORWARD), "`>` should emit VIDEO_STEP_FORWARD");

    let ctx_vid = egui::Context::default();
    let mut st_vid = WindowUi {
        rendering_pane_focused: true,
        ..WindowUi::default()
    };
    let mut out_vid = Output::default();
    let mut raw_vid = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
        ..egui::RawInput::default()
    };
    for key in [Key::Comma, Key::Period] {
        raw_vid.events.push(Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
    }
    run_frame(&ctx_vid, raw_vid, |ui| {
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let _ = viewer_ui::viewer_area(ui, ui.max_rect(), &mut st_vid, &f, &mut out_vid);
        });
    });
    assert!(out_vid.actions.contains(&Action::VideoStepSecs(-5.0)), "bare `,` should emit VideoStepSecs(-5.0)");
    assert!(out_vid.actions.contains(&Action::VideoStepSecs(5.0)), "bare `.` should emit VideoStepSecs(5.0)");
}

#[test]
fn wave_b2_color_wheels_oklch_up_axis_color_editor_tabs_and_highlights_sign() {
    use mirume_develop::{ColorAdjustment, ColorBand, ColorEditorRange, HighDynamicRange, SkinTone};
    use mirume_ui::state::{ColorBalanceTab, ColorEditorTab};

    // 1. Math-standard +Y = UP polar mapping (`dy = center.y - pos.y`):
    //    - Top of wheel (smaller screen Y) => +90° (+b yellow-green in OKLab)
    //    - Bottom of wheel (larger screen Y) => 270° / -90° (-b blue in OKLab)
    //    - Right of wheel => 0° (+a red/magenta), Left of wheel => 180° (-a green/cyan)
    let center = Pos2::new(150.0, 150.0);
    let (r_top, deg_top) = inspector_tabs::polar_of(Pos2::new(150.0, 100.0), center);
    assert!((r_top - 50.0).abs() < 1e-4);
    assert!((deg_top - 90.0).abs() < 1e-3, "top of wheel must be +90° (+b), got {deg_top}");

    let (_, deg_bot) = inspector_tabs::polar_of(Pos2::new(150.0, 200.0), center);
    assert!((deg_bot - 270.0).abs() < 1e-3, "bottom of wheel must be 270° (-90°, -b), got {deg_bot}");

    let (_, deg_right) = inspector_tabs::polar_of(Pos2::new(200.0, 150.0), center);
    assert!(deg_right.abs() < 1e-3, "right of wheel must be 0° (+a), got {deg_right}");

    let (_, deg_left) = inspector_tabs::polar_of(Pos2::new(100.0, 150.0), center);
    assert!((deg_left - 180.0).abs() < 1e-3, "left of wheel must be 180° (-a), got {deg_left}");

    for angle in [0.0f32, 37.5, 90.0, 145.0, 180.0, 235.0, 270.0, 330.0] {
        let pt = inspector_tabs::polar_point(center, 64.0, angle);
        let (r_back, deg_back) = inspector_tabs::polar_of(pt, center);
        assert!((r_back - 64.0).abs() < 1e-3);
        assert!(
            inspector_tabs::polar_difference(deg_back, angle).abs() < 1e-2,
            "polar roundtrip mismatch for {angle}° -> {deg_back}°"
        );
    }

    // Perceptual OKLCh disc colors match OKLab axes (+90° = warm yellow-green, 270° = cool blue).
    let top_yellow = inspector_tabs::oklch_to_srgb(0.72, 0.14, 90.0);
    let bot_blue = inspector_tabs::oklch_to_srgb(0.72, 0.14, 270.0);
    assert!(
        top_yellow.r() > top_yellow.b() && top_yellow.g() > top_yellow.b(),
        "+90° OKLCh should be warm yellow (+b), got {top_yellow:?}"
    );
    assert!(
        bot_blue.b() > bot_blue.r(),
        "270° (-90°) OKLCh should be blue (-b), got {bot_blue:?}"
    );

    // 2. Highlights slider negation: positive recipe.hdr.highlights recovers/darkens highlights,
    //    displayed as negative (left) on UI slider; dragging right (+UI) brightens (-recipe).
    assert!((inspector_tabs::ui_highlights_from_recipe(42.0) - (-42.0)).abs() < 1e-4);
    assert!((inspector_tabs::ui_highlights_from_recipe(-25.0) - 25.0).abs() < 1e-4);
    assert!((inspector_tabs::recipe_highlights_from_ui(-65.0) - 65.0).abs() < 1e-6);
    assert!((inspector_tabs::recipe_highlights_from_ui(30.0) - (-30.0)).abs() < 1e-6);

    // 3. Render all 5 ColorBalanceTabs & all 3 ColorEditorTabs (plus monochrome sensor guard).
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let roots = vec![PathBuf::from("/photos")];
    let sidebar_data = SidebarData::default();
    let scope = SidebarScope::default();
    let filter = GridFilter::default();
    let tabs = vec![TabHeader { id: 1, title: "All".into(), kind: TabKind::Viewer, active: true, filtered: false }];
    let items = vec![sample_item(1, "DSCF0001.RAF", None, Some(4))];
    let thumbs = HashMap::new();
    let thumb_sizes = HashMap::new();

    let mut ce = ColorEditor::default();
    ce.set_band(ColorBand::Orange, ColorAdjustment { hue: 4.0, saturation: 12.0, lightness: -3.0 });
    ce.ranges.push(ColorEditorRange {
        id: "range-1".into(),
        hue: 215.0,
        width: 36.0,
        smoothness: 25.0,
        adjustment: ColorAdjustment { hue: -8.0, saturation: 15.0, lightness: 5.0 },
        is_enabled: true,
    });
    ce.skin_tone = Some(SkinTone {
        uniformity_hue: 35.0,
        uniformity_saturation: 25.0,
        uniformity_lightness: 15.0,
        ..SkinTone::default()
    });

    let recipe = EditRecipe {
        high_dynamic_range: Some(HighDynamicRange {
            highlights: 45.0,
            shadows: 25.0,
            whites: 10.0,
            blacks: -5.0,
        }),
        color_balance: Some(ColorBalance {
            master: ColorBalanceZone { hue: 40.0, amount: 10.0, lightness: 2.0, ..ColorBalanceZone::default() },
            shadows: ColorBalanceZone { hue: 235.0, amount: 18.0, lightness: -4.0, ..ColorBalanceZone::default() },
            midtones: ColorBalanceZone { hue: 55.0, amount: 12.0, lightness: 3.0, ..ColorBalanceZone::default() },
            highlights: ColorBalanceZone { hue: 78.0, amount: 15.0, lightness: 6.0, ..ColorBalanceZone::default() },
        }),
        color_editor: Some(ce),
        ..EditRecipe::default()
    };

    let ctx = egui::Context::default();
    let mut st = WindowUi {
        inspector: true,
        inspector_face: InspectorFace::Edit,
        edit_mode: EditMode::Advanced,
        advanced_tab: AdvancedEditTab::Color,
        ..WindowUi::default()
    };
    st.extra.as_shot_wb = Some((5150.0, -4.0));
    st.extra.is_raw_selected = true;

    for cb_tab in [
        ColorBalanceTab::Master,
        ColorBalanceTab::ThreeWay,
        ColorBalanceTab::Shadows,
        ColorBalanceTab::Midtones,
        ColorBalanceTab::Highlights,
    ] {
        for ce_tab in [ColorEditorTab::Basic, ColorEditorTab::Advanced, ColorEditorTab::SkinTone] {
            st.color_balance_tab = cb_tab;
            st.color_editor_tab = ce_tab;
            let f = make_frame(
                &tr,
                &palette,
                &roots,
                &sidebar_data,
                &scope,
                &filter,
                &tabs,
                &items,
                &items,
                None,
                &thumbs,
                &thumb_sizes,
                None,
                Some(&recipe),
                SurroundBg::Dark,
                CompareChoice::Off,
                None,
            );
            let mut out = Output::default();
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 960.0))),
                ..egui::RawInput::default()
            };
            run_frame(&ctx, raw, |ui| {
                inspector::show(ui, &mut st, &f, &mut out);
            });
        }
    }

    // Monochrome sensor guard renders cleanly without chromatic sections panicking.
    st.extra.is_monochrome_sensor = true;
    let f_mono = make_frame(
        &tr,
        &palette,
        &roots,
        &sidebar_data,
        &scope,
        &filter,
        &tabs,
        &items,
        &items,
        None,
        &thumbs,
        &thumb_sizes,
        None,
        Some(&recipe),
        SurroundBg::Dark,
        CompareChoice::Off,
        None,
    );
    let mut out_mono = Output::default();
    let raw_mono = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 960.0))),
        ..egui::RawInput::default()
    };
    run_frame(&ctx, raw_mono, |ui| {
        inspector::show(ui, &mut st, &f_mono, &mut out_mono);
    });
}

#[test]
fn three_way_color_balance_pyramid_symmetry_sizing_and_wheel_interactions() {
    use mirume_ui::state::ColorBalanceTab;

    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let roots = vec![PathBuf::from("/photos")];
    let sidebar_data = SidebarData::default();
    let scope = SidebarScope::default();
    let filter = GridFilter::default();
    let tabs = vec![TabHeader { id: 1, title: "All".into(), kind: TabKind::Viewer, active: true, filtered: false }];
    let items = vec![sample_item(1, "DSCF0001.RAF", None, Some(4))];
    let thumbs = HashMap::new();
    let thumb_sizes = HashMap::new();
    let recipe = EditRecipe::default();

    // 1. Verify symmetric 3-Way pyramid centering & responsive wheel sizing across 264..=400 pt widths.
    for (insp_w, min_expected_d) in [(264.0_f32, 96.0_f32), (292.0, 118.0), (400.0, 158.0)] {
        let ctx = egui::Context::default();
        let mut st = WindowUi {
            inspector: true,
            inspector_width: insp_w,
            inspector_face: InspectorFace::Edit,
            edit_mode: EditMode::Advanced,
            advanced_tab: AdvancedEditTab::Color,
            color_balance_tab: ColorBalanceTab::ThreeWay,
            ..WindowUi::default()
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
            &items,
            None,
            &thumbs,
            &thumb_sizes,
            None,
            Some(&recipe),
            SurroundBg::Dark,
            CompareChoice::Off,
            None,
        );
        for _ in 0..2 {
            let mut out = Output::default();
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 960.0))),
                ..egui::RawInput::default()
            };
            run_frame(&ctx, raw, |ui| {
                inspector::show(ui, &mut st, &f, &mut out);
            });
        }

        let mid = inspector_tabs::last_color_wheel_rect(&ctx, "cb-3w-midtones")
            .expect("Midtones wheel rect must be recorded");
        let sh = inspector_tabs::last_color_wheel_rect(&ctx, "cb-3w-shadows")
            .expect("Shadows wheel rect must be recorded");
        let hi = inspector_tabs::last_color_wheel_rect(&ctx, "cb-3w-highlights")
            .expect("Highlights wheel rect must be recorded");

        assert!(
            mid.width() >= min_expected_d,
            "at inspector_width={insp_w}, wheel diameter {:.1} must be >= {min_expected_d}",
            mid.width()
        );
        assert!((mid.width() - sh.width()).abs() < 0.5 && (sh.width() - hi.width()).abs() < 0.5);
        let pair_mid_x = 0.5 * (sh.center().x + hi.center().x);
        assert!(
            (mid.center().x - pair_mid_x).abs() < 1.0,
            "Midtones wheel center.x ({:.1}) must sit centered over Shadows..Highlights midpoint ({:.1}) at width {insp_w}",
            mid.center().x,
            pair_mid_x
        );
        assert!(mid.bottom() <= sh.top() + 0.5, "Midtones must sit above Shadows/Highlights");
        assert!((sh.top() - hi.top()).abs() < 0.5, "Shadows and Highlights must align horizontally");
        assert!(
            (hi.left() - sh.right() - 8.0).abs() < 1.0,
            "Shadows and Highlights must have an 8 pt horizontal gap, got {:.1}",
            hi.left() - sh.right()
        );
        assert!(hi.right() <= 1280.0 && sh.left() >= 1280.0 - insp_w);
    }

    // 2. Verify Puck drag, ⌥-fine trackball + mid-drag ⌥-release (zero snap!), and peripheral arc drags.
    let ctx = egui::Context::default();
    let mut zone = ColorBalanceZone::default();
    let d = 140.0_f32;

    // Initial layout pass to capture wheel rect.
    run_frame(
        &ctx,
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 300.0))),
            ..egui::RawInput::default()
        },
        |ui| {
            let _ = inspector_tabs::color_balance_wheel(ui, &palette, "test-cb-wheel", Some("Midtones"), &mut zone, d);
        },
    );
    let wr = inspector_tabs::last_color_wheel_rect(&ctx, "test-cb-wheel").unwrap();
    let c = wr.center();
    let disc = d * 0.5 * 0.67;
    let arc_r = d * 0.5 * 0.92;

    // Drag puck straight up (`+90°` warm yellow, 50% radius => amount ~50).
    let p_target = Pos2::new(c.x, c.y - disc * 0.5);
    let p_start = Pos2::new(c.x, c.y - disc * 0.25);
    run_frame(
        &ctx,
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 300.0))),
            events: vec![
                egui::Event::PointerMoved(p_start),
                egui::Event::PointerButton {
                    pos: p_start,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            ..egui::RawInput::default()
        },
        |ui| {
            let _ = inspector_tabs::color_balance_wheel(ui, &palette, "test-cb-wheel", Some("Midtones"), &mut zone, d);
        },
    );
    let mut committed = false;
    run_frame(
        &ctx,
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 300.0))),
            events: vec![egui::Event::PointerMoved(p_target)],
            ..egui::RawInput::default()
        },
        |ui| {
            let (_ch, cm) =
                inspector_tabs::color_balance_wheel(ui, &palette, "test-cb-wheel", Some("Midtones"), &mut zone, d);
            committed |= cm;
        },
    );
    // Now engage ⌥ (`alt`) mid-drag for a 10 px rightward nudge (0.1x fine gearing => tiny shift),
    // then release ⌥ mid-drag and move 1 px: must NOT snap violently to the drifted cursor!
    let p_fine = Pos2::new(p_target.x + 20.0, p_target.y);
    run_frame(
        &ctx,
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 300.0))),
            events: vec![egui::Event::PointerMoved(p_fine)],
            ..egui::RawInput::default()
        },
        |ui| {
            ui.ctx().input_mut(|i| i.modifiers.alt = true);
            let _ = inspector_tabs::color_balance_wheel(ui, &palette, "test-cb-wheel", Some("Midtones"), &mut zone, d);
        },
    );
    let amt_after_fine = zone.amount;
    let hue_after_fine = zone.hue;
    let p_after_alt_release = Pos2::new(p_fine.x + 0.5, p_fine.y);
    run_frame(
        &ctx,
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 300.0))),
            events: vec![
                egui::Event::PointerMoved(p_after_alt_release),
                egui::Event::PointerButton {
                    pos: p_after_alt_release,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            ..egui::RawInput::default()
        },
        |ui| {
            ui.ctx().input_mut(|i| i.modifiers.alt = false);
            let (_ch, cm) =
                inspector_tabs::color_balance_wheel(ui, &palette, "test-cb-wheel", Some("Midtones"), &mut zone, d);
            committed |= cm;
        },
    );
    assert!(committed, "releasing puck drag must emit commit");
    assert!(
        (zone.amount - amt_after_fine).abs() < 2.0 && (zone.hue - hue_after_fine).abs() < 3.0,
        "releasing ⌥ mid-drag must re-anchor smoothly without snapping ({amt_after_fine:.1}% -> {:.1}%)",
        zone.amount
    );
    assert!(zone.amount > 45.0 && zone.amount < 58.0, "expected ~50% amount, got {:.1}", zone.amount);

    // Drag Lightness right arc upward (+30° => +50 lightness) without disturbing Puck amount!
    let puck_amt_before_arc = zone.amount;
    let lit_start = inspector_tabs::polar_point(c, arc_r, 0.0);
    let lit_up = inspector_tabs::polar_point(c, arc_r * 0.90, 30.0); // slightly inward during drag!
    run_frame(
        &ctx,
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 300.0))),
            events: vec![
                egui::Event::PointerMoved(lit_start),
                egui::Event::PointerButton {
                    pos: lit_start,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            ..egui::RawInput::default()
        },
        |ui| {
            let _ = inspector_tabs::color_balance_wheel(ui, &palette, "test-cb-wheel", Some("Midtones"), &mut zone, d);
        },
    );
    run_frame(
        &ctx,
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 300.0))),
            events: vec![egui::Event::PointerMoved(lit_up)],
            ..egui::RawInput::default()
        },
        |ui| {
            let _ = inspector_tabs::color_balance_wheel(ui, &palette, "test-cb-wheel", Some("Midtones"), &mut zone, d);
        },
    );
    run_frame(
        &ctx,
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 300.0))),
            events: vec![egui::Event::PointerButton {
                pos: lit_up,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..egui::RawInput::default()
        },
        |ui| {
            let _ = inspector_tabs::color_balance_wheel(ui, &palette, "test-cb-wheel", Some("Midtones"), &mut zone, d);
        },
    );
    assert!(
        (zone.amount - puck_amt_before_arc).abs() < 1e-4,
        "dragging inward from Lightness arc handle must never hijack the color puck"
    );
    assert!(
        (zone.lightness - 50.0).abs() < 2.0,
        "30° upward on 60° half-span Lightness arc must yield ~+50 lightness, got {:.1}",
        zone.lightness
    );

    // Double-click inside the disc resets `amount` to 0 while preserving `hue`.
    let saved_hue = zone.hue;
    for click_i in 0..2 {
        let t = 2.0 + (click_i as f64) * 0.08;
        run_frame(
            &ctx,
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 300.0))),
                time: Some(t),
                events: vec![
                    egui::Event::PointerMoved(c),
                    egui::Event::PointerButton {
                        pos: c,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..egui::RawInput::default()
            },
            |ui| {
                let _ =
                    inspector_tabs::color_balance_wheel(ui, &palette, "test-cb-wheel", Some("Midtones"), &mut zone, d);
            },
        );
        run_frame(
            &ctx,
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 300.0))),
                time: Some(t + 0.02),
                events: vec![egui::Event::PointerButton {
                    pos: c,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..egui::RawInput::default()
            },
            |ui| {
                let _ =
                    inspector_tabs::color_balance_wheel(ui, &palette, "test-cb-wheel", Some("Midtones"), &mut zone, d);
            },
        );
    }
    assert!(zone.amount.abs() < 1e-5, "double-click on disc must reset amount to 0");
    assert!((zone.hue - saved_hue).abs() < 1e-5, "double-click reset must preserve hue direction");
    assert!((zone.lightness - 50.0).abs() < 2.0, "disc reset must leave Lightness arc untouched");
}

#[test]
fn wave_b2_crop_pixel_aspect_math_levels_editor_histogram_sqrt_and_multi_zones() {
    use mirume_ui::state::{
        BurnEdgesTab, DiagnosticsState, FilmLutNotesUi, LevelsChannelChoice, MaskPreviewMode, MultiExifSummaryUi,
        SnapshotEntry,
    };

    // 1. Crop `apply_aspect_preset_for_item` pixel-aspect-aware 1:1 on a 3:2 (6000×4000) photo:
    //    must produce `nw = 2/3, nh = 1.0` so `(nw * 6000) / (nh * 4000) == 1.0`!
    let item_3x2 = sample_item(10, "DSC00010.ARW", None, None); // 6000 x 4000, orientation 1
    let mut recipe = EditRecipe::default();
    inspector_tabs::apply_aspect_preset_for_item(&mut recipe, Some(1.0), Some(&item_3x2), None);
    let crop_sq = recipe
        .geometry
        .and_then(|g| g.crop)
        .expect("1:1 crop on 3:2 photo must set geometry.crop");
    assert!((crop_sq.width - (2.0 / 3.0)).abs() < 1e-6, "expected nw = 2/3, got {}", crop_sq.width);
    assert!((crop_sq.height - 1.0).abs() < 1e-6, "expected nh = 1.0, got {}", crop_sq.height);
    assert!((crop_sq.x - (1.0 / 6.0)).abs() < 1e-6, "expected centered x = 1/6, got {}", crop_sq.x);
    assert!(crop_sq.y.abs() < 1e-6, "expected centered y = 0.0, got {}", crop_sq.y);
    let visual_aspect = (crop_sq.width * 6000.0) / (crop_sq.height * 4000.0);
    assert!((visual_aspect - 1.0).abs() < 1e-6, "expected visual 1:1, got {visual_aspect}");

    // 16:9 crop on 3:2 (6000×4000) => full width `nw = 1.0`, `nh = (6000 * 9/16) / 4000 = 0.84375`.
    let mut recipe_16x9 = EditRecipe::default();
    inspector_tabs::apply_aspect_preset_for_item(&mut recipe_16x9, Some(16.0 / 9.0), Some(&item_3x2), None);
    let crop_16x9 = recipe_16x9.geometry.and_then(|g| g.crop).expect("16:9 crop must set crop");
    let vis_16x9 = (crop_16x9.width * 6000.0) / (crop_16x9.height * 4000.0);
    assert!((vis_16x9 - (16.0 / 9.0)).abs() < 1e-6);

    // Rotated EXIF orientation 6 (90° CW => oriented 4000×6000 portrait): 1:1 produces nw=1.0, nh=2/3.
    let mut item_portrait = item_3x2.clone();
    item_portrait.orientation = Some(6);
    let mut recipe_port = EditRecipe::default();
    inspector_tabs::apply_aspect_preset_for_item(&mut recipe_port, Some(1.0), Some(&item_portrait), None);
    let crop_port = recipe_port.geometry.and_then(|g| g.crop).expect("1:1 crop on portrait photo");
    assert!((crop_port.width - 1.0).abs() < 1e-6);
    assert!((crop_port.height - (2.0 / 3.0)).abs() < 1e-6);
    assert!(((crop_port.width * 4000.0) / (crop_port.height * 6000.0) - 1.0).abs() < 1e-6);

    // 2. Graphical LevelsEditor auto clip & Histogram interior sqrt peak (excluding bins 0 and 255).
    let mut hist = Histogram::default();
    hist.r[0] = 500_000; // massive shadow spike at bin 0
    hist.r[255] = 900_000; // massive highlight spike at bin 255
    hist.luma[128] = 400; // midtone peak = 400 => sqrt = 20.0
    for b in 25..=225 {
        hist.rgb_or_luma_check_fill(b);
    }
    trait HistFillExt {
        fn rgb_or_luma_check_fill(&mut self, bin: usize);
    }
    impl HistFillExt for Histogram {
        fn rgb_or_luma_check_fill(&mut self, bin: usize) {
            self.luma[bin] = self.luma[bin].max(100);
            self.g[bin] = 100;
            self.b[bin] = 100;
        }
    }
    let sqrt_peak = inspector::histogram_interior_sqrt_peak(&hist);
    assert!(
        (sqrt_peak - 20.0).abs() < 1e-3,
        "histogram sqrt peak must exclude extreme clipping bins 0 and 255 (expected 20.0, got {sqrt_peak})"
    );

    let mut auto_bins = [0u32; 256];
    auto_bins[20..=230].fill(100);
    let auto_ch = inspector_tabs::auto_levels_channel_from_bins(&auto_bins);
    assert!((auto_ch.input_black - (20.0 / 255.0)).abs() < 0.01);
    assert!((auto_ch.input_white - (230.0 / 255.0)).abs() < 0.01);

    // 3. Multi-zone Ansel Adams DiagnosticsState::toggle_zone (click & Shift-click range).
    let mut diag = DiagnosticsState::default();
    diag.toggle_zone(2, false);
    assert!(diag.is_zone_active(2));
    assert!(!diag.is_zone_active(4));
    // Shift-click zone 5 extends active range 2..=5.
    diag.toggle_zone(5, true);
    for z in 2..=5 {
        assert!(diag.is_zone_active(z), "zone {z} should be active in Shift-selected range 2..=5");
    }
    assert!(!diag.is_zone_active(1));
    assert!(!diag.is_zone_active(6));
    // Single-clicking zone 8 adds zone 8 while preserving 2..=5.
    diag.toggle_zone(8, false);
    assert!(diag.is_zone_active(8) && diag.is_zone_active(3));
    diag.clear_zones();
    assert_eq!(diag.effective_zones_mask(), 0);

    // 4. Render Tone (Graphical LevelsEditor), Looks (search/categories/pins/notes/Match-a-Look),
    //    Portrait (Find Faces + multi-face pills), Detail (BurnEdges All/PerEdge), Overview Peaking popover,
    //    Snapshots rename, and Multi-Selection (multi_tag_counts + multi_exif_summary).
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let roots = vec![PathBuf::from("/photos")];
    let sidebar_data = SidebarData {
        tags: vec![("unselected-leaked-library-tag".into(), 99)],
        ..SidebarData::default()
    };
    let scope = SidebarScope::default();
    let filter = GridFilter::default();
    let tabs = vec![TabHeader { id: 1, title: "All".into(), kind: TabKind::Viewer, active: true, filtered: false }];
    let items = vec![
        sample_item(1, "IMG_1.ARW", Some("red"), Some(0)),
        sample_item(2, "IMG_2.ARW", Some("blue"), Some(4)),
        sample_item(3, "IMG_3.ARW", None, Some(5)),
    ];
    let thumbs = HashMap::new();
    let thumb_sizes = HashMap::new();
    let hist_arc = Arc::new(hist);

    let mut edit_recipe = EditRecipe {
        luts: Some(vec![LutEntry::new("portra-400", "Kodak Portra 400")]),
        ..EditRecipe::default()
    };
    let mut retouch_layer = MaskLayer::new(
        "Heal 1",
        SwiftMask { components: vec![MaskComponent::new(MaskShape::Brush(Default::default()))], feather: 0.0 },
        EditRecipe::default(),
    );
    retouch_layer.retouch = Some(Retouch { mode: RetouchMode::Heal, offset: NormalizedPoint::new(0.05, 0.0) });
    edit_recipe.mask_layers = Some(vec![
        retouch_layer,
        MaskLayer::new(
            "AI Select 2",
            SwiftMask {
                components: vec![MaskComponent::new(MaskShape::Select(AiSelection {
                    include: vec![NormalizedPoint::new(0.5, 0.5)],
                    exclude: vec![NormalizedPoint::new(0.2, 0.2)],
                }))],
                feather: 5.0,
            },
            EditRecipe::default(),
        ),
    ]);

    let ctx = egui::Context::default();
    let mut st = WindowUi {
        inspector: true,
        inspector_face: InspectorFace::Edit,
        edit_mode: EditMode::Advanced,
        layers_open: true,
        snapshots_open: true,
        history_open: true,
        focus_peaking_popover_open: true,
        mask_preview_mode: MaskPreviewMode::Green,
        show_mask_overlay: true,
        active_layer_idx: Some(0),
        renaming_snapshot: Some(("snap-1".into(), "Golden Portrait".into())),
        ..WindowUi::default()
    };
    st.diagnostics.toggle_zone(3, false);
    st.diagnostics.toggle_zone(6, true);
    st.extra.pointer_rgb_zone = Some(([0.72, 0.64, 0.58], 7));
    st.extra.film_luts = vec![FilmLutUi {
        id: "portra-400".into(),
        name: "Kodak Portra 400".into(),
        category: "Color Negative".into(),
        path: PathBuf::from("/luts/portra400.cube"),
    }];
    st.extra.user_luts = vec![FilmLutUi {
        id: "user-cine".into(),
        name: "My Teal & Orange".into(),
        category: "Custom".into(),
        path: PathBuf::from("/luts/user_cine.cube"),
    }];
    st.extra.pinned_luts.insert("user-cine".into());
    st.extra.film_lut_notes.insert(
        "portra-400".into(),
        FilmLutNotesUi {
            stock_summary: "Warm natural skin tones with gentle highlight roll-off.".into(),
            push_pull_ev: "+1 EV adds subtle contrast and warmth.".into(),
            best_for: "Portraits, weddings, golden hour.".into(),
        },
    );
    st.extra.active_look_reference_name = Some("BladeRunner_Ref.jpg".into());
    st.extra.detected_face_count = 3;
    st.extra.has_faces = false;

    let snapshots = vec![SnapshotEntry { id: "snap-1".into(), name: "Warm Draft".into(), created_at: 1_730_000_000.0 }];
    let history = vec!["Original".to_owned(), "Exposure +0.5".to_owned()];

    for (tab, lvl_ch, burn_tab, active_layer) in [
        (AdvancedEditTab::Tone, LevelsChannelChoice::Rgb, BurnEdgesTab::All, None),
        (AdvancedEditTab::Tone, LevelsChannelChoice::Red, BurnEdgesTab::All, None),
        (AdvancedEditTab::Looks, LevelsChannelChoice::Green, BurnEdgesTab::All, Some(0)),
        (AdvancedEditTab::Portrait, LevelsChannelChoice::Blue, BurnEdgesTab::All, Some(1)),
        (AdvancedEditTab::Detail, LevelsChannelChoice::Rgb, BurnEdgesTab::All, None),
        (AdvancedEditTab::Detail, LevelsChannelChoice::Rgb, BurnEdgesTab::PerEdge, None),
        (AdvancedEditTab::CropOptics, LevelsChannelChoice::Rgb, BurnEdgesTab::All, None),
    ] {
        st.advanced_tab = tab;
        st.levels_channel = lvl_ch;
        st.burn_edges_tab = burn_tab;
        st.active_layer_idx = active_layer;
        if tab == AdvancedEditTab::Portrait && active_layer == Some(1) {
            st.extra.has_faces = true;
        }
        let mut f = make_frame(
            &tr,
            &palette,
            &roots,
            &sidebar_data,
            &scope,
            &filter,
            &tabs,
            &items,
            &items[..1],
            None,
            &thumbs,
            &thumb_sizes,
            Some(&hist_arc),
            Some(&edit_recipe),
            SurroundBg::Dark,
            CompareChoice::Off,
            None,
        );
        f.selected_snapshots = &snapshots;
        f.history_entries = &history;
        f.history_cursor = 1;
        let mut out = Output::default();
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 960.0))),
            ..egui::RawInput::default()
        };
        run_frame(&ctx, raw, |ui| {
            inspector::show(ui, &mut st, &f, &mut out);
        });
    }

    // Multi-selection Info inspector with `multi_tag_counts` & `multi_exif_summary`.
    st.inspector_face = InspectorFace::Info;
    st.extra.multi_tag_counts = vec![("editorial".into(), 3), ("golden-hour".into(), 2)];
    st.extra.multi_exif_summary = Some(MultiExifSummaryUi {
        focal_range: Some("23–56 mm".into()),
        aperture_range: Some("f/1.4–f/5.6".into()),
        shutter_range: Some("1/2000–1/125 s".into()),
        iso_range: Some("ISO 160–800".into()),
        cameras: vec!["Fujifilm X-T5".into(), "Leica Q3".into()],
        lenses: vec!["XF 35mm f/1.4 R".into()],
        date_range: Some("2025-10-12 – 2025-10-14".into()),
    });
    let f_multi = make_frame(
        &tr,
        &palette,
        &roots,
        &sidebar_data,
        &scope,
        &filter,
        &tabs,
        &items,
        &items,
        None,
        &thumbs,
        &thumb_sizes,
        None,
        Some(&edit_recipe),
        SurroundBg::Dark,
        CompareChoice::Off,
        None,
    );
    let mut out_multi = Output::default();
    let raw_multi = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 960.0))),
        ..egui::RawInput::default()
    };
    run_frame(&ctx, raw_multi, |ui| {
        inspector::show(ui, &mut st, &f_multi, &mut out_multi);
    });
}

#[test]
fn wave_b2_note_editor_flushes_unsaved_draft_on_photo_switch_without_data_loss() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let roots = vec![PathBuf::from("/photos")];
    let sidebar_data = SidebarData::default();
    let scope = SidebarScope::default();
    let filter = GridFilter::default();
    let tabs = vec![TabHeader { id: 1, title: "All".into(), kind: TabKind::Viewer, active: true, filtered: false }];
    let item1 = [sample_item(101, "PHOTO_101.ARW", None, Some(4))];
    let item2 = [sample_item(202, "PHOTO_202.ARW", None, Some(5))];
    let item3 = [sample_item(303, "PHOTO_303.ARW", None, Some(3))];
    let thumbs = HashMap::new();
    let thumb_sizes = HashMap::new();

    let ctx = egui::Context::default();
    let mut st = WindowUi {
        inspector: true,
        inspector_face: InspectorFace::Info,
        ..WindowUi::default()
    };

    // Frame 1: Select item 101 with initial note "Initial note 101".
    let mut f1 = make_frame(
        &tr,
        &palette,
        &roots,
        &sidebar_data,
        &scope,
        &filter,
        &tabs,
        &item1,
        &item1,
        None,
        &thumbs,
        &thumb_sizes,
        None,
        None,
        SurroundBg::Dark,
        CompareChoice::Off,
        None,
    );
    f1.selected_note = Some("Initial note 101");
    let mut out1 = Output::default();
    run_frame(
        &ctx,
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1024.0, 800.0))),
            ..Default::default()
        },
        |ui| inspector::show(ui, &mut st, &f1, &mut out1),
    );
    assert_eq!(st.notes_item_key, Some(101));
    assert_eq!(st.notes_draft, "Initial note 101");
    assert!(!out1.actions.iter().any(|a| matches!(a, Action::SaveNoteForItem { .. })));

    // User edits draft on item 101 (and previews Markdown), then immediately clicks item 202!
    let edited_markdown = "# Shoot Notes\n- **Key light** at 45°\n- Reflector camera left";
    st.notes_draft = edited_markdown.to_owned();
    st.notes_preview_markdown = true;

    let mut out_preview = Output::default();
    run_frame(
        &ctx,
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1024.0, 800.0))),
            ..Default::default()
        },
        |ui| inspector::show(ui, &mut st, &f1, &mut out_preview),
    );

    // Frame 3: Switch directly to item 202 (which has its own note "Second photo note").
    let mut f2 = make_frame(
        &tr,
        &palette,
        &roots,
        &sidebar_data,
        &scope,
        &filter,
        &tabs,
        &item2,
        &item2,
        None,
        &thumbs,
        &thumb_sizes,
        None,
        None,
        SurroundBg::Dark,
        CompareChoice::Off,
        None,
    );
    f2.selected_note = Some("Second photo note");
    let mut out2 = Output::default();
    run_frame(
        &ctx,
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1024.0, 800.0))),
            ..Default::default()
        },
        |ui| inspector::show(ui, &mut st, &f2, &mut out2),
    );

    // MUST have flushed item 101's unsaved draft BEFORE loading item 202's note!
    assert!(
        out2.actions.contains(&Action::SaveNoteForItem {
            item_key: 101,
            text: edited_markdown.to_owned(),
        }),
        "expected Action::SaveNoteForItem for item 101 before overwriting draft; got {:?}",
        out2.actions
    );
    assert_eq!(st.notes_item_key, Some(202));
    assert_eq!(st.notes_draft, "Second photo note");

    // Frame 4: Switch from untouched item 202 to item 303 => NO spurious SaveNoteForItem!
    let mut f3 = make_frame(
        &tr,
        &palette,
        &roots,
        &sidebar_data,
        &scope,
        &filter,
        &tabs,
        &item3,
        &item3,
        None,
        &thumbs,
        &thumb_sizes,
        None,
        None,
        SurroundBg::Dark,
        CompareChoice::Off,
        None,
    );
    f3.selected_note = None;
    let mut out3 = Output::default();
    run_frame(
        &ctx,
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1024.0, 800.0))),
            ..Default::default()
        },
        |ui| inspector::show(ui, &mut st, &f3, &mut out3),
    );
    assert!(
        !out3.actions.iter().any(|a| matches!(a, Action::SaveNoteForItem { .. })),
        "untouched note on item 202 must not emit SaveNoteForItem on switch; got {:?}",
        out3.actions
    );
    assert_eq!(st.notes_item_key, Some(303));
    assert_eq!(st.notes_draft, "");
}
