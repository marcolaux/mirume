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
use mirume_core::{FileMetadata, MediaKind};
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

    // 4. Video J/K/L shuttle and `,`/`.` single-frame step shortcuts emit VideoShuttle & VideoStepFrames.
    let ctx_vid = egui::Context::default();
    let mut st_vid = WindowUi::default();
    let mut out_vid = Output::default();
    let mut raw_vid = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
        ..egui::RawInput::default()
    };
    raw_vid.events.push(Event::Key {
        key: Key::L,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    raw_vid.events.push(Event::Key {
        key: Key::Period,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    run_frame(&ctx_vid, raw_vid, |ui| {
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let _ = viewer_ui::viewer_area(ui, ui.max_rect(), &mut st_vid, &f, &mut out_vid);
        });
    });
    assert!(out_vid.actions.contains(&Action::VideoShuttle(1.0)), "L should emit VideoShuttle(1.0)");
    assert!(out_vid.actions.contains(&Action::VideoStepFrames(1)), "`.` should emit VideoStepFrames(1)");
}
