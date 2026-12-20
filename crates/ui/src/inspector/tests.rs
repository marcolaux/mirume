use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use egui::epaint::{Mesh, PathShape, Vertex};
use egui::{Color32, CornerRadius, FontFamily, FontId, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind, Ui, Vec2};
use mirume_core::{FileMetadata, MediaKind};
use mirume_develop::params::bake_curve_lut;
use mirume_develop::{
    BlackAndWhite, Clarity, CurvePoint, Dehaze, EditRecipe, Exposure, Grain, HighDynamicRange, Histogram, Layer,
    LayerAdjustments, Levels, Mask, ToneCurve, Vignette, WhiteBalance,
};
use mirume_session::Item as SessionItem;

use super::history_footer::{pinned_footer_height, show_pinned_history_footer};
use super::info::{
    format_camera, format_dimensions_mp, format_epoch_secs, format_exposure_summary, format_orientation,
    format_shutter, format_video_info, matching_tag_suggestions, parent_folder_name,
};
use super::overview::{navigator_fitted_rect, show_inspector_header};
use super::*;
use crate::i18n::{Language, Tr};
use crate::state::{
    AlbumEntry, CompareChoice, CopyEntry, CurveChannel, EditTab, GridFilter, Settings, SidebarData, SidebarScope,
    SnapshotEntry, StyleEntry, SurroundBg,
};
use crate::theme::{Palette, SystemLook, semibold};

#[allow(dead_code)]
struct MultiSelectionStats {
    raw_count: usize,
    photo_count: usize,
    video_count: usize,
    sidecar_count: usize,
    rated_count: usize,
    min_stars: Option<u8>,
    max_stars: Option<u8>,
    uniform_stars: Option<u8>,
    rejected_count: usize,
    all_binned: bool,
    any_binned: bool,
    uniform_label: Option<Option<String>>,
    present_labels: BTreeSet<String>,
    cameras: Vec<String>,
    folders: Vec<String>,
}

fn summarize_multi_selection(items: &[SessionItem], fallback_item: Option<&SessionItem>) -> MultiSelectionStats {
    let slice: &[SessionItem] = if !items.is_empty() {
        items
    } else if let Some(it) = fallback_item {
        std::slice::from_ref(it)
    } else {
        &[]
    };

    let mut raw_count = 0usize;
    let mut photo_count = 0usize;
    let mut video_count = 0usize;
    let mut sidecar_count = 0usize;

    let mut rated_count = 0usize;
    let mut min_stars: Option<u8> = None;
    let mut max_stars: Option<u8> = None;
    let mut first_rating: Option<u8> = None;
    let mut all_same_rating = !slice.is_empty();

    let mut rejected_count = 0usize;
    let mut binned_count = 0usize;

    let mut first_label: Option<Option<String>> = None;
    let mut all_same_label = !slice.is_empty();
    let mut present_labels = BTreeSet::new();

    let mut cameras = Vec::new();
    let mut camera_seen = BTreeSet::new();
    let mut folders = Vec::new();
    let mut folder_seen = BTreeSet::new();

    for (idx, it) in slice.iter().enumerate() {
        match it.kind {
            MediaKind::Raw => raw_count += 1,
            MediaKind::Image => photo_count += 1,
            MediaKind::Video => video_count += 1,
            MediaKind::Sidecar => sidecar_count += 1,
        }

        let stars = it.rating.unwrap_or(0);
        if stars > 0 {
            rated_count += 1;
            min_stars = Some(min_stars.map_or(stars, |m| m.min(stars)));
            max_stars = Some(max_stars.map_or(stars, |m| m.max(stars)));
        }
        if idx == 0 {
            first_rating = Some(stars);
        } else if first_rating != Some(stars) {
            all_same_rating = false;
        }

        if it.is_rejected {
            rejected_count += 1;
        }
        if it.is_binned {
            binned_count += 1;
        }

        let norm_lbl = it.label.as_deref().map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty());
        if let Some(ref l) = norm_lbl {
            present_labels.insert(l.clone());
        }
        if idx == 0 {
            first_label = Some(norm_lbl);
        } else if first_label.as_ref() != Some(&norm_lbl) {
            all_same_label = false;
        }

        if let Some(cam) = format_camera(it.camera_make.as_deref(), it.camera_model.as_deref()) {
            let key = cam.to_ascii_lowercase();
            if camera_seen.insert(key) {
                cameras.push(cam);
            }
        }

        if let Some(folder) = parent_folder_name(&it.path) {
            let key = folder.to_ascii_lowercase();
            if folder_seen.insert(key) {
                folders.push(folder);
            }
        }
    }

    let uniform_stars = if all_same_rating { first_rating } else { None };
    let uniform_label = if all_same_label { first_label } else { None };

    MultiSelectionStats {
        raw_count,
        photo_count,
        video_count,
        sidecar_count,
        rated_count,
        min_stars,
        max_stars,
        uniform_stars,
        rejected_count,
        all_binned: !slice.is_empty() && binned_count == slice.len(),
        any_binned: binned_count > 0,
        uniform_label,
        present_labels,
        cameras,
        folders,
    }
}

// ---- Interactive Tone Curve Editor (ZERO Layout Jump!) ---------------------------

fn curve_channel_color(ch: CurveChannel) -> Color32 {
    match ch {
        CurveChannel::Rgb => Color32::from_rgb(0xf2, 0xf2, 0xf6),
        CurveChannel::Luma => Color32::from_rgb(0xd8, 0xd8, 0xe0),
        CurveChannel::Red => Color32::from_rgb(0xff, 0x5c, 0x52),
        CurveChannel::Green => Color32::from_rgb(0x4c, 0xd9, 0x7b),
        CurveChannel::Blue => Color32::from_rgb(0x52, 0xa2, 0xff),
    }
}

fn ensure_valid_curve_points(points: &mut Vec<CurvePoint>) {
    if points.len() < 2 {
        *points = ToneCurve::default().points;
        return;
    }
    for pt in points.iter_mut() {
        pt.x = pt.x.clamp(0.0, 1.0);
        pt.y = pt.y.clamp(0.0, 1.0);
    }
    points.sort_by(|a, b| a.x.total_cmp(&b.x));
    points.dedup_by(|b, a| (b.x - a.x).abs() < 1e-4);
    if points.len() < 2 {
        *points = ToneCurve::default().points;
    }
}

fn show_tone_curve_editor(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
) {
    // Channel selector strip (RGB | R | G | B)
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let channels = [
            (CurveChannel::Rgb, "RGB"),
            (CurveChannel::Red, "R"),
            (CurveChannel::Green, "G"),
            (CurveChannel::Blue, "B"),
        ];
        for (ch, lbl) in channels {
            let active = st.curve_channel == ch;
            let tint = curve_channel_color(ch);
            if curve_channel_button(ui, p, lbl, tint, active).clicked() {
                st.curve_channel = ch;
            }
        }
    });

    ui.add_space(6.0);

    // Interactive graph canvas (responsive height; readout painted overlaid inside -> ZERO layout jump!)
    let w = ui.available_width().max(180.0);
    let h = (w * 0.72).clamp(135.0, 168.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click_and_drag());

    let plot = rect.shrink(6.0);
    let curve_id = ui.make_persistent_id("inspector-tone-curve-canvas");
    let drag_key = curve_id.with("drag_idx");
    let mut drag_idx: Option<usize> = ui.ctx().data(|d| d.get_temp(drag_key));

    let mut points = recipe
        .curves
        .as_ref()
        .map_or_else(|| ToneCurve::default().points, |c| c.points.clone());
    ensure_valid_curve_points(&mut points);

    let to_screen = |pt: CurvePoint| -> Pos2 {
        Pos2::new(
            plot.left() + (pt.x as f32) * plot.width(),
            plot.bottom() - (pt.y as f32) * plot.height(),
        )
    };
    let from_screen = |pos: Pos2| -> (f64, f64) {
        let ux = f64::from(((pos.x - plot.left()) / plot.width().max(1.0)).clamp(0.0, 1.0));
        let uy = f64::from(((plot.bottom() - pos.y) / plot.height().max(1.0)).clamp(0.0, 1.0));
        (ux, uy)
    };

    let hit_radius = 11.0;
    let find_nearest = |pts: &[CurvePoint], pos: Pos2| -> Option<usize> {
        pts.iter()
            .enumerate()
            .filter_map(|(i, &pt)| {
                let dist = to_screen(pt).distance(pos);
                (dist <= hit_radius).then_some((i, dist))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    };

    let mut modified = false;
    let mut committed = false;

    // Double-click deletes an interior control point, or resets an outer endpoint back to its corner.
    if resp.double_clicked()
        && let Some(pos) = resp.interact_pointer_pos()
        && let Some(idx) = find_nearest(&points, pos)
    {
        let last = points.len() - 1;
        if idx == 0 {
            points[0] = CurvePoint { x: 0.0, y: 0.0 };
        } else if idx == last {
            points[last] = CurvePoint { x: 1.0, y: 1.0 };
        } else {
            points.remove(idx);
        }
        drag_idx = None;
        modified = true;
        committed = true;
    } else if resp.drag_started()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        if let Some(idx) = find_nearest(&points, pos) {
            drag_idx = Some(idx);
        } else {
            let (ux, uy) = from_screen(pos);
            let ux = ux.clamp(0.0, 1.0);
            if !points.iter().any(|pt| (pt.x - ux).abs() < 0.015) {
                let insert_at = points.partition_point(|pt| pt.x < ux);
                points.insert(insert_at, CurvePoint { x: ux, y: uy });
                drag_idx = Some(insert_at);
                modified = true;
            }
        }
    } else if resp.dragged()
        && let Some(idx) = drag_idx
        && idx < points.len()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let (ux, uy) = from_screen(pos);
        let last = points.len() - 1;
        if idx == 0 {
            // Allow dragging the black point both horizontally (crush blacks) and vertically (lift blacks).
            let max_x = (points[1].x - 0.02).clamp(0.0, 0.98);
            points[idx].x = ux.clamp(0.0, max_x);
            points[idx].y = uy;
        } else if idx == last {
            // Allow dragging the white point both horizontally (boost/clip whites) and vertically (dim whites).
            let min_x = (points[last - 1].x + 0.02).clamp(0.02, 1.0);
            points[idx].x = ux.clamp(min_x, 1.0);
            points[idx].y = uy;
        } else {
            let min_x = (points[idx - 1].x + 0.02).min(0.98);
            let max_x = (points[idx + 1].x - 0.02).max(min_x);
            points[idx].x = ux.clamp(min_x, max_x);
            points[idx].y = uy;
        }
        modified = true;
    } else if resp.clicked()
        && !resp.double_clicked()
        && let Some(pos) = resp.interact_pointer_pos()
        && find_nearest(&points, pos).is_none()
    {
        let (ux, uy) = from_screen(pos);
        let ux = ux.clamp(0.0, 1.0);
        if !points.iter().any(|pt| (pt.x - ux).abs() < 0.015) {
            let insert_at = points.partition_point(|pt| pt.x < ux);
            points.insert(insert_at, CurvePoint { x: ux, y: uy });
            modified = true;
            committed = true;
        }
    }

    if resp.drag_stopped() {
        if drag_idx.is_some() {
            committed = true;
        }
        drag_idx = None;
    }

    ui.ctx().data_mut(|d| {
        if let Some(i) = drag_idx {
            d.insert_temp(drag_key, i);
        } else {
            d.remove_temp::<usize>(drag_key);
        }
    });

    if modified {
        let curve = ToneCurve { points: points.clone() };
        if curve.is_identity() {
            recipe.curves = None;
        } else {
            recipe.curves = Some(curve);
        }
        delta.preview = true;
        if !committed {
            delta.wb_dragging = true;
        }
    }
    if committed {
        delta.commit = true;
    }

    // ── Paint Curve Graph (with overlaid top-left readout -> 0 px height change!) ─
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let radius = CornerRadius::same(6);
        let bg = if p.dark { Color32::from_rgb(0x13, 0x13, 0x15) } else { Color32::from_rgb(0x1c, 0x1c, 0x1f) };
        painter.rect_filled(rect, radius, bg);

        // Faint luma histogram backdrop (matching Swift CurveEditor)
        if let Some(hist) = f.histogram {
            let peak = hist.luma.iter().copied().max().unwrap_or(0) as f32;
            if peak > 0.0 {
                let mut mesh = Mesh::default();
                let uv = egui::epaint::WHITE_UV;
                let fill = Color32::from_white_alpha(20);
                for (i, &v) in hist.luma.iter().enumerate() {
                    let t = i as f32 / 255.0;
                    let x = plot.left() + t * plot.width();
                    let norm = ((v as f32) / peak).sqrt().clamp(0.0, 1.0);
                    let y = plot.bottom() - norm * plot.height() * 0.92;
                    mesh.vertices.push(Vertex { pos: Pos2::new(x, y), uv, color: fill });
                    mesh.vertices.push(Vertex { pos: Pos2::new(x, plot.bottom()), uv, color: fill });
                }
                for i in 0..255u32 {
                    let a = i * 2;
                    mesh.indices.extend_from_slice(&[a, a + 1, a + 2, a + 1, a + 3, a + 2]);
                }
                painter.add(Shape::mesh(mesh));
            }
        }

        // Subtle 4×4 grid lines
        let grid_stroke = Stroke::new(1.0, Color32::from_white_alpha(18));
        for step in [0.25f32, 0.50, 0.75] {
            let gx = plot.left() + plot.width() * step;
            let gy = plot.top() + plot.height() * step;
            painter.line_segment([Pos2::new(gx, plot.top()), Pos2::new(gx, plot.bottom())], grid_stroke);
            painter.line_segment([Pos2::new(plot.left(), gy), Pos2::new(plot.right(), gy)], grid_stroke);
        }

        // Diagonal identity reference line (dashed)
        let diag_stroke = Stroke::new(1.0, Color32::from_white_alpha(44));
        painter.extend(Shape::dashed_line(
            &[Pos2::new(plot.left(), plot.bottom()), Pos2::new(plot.right(), plot.top())],
            diag_stroke,
            4.0,
            4.0,
        ));

        // Exact Fritsch-Carlson monotone cubic curve preview via bake_curve_lut
        let lut = bake_curve_lut(&points);
        let curve_color = curve_channel_color(st.curve_channel);
        let mut poly = Vec::with_capacity(65);
        for step in 0..=64 {
            let idx = (step * 255) / 64;
            let x = plot.left() + (idx as f32 / 255.0) * plot.width();
            let y = plot.bottom() - lut[idx].clamp(0.0, 1.0) * plot.height();
            poly.push(Pos2::new(x, y));
        }
        painter.add(Shape::Path(PathShape::line(poly, Stroke::new(1.65, curve_color))));

        // Control points
        let hover_idx = resp.hover_pos().and_then(|pos| find_nearest(&points, pos));
        for (i, &pt) in points.iter().enumerate() {
            let center = to_screen(pt);
            let active = drag_idx == Some(i) || hover_idx == Some(i);
            let r = if active { 5.2 } else { 4.2 };
            let fill = if drag_idx == Some(i) { p.accent } else { curve_color };
            painter.circle_filled(center, r, fill);
            painter.circle_stroke(center, r, Stroke::new(1.2, Color32::from_black_alpha(195)));
        }

        // Overlaid (in, out) 0–255 readout inside top-left corner of the curve canvas (ZERO layout jump!)
        if let Some(active_pt) = drag_idx.or(hover_idx).and_then(|i| points.get(i)) {
            let in_v = (active_pt.x * 255.0).round().clamp(0.0, 255.0) as u8;
            let out_v = (active_pt.y * 255.0).round().clamp(0.0, 255.0) as u8;
            let txt = format!("{in_v}, {out_v}");
            let text_col = Color32::from_rgb(0xf2, 0xf2, 0xf6);
            let galley = painter.layout_no_wrap(txt, FontId::new(10.0, FontFamily::Monospace), text_col);
            let badge_pos = rect.left_top() + Vec2::new(6.0, 5.0);
            let badge_rect = Rect::from_min_size(badge_pos, Vec2::new(galley.size().x + 8.0, galley.size().y + 3.0));
            painter.rect_filled(badge_rect, CornerRadius::same(3), Color32::from_black_alpha(162));
            painter.galley(
                Pos2::new(badge_rect.left() + 4.0, badge_rect.center().y - galley.size().y * 0.5),
                galley,
                text_col,
            );
        }

        painter.rect_stroke(rect, radius, Stroke::new(1.0, p.pill_stroke), StrokeKind::Inside);
    }
}

fn curve_channel_button(ui: &mut Ui, p: &Palette, label: &str, tint: Color32, active: bool) -> Response {
    let font = FontId::new(11.0, if active { semibold() } else { FontFamily::Proportional });
    let fg = if active { tint } else { p.secondary };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, fg);
    let w = (galley.size().x + 14.0).max(28.0);
    let h = 20.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    if ui.is_rect_visible(rect) {
        let radius = CornerRadius::same(5);
        let bg = if active {
            opaque_tint(p, tint, if p.dark { 0.22 } else { 0.16 })
        } else if resp.hovered() {
            p.hover
        } else {
            p.surface_elevated
        };
        let stroke = if active {
            Stroke::new(1.0, opaque_tint(p, tint, 0.55))
        } else {
            Stroke::new(1.0, p.hairline)
        };
        ui.painter().rect_filled(rect, radius, bg);
        ui.painter().rect_stroke(rect, radius, stroke, StrokeKind::Inside);
        ui.painter().galley(
            Pos2::new(rect.center().x - galley.size().x * 0.5, rect.center().y - galley.size().y * 0.5),
            galley,
            fg,
        );
    }
    resp
}


pub(super) fn sample_item() -> SessionItem {
    SessionItem {
        key: 42,
        root_key: 1,
        path: PathBuf::from("/Photos/2026/IMG_0042.ARW"),
        rel_path: "2026/IMG_0042.ARW".into(),
        kind: MediaKind::Raw,
        size: 48_500_000,
        modified: Some(UNIX_EPOCH + Duration::from_secs(1_765_548_000)),
        modified_secs: Some(1_765_548_000.0),
        pixel_size: Some((7008, 4672)),
        orientation: Some(1),
        rating: Some(4),
        is_rejected: false,
        label: Some("blue".into()),
        camera_make: Some("Sony".into()),
        camera_model: Some("ILCE-7M4".into()),
        has_edit: true,
        has_note: true,
        is_binned: false,
        duration_seconds: None,
    }
}

pub(super) fn sample_second_item() -> SessionItem {
    SessionItem {
        key: 43,
        root_key: 1,
        path: PathBuf::from("/Photos/2026/IMG_0043.JPG"),
        rel_path: "2026/IMG_0043.JPG".into(),
        kind: MediaKind::Image,
        size: 6_200_000,
        modified: Some(UNIX_EPOCH + Duration::from_secs(1_765_548_100)),
        modified_secs: Some(1_765_548_100.0),
        pixel_size: Some((1200, 800)),
        orientation: Some(6),
        rating: Some(2),
        is_rejected: true,
        label: Some("red".into()),
        camera_make: Some("Fujifilm".into()),
        camera_model: Some("X-T5".into()),
        has_edit: false,
        has_note: false,
        is_binned: false,
        duration_seconds: None,
    }
}

pub(super) fn sample_exif() -> FileMetadata {
    FileMetadata {
        capture_date: Some(1_765_548_000.0),
        capture_date_source: Some(2),
        utc_offset_seconds: Some(3600),
        camera_make: Some("Sony".into()),
        camera_model: Some("ILCE-7M4".into()),
        lens_model: Some("FE 35mm F1.4 GM".into()),
        pixel_width: Some(7008),
        pixel_height: Some(4672),
        orientation: Some(1),
        iso: Some(100),
        exposure_time_seconds: Some(1.0 / 250.0),
        f_number: Some(2.8),
        focal_length_mm: Some(35.0),
        duration_seconds: Some(92.0),
        codec_four_cc: Some("hvc1".into()),
    }
}

pub(super) fn sample_recipe() -> EditRecipe {
    EditRecipe {
        white_balance: Some(WhiteBalance { temperature: Some(5800.0), tint: Some(6.0) }),
        exposure: Some(Exposure { exposure: 0.35, contrast: 12.0, brightness: 4.0, saturation: 8.0 }),
        high_dynamic_range: Some(HighDynamicRange {
            highlights: -20.0,
            shadows: 30.0,
            whites: 10.0,
            blacks: -5.0,
        }),
        clarity: Some(Clarity { amount: 15.0, structure: 10.0, compress: 5.0, ..Default::default() }),
        levels: Some(Levels { input_black: 0.02, input_white: 0.98, midtone: 1.05, ..Default::default() }),
        curves: Some(ToneCurve {
            points: vec![
                CurvePoint { x: 0.0, y: 0.0 },
                CurvePoint { x: 0.25, y: 0.20 },
                CurvePoint { x: 0.75, y: 0.82 },
                CurvePoint { x: 1.0, y: 1.0 },
            ],
        }),
        black_and_white: Some(BlackAndWhite {
            enabled: false,
            red: 10.0,
            tone_hue: 42.0,
            tone_strength: 15.0,
            ..Default::default()
        }),
        dehaze: Some(Dehaze { amount: 8.0 }),
        vignette: Some(Vignette { amount: -18.0, midpoint: 45.0, feather: 55.0 }),
        grain: Some(Grain { amount: 12.0, size: 30.0, seed: 7 }),
        layers: Some(vec![
            Layer {
                id: "m-1".into(),
                name: "Sky Grad".into(),
                enabled: true,
                opacity: 0.85,
                mask: Mask::LinearGradient { start: [0.5, 0.0], end: [0.5, 0.5], invert: false },
                adjustments: LayerAdjustments { exposure: -0.75, contrast: 8.0, ..Default::default() },
            },
            Layer {
                id: "m-2".into(),
                name: "Subject Radial".into(),
                enabled: true,
                opacity: 0.9,
                mask: Mask::RadialGradient {
                    center: [0.5, 0.5],
                    radius: [0.3, 0.4],
                    feather: 0.45,
                    invert: false,
                },
                adjustments: LayerAdjustments { exposure: 0.4, warmth: 12.0, ..Default::default() },
            },
            Layer {
                id: "m-3".into(),
                name: "Highlights Luma".into(),
                enabled: true,
                opacity: 0.75,
                mask: Mask::LuminanceRange { low: 0.6, high: 1.0, feather: 0.15, invert: false },
                adjustments: LayerAdjustments { exposure: -0.5, ..Default::default() },
            },
        ]),
        ..Default::default()
    }
}

#[test]
fn exif_dimensions_and_multi_stats_formatting() {
    let exif = sample_exif();
    assert_eq!(format_camera(Some("Sony"), Some("ILCE-7M4")).as_deref(), Some("Sony ILCE-7M4"));
    assert_eq!(format_camera(Some("Canon"), Some("Canon EOS R5")).as_deref(), Some("Canon EOS R5"));
    assert_eq!(
        format_exposure_summary(&exif).as_deref(),
        Some("35 mm · f/2.8 · 1/250 s · ISO 100")
    );
    assert_eq!(format_dimensions_mp(1200, 800), "1200 × 800 (1.0 MP)");
    assert_eq!(format_orientation(1), None);
    assert_eq!(format_orientation(6), Some("90° CW"));
    assert_eq!(format_shutter(2.0).as_deref(), Some("2 s"));
    assert_eq!(format_shutter(1.5).as_deref(), Some("1.5 s"));
    assert_eq!(format_epoch_secs(1_765_548_000.0, Some(0)), "2025-12-12 14:00");
    assert_eq!(format_video_info(Some(92.0), Some("hvc1")).as_deref(), Some("1:32 · hvc1"));

    let items = [sample_item(), sample_second_item()];
    let stats = summarize_multi_selection(&items, None);
    assert_eq!(stats.raw_count, 1);
    assert_eq!(stats.photo_count, 1);
    assert_eq!(stats.min_stars, Some(2));
    assert_eq!(stats.max_stars, Some(4));
    assert_eq!(stats.uniform_stars, None);
    assert_eq!(stats.rejected_count, 1);
    assert_eq!(stats.uniform_label, None);
    assert!(stats.present_labels.contains("blue"));
    assert!(stats.present_labels.contains("red"));
    assert_eq!(stats.cameras, vec!["Sony ILCE-7M4", "Fujifilm X-T5"]);

    let all_tags = vec![
        ("portrait".to_owned(), 5),
        ("portugal".to_owned(), 2),
        ("tokyo".to_owned(), 3),
    ];
    let existing = vec!["portrait".to_owned()];
    assert_eq!(matching_tag_suggestions("por", &all_tags, &existing), vec!["portugal"]);
}

#[test]
fn renders_info_single_multi_and_edit_easy_advanced_without_panicking() {
    let tr = Tr::new(Language::English);
    let p = Palette::new(SystemLook { dark: true, accent: None });
    let ctx = egui::Context::default();
    crate::theme::apply(&ctx, &p);

    let item = sample_item();
    let multi_items = vec![sample_item(), sample_second_item()];
    let exif = sample_exif();
    let recipe = sample_recipe();
    let mut hist = Histogram::default();
    hist.luma[128] = 200;
    let hist = Arc::new(hist);

    let sidebar_data = SidebarData {
        all_count: 10,
        albums: vec![AlbumEntry { key: 7, name: "Selects".into(), parent_key: None, count: 3 }],
        tags: vec![("portrait".into(), 4), ("portugal".into(), 2), ("tokyo".into(), 3)],
        ..Default::default()
    };
    let scope = SidebarScope::AllMedia;
    let filter = GridFilter::default();
    let tags = vec!["portrait".to_owned(), "tokyo".to_owned()];
    let snapshots = vec![SnapshotEntry {
        id: "snap-1".into(),
        name: "Warm Look".into(),
        created_at: 1_765_548_000.0,
    }];
    let copies = vec![CopyEntry { id: "copy-1".into(), number: 1, has_edit: true }];
    let styles = vec![StyleEntry { id: "sty-1".into(), name: "Portra".into(), kind: "User".into() }];
    let history_entries = vec![
        "Original".to_owned(),
        "Exposure +0.35".to_owned(),
        "Tone Curve".to_owned(),
    ];
    let filmstrip_thumbs = HashMap::new();
    let settings = Settings::default();

    let base_frame = Frame {
        tr: &tr,
        palette: &p,
        roots: &[],
        sidebar_data: &sidebar_data,
        scope: &scope,
        filter: &filter,
        tabs: &[],
        items: &[],
        total_items: 10,
        selected_index: Some(0),
        selected_count: 1,
        selected_total_bytes: 54_700_000,
        selected_items: &multi_items[..1],
        selected_item: Some(&item),
        selected_exif: Some(&exif),
        selected_note: Some("Golden hour test shot"),
        selected_tags: &tags,
        selected_snapshots: &snapshots,
        selected_copies: &copies,
        active_copy_id: Some("copy-1"),
        styles: &styles,
        has_copied_recipe: true,
        history_entries: &history_entries,
        history_cursor: 1,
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
        filmstrip_thumbs: &filmstrip_thumbs,
        filmstrip_thumb_sizes: &HashMap::new(),
        viewer_zoom_pct: Some(100),
        viewer_visible_rect: [0.0, 0.0, 1.0, 1.0],
        compare: CompareChoice::Off,
        surround_bg: SurroundBg::Dark,
        histogram: Some(&hist),
        video_playing: None,
        video_time: None,
        video_muted: false,
        video_volume: 1.0,
        log_label: Some("S-Log3"),
        recipe: Some(&recipe),
        can_undo_edit: true,
        can_redo_edit: true,
        full_screen: false,
        mac: true,
        leading_inset: 78.0,
        surface: "Rgba16Float",
        headroom: Some(2.0),
        fps: Some(120.0),
        cache_bytes: 0,
        team_status: None,
        updates_available: false,
        app_version: "0.4.0",
        settings,
    };

    let run_frame = |st: &mut WindowUi, frame: &Frame<'_>| -> Output {
        let mut out = Output::default();
        let mut full = ctx.run_ui(egui::RawInput::default(), |ui| {
            show(ui, st, frame, &mut out);
        });
        full.textures_delta.clear();
        out
    };

    let mut st = WindowUi { inspector: true, inspector_width: 312.0, ..Default::default() };

    // 1. Info face — single selection with note & tag autocomplete
    st.inspector_face = InspectorFace::Info;
    st.new_tag_text = "por".into();
    let _ = run_frame(&mut st, &base_frame);
    assert_eq!(st.notes_item_key, Some(42));
    assert_eq!(st.notes_draft, "Golden hour test shot");
    assert!(st.notes_expanded);
    assert!((INSPECTOR_MIN_W..=INSPECTOR_MAX_W).contains(&st.inspector_width));

    // 1b. Single selection with empty note (collapsed "+ Add Note" button)
    let f_empty_note = Frame { selected_note: None, ..base_frame };
    st.notes_item_key = None;
    let _ = run_frame(&mut st, &f_empty_note);
    assert!(!st.notes_expanded);

    // 2. Info face — multi selection
    let f_multi = Frame { selected_count: 2, selected_items: &multi_items, ..base_frame };
    let _ = run_frame(&mut st, &f_multi);

    // 3. Info face — empty selection
    let f_none = Frame {
        selected_index: None,
        selected_count: 0,
        selected_items: &[],
        selected_item: None,
        selected_exif: None,
        recipe: None,
        ..base_frame
    };
    let _ = run_frame(&mut st, &f_none);

    // 4. Edit face — placeholder when no selection/recipe
    st.inspector_face = InspectorFace::Edit;
    let _ = run_frame(&mut st, &f_none);

    // 5. Edit face — Easy mode with multi-selection Sync bar, zoomed Navigator, and all overview fold states
    st.edit_mode = EditMode::Easy;
    let f_zoomed = Frame {
        selected_count: 2,
        selected_items: &multi_items,
        viewer_zoom_pct: Some(200),
        viewer_visible_rect: [0.25, 0.20, 0.50, 0.50],
        ..base_frame
    };
    for (hist_open, nav_open) in [(true, true), (true, false), (false, true), (false, false)] {
        st.histogram_open = hist_open;
        st.navigator_open = nav_open;
        let _ = run_frame(&mut st, &f_zoomed);
    }
    st.histogram_open = true;
    st.navigator_open = true;

    // 5b. Pinned Snapshots & History expanded (populated and empty)
    st.snapshots_open = true;
    st.history_open = true;
    let _ = run_frame(&mut st, &f_zoomed);
    let f_empty_hist = Frame { selected_snapshots: &[], history_entries: &[], history_cursor: 0, ..base_frame };
    let _ = run_frame(&mut st, &f_empty_hist);

    // 6. Edit face — Advanced mode with Pinned Layers & Masks expanded, inline rename, all 5 tabs & 3 mask types
    st.edit_mode = EditMode::Advanced;
    st.layers_open = true;
    st.show_mask_overlay = true;
    for layer_idx in 0..3 {
        st.active_layer_idx = Some(layer_idx);
        for tab in [EditTab::Adjust, EditTab::Color, EditTab::Detail, EditTab::Effects, EditTab::Monochrome] {
            st.edit_tab = tab;
            let _ = run_frame(&mut st, &base_frame);
        }
    }
    // Inline layer rename active
    st.renaming_layer_idx = Some(0);
    st.layer_rename_draft = "Sky Top".into();
    let _ = run_frame(&mut st, &base_frame);
    st.renaming_layer_idx = None;

    // Image Layer global editing across all 5 tabs & all 4 curve channels
    st.active_layer_idx = None;
    for tab in [EditTab::Adjust, EditTab::Color, EditTab::Detail, EditTab::Effects, EditTab::Monochrome] {
        st.edit_tab = tab;
        let _ = run_frame(&mut st, &base_frame);
    }
    for ch in [CurveChannel::Rgb, CurveChannel::Red, CurveChannel::Green, CurveChannel::Blue] {
        st.curve_channel = ch;
        st.edit_tab = EditTab::Adjust;
        let _ = run_frame(&mut st, &base_frame);
    }

    // 7. Light palette + German locale
    let tr_de = Tr::new(Language::German);
    let p_light = Palette::new(SystemLook { dark: false, accent: Some([0x00, 0x7a, 0xff]) });
    let f_de = Frame { tr: &tr_de, palette: &p_light, ..base_frame };
    let _ = run_frame(&mut st, &f_de);
}

#[test]
fn navigator_fitted_rect_honors_exif_rotation_and_pinned_footer_heights_are_stable() {
    let box_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(120.0, 90.0));
    let landscape = sample_item(); // 7008 x 4672, orientation 1
    let r_land = navigator_fitted_rect(box_rect, &landscape, None);
    assert!(r_land.width() > r_land.height());

    let rotated = sample_second_item(); // 1200 x 800, orientation 6 (90° CW -> portrait 800 x 1200)
    let r_rot = navigator_fitted_rect(box_rect, &rotated, None);
    assert!(r_rot.height() > r_rot.width());

    // Decoded portrait thumbnail overrides missing/landscape pixel_size (e.g. DNG without EXIF PixelX/Y)
    let r_thumb = navigator_fitted_rect(box_rect, &landscape, Some([341, 512]));
    assert!(r_thumb.height() > r_thumb.width());

    let mut st = WindowUi::default();
    let h_closed = pinned_footer_height(&st, false, 0, 0, PINNED_LIST_H);
    st.snapshots_open = true;
    let h_snap = pinned_footer_height(&st, false, 0, 0, PINNED_LIST_H);
    assert!(h_snap > h_closed);
    st.history_open = true;
    let h_both = pinned_footer_height(&st, false, 0, 0, PINNED_LIST_H);
    assert!(h_both > h_snap);
    let h_creating = pinned_footer_height(&st, true, 0, 0, PINNED_LIST_H);
    assert!(h_creating > h_both);

    // Lists are content-sized: one row minimum, capped at 112 pt.
    assert_eq!(pinned_list_height(0, PINNED_LIST_H), PINNED_LIST_MIN_H);
    assert_eq!(pinned_list_height(1, PINNED_LIST_H), PINNED_LIST_MIN_H);
    assert!(pinned_list_height(3, PINNED_LIST_H) > PINNED_LIST_MIN_H);
    assert_eq!(pinned_list_height(500, PINNED_LIST_H), PINNED_LIST_H);
    assert_eq!(pinned_list_height(500, 60.0), 60.0);
    // A short panel shrinks the lists so the tool scroll area keeps its height.
    let tall = pinned_list_cap(&st, false, 50, 50, 2000.0);
    let short = pinned_list_cap(&st, false, 50, 50, 420.0);
    assert_eq!(tall, PINNED_LIST_H);
    assert!(short < tall && short >= PINNED_LIST_MIN_H);

    // Verify actual rendered height never exceeds pinned_footer_height (no clipped History row!)
    let tr = Tr::new(Language::English);
    let p = Palette::new(SystemLook { dark: true, accent: None });
    let ctx = egui::Context::default();
    crate::theme::apply(&ctx, &p);
    let sidebar_data = SidebarData::default();
    let scope = SidebarScope::AllMedia;
    let filter = GridFilter::default();
    let filmstrip_thumbs = HashMap::new();
    let settings = Settings::default();
    let hist = Arc::new(Histogram::default());
    let item = sample_item();
    let recipe = sample_recipe();
    let history_entries = vec!["Original".to_owned(), "Exposure".to_owned()];
    let frame = Frame {
        tr: &tr,
        palette: &p,
        roots: &[],
        sidebar_data: &sidebar_data,
        scope: &scope,
        filter: &filter,
        tabs: &[],
        items: &[],
        total_items: 1,
        selected_index: Some(0),
        selected_count: 1,
        selected_total_bytes: 0,
        selected_items: &[],
        selected_item: Some(&item),
        selected_exif: None,
        selected_note: None,
        selected_tags: &[],
        selected_snapshots: &[],
        selected_copies: &[],
        active_copy_id: None,
        styles: &[],
        has_copied_recipe: false,
        history_entries: &history_entries,
        history_cursor: 1,
        viewing: true,
        split_active: false,
        last_scan: None,
        progress: None,
        grid_headers: &[],
        visible_tiles: &[],
        day_bands: &[],
        grid_visible_fraction: 1.0,
        grid_tile: 168.0,
        grid_scroll_fraction: 0.0,
        grid_date_range: None,
        filmstrip_thumbs: &filmstrip_thumbs,
        filmstrip_thumb_sizes: &HashMap::new(),
        viewer_zoom_pct: Some(100),
        viewer_visible_rect: [0.0, 0.0, 1.0, 1.0],
        compare: CompareChoice::Off,
        surround_bg: SurroundBg::Dark,
        histogram: Some(&hist),
        video_playing: None,
        video_time: None,
        video_muted: false,
        video_volume: 1.0,
        log_label: None,
        recipe: Some(&recipe),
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
        settings,
    };
    for (snaps, hist_open) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut s = WindowUi { snapshots_open: snaps, history_open: hist_open, ..WindowUi::default() };
        let budget = pinned_footer_height(&s, false, frame.selected_snapshots.len(), frame.history_entries.len(), PINNED_LIST_H);
        let mut measured = 0.0_f32;
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(292.0, 600.0))),
            ..Default::default()
        };
        let mut full = ctx.run_ui(raw.take(), |ui| {
            let mut out = Output::default();
            let resp = ui.allocate_ui(Vec2::new(292.0, budget + 100.0), |ui| {
                show_pinned_history_footer(
                    ui,
                    &p,
                    &mut s,
                    &frame,
                    &mut out,
                    egui::Id::unique("test-snap-creating"),
                    false,
                    PINNED_LIST_H,
                );
            });
            measured = resp.response.rect.height();
        });
        full.textures_delta.clear();
        assert!(
            measured <= budget + 1.0,
            "footer height {measured} exceeded budget {budget} for snaps={snaps}, hist={hist_open}"
        );
    }
}

#[test]
fn tone_curve_editor_has_zero_height_jump_when_dragging_point() {
    let tr = Tr::new(Language::English);
    let p = Palette::new(SystemLook { dark: true, accent: None });
    let ctx = egui::Context::default();
    crate::theme::apply(&ctx, &p);

    let item = sample_item();
    let frame_recipe = sample_recipe();
    let mut recipe = sample_recipe();
    let hist = Arc::new(Histogram::default());
    let sidebar_data = SidebarData::default();
    let scope = SidebarScope::AllMedia;
    let filter = GridFilter::default();
    let filmstrip_thumbs = HashMap::new();
    let settings = Settings::default();

    let frame = Frame {
        tr: &tr,
        palette: &p,
        roots: &[],
        sidebar_data: &sidebar_data,
        scope: &scope,
        filter: &filter,
        tabs: &[],
        items: &[],
        total_items: 1,
        selected_index: Some(0),
        selected_count: 1,
        selected_total_bytes: 0,
        selected_items: &[],
        selected_item: Some(&item),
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
        filmstrip_thumbs: &filmstrip_thumbs,
        filmstrip_thumb_sizes: &HashMap::new(),
        viewer_zoom_pct: Some(100),
        viewer_visible_rect: [0.0, 0.0, 1.0, 1.0],
        compare: CompareChoice::Off,
        surround_bg: SurroundBg::Dark,
        histogram: Some(&hist),
        video_playing: None,
        video_time: None,
        video_muted: false,
        video_volume: 1.0,
        log_label: None,
        recipe: Some(&frame_recipe),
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
        settings,
    };

    let mut st = WindowUi::default();
    let mut measure_height = |force_drag_idx: Option<usize>| -> f32 {
        let mut measured = 0.0f32;
        let mut full = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.set_width(260.0);
            let curve_id = ui.make_persistent_id("inspector-tone-curve-canvas");
            let drag_key = curve_id.with("drag_idx");
            ui.ctx().data_mut(|d| {
                if let Some(i) = force_drag_idx {
                    d.insert_temp(drag_key, i);
                } else {
                    d.remove_temp::<usize>(drag_key);
                }
            });
            let start_y = ui.cursor().top();
            let mut delta = EditDelta::default();
            show_tone_curve_editor(ui, &p, &mut st, &frame, &mut recipe, &mut delta);
            measured = ui.cursor().top() - start_y;
        });
        full.textures_delta.clear();
        measured
    };

    let h_idle = measure_height(None);
    let h_dragging = measure_height(Some(1));
    assert!(h_idle > 140.0);
    assert!(
        (h_idle - h_dragging).abs() < 0.01,
        "tone curve height jumped from {h_idle} to {h_dragging}"
    );
}

#[test]
fn inspector_header_buttons_do_not_hijack_into_window_drag() {
    let ctx = egui::Context::default();
    let tr = Tr::new(Language::English);
    let p = Palette::new(SystemLook { dark: true, accent: None });
    let sd = SidebarData::default();
    let scope = SidebarScope::AllMedia;
    let filter = GridFilter::default();
    let item = sample_item();
    let items = [item];
    let filmstrip_thumbs = HashMap::new();
    let frame = Frame {
        tr: &tr,
        palette: &p,
        roots: &[],
        sidebar_data: &sd,
        scope: &scope,
        filter: &filter,
        tabs: &[],
        items: &items,
        total_items: 1,
        selected_index: Some(0),
        selected_count: 1,
        selected_total_bytes: items[0].size,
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
        filmstrip_thumbs: &filmstrip_thumbs,
        filmstrip_thumb_sizes: &HashMap::new(),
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

    let header = Rect::from_min_size(Pos2::ZERO, Vec2::new(292.0, HEADER_HEIGHT));
    let st = WindowUi { inspector: true, ..WindowUi::default() };

    let run = |raw: egui::RawInput| -> Output {
        let mut out = Output::default();
        let mut full = ctx.run_ui(raw, |ui| {
            show_inspector_header(ui, header, &st, &frame, &mut out);
        });
        full.textures_delta.clear();
        out
    };

    // Warm-up layout pass.
    let _ = run(egui::RawInput { screen_rect: Some(header), time: Some(0.05), ..Default::default() });

    // 1. Press inside the trailing [Inspector] button (292 - 8 - 14 = 270, y = 17) and drift 8 px.
    let btn_pt = Pos2::new(270.0, 17.0);
    let drift_pt = Pos2::new(262.0, 19.0);
    let mut saw_drag_from_btn = false;
    for (t, pos, btn) in [(0.10, btn_pt, Some(true)), (0.12, drift_pt, None), (0.14, drift_pt, Some(false))] {
        let mut raw = egui::RawInput { screen_rect: Some(header), time: Some(t), ..Default::default() };
        raw.events.push(egui::Event::PointerMoved(pos));
        if let Some(pressed) = btn {
            raw.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        let out = run(raw);
        if out.actions.contains(&Action::StartWindowDrag) {
            saw_drag_from_btn = true;
        }
    }
    assert!(!saw_drag_from_btn, "drifting while clicking Inspector button must not start window drag");

    // 2. Press & drag on the panel StatusStrip stars (x = 40, y = 17) must NOT hijack into window drag.
    let stars_start = Pos2::new(40.0, 17.0);
    let stars_end = Pos2::new(60.0, 17.0);
    let mut saw_drag_from_stars = false;
    for (t, pos, btn) in [
        (0.20, stars_start, Some(true)),
        (0.22, stars_end, None),
        (0.24, stars_end, Some(false)),
    ] {
        let mut raw = egui::RawInput { screen_rect: Some(header), time: Some(t), ..Default::default() };
        raw.events.push(egui::Event::PointerMoved(pos));
        if let Some(pressed) = btn {
            raw.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        let out = run(raw);
        if out.actions.contains(&Action::StartWindowDrag) {
            saw_drag_from_stars = true;
        }
    }
    assert!(!saw_drag_from_stars, "dragging across panel StatusStrip stars must not start window drag");

    // 3. Press & drag on empty header space between the StatusStrip and trailing buttons (x = 160, y = 17) DOES start window drag.
    let empty_start = Pos2::new(160.0, 17.0);
    let empty_end = Pos2::new(180.0, 17.0);
    let mut saw_drag_from_empty = false;
    for (t, pos, btn) in [
        (0.30, empty_start, Some(true)),
        (0.32, empty_end, None),
        (0.34, empty_end, Some(false)),
    ] {
        let mut raw = egui::RawInput { screen_rect: Some(header), time: Some(t), ..Default::default() };
        raw.events.push(egui::Event::PointerMoved(pos));
        if let Some(pressed) = btn {
            raw.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        let out = run(raw);
        if out.actions.contains(&Action::StartWindowDrag) {
            saw_drag_from_empty = true;
        }
    }
    assert!(saw_drag_from_empty, "dragging empty inspector header space must emit StartWindowDrag");
}

