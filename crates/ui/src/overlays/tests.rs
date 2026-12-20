use std::collections::HashMap;
use std::path::PathBuf;

use egui::{Event, PointerButton};
use mirume_core::MediaKind;
use mirume_develop::{
    EditRecipe, LinearGradient, MaskComponent, MaskLayer, MaskShape, RadialFalloff, RadialGradient, SwiftMask,
};
use mirume_session::Item as SessionItem;

use super::*;
use crate::i18n::{Language, Tr};
use crate::state::{
    AiMaskRequestKind, CompareChoice, GridFilter, MagnifierKind, Settings, SidebarData, SidebarScope, SurroundBg,
};
use crate::theme::{Palette, SystemLook};

fn sample_item(pixel_size: Option<(u32, u32)>, orientation: Option<u16>) -> SessionItem {
    SessionItem {
        key: 1,
        root_key: 1,
        path: PathBuf::from("/photos/portrait.RAF"),
        rel_path: "portrait.RAF".into(),
        kind: MediaKind::Raw,
        size: 24_000_000,
        modified: None,
        modified_secs: None,
        pixel_size,
        orientation,
        rating: Some(4),
        is_rejected: false,
        label: None,
        camera_make: None,
        camera_model: None,
        has_edit: false,
        has_note: false,
        is_binned: false,
        duration_seconds: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn make_frame<'a>(
    tr: &'a Tr,
    palette: &'a Palette,
    sidebar_data: &'a SidebarData,
    scope: &'a SidebarScope,
    filter: &'a GridFilter,
    items: &'a [SessionItem],
    thumbs: &'a HashMap<i64, egui::TextureId>,
    thumb_sizes: &'a HashMap<i64, [u32; 2]>,
    recipe: Option<&'a EditRecipe>,
    zoom_pct: Option<u32>,
) -> Frame<'a> {
    Frame {
        tr,
        palette,
        roots: &[],
        sidebar_data,
        scope,
        filter,
        tabs: &[],
        items,
        total_items: items.len(),
        selected_index: items.first().map(|_| 0),
        selected_count: items.len(),
        selected_total_bytes: 0,
        selected_items: items,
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
        viewer_zoom_pct: zoom_pct,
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
        app_version: "0.0.0",
        settings: Settings::default(),
    }
}

#[test]
fn active_image_rect_prefers_viewer_rect_and_fits_pillarbox_with_crop_inset() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let sd = SidebarData::default();
    let sc = SidebarScope::default();
    let flt = GridFilter::default();
    let thumbs = HashMap::new();
    let sizes = HashMap::new();

    // 2:3 portrait (4000x6000) inside a 1200x900 landscape viewport -> pillarboxed 600x900 centered at x=300..900.
    let items = [sample_item(Some((4000, 6000)), Some(1))];
    let f = make_frame(&tr, &palette, &sd, &sc, &flt, &items, &thumbs, &sizes, None, None);
    let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 900.0));
    let mut st = WindowUi::default();

    let fitted = active_image_rect(viewport, &st, &f);
    assert!((fitted.width() - 600.0).abs() < 0.5);
    assert!((fitted.height() - 900.0).abs() < 0.5);
    assert!((fitted.min.x - 300.0).abs() < 0.5);
    assert_eq!(norm_to_screen(NormalizedPoint::new(0.0, 0.5), fitted), Pos2::new(300.0, 450.0));
    assert_eq!(screen_to_norm(Pos2::new(100.0, 450.0), fitted), NormalizedPoint::new(0.0, 0.5));

    // Crop tool at Fit applies 16 pt inset so corner handles never clip against window edges.
    st.overlay_tool = OverlayTool::Crop;
    let crop_fitted = active_image_rect(viewport, &st, &f);
    assert!((crop_fitted.min.y - 16.0).abs() < 0.5);
    assert!((crop_fitted.max.y - 884.0).abs() < 0.5);

    // Explicit `viewer_image_rect` (zoomed/panned) takes strict precedence.
    let zoomed = Rect::from_min_size(Pos2::new(-240.0, -180.0), Vec2::new(1800.0, 2700.0));
    st.extra.viewer_image_rect = Some(zoomed);
    assert_eq!(active_image_rect(viewport, &st, &f), zoomed);
}

#[test]
fn skin_tone_eyedropper_emits_pick_skin_tone_in_image_space_and_exits_tool() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let sd = SidebarData::default();
    let sc = SidebarScope::default();
    let flt = GridFilter::default();
    let thumbs = HashMap::new();
    let sizes = HashMap::new();
    let items = [sample_item(Some((4000, 6000)), Some(1))];
    let f = make_frame(&tr, &palette, &sd, &sc, &flt, &items, &thumbs, &sizes, None, None);

    let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 900.0));
    // Fitted portrait sits at x=300..900, y=0..900. Clicking (450, 225) is (0.25, 0.25) in photo space!
    let click_pos = Pos2::new(450.0, 225.0);
    let ctx = egui::Context::default();
    let mut st = WindowUi {
        overlay_tool: OverlayTool::EyedropperSkinTone,
        ..WindowUi::default()
    };

    // Warm-up layout pass so egui registers the eyedropper widget hit rect, then press + release.
    let mut warm = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(viewport),
            time: Some(0.05),
            ..egui::RawInput::default()
        },
        |ui| {
            let mut o = Output::default();
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = show_canvas_overlays(ui, viewport, &mut st, &f, &mut o);
            });
        },
    );
    warm.textures_delta.clear();

    // Press + release primary button at `click_pos`.
    for (t, pressed) in [(0.1, true), (0.12, false)] {
        let mut raw = egui::RawInput {
            screen_rect: Some(viewport),
            time: Some(t),
            ..egui::RawInput::default()
        };
        raw.events.push(Event::PointerMoved(click_pos));
        raw.events.push(Event::PointerButton {
            pos: click_pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        let mut out = Output::default();
        let mut full = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = show_canvas_overlays(ui, viewport, &mut st, &f, &mut out);
            });
        });
        full.textures_delta.clear();
        if !pressed {
            assert_eq!(st.overlay_tool, OverlayTool::None);
            let picked = out.actions.iter().find_map(|a| match a {
                Action::PickSkinToneAt(pt) => Some(*pt),
                _ => None,
            });
            let pt = picked.expect("expected PickSkinToneAt");
            assert!((pt.x - 0.25).abs() < 1e-3 && (pt.y - 0.25).abs() < 1e-3, "got {pt:?}");
            assert!(out.actions.contains(&Action::SetOverlayTool(OverlayTool::None)));
        }
    }
}

#[test]
fn crop_exit_emits_set_crop_editing_false_and_brush_alt_inverts_erase_and_scrolls_radius() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let sd = SidebarData::default();
    let sc = SidebarScope::default();
    let flt = GridFilter::default();
    let thumbs = HashMap::new();
    let sizes = HashMap::new();
    let items = [sample_item(Some((6000, 4000)), Some(1))];
    let f = make_frame(&tr, &palette, &sd, &sc, &flt, &items, &thumbs, &sizes, None, None);
    let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0));

    // 1. Pressing Enter in Crop overlay commits & emits SetCropEditing(false).
    let ctx = egui::Context::default();
    let mut st = WindowUi {
        overlay_tool: OverlayTool::Crop,
        crop_aspect_preset: Some((1, 1)),
        ..WindowUi::default()
    };
    let mut raw = egui::RawInput {
        screen_rect: Some(viewport),
        ..egui::RawInput::default()
    };
    raw.events.push(Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    let mut out = Output::default();
    let mut full = ctx.run_ui(raw, |ui| {
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let _ = show_canvas_overlays(ui, viewport, &mut st, &f, &mut out);
        });
    });
    full.textures_delta.clear();
    assert_eq!(st.overlay_tool, OverlayTool::None);
    assert!(out.actions.contains(&Action::SetCropEditing(false)));

    // 2. Brush with Option/Alt held temporarily inverts `erase` and Option+scroll adjusts radius.
    let mut st_b = WindowUi {
        overlay_tool: OverlayTool::MaskBrush,
        brush_erase: false,
        brush_radius_norm: 0.05,
        ..WindowUi::default()
    };
    let alt_mod = Modifiers { alt: true, ..Modifiers::NONE };
    let center = Pos2::new(600.0, 400.0);
    // Warm-up layout pass so egui registers the brush canvas hit rect before pointer press.
    let mut warm_b = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(viewport),
            time: Some(0.15),
            ..egui::RawInput::default()
        },
        |ui| {
            let mut o = Output::default();
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = show_canvas_overlays(ui, viewport, &mut st_b, &f, &mut o);
            });
        },
    );
    warm_b.textures_delta.clear();

    for (t, pressed, scroll_y) in [(0.2, true, 15.0_f32), (0.22, false, 0.0)] {
        let mut raw_b = egui::RawInput {
            screen_rect: Some(viewport),
            time: Some(t),
            ..egui::RawInput::default()
        };
        raw_b.events.push(Event::PointerMoved(center));
        if scroll_y != 0.0 {
            raw_b.events.push(Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: Vec2::new(0.0, scroll_y),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: alt_mod,
            });
        }
        raw_b.events.push(Event::PointerButton {
            pos: center,
            button: PointerButton::Primary,
            pressed,
            modifiers: alt_mod,
        });
        let mut out_b = Output::default();
        let mut full_b = ctx.run_ui(raw_b, |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let _ = show_canvas_overlays(ui, viewport, &mut st_b, &f, &mut out_b);
            });
        });
        full_b.textures_delta.clear();
        if !pressed {
            assert!(st_b.brush_radius_norm > 0.05, "Option+scroll should enlarge brush radius");
            assert!(!st_b.brush_erase, "persistent brush_erase flag must stay false");
            let dab_erase = out_b.actions.iter().find_map(|a| match a {
                Action::BrushDab { erase, .. } => Some(*erase),
                _ => None,
            });
            assert_eq!(dab_erase, Some(true), "Option-click brush dab must temporarily invert erase to true");
        }
    }

    // 3. Mask preview colors match Red, Green, BlackAndWhite (in unmultiplied sRGBA).
    let (bg_r, col_r) = mask_preview_colors(MaskPreviewMode::Red, 100.0);
    let [rr, rg, _, _] = col_r.to_srgba_unmultiplied();
    assert!(bg_r.is_none() && rr > 200 && rg < 80);
    let (bg_g, col_g) = mask_preview_colors(MaskPreviewMode::Green, 100.0);
    let [gr, gg, _, _] = col_g.to_srgba_unmultiplied();
    assert!(bg_g.is_none() && gg > 180 && gr < 80);
    let (bg_bw, col_bw) = mask_preview_colors(MaskPreviewMode::BlackAndWhite, 100.0);
    let [wr, wg, wb, _] = col_bw.to_srgba_unmultiplied();
    assert!(bg_bw.is_some() && wr == 255 && wg == 255 && wb == 255);
}

#[test]
fn ai_select_exclude_and_retouch_click_and_gpu_magnifiers_and_gradient_nudge() {
    let tr = Tr::new(Language::English);
    let palette = Palette::new(SystemLook { dark: true, accent: None });
    let sd = SidebarData::default();
    let sc = SidebarScope::default();
    let flt = GridFilter::default();
    let thumbs = HashMap::new();
    let sizes = HashMap::new();
    let items = [sample_item(Some((1000, 1000)), Some(1))];
    let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 1000.0));

    let run_pass = |ctx: &egui::Context,
                    raw: egui::RawInput,
                    st: &mut WindowUi,
                    f: &Frame<'_>|
     -> (bool, Output) {
        let mut out = Output::default();
        let mut consumed = false;
        let mut full = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                consumed = show_canvas_overlays(ui, viewport, st, f, &mut out);
            });
        });
        full.textures_delta.clear();
        (consumed, out)
    };

    // 1. AI Select with `st.ai_select_exclude = true` adds a negative pin on plain left-click.
    {
        let ctx = egui::Context::default();
        let f = make_frame(&tr, &palette, &sd, &sc, &flt, &items, &thumbs, &sizes, None, None);
        let mut st = WindowUi {
            overlay_tool: OverlayTool::MaskAiSelect,
            ai_select_exclude: true,
            brush_erase: false,
            ..WindowUi::default()
        };
        let click_pos = Pos2::new(400.0, 300.0);
        let _ = run_pass(
            &ctx,
            egui::RawInput { screen_rect: Some(viewport), time: Some(0.05), ..Default::default() },
            &mut st,
            &f,
        );
        let mut last_out = Output::default();
        for (t, pressed) in [(0.1, true), (0.12, false)] {
            let mut raw = egui::RawInput { screen_rect: Some(viewport), time: Some(t), ..Default::default() };
            raw.events.push(Event::PointerMoved(click_pos));
            raw.events.push(Event::PointerButton {
                pos: click_pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
            (_, last_out) = run_pass(&ctx, raw, &mut st, &f);
        }
        assert!(!st.brush_erase);
        let neg_count = last_out.actions.iter().find_map(|a| match a {
            Action::RequestAiMask { kind: AiMaskRequestKind::Select { positive, negative }, .. } => {
                Some((positive.len(), negative.len()))
            }
            _ => None,
        });
        assert_eq!(neg_count, Some((0, 1)), "left-click in ai_select_exclude mode must emit negative pin");
    }

    // 2. Retouch `Heal` emits EnsureRetouchLayer when no retouch layer exists & single-click emits BrushDab(finished=true).
    {
        let ctx = egui::Context::default();
        let f = make_frame(&tr, &palette, &sd, &sc, &flt, &items, &thumbs, &sizes, None, None);
        let mut st = WindowUi {
            overlay_tool: OverlayTool::Heal,
            ..WindowUi::default()
        };
        let click_pos = Pos2::new(300.0, 300.0);
        let (_, warm_out) = run_pass(
            &ctx,
            egui::RawInput { screen_rect: Some(viewport), time: Some(0.05), ..Default::default() },
            &mut st,
            &f,
        );
        // Passive hover does NOT pollute an untouched photo; clicking emits EnsureRetouchLayer + BrushDab(finished=true).
        assert!(
            !warm_out.actions.contains(&Action::EnsureRetouchLayer { is_clone: false }),
            "passive Heal entry must not pollute edit history before a click"
        );
        let mut click_out = Output::default();
        for (t, pressed) in [(0.1, true), (0.12, false)] {
            let mut raw = egui::RawInput { screen_rect: Some(viewport), time: Some(t), ..Default::default() };
            raw.events.push(Event::PointerMoved(click_pos));
            raw.events.push(Event::PointerButton {
                pos: click_pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
            (_, click_out) = run_pass(&ctx, raw, &mut st, &f);
        }
        assert!(
            click_out.actions.contains(&Action::EnsureRetouchLayer { is_clone: false }),
            "clicking in Heal must ensure a retouch layer"
        );
        assert!(
            click_out.actions.iter().any(|a| matches!(a, Action::BrushDab { finished: true, .. })),
            "single-click spot heal must emit BrushDab with finished=true"
        );
    }

    // 3. Eyedropper hover populates live 6× GPU magnifier; Keystone drag populates 4× magnifier & Enter commits+exits.
    {
        let ctx = egui::Context::default();
        let f = make_frame(&tr, &palette, &sd, &sc, &flt, &items, &thumbs, &sizes, None, None);
        let mut st = WindowUi {
            overlay_tool: OverlayTool::EyedropperWb,
            ..WindowUi::default()
        };
        st.extra.pointer_rgb_zone = Some(([0.5, 0.55, 0.6], 5));
        let hover_pos = Pos2::new(500.0, 500.0);
        let mut raw = egui::RawInput { screen_rect: Some(viewport), time: Some(0.1), ..Default::default() };
        raw.events.push(Event::PointerMoved(hover_pos));
        let (_, out) = run_pass(&ctx, raw, &mut st, &f);
        let mag = out.gpu_magnifier.expect("expected live GPU magnifier for eyedropper hover");
        assert_eq!(mag.kind, MagnifierKind::Eyedropper);
        assert!((mag.zoom - 6.0).abs() < 1e-3);

        // Keystone corner drag emits live 4× GPU magnifier.
        st.overlay_tool = OverlayTool::Keystone;
        let _ = run_pass(
            &ctx,
            egui::RawInput { screen_rect: Some(viewport), time: Some(0.15), ..Default::default() },
            &mut st,
            &f,
        );
        let tl_start = Pos2::new(220.0, 160.0);
        let tl_drag = Pos2::new(240.0, 175.0);
        let mut ks_mag = None;
        for (t, pos, btn) in [(0.16, tl_start, Some(true)), (0.18, tl_drag, None), (0.20, tl_drag, Some(false))] {
            let mut raw_d = egui::RawInput { screen_rect: Some(viewport), time: Some(t), ..Default::default() };
            raw_d.events.push(Event::PointerMoved(pos));
            if let Some(pressed) = btn {
                raw_d.events.push(Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                });
            }
            let (_, out_d) = run_pass(&ctx, raw_d, &mut st, &f);
            if out_d.gpu_magnifier.is_some() {
                ks_mag = out_d.gpu_magnifier;
            }
        }
        let ks_mag = ks_mag.expect("expected live 4x GPU magnifier while dragging keystone corner");
        assert_eq!(ks_mag.kind, MagnifierKind::KeystoneCorner);
        assert!((ks_mag.zoom - 4.0).abs() < 1e-3);

        // Keystone Return applies & exits to OverlayTool::None.
        let mut raw_k = egui::RawInput { screen_rect: Some(viewport), time: Some(0.25), ..Default::default() };
        raw_k.events.push(Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        let (_, out_k) = run_pass(&ctx, raw_k, &mut st, &f);
        assert_eq!(st.overlay_tool, OverlayTool::None);
        assert!(out_k.actions.iter().any(|a| matches!(a, Action::DevelopCommit(_))));
    }

    // 4. Arrow-key nudge on Linear mask shifts gradient by 10 px with Shift and emits DevelopCommit.
    {
        let ctx = egui::Context::default();
        let recipe = EditRecipe {
            mask_layers: Some(vec![MaskLayer::new(
                "Linear 1",
                SwiftMask {
                    components: vec![MaskComponent::new(MaskShape::Linear(LinearGradient {
                        start: NormalizedPoint::new(0.5, 0.2),
                        end: NormalizedPoint::new(0.5, 0.7),
                        tone: 0.0,
                        color: 0.0,
                    }))],
                    feather: 0.0,
                },
                EditRecipe::default(),
            )]),
            ..EditRecipe::default()
        };
        let f = make_frame(&tr, &palette, &sd, &sc, &flt, &items, &thumbs, &sizes, Some(&recipe), None);
        let mut st = WindowUi {
            overlay_tool: OverlayTool::MaskLinear,
            active_layer_idx: Some(0),
            ..WindowUi::default()
        };
        let mut raw = egui::RawInput { screen_rect: Some(viewport), time: Some(0.1), ..Default::default() };
        raw.events.push(Event::Key {
            key: Key::ArrowRight,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::SHIFT,
        });
        let (_, out) = run_pass(&ctx, raw, &mut st, &f);
        let nudged_x = out.actions.iter().find_map(|a| match a {
            Action::DevelopCommit(r) => r.mask_layers.as_ref().and_then(|ls| match &ls[0].mask.components[0].shape {
                MaskShape::Linear(g) => Some(g.start.x),
                _ => None,
            }),
            _ => None,
        });
        assert!(
            nudged_x.is_some_and(|x| (x - 0.51).abs() < 1e-4),
            "expected 10px/1000px = +0.01 nudge, got {nudged_x:?}"
        );
    }

    // 5. MaskLinear when active layer is a Brush layer allows dragging to create a new Linear layer.
    {
        let ctx = egui::Context::default();
        let recipe = EditRecipe {
            mask_layers: Some(vec![MaskLayer::new(
                "Brush 1",
                SwiftMask {
                    components: vec![MaskComponent::new(MaskShape::Brush(Default::default()))],
                    feather: 0.0,
                },
                EditRecipe::default(),
            )]),
            ..EditRecipe::default()
        };
        let f = make_frame(&tr, &palette, &sd, &sc, &flt, &items, &thumbs, &sizes, Some(&recipe), None);
        let mut st = WindowUi {
            overlay_tool: OverlayTool::MaskLinear,
            active_layer_idx: Some(0),
            ..WindowUi::default()
        };
        let (consumed, _) = run_pass(
            &ctx,
            egui::RawInput { screen_rect: Some(viewport), time: Some(0.05), ..Default::default() },
            &mut st,
            &f,
        );
        assert!(consumed);
        let p0 = Pos2::new(300.0, 200.0);
        let p1 = Pos2::new(300.0, 600.0);
        let mut committed_layers = 0usize;
        for (t, pos, btn) in [(0.1, p0, Some(true)), (0.15, p1, None), (0.2, p1, Some(false))] {
            let mut raw = egui::RawInput { screen_rect: Some(viewport), time: Some(t), ..Default::default() };
            raw.events.push(Event::PointerMoved(pos));
            if let Some(pressed) = btn {
                raw.events.push(Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                });
            }
            let (c, o) = run_pass(&ctx, raw, &mut st, &f);
            assert!(c);
            for a in &o.actions {
                if let Action::DevelopCommit(r) = a {
                    committed_layers = r.effective_mask_layers().len();
                }
            }
        }
        assert_eq!(committed_layers, 2, "dragging MaskLinear over Brush layer must create new Linear layer");
    }
}

#[test]
fn swift_gradient_handle_zones_rotation_and_anchored_resize() {
    // Linear zone classification matches Swift GradientHandles.linearZone
    let s = Pos2::new(200.0, 100.0);
    let e = Pos2::new(200.0, 300.0);
    assert_eq!(linear_zone(Pos2::new(350.0, 102.0), s, e, 10.0), LinearZone::Start);
    assert_eq!(linear_zone(Pos2::new(50.0, 298.0), s, e, 10.0), LinearZone::End);
    assert_eq!(linear_zone(Pos2::new(260.0, 200.0), s, e, 10.0), LinearZone::Inside);
    assert_eq!(linear_zone(Pos2::new(200.0, 50.0), s, e, 10.0), LinearZone::Outside);

    // Linear slide preserves axis & enforces >= 4 pt length
    let slid = linear_slid(Pos2::new(200.0, 350.0), e, s);
    assert!((slid.x - 200.0).abs() < 1e-4 && (slid.y - 296.0).abs() < 1e-4);

    // Linear rotation with Shift snaps to 15° increments
    let (ns, ne) = linear_rotated(s, e, 0.0, 0.22, true);
    let ang_deg = (ne.y - ns.y).atan2(ne.x - ns.x).to_degrees();
    assert!((ang_deg / 15.0 - (ang_deg / 15.0).round()).abs() < 1e-3);

    // Radial zones: Center -> Inside -> Outline -> Feather -> Outside
    assert_eq!(radial_zone_from_local(2.0, 1.0, 100.0, 80.0, 50.0, 1.0, 10.0), RadialZone::Center);
    assert_eq!(radial_zone_from_local(40.0, 0.0, 100.0, 80.0, 50.0, 1.0, 10.0), RadialZone::Inside);
    assert_eq!(radial_zone_from_local(102.0, 0.0, 100.0, 80.0, 50.0, 1.0, 10.0), RadialZone::Outline);
    assert_eq!(radial_zone_from_local(130.0, 0.0, 100.0, 80.0, 50.0, 1.0, 10.0), RadialZone::Feather);
    assert_eq!(radial_zone_from_local(180.0, 0.0, 100.0, 80.0, 50.0, 1.0, 10.0), RadialZone::Outside);

    // Radial anchored resize holds opposite edge fixed by shifting center
    let orig = RadialGradient {
        center: NormalizedPoint::new(0.5, 0.5),
        radius_x: 0.2,
        radius_y: 0.1,
        angle: 0.0,
        feather: 50.0,
        falloff: RadialFalloff::Plain,
        tone: 0.0,
        color: 0.0,
    };
    let resized = radial_resized(&orig, 240.0, 0.0, (1.0, 0.0), false, true, (1000.0, 1000.0));
    assert!(resized.radius_x > orig.radius_x);
    assert!((resized.radius_y - orig.radius_y).abs() < 1e-6);
    assert!(resized.center.x > orig.center.x, "anchored resize on +x must shift center right");
}
