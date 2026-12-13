//! Authentic macOS Mirume Inspector (`InspectorPanel.swift` / `MetadataInspectorView.swift` /
//! `MultiSelectionInspectorView.swift` / `EditPanel.swift` parity).
//!
//! Renders the resizable right panel with:
//! - Top 34 pt borderless macOS header with native window drag/zoom, Export button,
//!   and Inspector toggle button aligned at `centerY = 17 pt`.
//! - Floating icon-only bottom segmented pills (`(i) | [pencil]` and `[sparkles] | [sliders]`)
//!   with stable reserved layout so the Info/Edit pill never shifts horizontally under the cursor.
//! - **Info Face**: Single-selection header with quick actions (Show in Finder, Copy Path/Filename),
//!   star rating, reject toggle, colour labels, collapsible Notes editor, Tags with prefix
//!   autocomplete, rich localized EXIF (Camera, Lens, Exposure, Capture Date, Dimensions + MP,
//!   File Size, Modified Date, Folder, Orientation, Video Duration), and Virtual Copies; plus
//!   Finder-style multi-selection summary (media kind breakdown, mixed-state rating & colour
//!   labels, shared multi-tag editor, aggregated cameras, and Add to Album).
//! - **Edit Face**: Multi-selection Sync banner, collapsible RGB+Luma histogram + 11-zone tonal
//!   strip, compact develop toolbar, per-section Reset headers (`collapsible_section_reset`),
//!   Kelvin/Tint gradient White Balance sliders, **Easy Mode** & **Advanced Mode** (5-icon tab bar,
//!   interactive monotone cubic Tone Curve editor, full Linear/Radial/Luminance local mask
//!   geometry & adjustment sliders, Levels, Clarity operator & radius, Vignette & Grain, 6-hue
//!   Monochrome mixer + Toning), plus clickable Edit History, Snapshots, and Styles at the bottom
//!   of both modes.

use std::collections::BTreeSet;
use std::f32::consts::FRAC_PI_2;
use std::time::{SystemTime, UNIX_EPOCH};

use egui::epaint::{Mesh, PathShape, RectShape, Vertex};
use egui::{
    Align, Color32, CornerRadius, FontFamily, FontId, Key, Layout, Margin, Popup, PopupCloseBehavior, Pos2,
    Rect, Response, RichText, Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder, Vec2,
};
use mirume_core::{FileMetadata, MediaKind, catalog};
use mirume_develop::params::bake_curve_lut;
use mirume_develop::{
    BlackAndWhite, Clarity, ClarityMode, CurvePoint, Dehaze, EditRecipe, Exposure, Grain, HighDynamicRange, Layer,
    LayerAdjustments, Levels, Mask, ToneCurve, Vignette, WhiteBalance,
};
use mirume_session::Item as SessionItem;

use crate::icons::{self, Icon};
use crate::state::{
    Action, CopyEntry, CurveChannel, EditMode, EditTab, Frame, InspectorFace, Output, SnapshotEntry, StyleEntry,
    WindowUi,
};
use crate::theme::{Palette, color_label_rgb, semibold};
use crate::widgets::{self, PrecisionSliderOut, SliderGradient};

const INSPECTOR_MIN_W: f32 = 264.0;
const INSPECTOR_MAX_W: f32 = 400.0;
const HEADER_HEIGHT: f32 = 34.0;
const FOOTER_HEIGHT: f32 = 46.0;
const PILL_HEIGHT: f32 = 28.0;
const PILL_SEG_W: f32 = 34.0;
const PILL_OUTER_PAD: f32 = 3.0;
const PILL_SEG_GAP: f32 = 2.0;
const PILL_PAIR_GAP: f32 = 8.0;
const OVERVIEW_CANVAS_H: f32 = 90.0;
const OVERVIEW_ZONE_H: f32 = 14.0;
const OVERVIEW_NAV_CTRL_H: f32 = 22.0;
const OVERVIEW_GAP: f32 = 8.0;
const PINNED_HEADER_H: f32 = 26.0;
const PINNED_LIST_H: f32 = 68.0;
const COLOR_LABELS: [&str; 6] = ["red", "orange", "yellow", "green", "blue", "purple"];

#[derive(Default)]
struct EditDelta {
    preview: bool,
    commit: bool,
    wb_dragging: bool,
}

impl EditDelta {
    fn record(&mut self, out: PrecisionSliderOut, is_wb: bool) {
        if out.changed {
            self.preview = true;
        }
        if is_wb && out.dragging {
            self.wb_dragging = true;
        }
        if out.stopped {
            self.commit = true;
        }
    }
}

/// Renders the resizable macOS Inspector panel on the right edge of the window.
pub fn show(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    show_animated(ui, st, f, out, 1.0);
}

/// Renders the right Inspector with a smooth macOS split-view slide animation (`open_t` in `0..=1`).
/// At `open_t >= 0.999` it behaves as a normal resizable panel; during the glide it clips cleanly
/// to the animated width while keeping the inner layout at full `st.inspector_width` (zero reflow).
pub fn show_animated(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output, open_t: f32) {
    let p = f.palette;
    let remembered_w = st.inspector_width.clamp(INSPECTOR_MIN_W, INSPECTOR_MAX_W);
    let t = open_t.clamp(0.0, 1.0);
    if t <= 0.001 {
        return;
    }

    if t >= 0.999 {
        egui::Panel::right("inspector")
            .resizable(true)
            .default_size(remembered_w)
            .min_size(INSPECTOR_MIN_W)
            .max_size(INSPECTOR_MAX_W)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(p.sidebar))
            .show(ui, |ui| {
                let panel_rect = ui.max_rect();
                st.inspector_width = panel_rect.width().clamp(INSPECTOR_MIN_W, INSPECTOR_MAX_W);
                show_inspector_contents(ui, st, f, out, panel_rect);
            });
    } else {
        let ease = t * t * (3.0 - 2.0 * t);
        let anim_w = (remembered_w * ease).max(1.0);
        egui::Panel::right("inspector-anim")
            .resizable(false)
            .exact_size(anim_w)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(p.sidebar))
            .show(ui, |ui| {
                let vis_rect = ui.max_rect();
                let full_rect = Rect::from_min_max(
                    vis_rect.min,
                    Pos2::new(vis_rect.min.x + remembered_w, vis_rect.max.y),
                );
                ui.set_clip_rect(vis_rect.intersect(ui.clip_rect()));
                ui.scope_builder(UiBuilder::new().max_rect(full_rect), |ui| {
                    ui.set_clip_rect(vis_rect.intersect(ui.clip_rect()));
                    show_inspector_contents(ui, st, f, out, full_rect);
                });
            });
    }
}

fn show_inspector_contents(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output, panel_rect: Rect) {
    let p = f.palette;
    // Crisp 1 px left hairline matching macOS split view divider.
    ui.painter().vline(panel_rect.min.x + 0.5, panel_rect.y_range(), Stroke::new(1.0, p.hairline));

    // Top 34 pt borderless macOS header inside Inspector.
    let header_rect = Rect::from_min_max(
        Pos2::new(panel_rect.min.x + 1.0, panel_rect.min.y),
        Pos2::new(panel_rect.max.x, (panel_rect.min.y + HEADER_HEIGHT).min(panel_rect.max.y)),
    );
    show_inspector_header(ui, header_rect, st, f, out);

    let content_rect = Rect::from_min_max(
        Pos2::new(panel_rect.min.x + 1.0, header_rect.max.y),
        panel_rect.max,
    );

    ui.scope_builder(UiBuilder::new().max_rect(content_rect), |ui| match st.inspector_face {
        InspectorFace::Info => {
            egui::Frame::NONE
                .inner_margin(Margin { left: 10, right: 10, top: 4, bottom: 0 })
                .show(ui, |ui| show_info_face(ui, st, f, out, FOOTER_HEIGHT + 12.0));
        }
        InspectorFace::Edit => {
            show_edit_face(ui, st, f, out, FOOTER_HEIGHT + 4.0);
        }
    });

    // Floating icon-only segmented pills pinned at the bottom of the inspector.
    show_footer_pills(ui, p, panel_rect, st, f);
}

// ============================================================================
// Top 34 pt Borderless Header
// ============================================================================

fn show_inspector_header(ui: &mut Ui, header_rect: Rect, st: &WindowUi, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;
    // Empty area acts as native window drag & double-click zoom (interacted first so buttons sit on top).
    let bg = ui.interact(header_rect, ui.make_persistent_id("inspector-header-drag"), Sense::click_and_drag());
    if bg.drag_started() {
        out.actions.push(Action::StartWindowDrag);
    }
    if bg.double_clicked() {
        out.actions.push(Action::ZoomWindow);
    }

    let trailing_rect = Rect::from_min_max(
        Pos2::new(header_rect.min.x + 8.0, header_rect.min.y),
        Pos2::new((header_rect.max.x - 8.0).max(header_rect.min.x + 8.0), header_rect.max.y),
    );
    let has_selection = f.selected_item.is_some() || f.selected_count > 0;

    ui.scope_builder(
        UiBuilder::new()
            .max_rect(trailing_rect)
            .layout(Layout::right_to_left(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if widgets::chrome_icon_button(ui, p, Icon::Inspector, st.inspector, &f.tr.t("toolbar-inspector-tip"))
                .clicked()
            {
                out.actions.push(Action::Command(catalog::VIEW_TOGGLE_INSPECTOR, Vec::new()));
            }
            if has_selection
                && widgets::chrome_icon_button(
                    ui,
                    p,
                    Icon::Export,
                    false,
                    &f.tr.t("cmd-develop-export-sheet"),
                )
                .clicked()
            {
                out.actions.push(Action::Command(catalog::DEVELOP_EXPORT_SHEET, Vec::new()));
            }
        },
    );
}

// ============================================================================
// Floating Icon-Only Bottom Segmented Pills (Zero Jump!)
// ============================================================================

#[derive(Clone, Copy)]
enum PillGlyph {
    Icon(Icon),
    Pencil,
}

fn paint_pill_glyph(painter: &egui::Painter, rect: Rect, glyph: PillGlyph, color: Color32) {
    match glyph {
        PillGlyph::Icon(ic) => icons::paint(painter, rect, ic, color),
        PillGlyph::Pencil => paint_pencil_glyph(painter, rect, color),
    }
}

/// Crisp SF Symbols–style diagonal pencil glyph matching Swift's `"pencil"` icon.
fn paint_pencil_glyph(painter: &egui::Painter, rect: Rect, color: Color32) {
    let s = rect.width().min(rect.height());
    if s <= 0.5 {
        return;
    }
    let sq = Rect::from_center_size(rect.center(), Vec2::splat(s));
    let sw = (s * 0.095).clamp(1.25, 1.65);
    let pt = |u: f32, v: f32| Pos2::new(sq.min.x + u * s, sq.min.y + v * s);
    let stroke = Stroke::new(sw, color);
    let thin = Stroke::new((sw * 0.85).max(1.0), color);

    // Pencil body + tip closed outline
    let body = vec![
        pt(0.68, 0.14),
        pt(0.86, 0.32),
        pt(0.36, 0.82),
        pt(0.15, 0.85),
        pt(0.18, 0.64),
    ];
    painter.add(Shape::Path(PathShape::closed_line(body, stroke)));
    // Cap separator near eraser end
    painter.line_segment([pt(0.58, 0.24), pt(0.76, 0.42)], thin);
    // Tip collar near nib
    painter.line_segment([pt(0.20, 0.62), pt(0.38, 0.80)], thin);
}

fn single_icon_pill_width(count: usize) -> f32 {
    PILL_OUTER_PAD * 2.0
        + PILL_SEG_W * (count as f32)
        + PILL_SEG_GAP * (count.saturating_sub(1) as f32)
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |u: u8, v: u8| -> u8 {
        (f32::from(u) + (f32::from(v) - f32::from(u)) * t).round().clamp(0.0, 255.0) as u8
    };
    Color32::from_rgba_unmultiplied(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()), mix(a.a(), b.a()))
}

fn icon_mode_pill<T: Copy + PartialEq>(
    ui: &mut Ui,
    p: &Palette,
    id_salt: &str,
    current: &mut T,
    items: &[(T, PillGlyph, String)],
    alpha: f32,
) -> bool {
    if items.is_empty() || alpha <= 0.01 {
        return false;
    }
    let alpha = alpha.clamp(0.0, 1.0);
    let seg_h = PILL_HEIGHT - PILL_OUTER_PAD * 2.0;
    let total_w = single_icon_pill_width(items.len());
    let (outer_rect, _) = ui.allocate_exact_size(Vec2::new(total_w, PILL_HEIGHT), Sense::hover());
    let outer_id = ui.make_persistent_id(id_salt);
    let outer_radius = CornerRadius::same((PILL_HEIGHT * 0.5).round() as u8);

    // Collect interactions first so the active slide animation starts on the click frame.
    let step = PILL_SEG_W + PILL_SEG_GAP;
    let mut changed = false;
    let mut seg_rects = Vec::with_capacity(items.len());
    let mut seg_hovered = Vec::with_capacity(items.len());
    let interactive = alpha > 0.5;

    for (idx, (val, _glyph, tip)) in items.iter().enumerate() {
        let x = outer_rect.left() + PILL_OUTER_PAD + (idx as f32) * step;
        let seg_rect = Rect::from_min_size(Pos2::new(x, outer_rect.top() + PILL_OUTER_PAD), Vec2::new(PILL_SEG_W, seg_h));
        let sense = if interactive { Sense::click() } else { Sense::hover() };
        let mut resp = ui.interact(seg_rect, outer_id.with(idx), sense);
        if interactive && !tip.is_empty() {
            resp = resp.on_hover_text(tip);
        }
        if interactive && resp.clicked() && *current != *val {
            *current = *val;
            changed = true;
        }
        seg_rects.push(seg_rect);
        seg_hovered.push(interactive && resp.hovered());
    }

    let active_idx = items.iter().position(|(v, _, _)| *v == *current).unwrap_or(0);
    let anim_idx = ui.ctx().animate_value_with_time(outer_id.with("slide"), active_idx as f32, 0.16);

    if ui.is_rect_visible(outer_rect) {
        let painter = ui.painter();
        // Subtle floating shadow under capsule
        let shadow_rect = outer_rect.translate(Vec2::new(0.0, 1.5));
        painter.rect_filled(
            shadow_rect,
            outer_radius,
            Color32::from_black_alpha(if p.dark { 72 } else { 28 }).gamma_multiply(alpha),
        );
        painter.rect_filled(outer_rect, outer_radius, p.pill_bg.gamma_multiply(alpha));
        painter.rect_stroke(
            outer_rect,
            outer_radius,
            Stroke::new(1.0, p.pill_stroke.gamma_multiply(alpha)),
            StrokeKind::Inside,
        );

        let seg_radius = CornerRadius::same((seg_h * 0.5).round() as u8);

        // Hover pill behind non-active hovered segments
        for (idx, (&seg_rect, &hovered)) in seg_rects.iter().zip(seg_hovered.iter()).enumerate() {
            if hovered && idx != active_idx {
                painter.rect_filled(seg_rect, seg_radius, p.hover.gamma_multiply(alpha));
            }
        }

        // Smoothly sliding active capsule
        let capsule_x = outer_rect.left() + PILL_OUTER_PAD + anim_idx * step;
        let capsule_rect =
            Rect::from_min_size(Pos2::new(capsule_x, outer_rect.top() + PILL_OUTER_PAD), Vec2::new(PILL_SEG_W, seg_h));
        painter.rect_filled(capsule_rect, seg_radius, p.pill_active.gamma_multiply(alpha));
        let rim = if p.dark { Color32::from_white_alpha(26) } else { Color32::from_black_alpha(18) };
        painter.rect_stroke(
            capsule_rect,
            seg_radius,
            Stroke::new(1.0, rim.gamma_multiply(alpha)),
            StrokeKind::Inside,
        );

        // Icons painted cleanly over the sliding capsule
        let icon_size = 13.5;
        for (idx, ((_val, glyph, _tip), (&seg_rect, &hovered))) in
            items.iter().zip(seg_rects.iter().zip(seg_hovered.iter())).enumerate()
        {
            let weight = (1.0 - (anim_idx - idx as f32).abs()).clamp(0.0, 1.0);
            let base_fg = if hovered { p.text } else { lerp_color(p.secondary, p.text, weight) };
            let icon_rect = Rect::from_center_size(seg_rect.center(), Vec2::splat(icon_size));
            paint_pill_glyph(painter, icon_rect, *glyph, base_fg.gamma_multiply(alpha));
        }
    }

    changed
}

fn show_footer_pills(ui: &mut Ui, p: &Palette, panel_rect: Rect, st: &mut WindowUi, f: &Frame<'_>) {
    let footer_rect = Rect::from_min_max(
        Pos2::new(panel_rect.min.x + 1.0, (panel_rect.max.y - FOOTER_HEIGHT).max(panel_rect.min.y)),
        panel_rect.max,
    );

    // Info face scrolls behind the floating pills (soft top fade); Edit face pins Snapshots/History above them.
    if st.inspector_face == InspectorFace::Info {
        paint_footer_fade(ui.painter(), footer_rect, p.sidebar);
    } else {
        ui.painter().rect_filled(footer_rect, CornerRadius::ZERO, p.sidebar);
        ui.painter().hline(
            footer_rect.x_range(),
            footer_rect.min.y + 0.5,
            Stroke::new(1.0, p.hairline),
        );
    }

    // Prevent clicks on empty footer space from falling through to scrolled controls beneath.
    let _ = ui.interact(footer_rect, ui.make_persistent_id("inspector-footer-blocker"), Sense::click());

    let pill_w = single_icon_pill_width(2);
    let pair_w = pill_w * 2.0 + PILL_PAIR_GAP;
    let bottom_margin = 9.0;
    let pill_top = (footer_rect.max.y - bottom_margin - PILL_HEIGHT).max(footer_rect.min.y + 4.0);
    let pair_left = footer_rect.center().x - pair_w * 0.5;

    let left_rect = Rect::from_min_size(Pos2::new(pair_left, pill_top), Vec2::new(pill_w, PILL_HEIGHT));
    let right_rect =
        Rect::from_min_size(Pos2::new(pair_left + pill_w + PILL_PAIR_GAP, pill_top), Vec2::new(pill_w, PILL_HEIGHT));

    let face_items = [
        (InspectorFace::Info, PillGlyph::Icon(Icon::Info), f.tr.t("inspector-tab-info")),
        (InspectorFace::Edit, PillGlyph::Pencil, f.tr.t("inspector-tab-edit")),
    ];
    let mode_items = [
        (EditMode::Easy, PillGlyph::Icon(Icon::Sparkles), f.tr.t("inspector-mode-easy")),
        (EditMode::Advanced, PillGlyph::Icon(Icon::Sliders), f.tr.t("inspector-mode-advanced")),
    ];

    // Left pill always stays at the exact same horizontal slot (zero jump when toggling Info <-> Edit).
    ui.scope_builder(UiBuilder::new().max_rect(left_rect), |ui| {
        icon_mode_pill(ui, p, "inspector-face-pill", &mut st.inspector_face, &face_items, 1.0);
    });

    // Right pill smoothly fades in/out inside the reserved slot on the Edit face.
    let edit_alpha = ui.ctx().animate_bool_with_time(
        egui::Id::unique("inspector-edit-mode-pill-alpha"),
        st.inspector_face == InspectorFace::Edit,
        0.14,
    );
    if edit_alpha > 0.01 {
        ui.scope_builder(UiBuilder::new().max_rect(right_rect), |ui| {
            icon_mode_pill(ui, p, "inspector-edit-mode-pill", &mut st.edit_mode, &mode_items, edit_alpha);
        });
    }
}

fn paint_footer_fade(painter: &egui::Painter, rect: Rect, base: Color32) {
    let fade_top = (rect.top() - 12.0).max(0.0);
    let fade_mid = (rect.top() + 10.0).min(rect.bottom());
    let transparent = Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), 0);
    let solid = Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), 242);

    let mut mesh = Mesh::default();
    let uv = egui::epaint::WHITE_UV;
    mesh.vertices.push(Vertex { pos: Pos2::new(rect.left(), fade_top), uv, color: transparent });
    mesh.vertices.push(Vertex { pos: Pos2::new(rect.right(), fade_top), uv, color: transparent });
    mesh.vertices.push(Vertex { pos: Pos2::new(rect.left(), fade_mid), uv, color: solid });
    mesh.vertices.push(Vertex { pos: Pos2::new(rect.right(), fade_mid), uv, color: solid });
    mesh.vertices.push(Vertex { pos: Pos2::new(rect.left(), rect.bottom()), uv, color: solid });
    mesh.vertices.push(Vertex { pos: Pos2::new(rect.right(), rect.bottom()), uv, color: solid });
    mesh.indices.extend_from_slice(&[0, 1, 2, 1, 3, 2, 2, 3, 4, 3, 5, 4]);
    painter.add(Shape::mesh(mesh));
}

// ============================================================================
// INFO FACE
// ============================================================================

fn show_info_face(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output, bottom_pad: f32) {
    let p = f.palette;
    if f.selected_count <= 1 && f.selected_item.is_none() {
        show_empty_state(ui, p, Icon::Info, &f.tr.t("inspector-no-selection"), bottom_pad);
        return;
    }

    egui::ScrollArea::vertical()
        .id_salt("inspector-info-scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            if f.selected_count > 1 {
                show_multi_selection_summary(ui, st, f, out);
            } else if let Some(item) = f.selected_item {
                show_single_item_info(ui, st, f, item, out);
            }
            ui.add_space(bottom_pad);
        });
}

// ---- Multi-Selection Info --------------------------------------------------------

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

fn format_kind_breakdown(tr: &crate::i18n::Tr, stats: &MultiSelectionStats, total_bytes: u64) -> String {
    let mut parts = Vec::with_capacity(4);
    if stats.raw_count > 0 {
        parts.push(format!("{} {}", stats.raw_count, tr.t("kind-raw")));
    }
    if stats.photo_count > 0 {
        let lbl = if stats.photo_count == 1 {
            tr.t("kind-image")
        } else {
            tr.t("filter-type-photos")
        };
        parts.push(format!("{} {lbl}", stats.photo_count));
    }
    if stats.video_count > 0 {
        parts.push(format!("{} {}", stats.video_count, tr.t("kind-video")));
    }
    if stats.sidecar_count > 0 {
        parts.push(format!("{} {}", stats.sidecar_count, tr.t("kind-sidecar")));
    }
    let size_text = crate::chrome::format_size(total_bytes);
    if parts.is_empty() {
        size_text
    } else {
        format!("{} · {size_text}", parts.join(", "))
    }
}

fn format_mixed_rating_summary(tr: &crate::i18n::Tr, stats: &MultiSelectionStats) -> Option<String> {
    let mut parts = Vec::with_capacity(2);
    if stats.uniform_stars.is_none()
        && let (Some(lo), Some(hi)) = (stats.min_stars, stats.max_stars)
    {
        let stars = if lo == hi { format!("{lo}★") } else { format!("{lo}–{hi}★") };
        parts.push(format!("{stars} ({})", stats.rated_count));
    }
    if stats.rejected_count > 0 {
        parts.push(format!("{} {}", stats.rejected_count, tr.t("inspector-rejected")));
    }
    if parts.is_empty() { None } else { Some(parts.join(" · ")) }
}

fn show_multi_selection_summary(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;
    let stats = summarize_multi_selection(f.selected_items, f.selected_item);

    // Headline + Media kind breakdown & total size
    ui.add_space(2.0);
    ui.label(
        RichText::new(f.tr.count("inspector-multi-selected", f.selected_count))
            .font(FontId::new(14.0, semibold()))
            .color(p.text),
    );
    ui.add(
        egui::Label::new(
            RichText::new(format_kind_breakdown(f.tr, &stats, f.selected_total_bytes))
                .size(11.5)
                .color(p.secondary),
        )
        .wrap(),
    );

    ui.add_space(10.0);

    // Mixed-state Rating summary + interactive star bar
    ui.label(RichText::new(f.tr.t("inspector-rating")).size(11.5).color(p.secondary));
    ui.add_space(2.0);
    let shown_rating = stats.uniform_stars.unwrap_or(0);
    if let Some(new_rating) = widgets::star_rating_bar(ui, p, shown_rating, 15.0) {
        out.actions.push(Action::SetRating(new_rating));
    }
    if let Some(summary) = format_mixed_rating_summary(f.tr, &stats) {
        ui.add_space(2.0);
        ui.label(RichText::new(summary).size(11.0).color(p.tertiary));
    }

    ui.add_space(8.0);

    // Mixed-state Color Label picker (dot ring if mixed)
    ui.label(RichText::new(f.tr.t("inspector-label")).size(11.5).color(p.secondary));
    ui.add_space(2.0);
    if let Some(lbl) = multi_color_label_picker(
        ui,
        p,
        stats.uniform_label.as_ref().map(|opt| opt.as_deref()),
        &stats.present_labels,
    ) {
        out.actions.push(Action::SetColorLabel(lbl.map(str::to_owned)));
    }

    ui.add_space(10.0);

    // Batch Reject & Batch Bin
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
        let any_rejected = stats.rejected_count > 0;
        if danger_pill_button(ui, p, Icon::Reject, &f.tr.t("ctx-reject"), any_rejected).clicked() {
            out.actions.push(Action::ToggleReject);
        }
        let bin_lbl = if stats.all_binned {
            f.tr.t("ctx-restore-from-bin")
        } else {
            f.tr.t("ctx-move-to-bin")
        };
        if danger_pill_button(ui, p, Icon::Trash, &bin_lbl, stats.any_binned).clicked() {
            out.actions.push(Action::ToggleBin);
        }
    });

    ui.add_space(8.0);

    // Shared Multi-Tag editor
    show_tags_section(ui, st, f, out);

    // Aggregated Camera, Lens & Folder summary
    let shared_lens = f
        .selected_exif
        .and_then(|e| e.lens_model.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if !stats.cameras.is_empty() || shared_lens.is_some() || !stats.folders.is_empty() {
        widgets::collapsible_section(ui, p, "inspector-multi-exif-sec", &f.tr.t("inspector-exif"), true, None, |ui| {
            egui::Grid::new("inspector-multi-exif-grid")
                .num_columns(2)
                .spacing([10.0, 4.0])
                .min_col_width(64.0)
                .show(ui, |ui| {
                    if !stats.cameras.is_empty() {
                        let val = stats.cameras.join(", ");
                        exif_row(ui, p, &f.tr.t("inspector-camera"), &val, false);
                    }
                    if let Some(lens) = shared_lens {
                        exif_row(ui, p, &f.tr.t("inspector-lens"), lens, false);
                    }
                    if !stats.folders.is_empty() {
                        let val = stats.folders.join(", ");
                        exif_row(ui, p, &f.tr.t("inspector-folder"), &val, false);
                    }
                });
        });
    }

    ui.add_space(6.0);

    // Add to Album picker
    let add_album_btn =
        widgets::toolbar_pill_button(ui, p, Some(Icon::Album), &f.tr.t("ctx-add-to-album"), false);
    Popup::menu(&add_album_btn)
        .id(ui.make_persistent_id("inspector-multi-add-album-menu"))
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_min_width(168.0);
            if f.sidebar_data.albums.is_empty() {
                ui.label(RichText::new(f.tr.t("filter-no-albums")).size(12.0).color(p.tertiary));
            } else {
                for album in &f.sidebar_data.albums {
                    let row_lbl = format!("{} ({})", album.name, album.count);
                    if ui.button(row_lbl).clicked() {
                        out.actions.push(Action::AddSelectedToAlbum(album.key));
                        ui.close();
                    }
                }
            }
        });
}

/// Color label picker supporting mixed multi-selection states:
/// - Uniform active label: filled dot + outer ring + white check.
/// - Mixed present label (on some items): filled dot + crisp outer ring (no check).
fn multi_color_label_picker(
    ui: &mut Ui,
    p: &Palette,
    uniform: Option<Option<&str>>,
    present: &BTreeSet<String>,
) -> Option<Option<&'static str>> {
    let dot_d = 13.0;
    let cell = 20.0;
    let gap = 3.0;
    let total_w = cell * (COLOR_LABELS.len() as f32) + gap * ((COLOR_LABELS.len() - 1) as f32);
    let (outer_rect, outer_resp) = ui.allocate_exact_size(Vec2::new(total_w, cell), Sense::hover());

    let mut result = None;

    for (i, &name) in COLOR_LABELS.iter().enumerate() {
        let x = outer_rect.left() + (i as f32) * (cell + gap);
        let cell_rect = Rect::from_min_size(Pos2::new(x, outer_rect.top()), Vec2::splat(cell));
        let resp = ui.interact(cell_rect, outer_resp.id.with(("multi_color_label", i)), Sense::click());

        let is_uniform_active = uniform.flatten().is_some_and(|c| c.eq_ignore_ascii_case(name));
        let is_mixed_present = uniform.is_none() && present.contains(name);

        if resp.clicked() {
            result = Some(if is_uniform_active { None } else { Some(name) });
        }

        if ui.is_rect_visible(cell_rect) {
            let fill = color_label_rgb(name).unwrap_or(p.accent);
            let hovered = resp.hovered();
            let radius = if hovered { dot_d * 0.5 + 0.7 } else { dot_d * 0.5 };
            let center = cell_rect.center();

            if is_uniform_active {
                ui.painter().circle_stroke(center, radius + 2.3, Stroke::new(1.5, fill));
            } else if is_mixed_present {
                ui.painter()
                    .circle_stroke(center, radius + 2.3, Stroke::new(1.4, fill.gamma_multiply(0.85)));
            } else if hovered {
                ui.painter().circle_stroke(center, radius + 2.0, Stroke::new(1.0, p.pill_stroke));
            }
            ui.painter().circle_filled(center, radius, fill);
            ui.painter().circle_stroke(
                center,
                radius,
                Stroke::new(0.8, Color32::from_black_alpha(if p.dark { 75 } else { 45 })),
            );
            if is_uniform_active {
                let ck_rect = Rect::from_center_size(center, Vec2::splat(8.0));
                icons::paint(ui.painter(), ck_rect, Icon::Check, Color32::WHITE);
            } else if is_mixed_present {
                // Subtle horizontal mixed dash inside dot
                ui.painter().line_segment(
                    [Pos2::new(center.x - 3.0, center.y), Pos2::new(center.x + 3.0, center.y)],
                    Stroke::new(1.4, Color32::WHITE),
                );
            }
        }
    }

    result
}

// ---- Single-Item Info ------------------------------------------------------------

fn show_single_item_info(
    ui: &mut Ui,
    st: &mut WindowUi,
    f: &Frame<'_>,
    item: &SessionItem,
    out: &mut Output,
) {
    let p = f.palette;

    // ── Filename + Quick Actions (Show in Finder & Copy Path/Filename) ───────
    let filename = item
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| item.rel_path.clone());
    let full_path = item.path.to_string_lossy().into_owned();

    let name_resp = ui.add(
        egui::Label::new(
            RichText::new(&filename)
                .font(FontId::new(14.0, semibold()))
                .color(p.text),
        )
        .wrap()
        .sense(Sense::click()),
    );
    name_resp.context_menu(|ui| {
        let copy_name_lbl = format!("{} ({})", f.tr.t("cmd-edit-copy"), f.tr.t("column-name"));
        if ui.button(copy_name_lbl).clicked() {
            out.actions.push(Action::CopyText(filename.clone()));
            ui.close();
        }
        if ui.button(f.tr.t("inspector-copy-path")).clicked() {
            out.actions.push(Action::CopyText(full_path.clone()));
            ui.close();
        }
        if ui.button(f.tr.t("inspector-show-in-finder")).clicked() {
            out.actions.push(Action::Reveal(item.path.clone()));
            ui.close();
        }
    });

    ui.add_space(4.0);

    // Kind badge + optional Virtual Copy / Rejected / Binned pills + right-aligned quick actions
    ui.horizontal(|ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
            inline_badge(ui, &kind_label(f.tr, item.kind), None, p.surface_elevated, p.secondary, p.hairline);

            if let Some(copy_id) = f.active_copy_id {
                let copy_lbl = f
                    .selected_copies
                    .iter()
                    .find(|c| c.id == copy_id)
                    .map(|c| format!("{} {}", f.tr.t("inspector-virtual-copy"), c.number))
                    .unwrap_or_else(|| f.tr.t("inspector-virtual-copy"));
                inline_badge(
                    ui,
                    &copy_lbl,
                    Some(Icon::VirtualCopy),
                    p.accent.gamma_multiply(if p.dark { 0.22 } else { 0.14 }),
                    p.accent,
                    p.accent.gamma_multiply(0.45),
                );
            }

            if item.is_rejected {
                inline_badge(
                    ui,
                    &f.tr.t("inspector-rejected"),
                    None,
                    p.danger.gamma_multiply(if p.dark { 0.24 } else { 0.14 }),
                    p.danger,
                    p.danger.gamma_multiply(0.45),
                );
            }

            if item.is_binned {
                inline_badge(
                    ui,
                    &f.tr.t("sidebar-bin"),
                    Some(Icon::Trash),
                    p.warning.gamma_multiply(if p.dark { 0.22 } else { 0.14 }),
                    p.warning,
                    p.warning.gamma_multiply(0.45),
                );
            }
        });

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            if compact_icon_button(ui, p, Icon::Copy, false, &f.tr.t("inspector-copy-path")).clicked() {
                out.actions.push(Action::CopyText(full_path));
            }
            if compact_icon_button(ui, p, Icon::Folder, false, &f.tr.t("inspector-show-in-finder")).clicked() {
                out.actions.push(Action::Reveal(item.path.clone()));
            }
        });
    });

    ui.add_space(8.0);

    // Interactive star rating + Reject toggle button
    ui.horizontal(|ui| {
        if let Some(new_rating) = widgets::star_rating_bar(ui, p, item.rating.unwrap_or(0), 14.5) {
            out.actions.push(Action::SetRating(new_rating));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let tip = f.tr.t("ctx-reject");
            if reject_icon_button(ui, p, item.is_rejected, &tip).clicked() {
                out.actions.push(Action::ToggleReject);
            }
        });
    });

    ui.add_space(4.0);

    // Color label picker
    if let Some(lbl) = widgets::color_label_picker(ui, p, item.label.as_deref()) {
        out.actions.push(Action::SetColorLabel(lbl.map(str::to_owned)));
    }

    ui.add_space(8.0);

    // ── Collapsible Notes (Swift NoteEditor feel) ────────────────────────────
    show_notes_section(ui, st, f, item, out);

    // ── Tags with Autocomplete ───────────────────────────────────────────────
    show_tags_section(ui, st, f, out);

    // ── Rich Localized EXIF ──────────────────────────────────────────────────
    show_exif_section(ui, f, item);

    // ── Virtual Copies ───────────────────────────────────────────────────────
    show_virtual_copies_section(ui, f, out);
}

fn show_notes_section(
    ui: &mut Ui,
    st: &mut WindowUi,
    f: &Frame<'_>,
    item: &SessionItem,
    out: &mut Output,
) {
    let p = f.palette;
    if st.notes_item_key != Some(item.key) {
        st.notes_item_key = Some(item.key);
        st.notes_draft = f.selected_note.unwrap_or("").to_owned();
        st.notes_expanded = !st.notes_draft.is_empty();
    }

    let persisted = f.selected_note.unwrap_or("");
    let dirty = st.notes_draft != persisted;

    // Swift NoteEditor feel: when empty & collapsed, show a sleek compact "+ Add Note" button.
    if st.notes_draft.is_empty() && !st.notes_expanded {
        ui.add_space(2.0);
        if compact_action_button(ui, p, Some(Icon::Plus), &f.tr.t("inspector-add-note"), false).clicked() {
            st.notes_expanded = true;
        }
        ui.add_space(6.0);
        return;
    }

    let badge = if dirty { Some("•") } else { None };
    widgets::collapsible_section(ui, p, "inspector-notes-sec", &f.tr.t("inspector-notes"), true, badge, |ui| {
        let fill = if p.dark { Color32::from_rgb(0x1b, 0x1b, 0x1e) } else { Color32::WHITE };
        let bg_idx = ui.painter().add(Shape::Noop);
        let stroke_idx = ui.painter().add(Shape::Noop);

        let frame_out = egui::Frame::NONE
            .inner_margin(Margin::same(6))
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut st.notes_draft)
                        .id_salt(("inspector-notes-edit", item.key))
                        .frame(egui::Frame::NONE)
                        .font(FontId::new(12.0, FontFamily::Proportional))
                        .hint_text(RichText::new(f.tr.t("inspector-notes-hint")).size(12.0).color(p.tertiary))
                        .desired_rows(3)
                        .desired_width(f32::INFINITY),
                )
            });

        let edit_resp = frame_out.inner;
        let rect = frame_out.response.rect;
        let radius = CornerRadius::same(6);
        let stroke = if edit_resp.has_focus() {
            Stroke::new(1.2, p.accent.gamma_multiply(0.85))
        } else {
            Stroke::new(1.0, p.hairline)
        };
        ui.painter().set(bg_idx, Shape::rect_filled(rect, radius, fill));
        ui.painter()
            .set(stroke_idx, Shape::rect_stroke(rect, radius, stroke, StrokeKind::Inside));

        let is_dirty_now = st.notes_draft != persisted;
        if edit_resp.lost_focus() {
            if is_dirty_now {
                out.actions.push(Action::SaveNote(st.notes_draft.clone()));
            }
            if st.notes_draft.trim().is_empty() {
                st.notes_expanded = false;
            }
        }

        if is_dirty_now {
            ui.add_space(4.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if compact_action_button(ui, p, None, &f.tr.t("inspector-save"), true).clicked() {
                    out.actions.push(Action::SaveNote(st.notes_draft.clone()));
                }
            });
        }
    });
}

fn show_tags_section(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;
    let count_badge = (!f.selected_tags.is_empty()).then(|| f.selected_tags.len().to_string());

    widgets::collapsible_section(
        ui,
        p,
        "inspector-tags-sec",
        &f.tr.t("inspector-tags"),
        true,
        count_badge.as_deref(),
        |ui| {
            if !f.selected_tags.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
                    for tag in f.selected_tags {
                        if widgets::filter_chip(ui, p, tag) {
                            out.actions.push(Action::RemoveTag(tag.clone()));
                        }
                    }
                });
                ui.add_space(6.0);
            }

            let submitted = inline_text_submit_row(
                ui,
                p,
                "inspector-add-tag-input",
                &mut st.new_tag_text,
                &f.tr.t("inspector-tags-hint"),
                Icon::Plus,
                &f.tr.t("cmd-item-tag-add"),
            );
            let comma_commit = st.new_tag_text.contains(',');
            if submitted || comma_commit {
                for raw in st.new_tag_text.split(',') {
                    let trimmed = raw.trim();
                    if !trimmed.is_empty() {
                        out.actions.push(Action::AddTag(trimmed.to_owned()));
                    }
                }
                st.new_tag_text.clear();
            }

            // Prefix autocomplete suggestions from library tags not already on the item
            let prefix = st.new_tag_text.trim().to_ascii_lowercase();
            if !prefix.is_empty() {
                let suggestions = matching_tag_suggestions(&prefix, &f.sidebar_data.tags, f.selected_tags);
                if !suggestions.is_empty() {
                    ui.add_space(5.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        for suggestion in suggestions {
                            if tag_suggestion_pill(ui, p, suggestion).clicked() {
                                out.actions.push(Action::AddTag(suggestion.to_owned()));
                                st.new_tag_text.clear();
                            }
                        }
                    });
                }
            }
        },
    );
}

fn matching_tag_suggestions<'a>(
    prefix_lower: &str,
    all_tags: &'a [(String, usize)],
    existing: &[String],
) -> Vec<&'a str> {
    all_tags
        .iter()
        .map(|(name, _)| name.as_str())
        .filter(|name| {
            let lower = name.to_ascii_lowercase();
            lower.starts_with(prefix_lower) && !existing.iter().any(|e| e.eq_ignore_ascii_case(name))
        })
        .take(6)
        .collect()
}

fn tag_suggestion_pill(ui: &mut Ui, p: &Palette, tag: &str) -> Response {
    let font = FontId::new(11.0, FontFamily::Proportional);
    let galley = ui.painter().layout_no_wrap(tag.to_owned(), font, p.text);
    let w = 8.0 + galley.size().x + 8.0;
    let h = 20.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let radius = CornerRadius::same(10);
        let bg = if hovered {
            p.accent.gamma_multiply(if p.dark { 0.24 } else { 0.14 })
        } else {
            p.surface_elevated
        };
        let stroke = if hovered {
            Stroke::new(1.0, p.accent.gamma_multiply(0.55))
        } else {
            Stroke::new(1.0, p.hairline)
        };
        ui.painter().rect_filled(rect, radius, bg);
        ui.painter().rect_stroke(rect, radius, stroke, StrokeKind::Inside);
        let fg = if hovered { p.accent } else { p.secondary };
        ui.painter()
            .galley(Pos2::new(rect.left() + 8.0, rect.center().y - galley.size().y * 0.5), galley, fg);
    }
    resp
}

fn show_exif_section(ui: &mut Ui, f: &Frame<'_>, item: &SessionItem) {
    let p = f.palette;
    widgets::collapsible_section(ui, p, "inspector-exif-sec", &f.tr.t("inspector-exif"), true, None, |ui| {
        let exif = f.selected_exif;
        let camera = format_camera(
            exif.and_then(|e| e.camera_make.as_deref()).or(item.camera_make.as_deref()),
            exif.and_then(|e| e.camera_model.as_deref()).or(item.camera_model.as_deref()),
        );
        let lens = exif
            .and_then(|e| e.lens_model.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let exposure_line = exif.and_then(format_exposure_summary);
        let captured = exif
            .and_then(|e| e.capture_date.map(|secs| format_epoch_secs(secs, e.utc_offset_seconds)))
            .filter(|s| !s.is_empty());
        let dims = exif
            .and_then(|e| e.pixel_width.zip(e.pixel_height))
            .or(item.pixel_size)
            .map(|(w, h)| format_dimensions_mp(w, h));
        let file_size = crate::chrome::format_size(item.size);
        let modified = item
            .modified
            .map(crate::chrome::format_time)
            .or_else(|| item.modified_secs.map(|s| format_epoch_secs(s, None)))
            .filter(|s| !s.is_empty());
        let folder = parent_folder_name(&item.path);
        let orientation = exif
            .and_then(|e| e.orientation)
            .or(item.orientation)
            .and_then(format_orientation);
        let video_info = if item.kind == MediaKind::Video || exif.and_then(|e| e.duration_seconds).is_some() {
            format_video_info(
                exif.and_then(|e| e.duration_seconds).or(item.duration_seconds),
                exif.and_then(|e| e.codec_four_cc.as_deref()),
            )
        } else {
            None
        };

        egui::Grid::new("inspector-exif-grid")
            .num_columns(2)
            .spacing([10.0, 4.0])
            .min_col_width(66.0)
            .show(ui, |ui| {
                if let Some(cam) = camera {
                    exif_row(ui, p, &f.tr.t("inspector-camera"), &cam, false);
                }
                if let Some(lens_str) = lens {
                    exif_row(ui, p, &f.tr.t("inspector-lens"), lens_str, false);
                }
                if let Some(exp) = exposure_line {
                    exif_row(ui, p, &f.tr.t("inspector-exposure-info"), &exp, true);
                }
                if let Some(cap) = captured {
                    exif_row(ui, p, &f.tr.t("inspector-captured"), &cap, true);
                }
                if let Some(dim) = dims {
                    exif_row(ui, p, &f.tr.t("inspector-dimensions"), &dim, true);
                }
                exif_row(ui, p, &f.tr.t("column-size"), &file_size, true);
                if let Some(mod_str) = modified {
                    exif_row(ui, p, &f.tr.t("column-date"), &mod_str, true);
                }
                if let Some(folder_name) = folder {
                    exif_row(ui, p, &f.tr.t("inspector-folder"), &folder_name, false);
                }
                if let Some(ori) = orientation {
                    exif_row(ui, p, &f.tr.t("inspector-orientation"), ori, true);
                }
                if let Some(log_lbl) = f.log_label {
                    exif_row(ui, p, "LOG", log_lbl, false);
                }
                if let Some(vid) = video_info {
                    exif_row(ui, p, &f.tr.t("inspector-duration"), &vid, true);
                }
            });
    });
}

fn exif_row(ui: &mut Ui, p: &Palette, key: &str, value: &str, mono: bool) {
    ui.label(RichText::new(key).size(11.5).color(p.secondary));
    let font = if mono {
        FontId::new(11.5, FontFamily::Monospace)
    } else {
        FontId::new(11.5, FontFamily::Proportional)
    };
    ui.add(egui::Label::new(RichText::new(value).font(font).color(p.text)).wrap());
    ui.end_row();
}

fn show_virtual_copies_section(ui: &mut Ui, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;
    let has_copies = !f.selected_copies.is_empty();
    let badge = has_copies.then(|| f.selected_copies.len().to_string());

    widgets::collapsible_section(
        ui,
        p,
        ("inspector-virtual-copies-sec", has_copies),
        &f.tr.t("inspector-virtual-copy"),
        has_copies,
        badge.as_deref(),
        |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            // Master / Original row
            if selectable_list_row(
                ui,
                p,
                "vcopy-master",
                Some(Icon::Camera),
                &f.tr.t("edit-original"),
                None,
                f.active_copy_id.is_none(),
                false,
                false,
            )
            .0
            {
                out.actions.push(Action::SelectVirtualCopy(None));
            }

            // Virtual Copy entries
            for copy in f.selected_copies {
                let selected = f.active_copy_id == Some(copy.id.as_str());
                let (clicked, deleted) = show_copy_row(ui, p, f, copy, selected);
                if deleted {
                    out.actions.push(Action::DeleteVirtualCopy(copy.id.clone()));
                } else if clicked {
                    out.actions.push(Action::SelectVirtualCopy(Some(copy.id.clone())));
                }
            }

            ui.add_space(4.0);
            if compact_action_button(ui, p, Some(Icon::Plus), &f.tr.t("ctx-create-copy"), false).clicked() {
                out.actions.push(Action::CreateVirtualCopy);
            }
        },
    );
}

fn show_copy_row(ui: &mut Ui, p: &Palette, f: &Frame<'_>, copy: &CopyEntry, selected: bool) -> (bool, bool) {
    let title = format!("{} {}", f.tr.t("inspector-virtual-copy"), copy.number);
    let badge = if copy.has_edit { Some("•") } else { None };
    selectable_list_row(
        ui,
        p,
        ("vcopy-row", copy.id.as_str()),
        Some(Icon::VirtualCopy),
        &title,
        badge,
        selected,
        true,
        false,
    )
}

// ============================================================================
// EDIT FACE
// ============================================================================

fn show_edit_face(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output, bottom_clearance: f32) {
    let p = f.palette;
    let (Some(recipe_ref), Some(item)) = (f.recipe, f.selected_item) else {
        egui::Frame::NONE
            .inner_margin(Margin { left: 10, right: 10, top: 4, bottom: 0 })
            .show(ui, |ui| {
                show_empty_state(ui, p, Icon::Sliders, &f.tr.t("inspector-select-to-edit"), bottom_clearance);
            });
        return;
    };

    let mut recipe = recipe_ref.clone();
    let mut delta = EditDelta::default();

    // Keep layer selection/rename indices valid if recipe changed underneath.
    let layer_count = recipe.layers.as_ref().map_or(0, Vec::len);
    if st.active_layer_idx.is_some_and(|i| i >= layer_count) {
        st.active_layer_idx = None;
    }
    if st.renaming_layer_idx.is_some_and(|i| i >= layer_count) {
        st.renaming_layer_idx = None;
    }

    let snap_creating_id = egui::Id::unique("inspector-pinned-snap-creating");
    let snap_creating = ui.ctx().data(|d| d.get_temp::<bool>(snap_creating_id)).unwrap_or(false);

    let full_rect = ui.max_rect();
    let footer_bottom = (full_rect.max.y - bottom_clearance).max(full_rect.min.y + 80.0);
    let footer_h = pinned_footer_height(st, snap_creating);
    let ideal_footer_top = (footer_bottom - footer_h).max(full_rect.min.y + 80.0);

    // ── Top 1 (Advanced only): Compact Icon-Only Tab Bar + 1px Hairline ─────
    if st.edit_mode == EditMode::Advanced {
        egui::Frame::NONE
            .inner_margin(Margin { left: 10, right: 10, top: 4, bottom: 5 })
            .show(ui, |ui| {
                show_advanced_tab_bar(ui, p, f, &mut st.edit_tab);
            });
        paint_full_hairline(ui, p, full_rect.x_range());
    }

    // ── Top 2 (Pinned Overview): Histogram + Navigator Side by Side ─────────
    egui::Frame::NONE
        .inner_margin(Margin { left: 10, right: 10, top: 6, bottom: 6 })
        .show(ui, |ui| {
            show_overview_section(ui, p, st, f, item, out);
        });

    // ── Top 3 (Multi-Selection Sync Bar) ────────────────────────────────────
    if f.selected_count > 1 {
        egui::Frame::NONE
            .inner_margin(Margin { left: 10, right: 10, top: 0, bottom: 6 })
            .show(ui, |ui| {
                show_sync_bar(ui, p, f, out);
            });
    }

    paint_full_hairline(ui, p, full_rect.x_range());

    // ── Top 4 (Advanced only): Pinned Layers & Masks Panel ──────────────────
    if st.edit_mode == EditMode::Advanced {
        show_pinned_layers_panel(ui, p, st, f, &mut recipe, &mut delta);
        paint_full_hairline(ui, p, full_rect.x_range());
    }

    // ── Middle (Scrollable Tool Area) — exact height above Pinned Footer ────
    let current_y = ui.cursor().top();
    let scroll_h = (ideal_footer_top - current_y).max(60.0);
    let actual_footer_top = (current_y + scroll_h).min(footer_bottom);

    let scroll_rect = Rect::from_min_max(
        Pos2::new(full_rect.min.x, current_y),
        Pos2::new(full_rect.max.x, actual_footer_top),
    );
    let footer_rect = Rect::from_min_max(
        Pos2::new(full_rect.min.x, actual_footer_top),
        Pos2::new(full_rect.max.x, footer_bottom),
    );

    ui.scope_builder(UiBuilder::new().max_rect(scroll_rect), |ui| {
        ui.set_clip_rect(scroll_rect.intersect(ui.clip_rect()));
        egui::Frame::NONE
            .inner_margin(Margin { left: 10, right: 10, top: 2, bottom: 0 })
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt(("inspector-edit-scroll", st.edit_mode as u8, st.edit_tab as u8))
                    .max_height(scroll_rect.height().max(40.0))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        match st.edit_mode {
                            EditMode::Easy => show_easy_mode(ui, p, st, f, &mut recipe, &mut delta, out),
                            EditMode::Advanced => show_advanced_mode(ui, p, st, f, &mut recipe, &mut delta, out),
                        }
                        ui.add_space(10.0);
                    });
            });
    });

    // ── Bottom Pinned Footer: Snapshots + History (outside tool scroll!) ────
    if footer_rect.height() > 1.0 {
        ui.scope_builder(UiBuilder::new().max_rect(footer_rect), |ui| {
            ui.set_clip_rect(footer_rect.intersect(ui.clip_rect()));
            show_pinned_history_footer(ui, p, st, f, out, snap_creating_id, snap_creating);
        });
    }

    if delta.commit {
        out.actions.push(Action::DevelopCommit(recipe));
    } else if delta.preview {
        out.actions.push(Action::DevelopPreview { recipe, wb_dragging: delta.wb_dragging });
    }
}

fn paint_full_hairline(ui: &mut Ui, p: &Palette, x_range: egui::Rangef) {
    let (_, rect) = ui.allocate_space(Vec2::new(ui.available_width().max(1.0), 1.0));
    ui.painter().hline(x_range, rect.top() + 0.5, Stroke::new(1.0, p.hairline));
}

// ---- Pinned Overview: Histogram + Navigator Side by Side -------------------------

fn show_overview_section(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    item: &SessionItem,
    out: &mut Output,
) {
    let avail_w = ui.available_width().max(120.0);
    let col_w = ((avail_w - OVERVIEW_GAP) * 0.5).max(56.0);

    // Side-by-side independently foldable disclosure headers
    let header_h = 20.0;
    let (hdr_rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, header_h), Sense::hover());
    let left_hdr = Rect::from_min_size(hdr_rect.min, Vec2::new(col_w, header_h));
    let right_hdr = Rect::from_min_size(
        Pos2::new(hdr_rect.min.x + col_w + OVERVIEW_GAP, hdr_rect.min.y),
        Vec2::new((hdr_rect.max.x - (hdr_rect.min.x + col_w + OVERVIEW_GAP)).max(40.0), header_h),
    );

    ui.scope_builder(UiBuilder::new().max_rect(left_hdr), |ui| {
        overview_fold_header(ui, p, "overview-hist-toggle", &f.tr.t("inspector-histogram"), &mut st.histogram_open);
    });
    ui.scope_builder(UiBuilder::new().max_rect(right_hdr), |ui| {
        overview_fold_header(
            ui,
            p,
            "overview-nav-toggle",
            &tr_or(f.tr, "edit-navigator", "Navigator"),
            &mut st.navigator_open,
        );
    });

    if !st.histogram_open && !st.navigator_open {
        return;
    }

    ui.add_space(5.0);

    match (st.histogram_open, st.navigator_open) {
        (true, true) => {
            let body_h = OVERVIEW_CANVAS_H + 4.0 + OVERVIEW_NAV_CTRL_H;
            let (body_rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, body_h), Sense::hover());
            let left_col = Rect::from_min_size(body_rect.min, Vec2::new(col_w, body_h));
            let right_x = body_rect.min.x + col_w + OVERVIEW_GAP;
            let right_col = Rect::from_min_size(
                Pos2::new(right_x, body_rect.min.y),
                Vec2::new((body_rect.max.x - right_x).max(56.0), body_h),
            );

            ui.scope_builder(UiBuilder::new().max_rect(left_col), |ui| {
                widgets::histogram_widget(ui, p, f.histogram.map(|h| h.as_ref()), OVERVIEW_CANVAS_H);
                ui.add_space(4.0);
                widgets::zone_strip(ui, p, OVERVIEW_ZONE_H);
            });
            ui.scope_builder(UiBuilder::new().max_rect(right_col), |ui| {
                show_navigator_canvas(ui, p, f, item, OVERVIEW_CANVAS_H, out);
                ui.add_space(4.0);
                show_navigator_controls(ui, p, f, OVERVIEW_NAV_CTRL_H, out);
            });
        }
        (true, false) => {
            widgets::histogram_widget(ui, p, f.histogram.map(|h| h.as_ref()), OVERVIEW_CANVAS_H);
            ui.add_space(4.0);
            widgets::zone_strip(ui, p, OVERVIEW_ZONE_H);
        }
        (false, true) => {
            show_navigator_canvas(ui, p, f, item, OVERVIEW_CANVAS_H, out);
            ui.add_space(4.0);
            show_navigator_controls(ui, p, f, OVERVIEW_NAV_CTRL_H, out);
        }
        (false, false) => {}
    }
}

fn overview_fold_header(ui: &mut Ui, p: &Palette, id_salt: &str, title: &str, open: &mut bool) {
    let w = ui.available_width().max(40.0);
    let h = ui.available_height().max(18.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    let id = ui.make_persistent_id(id_salt);
    if resp.clicked() {
        *open = !*open;
    }
    let openness = ui.ctx().animate_bool_with_time(id.with("anim"), *open, 0.16);

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if resp.hovered() {
            painter.rect_filled(rect, CornerRadius::same(4), p.hover);
        }
        let chev_color = if resp.hovered() || *open { p.text } else { p.secondary };
        paint_animated_chevron(painter, Pos2::new(rect.left() + 6.5, rect.center().y), openness, chev_color);

        let title_x = rect.left() + 15.0;
        let title_w = (rect.right() - title_x - 2.0).max(0.0);
        if title_w > 4.0 {
            let fg = if *open || resp.hovered() { p.text } else { p.secondary };
            let mut job = egui::text::LayoutJob::single_section(
                title.to_owned(),
                egui::text::TextFormat {
                    font_id: FontId::new(11.5, semibold()),
                    color: fg,
                    ..Default::default()
                },
            );
            job.wrap = egui::text::TextWrapping {
                max_width: title_w,
                max_rows: 1,
                break_anywhere: true,
                overflow_character: Some('…'),
            };
            let galley = painter.layout_job(job);
            painter.galley(Pos2::new(title_x, rect.center().y - galley.size().y * 0.5), galley, fg);
        }
    }
}

fn navigator_fitted_rect(inner: Rect, item: &SessionItem, thumb_size: Option<[u32; 2]>) -> Rect {
    let box_aspect = inner.width() / inner.height().max(1.0);
    // Prefer the decoded thumbnail's exact aspect ratio (matching Swift `EditNavigator.swift`)
    // so portrait RAW/DNG thumbnails never stretch horizontally when EXIF dimensions are absent.
    let img_aspect = match thumb_size {
        Some([tw, th]) if tw > 0 && th > 0 => tw as f32 / th as f32,
        _ => match item.pixel_size {
            Some((w, h)) if w > 0 && h > 0 => {
                let rotated = matches!(item.orientation, Some(5..=8));
                if rotated { h as f32 / w as f32 } else { w as f32 / h as f32 }
            }
            _ => box_aspect,
        },
    };
    let (iw, ih) = if img_aspect > box_aspect {
        (inner.width(), (inner.width() / img_aspect.max(0.05)).min(inner.height()))
    } else {
        ((inner.height() * img_aspect).min(inner.width()), inner.height())
    };
    Rect::from_center_size(inner.center(), Vec2::new(iw.max(1.0), ih.max(1.0)))
}

fn show_navigator_canvas(
    ui: &mut Ui,
    p: &Palette,
    f: &Frame<'_>,
    item: &SessionItem,
    height: f32,
    out: &mut Output,
) {
    let w = ui.available_width().max(56.0);
    let nav_active = f.viewing || f.split_active;
    let sense = if nav_active { Sense::click_and_drag() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, height), sense);

    let inner = rect.shrink(2.0);
    let thumb_size = f.filmstrip_thumb_sizes.get(&item.key).copied();
    let image_rect = navigator_fitted_rect(inner, item, thumb_size);

    // Click or drag anywhere inside the Navigator canvas pans the viewer to that normalized point.
    if nav_active
        && (resp.clicked() || resp.dragged())
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let nx = ((pos.x - image_rect.left()) / image_rect.width().max(1.0)).clamp(0.0, 1.0);
        let ny = ((pos.y - image_rect.top()) / image_rect.height().max(1.0)).clamp(0.0, 1.0);
        out.actions.push(Action::ViewerPanToNormalized([nx, ny]));
    }

    if !ui.is_rect_visible(rect) {
        return;
    }

    let painter = ui.painter();
    let radius = CornerRadius::same(4);
    let mat_bg = if p.dark { Color32::from_rgb(0x13, 0x13, 0x15) } else { Color32::from_rgb(0x1c, 0x1c, 0x1f) };
    painter.rect_filled(rect, radius, mat_bg);

    if let Some(&tex_id) = f.filmstrip_thumbs.get(&item.key) {
        let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        painter.add(Shape::Rect(
            RectShape::filled(image_rect, CornerRadius::same(2), Color32::WHITE).with_texture(tex_id, uv),
        ));
    } else {
        painter.rect_filled(image_rect, CornerRadius::same(2), Color32::from_white_alpha(10));
        let glyph_rect = Rect::from_center_size(image_rect.center(), Vec2::splat(16.0));
        paint_photo_glyph(painter, glyph_rect, Color32::from_white_alpha(55));
    }

    // Viewport visible rectangle overlay when viewer or split is active
    if nav_active {
        let [raw_x, raw_y, raw_w, raw_h] = f.viewer_visible_rect;
        let vx = raw_x.clamp(0.0, 1.0);
        let vy = raw_y.clamp(0.0, 1.0);
        let vw = raw_w.clamp(0.0, 1.0 - vx);
        let vh = raw_h.clamp(0.0, 1.0 - vy);
        let zoomed = vw < 0.999 || vh < 0.999;

        let vis_rect = Rect::from_min_size(
            Pos2::new(image_rect.left() + vx * image_rect.width(), image_rect.top() + vy * image_rect.height()),
            Vec2::new((vw * image_rect.width()).max(4.0), (vh * image_rect.height()).max(4.0)),
        )
        .intersect(image_rect);

        if zoomed {
            let dim = Color32::from_black_alpha(120);
            // 4 surrounding dimmed strips outside the visible viewport rect
            let strips = [
                // Top
                Rect::from_min_max(image_rect.left_top(), Pos2::new(image_rect.right(), vis_rect.top())),
                // Bottom
                Rect::from_min_max(Pos2::new(image_rect.left(), vis_rect.bottom()), image_rect.right_bottom()),
                // Left
                Rect::from_min_max(Pos2::new(image_rect.left(), vis_rect.top()), Pos2::new(vis_rect.left(), vis_rect.bottom())),
                // Right
                Rect::from_min_max(Pos2::new(vis_rect.right(), vis_rect.top()), Pos2::new(image_rect.right(), vis_rect.bottom())),
            ];
            for strip in strips {
                if strip.width() > 0.2 && strip.height() > 0.2 {
                    painter.rect_filled(strip, CornerRadius::ZERO, dim);
                }
            }
        }
        // Always paint the crisp 1.5 px white viewport frame + dark halo (matching Swift `EditNavigator.swift`)
        painter.rect_stroke(
            vis_rect.expand(0.75),
            CornerRadius::ZERO,
            Stroke::new(1.0, Color32::from_black_alpha(132)),
            StrokeKind::Middle,
        );
        painter.rect_stroke(vis_rect, CornerRadius::ZERO, Stroke::new(1.5, Color32::WHITE), StrokeKind::Inside);
    }

    painter.rect_stroke(rect, radius, Stroke::new(1.0, p.pill_stroke), StrokeKind::Inside);
}

fn show_navigator_controls(ui: &mut Ui, p: &Palette, f: &Frame<'_>, height: f32, out: &mut Output) {
    let w = ui.available_width().max(56.0);
    let nav_active = f.viewing || f.split_active;
    let (row_rect, _) = ui.allocate_exact_size(Vec2::new(w, height), Sense::hover());

    ui.scope_builder(
        UiBuilder::new()
            .max_rect(row_rect)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.add_enabled_ui(nav_active, |ui| {
                let fit_lbl = f.tr.t("viewer-fit");
                if nav_compact_button(ui, p, &fit_lbl, nav_active).clicked() {
                    out.actions.push(Action::ViewerSetFit);
                }
                let actual_lbl = tr_or(f.tr, "viewer-zoom-actual", "100%");
                if nav_compact_button(ui, p, &actual_lbl, nav_active).clicked() {
                    out.actions.push(Action::ViewerSetActual);
                }
            });

            if nav_active
                && let Some(pct) = f.viewer_zoom_pct
                && ui.available_width() >= 28.0
            {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{pct}%"))
                            .font(FontId::new(10.5, FontFamily::Monospace))
                            .color(p.secondary),
                    );
                });
            }
        },
    );
}

fn nav_compact_button(ui: &mut Ui, p: &Palette, label: &str, enabled: bool) -> Response {
    let font = FontId::new(11.0, FontFamily::Proportional);
    let fg = if enabled { p.text } else { p.tertiary };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, fg);
    let w = (galley.size().x + 12.0).max(26.0);
    let h = 20.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), if enabled { Sense::click() } else { Sense::hover() });
    if ui.is_rect_visible(rect) {
        let radius = CornerRadius::same(5);
        let bg = if enabled && resp.hovered() {
            p.hover
        } else if enabled {
            p.surface_elevated
        } else {
            p.surface_elevated.gamma_multiply(0.5)
        };
        ui.painter().rect_filled(rect, radius, bg);
        ui.painter()
            .rect_stroke(rect, radius, Stroke::new(1.0, p.hairline), StrokeKind::Inside);
        ui.painter().galley(
            Pos2::new(rect.center().x - galley.size().x * 0.5, rect.center().y - galley.size().y * 0.5),
            galley,
            fg,
        );
    }
    resp
}

// ---- Calm Single-Line Multi-Selection Sync Bar -----------------------------------

fn show_sync_bar(ui: &mut Ui, p: &Palette, f: &Frame<'_>, out: &mut Output) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(
            RichText::new(f.tr.count("inspector-multi-selected", f.selected_count))
                .size(11.0)
                .color(p.secondary),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if compact_action_button(ui, p, None, &f.tr.t("edit-sync-selected"), false).clicked() {
                out.actions.push(Action::DevelopSyncToSelected);
            }
        });
    });
}

// ---- Section Modification Helpers ------------------------------------------------

fn light_group_modified(r: &EditRecipe) -> bool {
    r.exposure.is_some_and(|e| e.exposure.abs() > 1e-5 || e.contrast.abs() > 1e-5 || e.brightness.abs() > 1e-5)
}

fn reset_light_group(r: &mut EditRecipe) {
    if let Some(e) = r.exposure.as_mut() {
        e.exposure = 0.0;
        e.contrast = 0.0;
        e.brightness = 0.0;
        if e.is_identity() {
            r.exposure = None;
        }
    }
}

fn hdr_modified(r: &EditRecipe) -> bool {
    r.high_dynamic_range.is_some_and(|h| !h.is_identity())
}

fn wb_modified(r: &EditRecipe) -> bool {
    r.white_balance.is_some_and(|w| !w.is_identity())
}

fn saturation_modified(r: &EditRecipe) -> bool {
    r.exposure.is_some_and(|e| e.saturation.abs() > 1e-5)
}

fn reset_saturation(r: &mut EditRecipe) {
    if let Some(e) = r.exposure.as_mut() {
        e.saturation = 0.0;
        if e.is_identity() {
            r.exposure = None;
        }
    }
}

// ---- Easy Mode -------------------------------------------------------------------

fn show_easy_mode(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    out: &mut Output,
) {
    // 1. Light (Exposure + Contrast + HDR)
    let easy_light_mod = light_group_modified(recipe) || hdr_modified(recipe);
    if widgets::collapsible_section_reset(
        ui,
        p,
        "easy-light",
        &f.tr.t("inspector-section-light"),
        true,
        easy_light_mod,
        |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            slider_exposure(ui, p, f, recipe, delta, "easy-exp");
            slider_contrast(ui, p, f, recipe, delta, "easy-con");
            slider_highlights(ui, p, f, recipe, delta, "easy-hl");
            slider_shadows(ui, p, f, recipe, delta, "easy-sh");
            slider_whites(ui, p, f, recipe, delta, "easy-wh");
            slider_blacks(ui, p, f, recipe, delta, "easy-bl");
        },
    ) {
        reset_light_group(recipe);
        recipe.high_dynamic_range = None;
        delta.commit = true;
    }

    // 2. Color (WB Kelvin/Tint gradients + Saturation + B&W)
    let easy_color_mod = wb_modified(recipe)
        || saturation_modified(recipe)
        || recipe.black_and_white.is_some_and(|b| b.enabled);
    if widgets::collapsible_section_reset(
        ui,
        p,
        "easy-color",
        &f.tr.t("inspector-section-color"),
        true,
        easy_color_mod,
        |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            slider_temperature(ui, p, f, recipe, delta, "easy-temp");
            slider_tint(ui, p, f, recipe, delta, "easy-tint");
            slider_saturation(ui, p, f, recipe, delta, "easy-sat");
            ui.add_space(2.0);
            let mut bw = recipe.black_and_white.is_some_and(|b| b.enabled);
            if ui.checkbox(&mut bw, f.tr.t("inspector-mono")).changed() {
                recipe.black_and_white.get_or_insert_with(BlackAndWhite::default).enabled = bw;
                delta.commit = true;
            }
        },
    ) {
        recipe.white_balance = None;
        reset_saturation(recipe);
        if let Some(bw) = recipe.black_and_white.as_mut() {
            bw.enabled = false;
            if bw.is_identity() {
                recipe.black_and_white = None;
            }
        }
        delta.commit = true;
    }

    // 3. Effects (Clarity + Dehaze + Vignette + Grain)
    let easy_effects_mod = recipe.clarity.is_some_and(|c| !c.is_identity())
        || recipe.dehaze.is_some_and(|d| !d.is_identity())
        || recipe.vignette.is_some_and(|v| !v.is_identity())
        || recipe.grain.is_some_and(|g| !g.is_identity());
    if widgets::collapsible_section_reset(
        ui,
        p,
        "easy-effects",
        &f.tr.t("inspector-section-effects"),
        true,
        easy_effects_mod,
        |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            slider_clarity(ui, p, f, recipe, delta, "easy-clarity");
            slider_dehaze(ui, p, f, recipe, delta, "easy-dehaze");
            slider_vignette_amount(ui, p, f, recipe, delta, "easy-vignette");
            slider_grain_amount(ui, p, f, recipe, delta, "easy-grain");
        },
    ) {
        recipe.clarity = None;
        recipe.dehaze = None;
        recipe.vignette = None;
        recipe.grain = None;
        delta.commit = true;
    }

    // 4. Styles (compact collapsible section at bottom of Easy mode)
    show_styles_section(ui, p, st, f, out);
}

// ---- Advanced Mode Tab Bar -------------------------------------------------------

fn show_advanced_tab_bar(ui: &mut Ui, p: &Palette, f: &Frame<'_>, tab: &mut EditTab) {
    let tabs = [
        (EditTab::Adjust, Icon::Sun, f.tr.t("inspector-adjust")),
        (EditTab::Color, Icon::Palette, f.tr.t("inspector-section-color")),
        (EditTab::Detail, Icon::Sliders, f.tr.t("inspector-section-detail")),
        (EditTab::Effects, Icon::Sparkles, f.tr.t("inspector-section-effects")),
        (EditTab::Monochrome, Icon::Eye, f.tr.t("inspector-section-bw")),
    ];

    let w = ui.available_width().max(120.0);
    let h = 26.0;
    let (bar_rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    let bar_id = ui.make_persistent_id("adv-edit-tab-bar");
    let cell_w = bar_rect.width() / (tabs.len() as f32);

    let mut hovered_idx = None;
    for (idx, (t, _icon, tip)) in tabs.iter().enumerate() {
        let cell = Rect::from_min_size(
            Pos2::new(bar_rect.left() + (idx as f32) * cell_w, bar_rect.top()),
            Vec2::new(cell_w, h),
        );
        let resp = ui
            .interact(cell, bar_id.with(idx), Sense::click())
            .on_hover_text(tip);
        if resp.clicked() {
            *tab = *t;
        }
        if resp.hovered() {
            hovered_idx = Some(idx);
        }
    }

    let active_idx = tabs.iter().position(|(t, _, _)| *t == *tab).unwrap_or(0);
    let anim_idx = ui.ctx().animate_value_with_time(bar_id.with("slide"), active_idx as f32, 0.16);

    if ui.is_rect_visible(bar_rect) {
        let painter = ui.painter();
        if let Some(h_idx) = hovered_idx
            && h_idx != active_idx
        {
            let h_cell = Rect::from_min_size(
                Pos2::new(bar_rect.left() + (h_idx as f32) * cell_w, bar_rect.top()),
                Vec2::new(cell_w, h),
            );
            painter.rect_filled(h_cell.shrink(1.5), CornerRadius::same(5), p.hover);
        }

        // Smoothly sliding active tab highlight
        let active_cell = Rect::from_min_size(
            Pos2::new(bar_rect.left() + anim_idx * cell_w, bar_rect.top()),
            Vec2::new(cell_w, h),
        );
        let active_inner = active_cell.shrink(1.5);
        painter.rect_filled(
            active_inner,
            CornerRadius::same(5),
            p.accent.gamma_multiply(if p.dark { 0.22 } else { 0.14 }),
        );

        for (idx, (_t, icon, _tip)) in tabs.iter().enumerate() {
            let cell = Rect::from_min_size(
                Pos2::new(bar_rect.left() + (idx as f32) * cell_w, bar_rect.top()),
                Vec2::new(cell_w, h),
            );
            let weight = (1.0 - (anim_idx - idx as f32).abs()).clamp(0.0, 1.0);
            let fg = if hovered_idx == Some(idx) && idx != active_idx {
                p.text
            } else {
                lerp_color(p.secondary, p.accent, weight)
            };
            let icon_rect = Rect::from_center_size(cell.center(), Vec2::splat(14.5));
            icons::paint(painter, icon_rect, *icon, fg);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MaskKind {
    Linear,
    Radial,
    Luminance,
}

impl MaskKind {
    fn from_mask(mask: &Mask) -> Self {
        match mask {
            Mask::LinearGradient { .. } => Self::Linear,
            Mask::RadialGradient { .. } => Self::Radial,
            Mask::LuminanceRange { .. } => Self::Luminance,
        }
    }

    fn short_tag(self) -> &'static str {
        match self {
            Self::Linear => "Linear",
            Self::Radial => "Radial",
            Self::Luminance => "Luma",
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::Linear => Icon::MaskLinear,
            Self::Radial => Icon::MaskRadial,
            Self::Luminance => Icon::MaskLuma,
        }
    }

    fn label(self, tr: &crate::i18n::Tr) -> String {
        match self {
            Self::Linear => tr.t("inspector-mask-linear").trim_start_matches("+ ").to_owned(),
            Self::Radial => tr.t("inspector-mask-radial").trim_start_matches("+ ").to_owned(),
            Self::Luminance => tr.t("inspector-mask-luma").trim_start_matches("+ ").to_owned(),
        }
    }

    fn add_layer(self, recipe: &mut EditRecipe) -> usize {
        let layers = recipe.layers.get_or_insert_with(Vec::new);
        let next_num = layers
            .iter()
            .filter_map(|l| l.id.strip_prefix("m-").and_then(|n| n.parse::<usize>().ok()))
            .max()
            .unwrap_or(layers.len())
            + 1;
        let (name, mask) = match self {
            Self::Linear => (
                format!("Linear {next_num}"),
                Mask::LinearGradient { start: [0.5, 0.0], end: [0.5, 0.55], invert: false },
            ),
            Self::Radial => (
                format!("Radial {next_num}"),
                Mask::RadialGradient { center: [0.5, 0.5], radius: [0.35, 0.35], feather: 0.5, invert: false },
            ),
            Self::Luminance => (
                format!("Luma {next_num}"),
                Mask::LuminanceRange { low: 0.55, high: 1.0, feather: 0.15, invert: false },
            ),
        };
        layers.push(Layer {
            id: format!("m-{next_num}"),
            name,
            enabled: true,
            opacity: 1.0,
            mask,
            adjustments: LayerAdjustments::default(),
        });
        layers.len() - 1
    }
}

fn mask_inverted(mask: &Mask) -> bool {
    match *mask {
        Mask::LinearGradient { invert, .. }
        | Mask::RadialGradient { invert, .. }
        | Mask::LuminanceRange { invert, .. } => invert,
    }
}

fn toggle_mask_invert(mask: &mut Mask) {
    match mask {
        Mask::LinearGradient { invert, .. }
        | Mask::RadialGradient { invert, .. }
        | Mask::LuminanceRange { invert, .. } => *invert = !*invert,
    }
}

// ---- Pinned Layers & Masks Panel (Advanced Mode) ---------------------------------

fn show_pinned_layers_panel(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
) {
    let layer_count = recipe.layers.as_ref().map_or(0, Vec::len);
    let badge = (layer_count > 0).then(|| format!("({layer_count})"));
    let title = tr_or(f.tr, "edit-layers-title", "Layers & Masks");

    // Collapsible header controlled by st.layers_open with animated chevron
    egui::Frame::NONE
        .inner_margin(Margin { left: 10, right: 10, top: 4, bottom: if st.layers_open { 2 } else { 4 } })
        .show(ui, |ui| {
            let w = ui.available_width().max(80.0);
            let h = 22.0;
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
            let hdr_id = ui.make_persistent_id("pinned-layers-header");
            if resp.clicked() {
                st.layers_open = !st.layers_open;
            }
            let openness = ui.ctx().animate_bool_with_time(hdr_id.with("anim"), st.layers_open, 0.16);

            if ui.is_rect_visible(rect) {
                let painter = ui.painter();
                if resp.hovered() {
                    painter.rect_filled(rect, CornerRadius::same(4), p.hover);
                }
                let chev_fg = if resp.hovered() || st.layers_open { p.text } else { p.secondary };
                paint_animated_chevron(painter, Pos2::new(rect.left() + 6.5, rect.center().y), openness, chev_fg);

                let title_galley = painter.layout_no_wrap(title, FontId::new(12.0, semibold()), p.text);
                let title_x = rect.left() + 17.0;
                let title_y = rect.center().y - title_galley.size().y * 0.5;
                let title_w = title_galley.size().x;
                painter.galley(Pos2::new(title_x, title_y), title_galley, p.text);

                if let Some(ref b) = badge {
                    let b_galley = painter.layout_no_wrap(
                        b.clone(),
                        FontId::new(11.0, FontFamily::Monospace),
                        p.secondary,
                    );
                    painter.galley(
                        Pos2::new(title_x + title_w + 5.0, rect.center().y - b_galley.size().y * 0.5),
                        b_galley,
                        p.secondary,
                    );
                }

                // Subtle active-layer accent dot when a mask layer is currently targeted
                if st.active_layer_idx.is_some() {
                    painter.circle_filled(Pos2::new(rect.right() - 7.0, rect.center().y), 2.6, p.accent);
                }
            }
        });

    if !st.layers_open {
        return;
    }

    egui::Frame::NONE
        .inner_margin(Margin { left: 10, right: 10, top: 2, bottom: 8 })
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 5.0;

            // 1. Tool palette row: Linear | Radial | Luminance | divider | Show Mask toggle
            show_layer_tool_palette(ui, p, st, f, recipe, delta);

            // 2. Layers header line: "Layers" + "+" popup + "-" delete + trailing Invert toggle
            show_layers_header_line(ui, p, st, f, recipe, delta);

            // 3. Fixed-height rounded outline box (layers top-down + Image Layer at bottom)
            show_layers_outline_box(ui, p, st, f, recipe, delta);

            // 4. Opacity & Feather sliders cleanly below the outline box
            show_layer_opacity_and_feather(ui, p, st, f, recipe, delta);
        });
}

fn show_layer_tool_palette(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
) {
    let active_kind = st
        .active_layer_idx
        .and_then(|i| recipe.layers.as_ref().and_then(|ls| ls.get(i)))
        .map(|l| MaskKind::from_mask(&l.mask));

    let avail_w = ui.available_width().max(120.0);
    let h = 24.0;
    let div_w = 9.0;
    let gap = 2.0;
    let btn_w = ((avail_w - div_w - gap * 2.0) / 4.0).max(24.0);
    let (row_rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, h), Sense::hover());

    let palette_kinds = [MaskKind::Linear, MaskKind::Radial, MaskKind::Luminance];
    let mut x = row_rect.left();
    let alt_held = ui.input(|i| i.modifiers.alt);

    for (i, kind) in palette_kinds.into_iter().enumerate() {
        let r = Rect::from_min_size(Pos2::new(x, row_rect.top()), Vec2::new(btn_w, h));
        let tip = kind.label(f.tr);
        let resp = ui
            .interact(r, ui.make_persistent_id(("layer-tool-btn", i)), Sense::click())
            .on_hover_text(tip);
        let selected = active_kind == Some(kind);

        if resp.clicked() {
            if alt_held || st.active_layer_idx.is_none() {
                let idx = kind.add_layer(recipe);
                st.active_layer_idx = Some(idx);
                st.renaming_layer_idx = None;
                delta.commit = true;
            } else if selected {
                // Already on this mask kind; stay selected cleanly.
            } else if let Some(existing_idx) = recipe
                .layers
                .as_ref()
                .and_then(|ls| ls.iter().rposition(|l| MaskKind::from_mask(&l.mask) == kind))
            {
                st.active_layer_idx = Some(existing_idx);
                st.renaming_layer_idx = None;
            } else {
                let idx = kind.add_layer(recipe);
                st.active_layer_idx = Some(idx);
                st.renaming_layer_idx = None;
                delta.commit = true;
            }
        }

        if ui.is_rect_visible(r) {
            paint_flat_tool_button(ui.painter(), p, r, kind.icon(), selected, resp.hovered(), true);
        }
        x += btn_w + gap;
    }

    // Crisp vertical divider
    let div_x = x - gap + div_w * 0.5;
    if ui.is_rect_visible(row_rect) {
        ui.painter().vline(div_x, (row_rect.top() + 4.0)..=(row_rect.bottom() - 4.0), Stroke::new(1.0, p.hairline));
    }
    x = x - gap + div_w;

    // Show Mask overlay toggle button
    let mask_btn_w = (row_rect.right() - x).max(24.0);
    let mask_rect = Rect::from_min_size(Pos2::new(x, row_rect.top()), Vec2::new(mask_btn_w, h));
    let mask_tip = tr_or(f.tr, "edit-show-mask", "Show Mask");
    let mask_resp = ui
        .interact(mask_rect, ui.make_persistent_id("layer-show-mask-toggle"), Sense::click())
        .on_hover_text(mask_tip);
    if mask_resp.clicked() {
        st.show_mask_overlay = !st.show_mask_overlay;
    }
    if ui.is_rect_visible(mask_rect) {
        let icon = if st.show_mask_overlay { Icon::Eye } else { Icon::EyeOff };
        paint_flat_tool_button(ui.painter(), p, mask_rect, icon, st.show_mask_overlay, mask_resp.hovered(), true);
    }
}

fn paint_flat_tool_button(
    painter: &egui::Painter,
    p: &Palette,
    rect: Rect,
    icon: Icon,
    active: bool,
    hovered: bool,
    enabled: bool,
) {
    let radius = CornerRadius::same(5);
    if active {
        painter.rect_filled(rect, radius, p.accent.gamma_multiply(if p.dark { 0.24 } else { 0.15 }));
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, p.accent.gamma_multiply(if p.dark { 0.45 } else { 0.35 })),
            StrokeKind::Inside,
        );
    } else if hovered && enabled {
        painter.rect_filled(rect, radius, p.hover);
    }
    let fg = if !enabled {
        p.tertiary
    } else if active {
        p.accent
    } else if hovered {
        p.text
    } else {
        p.secondary
    };
    icons::paint(painter, Rect::from_center_size(rect.center(), Vec2::splat(13.5)), icon, fg);
}

fn show_layers_header_line(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
) {
    let has_active_layer = st.active_layer_idx.is_some();
    let is_inverted = st
        .active_layer_idx
        .and_then(|i| recipe.layers.as_ref().and_then(|ls| ls.get(i)))
        .is_some_and(|l| mask_inverted(&l.mask));

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.label(RichText::new(f.tr.t("inspector-layers")).size(11.5).color(p.secondary));

        // "+" Add Layer popup menu
        let add_tip = tr_or(f.tr, "edit-add-layer", "Add Layer");
        let add_resp = micro_glyph_button(ui, p, "layers-add-btn", true, false, &add_tip, |painter, rect, fg| {
            icons::paint(painter, Rect::from_center_size(rect.center(), Vec2::splat(11.0)), Icon::Plus, fg);
        });
        Popup::menu(&add_resp)
            .id(ui.make_persistent_id("layers-add-popup"))
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_min_width(148.0);
                for kind in [MaskKind::Linear, MaskKind::Radial, MaskKind::Luminance] {
                    if ui.button(kind.label(f.tr)).clicked() {
                        let idx = kind.add_layer(recipe);
                        st.active_layer_idx = Some(idx);
                        st.renaming_layer_idx = None;
                        delta.commit = true;
                        ui.close();
                    }
                }
            });

        // "-" Delete active layer button
        let del_tip = tr_or(f.tr, "edit-delete-layer", "Delete Layer");
        let del_resp =
            micro_glyph_button(ui, p, "layers-del-btn", has_active_layer, false, &del_tip, |painter, rect, fg| {
                paint_minus_glyph(painter, Rect::from_center_size(rect.center(), Vec2::splat(11.0)), fg);
            });
        if has_active_layer
            && del_resp.clicked()
            && let Some(idx) = st.active_layer_idx
        {
            delete_layer_at(st, recipe, idx);
            delta.commit = true;
        }

        // Trailing "Invert" toggle when an adjustment layer is active
        if has_active_layer {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let inv_tip = f.tr.t("edit-invert-mask");
                let inv_resp =
                    micro_glyph_button(ui, p, "layers-inv-btn", true, is_inverted, &inv_tip, |painter, rect, fg| {
                        paint_invert_glyph(painter, Rect::from_center_size(rect.center(), Vec2::splat(11.5)), fg);
                    });
                if inv_resp.clicked()
                    && let Some(idx) = st.active_layer_idx
                    && let Some(layers) = recipe.layers.as_mut()
                    && let Some(layer) = layers.get_mut(idx)
                {
                    toggle_mask_invert(&mut layer.mask);
                    delta.commit = true;
                }
            });
        }
    });
}

fn micro_glyph_button(
    ui: &mut Ui,
    p: &Palette,
    id_salt: &str,
    enabled: bool,
    active: bool,
    tooltip: &str,
    paint_fn: impl FnOnce(&egui::Painter, Rect, Color32),
) -> Response {
    let size = Vec2::new(20.0, 18.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, if enabled { Sense::click() } else { Sense::hover() });
    let _ = ui.make_persistent_id(id_salt);
    if ui.is_rect_visible(rect) {
        let radius = CornerRadius::same(4);
        if active && enabled {
            ui.painter()
                .rect_filled(rect, radius, p.accent.gamma_multiply(if p.dark { 0.24 } else { 0.16 }));
        } else if enabled && resp.hovered() {
            ui.painter().rect_filled(rect, radius, p.hover);
        }
        let fg = if !enabled {
            p.tertiary.gamma_multiply(0.55)
        } else if active {
            p.accent
        } else if resp.hovered() {
            p.text
        } else {
            p.secondary
        };
        paint_fn(ui.painter(), rect, fg);
    }
    if !tooltip.is_empty() {
        resp = resp.on_hover_text(tooltip);
    }
    resp
}

fn delete_layer_at(st: &mut WindowUi, recipe: &mut EditRecipe, idx: usize) {
    if let Some(layers) = recipe.layers.as_mut()
        && idx < layers.len()
    {
        layers.remove(idx);
        st.active_layer_idx = match st.active_layer_idx {
            Some(a) if a == idx => None,
            Some(a) if a > idx => Some(a - 1),
            other => other,
        };
        st.renaming_layer_idx = None;
        if layers.is_empty() {
            recipe.layers = None;
        }
    }
}

fn show_layers_outline_box(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
) {
    let layer_count = recipe.layers.as_ref().map_or(0, Vec::len);
    let total_rows = layer_count + 1; // adjustment layers + Image Layer at bottom
    let box_h = ((total_rows as f32) * 24.0 + 6.0).clamp(32.0, 132.0);
    let avail_w = ui.available_width().max(80.0);

    let well_bg = if p.dark { Color32::from_white_alpha(10) } else { Color32::from_black_alpha(9) };
    let (box_rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, box_h), Sense::hover());

    if ui.is_rect_visible(box_rect) {
        let radius = CornerRadius::same(6);
        ui.painter().rect_filled(box_rect, radius, well_bg);
        ui.painter()
            .rect_stroke(box_rect, radius, Stroke::new(1.0, p.hairline), StrokeKind::Inside);
    }

    let rename_focus_id = egui::Id::unique("inspector-layer-rename-just-started");
    let mut toggle_vis_idx: Option<usize> = None;
    let mut invert_idx: Option<usize> = None;
    let mut delete_idx: Option<usize> = None;
    let mut commit_rename: Option<(usize, String)> = None;

    let inner_rect = box_rect.shrink(3.0);
    ui.scope_builder(UiBuilder::new().max_rect(inner_rect), |ui| {
        ui.set_clip_rect(inner_rect.intersect(ui.clip_rect()));
        egui::ScrollArea::vertical()
            .id_salt("layers-outline-scroll")
            .max_height(inner_rect.height().max(24.0))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 2.0;

                // Adjustment layers top-down (newest/top layer first, matching Swift LayersOutline)
                if let Some(layers) = recipe.layers.as_ref() {
                    for idx in (0..layers.len()).rev() {
                        let layer = &layers[idx];
                        let selected = st.active_layer_idx == Some(idx);
                        let is_renaming = st.renaming_layer_idx == Some(idx);
                        let mask_kind = MaskKind::from_mask(&layer.mask);
                        let is_inv = mask_inverted(&layer.mask);

                        let row_w = ui.available_width().max(60.0);
                        let row_h = 22.0;
                        let (row_rect, row_resp) = ui.allocate_exact_size(Vec2::new(row_w, row_h), Sense::click());
                        let row_id = ui.make_persistent_id(("layers-outline-row", idx));

                        let eye_rect = Rect::from_min_size(row_rect.min, Vec2::new(22.0, row_h));
                        let eye_resp = ui.interact(eye_rect, row_id.with("eye"), Sense::click());

                        if eye_resp.clicked() {
                            toggle_vis_idx = Some(idx);
                        }

                        if ui.is_rect_visible(row_rect) {
                            let hovered = row_resp.hovered() || eye_resp.hovered();
                            let radius = CornerRadius::same(5);
                            if selected {
                                ui.painter().rect_filled(
                                    row_rect,
                                    radius,
                                    p.accent.gamma_multiply(if p.dark { 0.24 } else { 0.16 }),
                                );
                            } else if hovered {
                                ui.painter().rect_filled(row_rect, radius, p.hover);
                            }

                            // Eye visibility toggle
                            let eye_ic = if layer.enabled { Icon::Eye } else { Icon::EyeOff };
                            let eye_fg = if eye_resp.hovered() {
                                p.text
                            } else if layer.enabled {
                                p.secondary
                            } else {
                                p.tertiary
                            };
                            icons::paint(
                                ui.painter(),
                                Rect::from_center_size(eye_rect.center(), Vec2::splat(11.5)),
                                eye_ic,
                                eye_fg,
                            );
                        }

                        // Subtle trailing mask kind tag ("Linear" / "Radial" / "Luma")
                        let tag_text = if is_inv {
                            format!("{} · Inv", mask_kind.short_tag())
                        } else {
                            mask_kind.short_tag().to_owned()
                        };
                        let tag_galley = ui.painter().layout_no_wrap(
                            tag_text,
                            FontId::new(10.0, FontFamily::Proportional),
                            p.tertiary,
                        );
                        let tag_w = if is_renaming { 0.0 } else { tag_galley.size().x + 8.0 };
                        let name_rect = Rect::from_min_max(
                            Pos2::new(eye_rect.right() + 2.0, row_rect.top()),
                            Pos2::new((row_rect.right() - tag_w - 4.0).max(eye_rect.right() + 20.0), row_rect.bottom()),
                        );

                        if is_renaming {
                            let edit_box = name_rect.shrink2(Vec2::new(0.0, 1.0));
                            let fill = if p.dark { Color32::from_rgb(0x1b, 0x1b, 0x1e) } else { Color32::WHITE };
                            ui.painter().rect_filled(edit_box, CornerRadius::same(4), fill);
                            ui.painter().rect_stroke(
                                edit_box,
                                CornerRadius::same(4),
                                Stroke::new(1.1, p.accent.gamma_multiply(0.85)),
                                StrokeKind::Inside,
                            );
                            let edit_resp = ui
                                .scope_builder(
                                    UiBuilder::new()
                                        .max_rect(edit_box.shrink2(Vec2::new(4.0, 0.0)))
                                        .layout(Layout::left_to_right(Align::Center)),
                                    |ui| {
                                        ui.add(
                                            egui::TextEdit::singleline(&mut st.layer_rename_draft)
                                                .id_salt(("layer-rename-input", idx))
                                                .frame(egui::Frame::NONE)
                                                .font(FontId::new(11.5, FontFamily::Proportional))
                                                .desired_width(edit_box.width().max(24.0)),
                                        )
                                    },
                                )
                                .inner;

                            let just_started: Option<usize> = ui.ctx().data(|d| d.get_temp(rename_focus_id));
                            if just_started == Some(idx) {
                                edit_resp.request_focus();
                                ui.ctx().data_mut(|d| d.remove_temp::<usize>(rename_focus_id));
                            } else {
                                let enter = ui.input(|i| i.key_pressed(Key::Enter));
                                let esc = ui.input(|i| i.key_pressed(Key::Escape));
                                if esc {
                                    st.renaming_layer_idx = None;
                                } else if enter || edit_resp.lost_focus() {
                                    let trimmed = st.layer_rename_draft.trim().to_owned();
                                    if !trimmed.is_empty() && trimmed != layer.name {
                                        commit_rename = Some((idx, trimmed));
                                    }
                                    st.renaming_layer_idx = None;
                                }
                            }
                        } else {
                            let name_resp = ui.interact(name_rect, row_id.with("name"), Sense::click());
                            if name_resp.double_clicked() {
                                st.active_layer_idx = Some(idx);
                                st.renaming_layer_idx = Some(idx);
                                st.layer_rename_draft = layer.name.clone();
                                ui.ctx().data_mut(|d| d.insert_temp(rename_focus_id, idx));
                            } else if name_resp.clicked() || (row_resp.clicked() && !eye_resp.clicked()) {
                                st.active_layer_idx = Some(idx);
                                st.renaming_layer_idx = None;
                            }

                            let mut ctx_menu = |ui: &mut Ui| {
                                if ui.button(tr_or(f.tr, "sidebar-rename-album", "Rename").trim_end_matches(" Album…")).clicked() {
                                    st.active_layer_idx = Some(idx);
                                    st.renaming_layer_idx = Some(idx);
                                    st.layer_rename_draft = layer.name.clone();
                                    ui.ctx().data_mut(|d| d.insert_temp(rename_focus_id, idx));
                                    ui.close();
                                }
                                if ui.button(f.tr.t("edit-invert-mask")).clicked() {
                                    invert_idx = Some(idx);
                                    ui.close();
                                }
                                ui.separator();
                                if ui.button(tr_or(f.tr, "edit-delete-layer", "Delete Layer")).clicked() {
                                    delete_idx = Some(idx);
                                    ui.close();
                                }
                            };
                            name_resp.context_menu(&mut ctx_menu);
                            row_resp.context_menu(&mut ctx_menu);

                            if ui.is_rect_visible(row_rect) {
                                let fg = if !layer.enabled {
                                    p.tertiary
                                } else if selected {
                                    p.text
                                } else {
                                    p.text.gamma_multiply(0.92)
                                };
                                let font = FontId::new(11.5, if selected { semibold() } else { FontFamily::Proportional });
                                let mut job = egui::text::LayoutJob::single_section(
                                    layer.name.clone(),
                                    egui::text::TextFormat { font_id: font, color: fg, ..Default::default() },
                                );
                                job.wrap = egui::text::TextWrapping {
                                    max_width: name_rect.width().max(8.0),
                                    max_rows: 1,
                                    break_anywhere: true,
                                    overflow_character: Some('…'),
                                };
                                let galley = ui.painter().layout_job(job);
                                ui.painter().galley(
                                    Pos2::new(name_rect.left(), row_rect.center().y - galley.size().y * 0.5),
                                    galley,
                                    fg,
                                );
                                ui.painter().galley(
                                    Pos2::new(
                                        row_rect.right() - tag_galley.size().x - 5.0,
                                        row_rect.center().y - tag_galley.size().y * 0.5,
                                    ),
                                    tag_galley,
                                    p.tertiary,
                                );
                            }
                        }
                    }
                }

                // Image Layer row pinned at the bottom of the stack
                let img_w = ui.available_width().max(60.0);
                let img_h = 22.0;
                let (img_rect, img_resp) = ui.allocate_exact_size(Vec2::new(img_w, img_h), Sense::click());
                let img_selected = st.active_layer_idx.is_none();
                if img_resp.clicked() {
                    st.active_layer_idx = None;
                    st.renaming_layer_idx = None;
                }
                if ui.is_rect_visible(img_rect) {
                    let radius = CornerRadius::same(5);
                    if img_selected {
                        ui.painter().rect_filled(
                            img_rect,
                            radius,
                            p.accent.gamma_multiply(if p.dark { 0.22 } else { 0.14 }),
                        );
                    } else if img_resp.hovered() {
                        ui.painter().rect_filled(img_rect, radius, p.hover);
                    }
                    let ic_center = Pos2::new(img_rect.left() + 11.0, img_rect.center().y);
                    paint_photo_glyph(
                        ui.painter(),
                        Rect::from_center_size(ic_center, Vec2::splat(12.0)),
                        if img_selected { p.accent } else { p.secondary },
                    );
                    let img_lbl = tr_or(f.tr, "edit-image-layer", "Image Layer");
                    let fg = if img_selected { p.text } else { p.text.gamma_multiply(0.92) };
                    let font = FontId::new(11.5, if img_selected { semibold() } else { FontFamily::Proportional });
                    let galley = ui.painter().layout_no_wrap(img_lbl, font, fg);
                    ui.painter().galley(
                        Pos2::new(img_rect.left() + 24.0, img_rect.center().y - galley.size().y * 0.5),
                        galley,
                        fg,
                    );
                }
            });
    });

    if let Some(idx) = toggle_vis_idx
        && let Some(layers) = recipe.layers.as_mut()
        && let Some(layer) = layers.get_mut(idx)
    {
        layer.enabled = !layer.enabled;
        delta.commit = true;
    }
    if let Some(idx) = invert_idx
        && let Some(layers) = recipe.layers.as_mut()
        && let Some(layer) = layers.get_mut(idx)
    {
        toggle_mask_invert(&mut layer.mask);
        delta.commit = true;
    }
    if let Some((idx, new_name)) = commit_rename
        && let Some(layers) = recipe.layers.as_mut()
        && let Some(layer) = layers.get_mut(idx)
    {
        layer.name = new_name;
        delta.commit = true;
    }
    if let Some(idx) = delete_idx {
        delete_layer_at(st, recipe, idx);
        delta.commit = true;
    }
}

fn show_layer_opacity_and_feather(
    ui: &mut Ui,
    p: &Palette,
    st: &WindowUi,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
) {
    ui.spacing_mut().item_spacing.y = 3.0;
    let active_idx = st.active_layer_idx;

    if let Some(idx) = active_idx
        && let Some(layers) = recipe.layers.as_mut()
        && let Some(layer) = layers.get_mut(idx)
    {
        let mut opacity_pct = (layer.opacity * 100.0) as f32;
        let r = widgets::precision_slider(
            ui,
            p,
            ("pinned-layer-opacity", idx),
            &f.tr.t("edit-opacity"),
            &mut opacity_pct,
            0.0..=100.0,
            100.0,
            0,
            "%",
        );
        if r.changed {
            layer.opacity = f64::from(opacity_pct) / 100.0;
        }
        delta.record(r, false);

        let feather_lbl = tr_or(f.tr, "edit-feather", "Feather");
        match &mut layer.mask {
            Mask::RadialGradient { feather, .. } => {
                let mut fth = *feather * 100.0;
                let r = widgets::precision_slider(
                    ui,
                    p,
                    ("pinned-layer-rad-feather", idx),
                    &feather_lbl,
                    &mut fth,
                    1.0..=100.0,
                    50.0,
                    0,
                    "%",
                );
                if r.changed {
                    *feather = (fth / 100.0).clamp(0.01, 1.0);
                }
                delta.record(r, false);
            }
            Mask::LuminanceRange { feather, .. } => {
                let mut fth = *feather * 100.0;
                let r = widgets::precision_slider(
                    ui,
                    p,
                    ("pinned-layer-luma-feather", idx),
                    &feather_lbl,
                    &mut fth,
                    1.0..=50.0,
                    15.0,
                    0,
                    "%",
                );
                if r.changed {
                    *feather = (fth / 100.0).clamp(0.01, 0.5);
                }
                delta.record(r, false);
            }
            Mask::LinearGradient { .. } => {
                let mut dummy = 0.0f32;
                ui.add_enabled_ui(false, |ui| {
                    let _ = widgets::precision_slider(
                        ui,
                        p,
                        ("pinned-layer-lin-feather", idx),
                        &feather_lbl,
                        &mut dummy,
                        0.0..=100.0,
                        0.0,
                        0,
                        "%",
                    );
                });
            }
        }
    } else {
        // Image Layer selected: keep Opacity & Feather cleanly disabled/dimmed with steady layout height.
        ui.add_enabled_ui(false, |ui| {
            let mut op = 100.0f32;
            let _ = widgets::precision_slider(
                ui,
                p,
                "pinned-layer-opacity-disabled",
                &f.tr.t("edit-opacity"),
                &mut op,
                0.0..=100.0,
                100.0,
                0,
                "%",
            );
            let mut fth = 0.0f32;
            let feather_lbl = tr_or(f.tr, "edit-feather", "Feather");
            let _ = widgets::precision_slider(
                ui,
                p,
                "pinned-layer-feather-disabled",
                &feather_lbl,
                &mut fth,
                0.0..=100.0,
                0.0,
                0,
                "%",
            );
        });
    }
}

// ---- Advanced Mode Scrollable Tools (Active-Layer Aware!) ------------------------

fn show_advanced_mode(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    out: &mut Output,
) {
    if let Some(layer_idx) = st.active_layer_idx
        && recipe.layers.as_ref().is_some_and(|ls| layer_idx < ls.len())
    {
        // Active adjustment layer: Mask Geometry / Range section pinned at top of tool scroll
        if let Some(layers) = recipe.layers.as_mut()
            && let Some(layer) = layers.get_mut(layer_idx)
        {
            show_layer_mask_geometry_section(ui, p, f, layer_idx, layer, delta);

            match st.edit_tab {
                EditTab::Adjust => show_layer_adjust_tab(ui, p, f, layer_idx, layer, delta),
                EditTab::Color => show_layer_color_tab(ui, p, f, layer_idx, layer, delta),
                EditTab::Detail => show_layer_detail_tab(ui, p, f, layer_idx, layer, delta),
                EditTab::Effects => {
                    show_layer_global_hint(ui, p, f);
                }
                EditTab::Monochrome => {
                    show_layer_global_hint(ui, p, f);
                }
            }
        }
        if st.edit_tab == EditTab::Effects {
            show_styles_section(ui, p, st, f, out);
        }
        return;
    }

    // Image Layer (global tools)
    match st.edit_tab {
        EditTab::Adjust => show_adv_adjust_tab(ui, p, st, f, recipe, delta),
        EditTab::Color => show_adv_color_tab(ui, p, f, recipe, delta),
        EditTab::Detail => show_adv_detail_tab(ui, p, f, recipe, delta),
        EditTab::Effects => {
            show_adv_effects_tab(ui, p, f, recipe, delta);
            show_styles_section(ui, p, st, f, out);
        }
        EditTab::Monochrome => show_adv_monochrome_tab(ui, p, f, recipe, delta),
    }
}

fn show_layer_global_hint(ui: &mut Ui, p: &Palette, f: &Frame<'_>) {
    ui.add_space(6.0);
    let hint = tr_or(f.tr, "edit-layer-applies-to-image", "These tools apply to Image Layer.");
    egui::Frame::NONE
        .inner_margin(Margin { left: 6, right: 6, top: 8, bottom: 8 })
        .show(ui, |ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(hint)
                        .size(11.5)
                        .color(p.tertiary),
                )
                .wrap(),
            );
        });
}

fn show_layer_mask_geometry_section(
    ui: &mut Ui,
    p: &Palette,
    f: &Frame<'_>,
    idx: usize,
    layer: &mut Layer,
    delta: &mut EditDelta,
) {
    let kind = MaskKind::from_mask(&layer.mask);
    let sec_title = kind.label(f.tr);
    let modified = match layer.mask {
        Mask::LinearGradient { start, end, .. } => {
            (start[0] - 0.5).abs() > 1e-3
                || start[1].abs() > 1e-3
                || (end[0] - 0.5).abs() > 1e-3
                || (end[1] - 0.55).abs() > 1e-3
        }
        Mask::RadialGradient { center, radius, .. } => {
            (center[0] - 0.5).abs() > 1e-3
                || (center[1] - 0.5).abs() > 1e-3
                || (radius[0] - 0.35).abs() > 1e-3
                || (radius[1] - 0.35).abs() > 1e-3
        }
        Mask::LuminanceRange { low, high, .. } => (low - 0.55).abs() > 1e-3 || (high - 1.0).abs() > 1e-3,
    };

    if widgets::collapsible_section_reset(
        ui,
        p,
        ("layer-mask-geom-sec", idx),
        &sec_title,
        true,
        modified,
        |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            match &mut layer.mask {
                Mask::LinearGradient { start, end, .. } => {
                    let start_lbl = f.tr.t("edit-mask-start");
                    let end_lbl = f.tr.t("edit-mask-end");

                    let mut sx = start[0] * 100.0;
                    let r = widgets::precision_slider(
                        ui, p, ("layer-lin-sx", idx), &format!("{start_lbl} X"), &mut sx, 0.0..=100.0, 50.0, 0, "%",
                    );
                    if r.changed {
                        start[0] = (sx / 100.0).clamp(0.0, 1.0);
                    }
                    delta.record(r, false);

                    let mut sy = start[1] * 100.0;
                    let r = widgets::precision_slider(
                        ui, p, ("layer-lin-sy", idx), &format!("{start_lbl} Y"), &mut sy, 0.0..=100.0, 0.0, 0, "%",
                    );
                    if r.changed {
                        start[1] = (sy / 100.0).clamp(0.0, 1.0);
                    }
                    delta.record(r, false);

                    let mut ex = end[0] * 100.0;
                    let r = widgets::precision_slider(
                        ui, p, ("layer-lin-ex", idx), &format!("{end_lbl} X"), &mut ex, 0.0..=100.0, 50.0, 0, "%",
                    );
                    if r.changed {
                        end[0] = (ex / 100.0).clamp(0.0, 1.0);
                    }
                    delta.record(r, false);

                    let mut ey = end[1] * 100.0;
                    let r = widgets::precision_slider(
                        ui, p, ("layer-lin-ey", idx), &format!("{end_lbl} Y"), &mut ey, 0.0..=100.0, 55.0, 0, "%",
                    );
                    if r.changed {
                        end[1] = (ey / 100.0).clamp(0.0, 1.0);
                    }
                    delta.record(r, false);
                }
                Mask::RadialGradient { center, radius, .. } => {
                    let center_lbl = f.tr.t("edit-mask-center");
                    let radius_lbl = f.tr.t("edit-mask-radius");

                    let mut cx = center[0] * 100.0;
                    let r = widgets::precision_slider(
                        ui, p, ("layer-rad-cx", idx), &format!("{center_lbl} X"), &mut cx, 0.0..=100.0, 50.0, 0, "%",
                    );
                    if r.changed {
                        center[0] = (cx / 100.0).clamp(0.0, 1.0);
                    }
                    delta.record(r, false);

                    let mut cy = center[1] * 100.0;
                    let r = widgets::precision_slider(
                        ui, p, ("layer-rad-cy", idx), &format!("{center_lbl} Y"), &mut cy, 0.0..=100.0, 50.0, 0, "%",
                    );
                    if r.changed {
                        center[1] = (cy / 100.0).clamp(0.0, 1.0);
                    }
                    delta.record(r, false);

                    let mut rx = radius[0] * 100.0;
                    let r = widgets::precision_slider(
                        ui, p, ("layer-rad-rx", idx), &format!("{radius_lbl} X"), &mut rx, 2.0..=100.0, 35.0, 0, "%",
                    );
                    if r.changed {
                        radius[0] = (rx / 100.0).clamp(0.02, 1.0);
                    }
                    delta.record(r, false);

                    let mut ry = radius[1] * 100.0;
                    let r = widgets::precision_slider(
                        ui, p, ("layer-rad-ry", idx), &format!("{radius_lbl} Y"), &mut ry, 2.0..=100.0, 35.0, 0, "%",
                    );
                    if r.changed {
                        radius[1] = (ry / 100.0).clamp(0.02, 1.0);
                    }
                    delta.record(r, false);
                }
                Mask::LuminanceRange { low, high, .. } => {
                    let mut lo = *low * 100.0;
                    let r = widgets::precision_slider(
                        ui, p, ("layer-luma-low", idx), &f.tr.t("edit-mask-low"), &mut lo, 0.0..=100.0, 55.0, 0, "%",
                    );
                    if r.changed {
                        let next_lo = (lo / 100.0).clamp(0.0, 1.0);
                        *low = next_lo;
                        if *high < next_lo {
                            *high = next_lo;
                        }
                    }
                    delta.record(r, false);

                    let mut hi = *high * 100.0;
                    let r = widgets::precision_slider(
                        ui, p, ("layer-luma-high", idx), &f.tr.t("edit-mask-high"), &mut hi, 0.0..=100.0, 100.0, 0, "%",
                    );
                    if r.changed {
                        let next_hi = (hi / 100.0).clamp(0.0, 1.0);
                        *high = next_hi;
                        if *low > next_hi {
                            *low = next_hi;
                        }
                    }
                    delta.record(r, false);
                }
            }
        },
    ) {
        match &mut layer.mask {
            Mask::LinearGradient { start, end, .. } => {
                *start = [0.5, 0.0];
                *end = [0.5, 0.55];
            }
            Mask::RadialGradient { center, radius, .. } => {
                *center = [0.5, 0.5];
                *radius = [0.35, 0.35];
            }
            Mask::LuminanceRange { low, high, .. } => {
                *low = 0.55;
                *high = 1.0;
            }
        }
        delta.commit = true;
    }
}

fn show_layer_adjust_tab(
    ui: &mut Ui,
    p: &Palette,
    f: &Frame<'_>,
    idx: usize,
    layer: &mut Layer,
    delta: &mut EditDelta,
) {
    let light_mod = layer.adjustments.exposure.abs() > 1e-5 || layer.adjustments.contrast.abs() > 1e-5;
    if widgets::collapsible_section_reset(
        ui,
        p,
        ("adv-layer-light", idx),
        &f.tr.t("inspector-section-light"),
        true,
        light_mod,
        |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;

            let mut l_exp = layer.adjustments.exposure as f32;
            let r = widgets::precision_slider(
                ui,
                p,
                ("layer-exp", idx),
                &f.tr.t("inspector-exposure"),
                &mut l_exp,
                -4.0..=4.0,
                0.0,
                2,
                " EV",
            );
            if r.changed {
                layer.adjustments.exposure = f64::from(l_exp);
            }
            delta.record(r, false);

            let mut l_con = layer.adjustments.contrast as f32;
            let r = widgets::precision_slider(
                ui,
                p,
                ("layer-con", idx),
                &f.tr.t("inspector-contrast"),
                &mut l_con,
                -100.0..=100.0,
                0.0,
                0,
                "",
            );
            if r.changed {
                layer.adjustments.contrast = f64::from(l_con);
            }
            delta.record(r, false);
        },
    ) {
        layer.adjustments.exposure = 0.0;
        layer.adjustments.contrast = 0.0;
        delta.commit = true;
    }

    show_layer_global_hint(ui, p, f);
}

fn show_layer_color_tab(
    ui: &mut Ui,
    p: &Palette,
    f: &Frame<'_>,
    idx: usize,
    layer: &mut Layer,
    delta: &mut EditDelta,
) {
    let color_mod = layer.adjustments.warmth.abs() > 1e-5
        || layer.adjustments.tint.abs() > 1e-5
        || layer.adjustments.saturation.abs() > 1e-5;
    if widgets::collapsible_section_reset(
        ui,
        p,
        ("adv-layer-color", idx),
        &f.tr.t("inspector-section-color"),
        true,
        color_mod,
        |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;

            let mut l_warmth = layer.adjustments.warmth as f32;
            let r = widgets::precision_slider_gradient(
                ui,
                p,
                ("layer-warmth", idx),
                &f.tr.t("inspector-temp"),
                &mut l_warmth,
                -100.0..=100.0,
                0.0,
                0,
                "",
                SliderGradient::Kelvin,
            );
            if r.changed {
                layer.adjustments.warmth = f64::from(l_warmth);
            }
            delta.record(r, false);

            let mut l_tint = layer.adjustments.tint as f32;
            let r = widgets::precision_slider_gradient(
                ui,
                p,
                ("layer-tint", idx),
                &f.tr.t("inspector-tint"),
                &mut l_tint,
                -100.0..=100.0,
                0.0,
                0,
                "",
                SliderGradient::Tint,
            );
            if r.changed {
                layer.adjustments.tint = f64::from(l_tint);
            }
            delta.record(r, false);

            let mut l_sat = layer.adjustments.saturation as f32;
            let r = widgets::precision_slider(
                ui,
                p,
                ("layer-sat", idx),
                &f.tr.t("inspector-saturation"),
                &mut l_sat,
                -100.0..=100.0,
                0.0,
                0,
                "",
            );
            if r.changed {
                layer.adjustments.saturation = f64::from(l_sat);
            }
            delta.record(r, false);
        },
    ) {
        layer.adjustments.warmth = 0.0;
        layer.adjustments.tint = 0.0;
        layer.adjustments.saturation = 0.0;
        delta.commit = true;
    }

    show_layer_global_hint(ui, p, f);
}

fn show_layer_detail_tab(
    ui: &mut Ui,
    p: &Palette,
    f: &Frame<'_>,
    idx: usize,
    layer: &mut Layer,
    delta: &mut EditDelta,
) {
    let detail_mod = layer.adjustments.clarity.abs() > 1e-5;
    if widgets::collapsible_section_reset(
        ui,
        p,
        ("adv-layer-detail", idx),
        &f.tr.t("inspector-section-detail"),
        true,
        detail_mod,
        |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;

            let mut l_cla = layer.adjustments.clarity as f32;
            let r = widgets::precision_slider(
                ui,
                p,
                ("layer-cla", idx),
                &f.tr.t("inspector-clarity"),
                &mut l_cla,
                -100.0..=100.0,
                0.0,
                0,
                "",
            );
            if r.changed {
                layer.adjustments.clarity = f64::from(l_cla);
            }
            delta.record(r, false);
        },
    ) {
        layer.adjustments.clarity = 0.0;
        delta.commit = true;
    }

    show_layer_global_hint(ui, p, f);
}

fn show_adv_adjust_tab(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
) {
    // 1. Light
    if widgets::collapsible_section_reset(
        ui,
        p,
        "adv-light",
        &f.tr.t("inspector-section-light"),
        true,
        light_group_modified(recipe),
        |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            slider_exposure(ui, p, f, recipe, delta, "adv-exp");
            slider_contrast(ui, p, f, recipe, delta, "adv-con");
            slider_brightness(ui, p, f, recipe, delta, "adv-bri");
        },
    ) {
        reset_light_group(recipe);
        delta.commit = true;
    }

    // 2. High Dynamic Range
    if widgets::collapsible_section_reset(
        ui,
        p,
        "adv-hdr",
        &f.tr.t("inspector-section-hdr"),
        true,
        hdr_modified(recipe),
        |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            slider_highlights(ui, p, f, recipe, delta, "adv-hl");
            slider_shadows(ui, p, f, recipe, delta, "adv-sh");
            slider_whites(ui, p, f, recipe, delta, "adv-wh");
            slider_blacks(ui, p, f, recipe, delta, "adv-bl");
        },
    ) {
        recipe.high_dynamic_range = None;
        delta.commit = true;
    }

    // 3. Interactive Tone Curve Editor (Zero-Jump overlaid readout!)
    let curve_mod = recipe.curves.as_ref().is_some_and(|c| !c.is_identity());
    if widgets::collapsible_section_reset(
        ui,
        p,
        "adv-curve",
        &f.tr.t("edit-tone-curve"),
        true,
        curve_mod,
        |ui| {
            show_tone_curve_editor(ui, p, st, f, recipe, delta);
        },
    ) {
        recipe.curves = None;
        delta.commit = true;
    }

    // 4. Levels
    let levels_mod = recipe.levels.is_some_and(|l| !l.is_identity());
    if widgets::collapsible_section_reset(
        ui,
        p,
        "adv-levels",
        &f.tr.t("inspector-section-levels"),
        true,
        levels_mod,
        |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            let mut ib = recipe.levels.map_or(0.0, |l| l.input_black) as f32;
            let r = widgets::precision_slider(
                ui,
                p,
                "adv-lvl-black",
                &f.tr.t("inspector-levels-black"),
                &mut ib,
                0.0..=0.95,
                0.0,
                2,
                "",
            );
            if r.changed {
                let lv = recipe.levels.get_or_insert_with(Levels::default);
                lv.input_black = f64::from(ib).min((lv.input_white - 0.01).max(0.0));
            }
            delta.record(r, false);

            let mut iw = recipe.levels.map_or(1.0, |l| l.input_white) as f32;
            let r = widgets::precision_slider(
                ui,
                p,
                "adv-lvl-white",
                &f.tr.t("inspector-levels-white"),
                &mut iw,
                0.05..=1.0,
                1.0,
                2,
                "",
            );
            if r.changed {
                let lv = recipe.levels.get_or_insert_with(Levels::default);
                lv.input_white = f64::from(iw).max((lv.input_black + 0.01).min(1.0));
            }
            delta.record(r, false);

            let mut mid = recipe.levels.map_or(1.0, |l| l.midtone) as f32;
            let r = widgets::precision_slider(
                ui,
                p,
                "adv-lvl-mid",
                &f.tr.t("inspector-levels-midtone"),
                &mut mid,
                0.1..=4.0,
                1.0,
                2,
                "",
            );
            if r.changed {
                recipe.levels.get_or_insert_with(Levels::default).midtone = f64::from(mid);
            }
            delta.record(r, false);
        },
    ) {
        recipe.levels = None;
        delta.commit = true;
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
            tint.gamma_multiply(if p.dark { 0.22 } else { 0.16 })
        } else if resp.hovered() {
            p.hover
        } else {
            p.surface_elevated
        };
        let stroke = if active {
            Stroke::new(1.0, tint.gamma_multiply(0.55))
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

fn show_adv_color_tab(ui: &mut Ui, p: &Palette, f: &Frame<'_>, recipe: &mut EditRecipe, delta: &mut EditDelta) {
    let color_mod =
        wb_modified(recipe) || saturation_modified(recipe) || recipe.dehaze.is_some_and(|d| !d.is_identity());
    if widgets::collapsible_section_reset(
        ui,
        p,
        "adv-color",
        &f.tr.t("inspector-section-color"),
        true,
        color_mod,
        |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            slider_temperature(ui, p, f, recipe, delta, "adv-temp");
            slider_tint(ui, p, f, recipe, delta, "adv-tint");
            slider_saturation(ui, p, f, recipe, delta, "adv-sat");
            slider_dehaze(ui, p, f, recipe, delta, "adv-dehaze");
        },
    ) {
        recipe.white_balance = None;
        reset_saturation(recipe);
        recipe.dehaze = None;
        delta.commit = true;
    }
}

fn show_adv_detail_tab(ui: &mut Ui, p: &Palette, f: &Frame<'_>, recipe: &mut EditRecipe, delta: &mut EditDelta) {
    let detail_mod = recipe.clarity.is_some_and(|c| !c.is_identity());
    if widgets::collapsible_section_reset(
        ui,
        p,
        "adv-detail",
        &f.tr.t("inspector-section-detail"),
        true,
        detail_mod,
        |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            slider_clarity(ui, p, f, recipe, delta, "adv-clarity");

            // Operator selector (Local Laplacian / Guided)
            let mut mode = recipe.clarity.map_or(ClarityMode::LocalLaplacian, |c| c.mode);
            let prev_mode = mode;
            let mode_label = |m: ClarityMode| match m {
                ClarityMode::LocalLaplacian => f.tr.t("inspector-mode-llap"),
                ClarityMode::Guided => f.tr.t("inspector-mode-guided"),
                ClarityMode::Blur => tr_or(f.tr, "inspector-mode-blur", "Blur"),
            };
            ui.horizontal(|ui| {
                ui.label(RichText::new(f.tr.t("inspector-clarity-mode")).size(12.0).color(p.secondary));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    egui::ComboBox::from_id_salt("adv-clarity-operator")
                        .selected_text(mode_label(mode))
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut mode,
                                ClarityMode::LocalLaplacian,
                                mode_label(ClarityMode::LocalLaplacian),
                            );
                            ui.selectable_value(&mut mode, ClarityMode::Guided, mode_label(ClarityMode::Guided));
                        });
                });
            });
            if mode != prev_mode {
                recipe.clarity.get_or_insert_with(Clarity::default).mode = mode;
                delta.commit = true;
            }

            let mut structure = recipe.clarity.map_or(0.0, |c| c.structure) as f32;
            let r = widgets::precision_slider(
                ui,
                p,
                "adv-structure",
                &f.tr.t("inspector-structure"),
                &mut structure,
                -100.0..=100.0,
                0.0,
                0,
                "",
            );
            if r.changed {
                recipe.clarity.get_or_insert_with(Clarity::default).structure = f64::from(structure);
            }
            delta.record(r, false);

            let mut compress = recipe.clarity.map_or(0.0, |c| c.compress) as f32;
            let r = widgets::precision_slider(
                ui,
                p,
                "adv-compress",
                &f.tr.t("inspector-compress"),
                &mut compress,
                0.0..=100.0,
                0.0,
                0,
                "",
            );
            if r.changed {
                recipe.clarity.get_or_insert_with(Clarity::default).compress = f64::from(compress);
            }
            delta.record(r, false);

            let mut radius = recipe.clarity.map_or(256.0, |c| c.radius) as f32;
            let r = widgets::precision_slider(
                ui,
                p,
                "adv-radius",
                &f.tr.t("inspector-radius"),
                &mut radius,
                16.0..=512.0,
                256.0,
                0,
                " px",
            );
            if r.changed {
                recipe.clarity.get_or_insert_with(Clarity::default).radius = f64::from(radius);
            }
            delta.record(r, false);
        },
    ) {
        recipe.clarity = None;
        delta.commit = true;
    }
}

fn show_adv_effects_tab(ui: &mut Ui, p: &Palette, f: &Frame<'_>, recipe: &mut EditRecipe, delta: &mut EditDelta) {
    let vig_mod = recipe.vignette.is_some_and(|v| !v.is_identity());
    if widgets::collapsible_section_reset(
        ui,
        p,
        "adv-vignette-sec",
        &f.tr.t("inspector-vignette"),
        true,
        vig_mod,
        |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            slider_vignette_amount(ui, p, f, recipe, delta, "adv-vig-amt");

            let mut midpoint = recipe.vignette.map_or(50.0, |v| v.midpoint) as f32;
            let r = widgets::precision_slider(
                ui,
                p,
                "adv-vig-mid",
                &f.tr.t("inspector-levels-midtone"),
                &mut midpoint,
                0.0..=100.0,
                50.0,
                0,
                "",
            );
            if r.changed {
                recipe.vignette.get_or_insert_with(Vignette::default).midpoint = f64::from(midpoint);
            }
            delta.record(r, false);

            let mut feather = recipe.vignette.map_or(50.0, |v| v.feather) as f32;
            let r = widgets::precision_slider(
                ui,
                p,
                "adv-vig-feather",
                &f.tr.t("edit-mask-feather"),
                &mut feather,
                0.0..=100.0,
                50.0,
                0,
                "",
            );
            if r.changed {
                recipe.vignette.get_or_insert_with(Vignette::default).feather = f64::from(feather);
            }
            delta.record(r, false);
        },
    ) {
        recipe.vignette = None;
        delta.commit = true;
    }

    let grain_mod = recipe.grain.is_some_and(|g| !g.is_identity());
    if widgets::collapsible_section_reset(
        ui,
        p,
        "adv-grain-sec",
        &f.tr.t("inspector-grain"),
        true,
        grain_mod,
        |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            slider_grain_amount(ui, p, f, recipe, delta, "adv-grain-amt");

            let mut size = recipe.grain.map_or(25.0, |g| g.size) as f32;
            let r = widgets::precision_slider(
                ui,
                p,
                "adv-grain-size",
                &f.tr.t("column-size"),
                &mut size,
                0.0..=100.0,
                25.0,
                0,
                "",
            );
            if r.changed {
                recipe.grain.get_or_insert_with(Grain::default).size = f64::from(size);
            }
            delta.record(r, false);
        },
    ) {
        recipe.grain = None;
        delta.commit = true;
    }
}

fn show_adv_monochrome_tab(ui: &mut Ui, p: &Palette, f: &Frame<'_>, recipe: &mut EditRecipe, delta: &mut EditDelta) {
    let bw_mod = recipe.black_and_white.is_some_and(|b| !b.is_identity());
    if widgets::collapsible_section_reset(
        ui,
        p,
        "adv-bw-sec",
        &f.tr.t("inspector-section-bw"),
        true,
        bw_mod,
        |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;

            let mut enabled = recipe.black_and_white.is_some_and(|b| b.enabled);
            if ui.checkbox(&mut enabled, f.tr.t("inspector-mono")).changed() {
                recipe.black_and_white.get_or_insert_with(BlackAndWhite::default).enabled = enabled;
                delta.commit = true;
            }

            ui.add_space(4.0);

            let bw = recipe.black_and_white.unwrap_or_default();
            let mut channels = [
                ("adv-bw-red", f.tr.t("inspector-bw-red"), bw.red as f32),
                ("adv-bw-yellow", tr_or(f.tr, "inspector-bw-yellow", "Yellow"), bw.yellow as f32),
                ("adv-bw-green", f.tr.t("inspector-bw-green"), bw.green as f32),
                ("adv-bw-cyan", tr_or(f.tr, "inspector-bw-cyan", "Cyan"), bw.cyan as f32),
                ("adv-bw-blue", f.tr.t("inspector-bw-blue"), bw.blue as f32),
                ("adv-bw-magenta", tr_or(f.tr, "inspector-bw-magenta", "Magenta"), bw.magenta as f32),
            ];

            for (idx, (id, lbl, val)) in channels.iter_mut().enumerate() {
                let r = widgets::precision_slider(ui, p, *id, lbl, val, -100.0..=100.0, 0.0, 0, "");
                if r.changed {
                    let target = recipe.black_and_white.get_or_insert_with(BlackAndWhite::default);
                    match idx {
                        0 => target.red = f64::from(*val),
                        1 => target.yellow = f64::from(*val),
                        2 => target.green = f64::from(*val),
                        3 => target.cyan = f64::from(*val),
                        4 => target.blue = f64::from(*val),
                        _ => target.magenta = f64::from(*val),
                    }
                }
                delta.record(r, false);
            }

            ui.add_space(6.0);
            ui.separator();
            ui.add_space(4.0);

            let mut tone_hue = bw.tone_hue as f32;
            let r = widgets::precision_slider(
                ui,
                p,
                "adv-bw-tone-hue",
                &f.tr.t("inspector-bw-tone"),
                &mut tone_hue,
                0.0..=360.0,
                0.0,
                0,
                "°",
            );
            if r.changed {
                recipe.black_and_white.get_or_insert_with(BlackAndWhite::default).tone_hue = f64::from(tone_hue);
            }
            delta.record(r, false);

            let mut tone_strength = bw.tone_strength as f32;
            let r = widgets::precision_slider(
                ui,
                p,
                "adv-bw-tone-strength",
                &f.tr.t("inspector-bw-strength"),
                &mut tone_strength,
                0.0..=100.0,
                0.0,
                0,
                "",
            );
            if r.changed {
                recipe.black_and_white.get_or_insert_with(BlackAndWhite::default).tone_strength =
                    f64::from(tone_strength);
            }
            delta.record(r, false);
        },
    ) {
        recipe.black_and_white = None;
        delta.commit = true;
    }
}

// ---- Pinned Snapshots & History Footer (Outside Tool Scroll!) --------------------

fn pinned_footer_height(st: &WindowUi, snap_creating: bool) -> f32 {
    let mut h = 0.0;
    // Snapshots header + hairline
    h += 1.0 + PINNED_HEADER_H;
    if st.snapshots_open {
        if snap_creating {
            h += 28.0;
        }
        h += 4.0 + PINNED_LIST_H + 6.0;
    }
    // History header + hairline
    h += 1.0 + PINNED_HEADER_H;
    if st.history_open {
        h += 4.0 + PINNED_LIST_H + 6.0;
    }
    h
}

fn default_snapshot_name(existing_count: usize) -> String {
    if let Ok(dur) = SystemTime::now().duration_since(UNIX_EPOCH) {
        let s = format_epoch_secs(dur.as_secs_f64(), None);
        if !s.is_empty() {
            return s;
        }
    }
    format!("Snapshot {}", existing_count + 1)
}

fn show_pinned_history_footer(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
    snap_creating_id: egui::Id,
    mut snap_creating: bool,
) {
    ui.spacing_mut().item_spacing.y = 0.0;
    let x_range = ui.max_rect().x_range();
    let well_bg = if p.dark { Color32::from_white_alpha(10) } else { Color32::from_black_alpha(9) };

    // ── 1. Snapshots Section ────────────────────────────────────────────────
    paint_full_hairline(ui, p, x_range);

    let snap_focus_id = egui::Id::unique("inspector-pinned-snap-focus");
    let snap_badge = (!f.selected_snapshots.is_empty()).then(|| format!("({})", f.selected_snapshots.len()));

    let mut snap_plus_clicked = false;
    egui::Frame::NONE
        .inner_margin(Margin { left: 10, right: 10, top: 0, bottom: 0 })
        .show(ui, |ui| {
            let w = ui.available_width().max(80.0);
            let (rect, _) = ui.allocate_exact_size(Vec2::new(w, PINNED_HEADER_H), Sense::hover());
            let hdr_id = ui.make_persistent_id("pinned-snapshots-hdr");

            let plus_rect = Rect::from_center_size(Pos2::new(rect.right() - 10.0, rect.center().y), Vec2::new(20.0, 18.0));
            let toggle_rect = Rect::from_min_max(rect.min, Pos2::new((plus_rect.left() - 4.0).max(rect.left()), rect.max.y));

            let toggle_resp = ui.interact(toggle_rect, hdr_id.with("toggle"), Sense::click());
            let plus_resp = ui
                .interact(plus_rect, hdr_id.with("plus"), Sense::click())
                .on_hover_text(f.tr.t("cmd-develop-snapshot-create"));

            if toggle_resp.clicked() {
                st.snapshots_open = !st.snapshots_open;
                if !st.snapshots_open {
                    snap_creating = false;
                }
            }
            if plus_resp.clicked() {
                snap_plus_clicked = true;
            }

            let openness = ui.ctx().animate_bool_with_time(hdr_id.with("anim"), st.snapshots_open, 0.16);

            if ui.is_rect_visible(rect) {
                let painter = ui.painter();
                if toggle_resp.hovered() {
                    painter.rect_filled(toggle_rect, CornerRadius::same(4), p.hover);
                }
                let chev_fg = if toggle_resp.hovered() || st.snapshots_open { p.text } else { p.secondary };
                paint_animated_chevron(painter, Pos2::new(rect.left() + 6.5, rect.center().y), openness, chev_fg);

                let title = f.tr.t("inspector-snapshots");
                let title_galley = painter.layout_no_wrap(title, FontId::new(12.0, semibold()), p.text);
                let title_x = rect.left() + 17.0;
                let title_w = title_galley.size().x;
                painter.galley(Pos2::new(title_x, rect.center().y - title_galley.size().y * 0.5), title_galley, p.text);

                if let Some(ref b) = snap_badge {
                    let b_galley = painter.layout_no_wrap(b.clone(), FontId::new(10.5, FontFamily::Monospace), p.secondary);
                    painter.galley(
                        Pos2::new(title_x + title_w + 5.0, rect.center().y - b_galley.size().y * 0.5),
                        b_galley,
                        p.secondary,
                    );
                }

                if plus_resp.hovered() {
                    painter.rect_filled(plus_rect, CornerRadius::same(4), p.hover);
                }
                let plus_fg = if plus_resp.hovered() { p.text } else { p.secondary };
                icons::paint(painter, Rect::from_center_size(plus_rect.center(), Vec2::splat(11.0)), Icon::Plus, plus_fg);
            }
        });

    if snap_plus_clicked {
        if snap_creating {
            let trimmed = st.new_snapshot_name.trim().to_owned();
            let name = if trimmed.is_empty() {
                default_snapshot_name(f.selected_snapshots.len())
            } else {
                trimmed
            };
            out.actions.push(Action::CreateSnapshot(name));
            st.new_snapshot_name.clear();
            snap_creating = false;
        } else {
            st.snapshots_open = true;
            st.new_snapshot_name.clear();
            snap_creating = true;
            ui.ctx().data_mut(|d| d.insert_temp(snap_focus_id, true));
        }
    }

    if st.snapshots_open {
        egui::Frame::NONE
            .inner_margin(Margin { left: 10, right: 10, top: 0, bottom: 6 })
            .show(ui, |ui| {
                if snap_creating {
                    let submitted = show_pinned_snapshot_inline_input(ui, p, st, f, snap_focus_id, &mut snap_creating);
                    if submitted {
                        let trimmed = st.new_snapshot_name.trim().to_owned();
                        let name = if trimmed.is_empty() {
                            default_snapshot_name(f.selected_snapshots.len())
                        } else {
                            trimmed
                        };
                        out.actions.push(Action::CreateSnapshot(name));
                        st.new_snapshot_name.clear();
                        snap_creating = false;
                    }
                    ui.add_space(4.0);
                } else {
                    ui.add_space(4.0);
                }

                let avail_w = ui.available_width().max(80.0);
                let (box_rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, PINNED_LIST_H), Sense::hover());
                if ui.is_rect_visible(box_rect) {
                    let radius = CornerRadius::same(6);
                    ui.painter().rect_filled(box_rect, radius, well_bg);
                    ui.painter()
                        .rect_stroke(box_rect, radius, Stroke::new(1.0, p.hairline), StrokeKind::Inside);
                }

                let inner = box_rect.shrink(3.0);
                ui.scope_builder(UiBuilder::new().max_rect(inner), |ui| {
                    ui.set_clip_rect(inner.intersect(ui.clip_rect()));
                    if f.selected_snapshots.is_empty() {
                        show_pinned_empty_hint(
                            ui,
                            p,
                            &tr_or(
                                f.tr,
                                "edit-snapshots-empty",
                                "No snapshots yet. Click + to save the current edits.",
                            ),
                        );
                    } else {
                        egui::ScrollArea::vertical()
                            .id_salt("pinned-snapshots-scroll")
                            .max_height(inner.height().max(24.0))
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                ui.spacing_mut().item_spacing.y = 2.0;
                                for snap in f.selected_snapshots.iter().rev() {
                                    let (clicked, deleted) = show_pinned_snapshot_row(ui, p, snap);
                                    if deleted {
                                        out.actions.push(Action::DeleteSnapshot(snap.id.clone()));
                                    } else if clicked {
                                        out.actions.push(Action::ApplySnapshot(snap.id.clone()));
                                    }
                                }
                            });
                    }
                });
            });
    }

    ui.ctx().data_mut(|d| {
        if snap_creating {
            d.insert_temp(snap_creating_id, true);
        } else {
            d.remove_temp::<bool>(snap_creating_id);
        }
    });

    // ── 2. History Section ──────────────────────────────────────────────────
    paint_full_hairline(ui, p, x_range);

    let hist_badge = (!f.history_entries.is_empty()).then(|| format!("({})", f.history_entries.len()));

    egui::Frame::NONE
        .inner_margin(Margin { left: 10, right: 10, top: 0, bottom: 0 })
        .show(ui, |ui| {
            let w = ui.available_width().max(80.0);
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, PINNED_HEADER_H), Sense::click());
            let hdr_id = ui.make_persistent_id("pinned-history-hdr");
            if resp.clicked() {
                st.history_open = !st.history_open;
            }
            let openness = ui.ctx().animate_bool_with_time(hdr_id.with("anim"), st.history_open, 0.16);

            if ui.is_rect_visible(rect) {
                let painter = ui.painter();
                if resp.hovered() {
                    painter.rect_filled(rect, CornerRadius::same(4), p.hover);
                }
                let chev_fg = if resp.hovered() || st.history_open { p.text } else { p.secondary };
                paint_animated_chevron(painter, Pos2::new(rect.left() + 6.5, rect.center().y), openness, chev_fg);

                let title = f.tr.t("edit-history");
                let title_galley = painter.layout_no_wrap(title, FontId::new(12.0, semibold()), p.text);
                let title_x = rect.left() + 17.0;
                let title_w = title_galley.size().x;
                painter.galley(Pos2::new(title_x, rect.center().y - title_galley.size().y * 0.5), title_galley, p.text);

                if let Some(ref b) = hist_badge {
                    let b_galley = painter.layout_no_wrap(b.clone(), FontId::new(10.5, FontFamily::Monospace), p.secondary);
                    painter.galley(
                        Pos2::new(title_x + title_w + 5.0, rect.center().y - b_galley.size().y * 0.5),
                        b_galley,
                        p.secondary,
                    );
                }
            }
        });

    if st.history_open {
        egui::Frame::NONE
            .inner_margin(Margin { left: 10, right: 10, top: 4, bottom: 6 })
            .show(ui, |ui| {
                let avail_w = ui.available_width().max(80.0);
                let (box_rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, PINNED_LIST_H), Sense::hover());
                if ui.is_rect_visible(box_rect) {
                    let radius = CornerRadius::same(6);
                    ui.painter().rect_filled(box_rect, radius, well_bg);
                    ui.painter()
                        .rect_stroke(box_rect, radius, Stroke::new(1.0, p.hairline), StrokeKind::Inside);
                }

                let inner = box_rect.shrink(3.0);
                ui.scope_builder(UiBuilder::new().max_rect(inner), |ui| {
                    ui.set_clip_rect(inner.intersect(ui.clip_rect()));
                    if f.history_entries.is_empty() {
                        show_pinned_empty_hint(
                            ui,
                            p,
                            &tr_or(
                                f.tr,
                                "edit-history-empty",
                                "Edits you make appear here. Click any step to jump back.",
                            ),
                        );
                    } else {
                        egui::ScrollArea::vertical()
                            .id_salt("pinned-history-scroll")
                            .max_height(inner.height().max(24.0))
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                ui.spacing_mut().item_spacing.y = 2.0;
                                for (idx, entry) in f.history_entries.iter().enumerate().rev() {
                                    let is_current = idx == f.history_cursor;
                                    let is_future = idx > f.history_cursor;
                                    if show_pinned_history_row(ui, p, idx, entry, is_current, is_future) && !is_current {
                                        out.actions.push(Action::DevelopJumpHistory(idx));
                                    }
                                }
                            });
                    }
                });
            });
    }
}

fn show_pinned_snapshot_inline_input(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    focus_id: egui::Id,
    snap_creating: &mut bool,
) -> bool {
    let w = ui.available_width().max(80.0);
    let h = 24.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    let radius = CornerRadius::same(5);
    let fill = if p.dark { Color32::from_rgb(0x1b, 0x1b, 0x1e) } else { Color32::WHITE };

    let btn_rect = Rect::from_min_size(Pos2::new(rect.right() - 22.0, rect.top() + 2.0), Vec2::new(20.0, 20.0));
    let input_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 6.0, rect.top() + 2.0),
        Pos2::new((btn_rect.left() - 3.0).max(rect.left() + 20.0), rect.bottom() - 2.0),
    );

    let bg_idx = ui.painter().add(Shape::Noop);
    let stroke_idx = ui.painter().add(Shape::Noop);

    let edit_resp = ui
        .scope_builder(
            UiBuilder::new()
                .max_rect(input_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut st.new_snapshot_name)
                        .id_salt("pinned-new-snapshot-input")
                        .frame(egui::Frame::NONE)
                        .font(FontId::new(11.5, FontFamily::Proportional))
                        .hint_text(RichText::new(f.tr.t("inspector-new-snapshot")).size(11.5).color(p.tertiary))
                        .desired_width(input_rect.width()),
                )
            },
        )
        .inner;

    let need_focus = ui.ctx().data(|d| d.get_temp::<bool>(focus_id)).unwrap_or(false);
    if need_focus {
        edit_resp.request_focus();
        ui.ctx().data_mut(|d| d.remove_temp::<bool>(focus_id));
    }

    let stroke = if edit_resp.has_focus() {
        Stroke::new(1.1, p.accent.gamma_multiply(0.85))
    } else {
        Stroke::new(1.0, p.hairline)
    };
    ui.painter().set(bg_idx, Shape::rect_filled(rect, radius, fill));
    ui.painter()
        .set(stroke_idx, Shape::rect_stroke(rect, radius, stroke, StrokeKind::Inside));

    let btn_resp = ui
        .interact(btn_rect, ui.make_persistent_id("pinned-new-snapshot-submit"), Sense::click())
        .on_hover_text(f.tr.t("cmd-develop-snapshot-create"));
    if ui.is_rect_visible(btn_rect) {
        if btn_resp.hovered() {
            ui.painter().rect_filled(btn_rect, CornerRadius::same(4), p.hover);
        }
        let fg = if btn_resp.hovered() { p.text } else { p.accent };
        icons::paint(ui.painter(), Rect::from_center_size(btn_rect.center(), Vec2::splat(10.5)), Icon::Check, fg);
    }

    if ui.input(|i| i.key_pressed(Key::Escape)) {
        *snap_creating = false;
        st.new_snapshot_name.clear();
        return false;
    }

    let enter = ui.input(|i| i.key_pressed(Key::Enter)) && (edit_resp.has_focus() || edit_resp.lost_focus());
    enter || btn_resp.clicked()
}

fn show_pinned_empty_hint(ui: &mut Ui, p: &Palette, text: &str) {
    let rect = ui.max_rect();
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(rect.shrink2(Vec2::new(8.0, 2.0)))
            .layout(Layout::centered_and_justified(egui::Direction::TopDown)),
        |ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(text)
                        .font(FontId::new(10.5, FontFamily::Proportional))
                        .color(p.tertiary),
                )
                .wrap(),
            );
        },
    );
}

fn show_pinned_snapshot_row(ui: &mut Ui, p: &Palette, snap: &SnapshotEntry) -> (bool, bool) {
    let w = ui.available_width().max(60.0);
    let h = 20.0;
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    let row_id = ui.make_persistent_id(("pinned-snapshot-row", snap.id.as_str()));

    if snap.created_at > 0.0 {
        let ts = format_epoch_secs(snap.created_at, None);
        if !ts.is_empty() {
            resp = resp.on_hover_text(format!("{} · {ts}", snap.name));
        }
    }

    let del_rect = Rect::from_center_size(Pos2::new(rect.right() - 10.0, rect.center().y), Vec2::splat(15.0));
    let del_resp = ui.interact(del_rect, row_id.with("del"), Sense::click());
    let hovered = resp.hovered() || del_resp.hovered();
    let deleted = del_resp.clicked();
    let clicked = resp.clicked() && !deleted;

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if hovered {
            painter.rect_filled(rect, CornerRadius::same(4), p.hover);
        }
        let ic_rect = Rect::from_center_size(Pos2::new(rect.left() + 10.0, rect.center().y), Vec2::splat(10.5));
        icons::paint(painter, ic_rect, Icon::Pin, p.secondary);

        let text_x = rect.left() + 20.0;
        let text_right = if hovered { del_rect.left() - 3.0 } else { rect.right() - 5.0 };
        let text_w = (text_right - text_x).max(0.0);
        if text_w > 4.0 {
            let fg = p.text.gamma_multiply(0.92);
            let mut job = egui::text::LayoutJob::single_section(
                snap.name.clone(),
                egui::text::TextFormat {
                    font_id: FontId::new(11.5, FontFamily::Proportional),
                    color: fg,
                    ..Default::default()
                },
            );
            job.wrap = egui::text::TextWrapping {
                max_width: text_w,
                max_rows: 1,
                break_anywhere: true,
                overflow_character: Some('…'),
            };
            let galley = painter.layout_job(job);
            painter.galley(Pos2::new(text_x, rect.center().y - galley.size().y * 0.5), galley, fg);
        }

        if hovered {
            let del_fg = if del_resp.hovered() { p.danger } else { p.secondary };
            icons::paint(painter, Rect::from_center_size(del_rect.center(), Vec2::splat(8.5)), Icon::Close, del_fg);
        }
    }

    (clicked, deleted)
}

fn show_pinned_history_row(
    ui: &mut Ui,
    p: &Palette,
    idx: usize,
    entry: &str,
    is_current: bool,
    is_future: bool,
) -> bool {
    let w = ui.available_width().max(60.0);
    let h = 20.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    let _ = ui.make_persistent_id(("pinned-history-row", idx));

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let radius = CornerRadius::same(4);
        if is_current {
            painter.rect_filled(rect, radius, p.accent.gamma_multiply(if p.dark { 0.24 } else { 0.16 }));
        } else if resp.hovered() {
            painter.rect_filled(rect, radius, p.hover);
        }

        let step_txt = format!("#{}", idx + 1);
        let step_galley = painter.layout_no_wrap(step_txt, FontId::new(10.0, FontFamily::Monospace), p.tertiary);
        let step_x = rect.right() - step_galley.size().x - 5.0;
        painter.galley(Pos2::new(step_x, rect.center().y - step_galley.size().y * 0.5), step_galley, p.tertiary);

        let text_x = rect.left() + 6.0;
        let text_w = (step_x - 6.0 - text_x).max(0.0);
        if text_w > 4.0 {
            let fg = if is_current {
                p.text
            } else if is_future {
                p.tertiary
            } else {
                p.text.gamma_multiply(0.92)
            };
            let font = FontId::new(11.5, if is_current { semibold() } else { FontFamily::Proportional });
            let mut job = egui::text::LayoutJob::single_section(
                entry.to_owned(),
                egui::text::TextFormat { font_id: font, color: fg, ..Default::default() },
            );
            job.wrap = egui::text::TextWrapping {
                max_width: text_w,
                max_rows: 1,
                break_anywhere: true,
                overflow_character: Some('…'),
            };
            let galley = painter.layout_job(job);
            painter.galley(Pos2::new(text_x, rect.center().y - galley.size().y * 0.5), galley, fg);
        }
    }

    resp.clicked()
}

// ---- Styles Section (Compact Collapsible in Easy & Effects) ----------------------

fn show_styles_section(ui: &mut Ui, p: &Palette, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let badge = (!f.styles.is_empty()).then(|| f.styles.len().to_string());
    widgets::collapsible_section(
        ui,
        p,
        "edit-styles-sec",
        &f.tr.t("inspector-styles"),
        false,
        badge.as_deref(),
        |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            if f.styles.is_empty() {
                ui.label(RichText::new(f.tr.t("filter-none")).size(11.5).color(p.tertiary));
            } else {
                for style in f.styles {
                    let (clicked, deleted) = show_style_row(ui, p, style);
                    if deleted {
                        out.actions.push(Action::DeleteStyle(style.id.clone()));
                    } else if clicked {
                        out.actions.push(Action::ApplyStyle(style.id.clone()));
                    }
                }
            }

            ui.add_space(4.0);
            if inline_text_submit_row(
                ui,
                p,
                "inspector-new-style-input",
                &mut st.new_style_name,
                &f.tr.t("inspector-save-style"),
                Icon::Plus,
                &f.tr.t("cmd-develop-style-save"),
            ) {
                let trimmed = st.new_style_name.trim().to_owned();
                if !trimmed.is_empty() {
                    out.actions.push(Action::SaveStyle(trimmed));
                    st.new_style_name.clear();
                }
            }
        },
    );
}

fn show_style_row(ui: &mut Ui, p: &Palette, style: &StyleEntry) -> (bool, bool) {
    let kind_badge = (!style.kind.is_empty()).then_some(style.kind.as_str());
    selectable_list_row(
        ui,
        p,
        ("style-row", style.id.as_str()),
        Some(Icon::Sparkles),
        &style.name,
        kind_badge,
        false,
        true,
        false,
    )
}

// ============================================================================
// Shared Slider Helpers
// ============================================================================

fn slider_exposure(ui: &mut Ui, p: &Palette, f: &Frame<'_>, recipe: &mut EditRecipe, delta: &mut EditDelta, id: &str) {
    let mut v = recipe.exposure.map_or(0.0, |e| e.exposure) as f32;
    let r = widgets::precision_slider(ui, p, id, &f.tr.t("inspector-exposure"), &mut v, -4.0..=4.0, 0.0, 2, " EV");
    if r.changed {
        recipe.exposure.get_or_insert_with(Exposure::default).exposure = f64::from(v);
    }
    delta.record(r, false);
}

fn slider_contrast(ui: &mut Ui, p: &Palette, f: &Frame<'_>, recipe: &mut EditRecipe, delta: &mut EditDelta, id: &str) {
    let mut v = recipe.exposure.map_or(0.0, |e| e.contrast) as f32;
    let r = widgets::precision_slider(ui, p, id, &f.tr.t("inspector-contrast"), &mut v, -100.0..=100.0, 0.0, 0, "");
    if r.changed {
        recipe.exposure.get_or_insert_with(Exposure::default).contrast = f64::from(v);
    }
    delta.record(r, false);
}

fn slider_brightness(
    ui: &mut Ui,
    p: &Palette,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    id: &str,
) {
    let mut v = recipe.exposure.map_or(0.0, |e| e.brightness) as f32;
    let r = widgets::precision_slider(ui, p, id, &f.tr.t("inspector-brightness"), &mut v, -100.0..=100.0, 0.0, 0, "");
    if r.changed {
        recipe.exposure.get_or_insert_with(Exposure::default).brightness = f64::from(v);
    }
    delta.record(r, false);
}

fn slider_saturation(
    ui: &mut Ui,
    p: &Palette,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    id: &str,
) {
    let mut v = recipe.exposure.map_or(0.0, |e| e.saturation) as f32;
    let r = widgets::precision_slider(ui, p, id, &f.tr.t("inspector-saturation"), &mut v, -100.0..=100.0, 0.0, 0, "");
    if r.changed {
        recipe.exposure.get_or_insert_with(Exposure::default).saturation = f64::from(v);
    }
    delta.record(r, false);
}

fn slider_highlights(
    ui: &mut Ui,
    p: &Palette,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    id: &str,
) {
    let mut v = recipe.high_dynamic_range.map_or(0.0, |h| h.highlights) as f32;
    let r = widgets::precision_slider(ui, p, id, &f.tr.t("inspector-highlights"), &mut v, -100.0..=100.0, 0.0, 0, "");
    if r.changed {
        recipe.high_dynamic_range.get_or_insert_with(HighDynamicRange::default).highlights = f64::from(v);
    }
    delta.record(r, false);
}

fn slider_shadows(ui: &mut Ui, p: &Palette, f: &Frame<'_>, recipe: &mut EditRecipe, delta: &mut EditDelta, id: &str) {
    let mut v = recipe.high_dynamic_range.map_or(0.0, |h| h.shadows) as f32;
    let r = widgets::precision_slider(ui, p, id, &f.tr.t("inspector-shadows"), &mut v, -100.0..=100.0, 0.0, 0, "");
    if r.changed {
        recipe.high_dynamic_range.get_or_insert_with(HighDynamicRange::default).shadows = f64::from(v);
    }
    delta.record(r, false);
}

fn slider_whites(ui: &mut Ui, p: &Palette, f: &Frame<'_>, recipe: &mut EditRecipe, delta: &mut EditDelta, id: &str) {
    let mut v = recipe.high_dynamic_range.map_or(0.0, |h| h.whites) as f32;
    let r = widgets::precision_slider(ui, p, id, &f.tr.t("inspector-whites"), &mut v, -100.0..=100.0, 0.0, 0, "");
    if r.changed {
        recipe.high_dynamic_range.get_or_insert_with(HighDynamicRange::default).whites = f64::from(v);
    }
    delta.record(r, false);
}

fn slider_blacks(ui: &mut Ui, p: &Palette, f: &Frame<'_>, recipe: &mut EditRecipe, delta: &mut EditDelta, id: &str) {
    let mut v = recipe.high_dynamic_range.map_or(0.0, |h| h.blacks) as f32;
    let r = widgets::precision_slider(ui, p, id, &f.tr.t("inspector-blacks"), &mut v, -100.0..=100.0, 0.0, 0, "");
    if r.changed {
        recipe.high_dynamic_range.get_or_insert_with(HighDynamicRange::default).blacks = f64::from(v);
    }
    delta.record(r, false);
}

fn slider_temperature(
    ui: &mut Ui,
    p: &Palette,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    id: &str,
) {
    let mut v = recipe
        .white_balance
        .and_then(|w| w.temperature)
        .unwrap_or(WhiteBalance::NEUTRAL_TEMP)
        .clamp(2000.0, 15000.0) as f32;
    let r = widgets::precision_slider_gradient(
        ui,
        p,
        id,
        &f.tr.t("inspector-temp"),
        &mut v,
        2000.0..=15000.0,
        WhiteBalance::NEUTRAL_TEMP as f32,
        0,
        " K",
        SliderGradient::Kelvin,
    );
    if r.changed {
        recipe.white_balance.get_or_insert_with(WhiteBalance::default).temperature = Some(f64::from(v));
    }
    delta.record(r, true);
}

fn slider_tint(ui: &mut Ui, p: &Palette, f: &Frame<'_>, recipe: &mut EditRecipe, delta: &mut EditDelta, id: &str) {
    let mut v = recipe
        .white_balance
        .and_then(|w| w.tint)
        .unwrap_or(0.0)
        .clamp(-50.0, 50.0) as f32;
    let r = widgets::precision_slider_gradient(
        ui,
        p,
        id,
        &f.tr.t("inspector-tint"),
        &mut v,
        -50.0..=50.0,
        0.0,
        0,
        "",
        SliderGradient::Tint,
    );
    if r.changed {
        recipe.white_balance.get_or_insert_with(WhiteBalance::default).tint = Some(f64::from(v));
    }
    delta.record(r, true);
}

fn slider_clarity(ui: &mut Ui, p: &Palette, f: &Frame<'_>, recipe: &mut EditRecipe, delta: &mut EditDelta, id: &str) {
    let mut v = recipe.clarity.map_or(0.0, |c| c.amount) as f32;
    let r = widgets::precision_slider(ui, p, id, &f.tr.t("inspector-clarity"), &mut v, -100.0..=100.0, 0.0, 0, "");
    if r.changed {
        recipe.clarity.get_or_insert_with(Clarity::default).amount = f64::from(v);
    }
    delta.record(r, false);
}

fn slider_dehaze(ui: &mut Ui, p: &Palette, f: &Frame<'_>, recipe: &mut EditRecipe, delta: &mut EditDelta, id: &str) {
    let mut v = recipe.dehaze.map_or(0.0, |d| d.amount) as f32;
    let r = widgets::precision_slider(ui, p, id, &f.tr.t("inspector-dehaze"), &mut v, -100.0..=100.0, 0.0, 0, "");
    if r.changed {
        recipe.dehaze.get_or_insert_with(Dehaze::default).amount = f64::from(v);
    }
    delta.record(r, false);
}

fn slider_vignette_amount(
    ui: &mut Ui,
    p: &Palette,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    id: &str,
) {
    let mut v = recipe.vignette.map_or(0.0, |v| v.amount) as f32;
    let r = widgets::precision_slider(ui, p, id, &f.tr.t("inspector-vignette"), &mut v, -100.0..=100.0, 0.0, 0, "");
    if r.changed {
        recipe.vignette.get_or_insert_with(Vignette::default).amount = f64::from(v);
    }
    delta.record(r, false);
}

fn slider_grain_amount(
    ui: &mut Ui,
    p: &Palette,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    id: &str,
) {
    let mut v = recipe.grain.map_or(0.0, |g| g.amount) as f32;
    let r = widgets::precision_slider(ui, p, id, &f.tr.t("inspector-grain"), &mut v, 0.0..=100.0, 0.0, 0, "");
    if r.changed {
        recipe.grain.get_or_insert_with(Grain::default).amount = f64::from(v);
    }
    delta.record(r, false);
}

// ============================================================================
// Compact Custom Inspector Controls
// ============================================================================

fn show_empty_state(ui: &mut Ui, p: &Palette, icon: Icon, message: &str, bottom_pad: f32) {
    let avail = ui.available_rect_before_wrap();
    let usable_h = (avail.height() - bottom_pad).max(80.0);
    let center_rect = Rect::from_min_size(avail.min, Vec2::new(avail.width(), usable_h));
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(center_rect)
            .layout(Layout::centered_and_justified(egui::Direction::TopDown)),
        |ui| {
            ui.vertical_centered(|ui| {
                let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
                if ui.is_rect_visible(icon_rect) {
                    icons::paint(ui.painter(), icon_rect, icon, p.tertiary);
                }
                ui.add_space(8.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(message)
                            .font(FontId::new(12.5, FontFamily::Proportional))
                            .color(p.secondary),
                    )
                    .wrap(),
                );
            });
        },
    );
}

fn compact_icon_button(ui: &mut Ui, p: &Palette, icon: Icon, active: bool, tooltip: &str) -> Response {
    let size = Vec2::new(22.0, 20.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let radius = CornerRadius::same(5);
        if active {
            ui.painter()
                .rect_filled(rect, radius, p.accent.gamma_multiply(if p.dark { 0.24 } else { 0.14 }));
        } else if hovered {
            ui.painter().rect_filled(rect, radius, p.hover);
        }
        let fg = if active {
            p.accent
        } else if hovered {
            p.text
        } else {
            p.secondary
        };
        icons::paint(ui.painter(), Rect::from_center_size(rect.center(), Vec2::splat(12.5)), icon, fg);
    }
    if !tooltip.is_empty() {
        resp = resp.on_hover_text(tooltip);
    }
    resp
}

fn inline_badge(
    ui: &mut Ui,
    text: &str,
    icon: Option<Icon>,
    bg: Color32,
    fg: Color32,
    stroke: Color32,
) {
    let font = FontId::new(11.0, semibold());
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, fg);
    let icon_w = if icon.is_some() { 11.0 + 4.0 } else { 0.0 };
    let w = 7.0 + icon_w + galley.size().x + 7.0;
    let h = 18.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    if ui.is_rect_visible(rect) {
        let r = CornerRadius::same(9);
        ui.painter().rect_filled(rect, r, bg);
        ui.painter().rect_stroke(rect, r, Stroke::new(1.0, stroke), StrokeKind::Inside);
        let mut x = rect.left() + 7.0;
        if let Some(ic) = icon {
            let ic_rect = Rect::from_center_size(Pos2::new(x + 5.5, rect.center().y), Vec2::splat(11.0));
            icons::paint(ui.painter(), ic_rect, ic, fg);
            x += 15.0;
        }
        ui.painter()
            .galley(Pos2::new(x, rect.center().y - galley.size().y * 0.5), galley, fg);
    }
}

fn reject_icon_button(ui: &mut Ui, p: &Palette, rejected: bool, tooltip: &str) -> Response {
    let size = Vec2::new(26.0, 22.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let radius = CornerRadius::same(6);
        let bg = if rejected {
            p.danger.gamma_multiply(if hovered { 0.30 } else { 0.22 })
        } else if hovered {
            p.hover
        } else {
            Color32::TRANSPARENT
        };
        if bg != Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, radius, bg);
        }
        if rejected {
            ui.painter()
                .rect_stroke(rect, radius, Stroke::new(1.0, p.danger.gamma_multiply(0.5)), StrokeKind::Inside);
        }
        let fg = if rejected {
            p.danger
        } else if hovered {
            p.text
        } else {
            p.secondary
        };
        let ic_rect = Rect::from_center_size(rect.center(), Vec2::splat(13.5));
        icons::paint(ui.painter(), ic_rect, Icon::Reject, fg);
    }
    if !tooltip.is_empty() {
        resp = resp.on_hover_text(tooltip);
    }
    resp
}

fn danger_pill_button(ui: &mut Ui, p: &Palette, icon: Icon, label: &str, active: bool) -> Response {
    let font = FontId::new(11.5, if active { semibold() } else { FontFamily::Proportional });
    let fg = if active { p.danger } else { p.text };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, fg);
    let w = 8.0 + 12.0 + 5.0 + galley.size().x + 9.0;
    let h = 23.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let radius = CornerRadius::same(11);
        let bg = if active {
            p.danger.gamma_multiply(if hovered { 0.28 } else { 0.18 })
        } else if hovered {
            p.hover
        } else {
            p.pill_bg
        };
        let stroke = if active {
            Stroke::new(1.0, p.danger.gamma_multiply(0.5))
        } else {
            Stroke::new(1.0, p.pill_stroke)
        };
        ui.painter().rect_filled(rect, radius, bg);
        ui.painter().rect_stroke(rect, radius, stroke, StrokeKind::Inside);
        let ic_color = if active { p.danger } else { p.secondary };
        let ic_rect = Rect::from_center_size(Pos2::new(rect.left() + 14.0, rect.center().y), Vec2::splat(12.0));
        icons::paint(ui.painter(), ic_rect, icon, ic_color);
        ui.painter()
            .galley(Pos2::new(rect.left() + 25.0, rect.center().y - galley.size().y * 0.5), galley, fg);
    }
    resp
}

fn compact_action_button(ui: &mut Ui, p: &Palette, icon: Option<Icon>, label: &str, primary: bool) -> Response {
    let font = FontId::new(11.5, if primary { semibold() } else { FontFamily::Proportional });
    let fg = if primary { p.on_accent } else { p.text };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, fg);
    let icon_w = if icon.is_some() { 11.5 + 4.0 } else { 0.0 };
    let w = 8.0 + icon_w + galley.size().x + 8.0;
    let h = 22.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let radius = CornerRadius::same(6);
        let bg = if primary {
            if hovered { p.accent.gamma_multiply(0.92) } else { p.accent }
        } else if hovered {
            p.hover
        } else {
            p.surface_elevated
        };
        ui.painter().rect_filled(rect, radius, bg);
        if !primary {
            ui.painter()
                .rect_stroke(rect, radius, Stroke::new(1.0, p.hairline), StrokeKind::Inside);
        }
        let mut x = rect.left() + 8.0;
        if let Some(ic) = icon {
            let ic_fg = if primary { p.on_accent } else { p.secondary };
            let ic_rect = Rect::from_center_size(Pos2::new(x + 5.75, rect.center().y), Vec2::splat(11.5));
            icons::paint(ui.painter(), ic_rect, ic, ic_fg);
            x += 15.5;
        }
        ui.painter()
            .galley(Pos2::new(x, rect.center().y - galley.size().y * 0.5), galley, fg);
    }
    resp
}

fn inline_text_submit_row(
    ui: &mut Ui,
    p: &Palette,
    id_salt: &str,
    text: &mut String,
    hint: &str,
    btn_icon: Icon,
    btn_tip: &str,
) -> bool {
    let w = ui.available_width().max(80.0);
    let h = 25.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    let radius = CornerRadius::same(6);
    let fill = if p.dark { Color32::from_rgb(0x1b, 0x1b, 0x1e) } else { Color32::WHITE };

    let btn_rect = Rect::from_min_size(Pos2::new(rect.right() - 24.0, rect.top() + 1.5), Vec2::new(22.0, 22.0));
    let input_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 7.0, rect.top() + 2.0),
        Pos2::new((btn_rect.left() - 3.0).max(rect.left() + 20.0), rect.bottom() - 2.0),
    );

    let bg_idx = ui.painter().add(Shape::Noop);
    let stroke_idx = ui.painter().add(Shape::Noop);

    let edit_resp = ui
        .scope_builder(
            UiBuilder::new()
                .max_rect(input_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.add(
                    egui::TextEdit::singleline(text)
                        .id_salt(id_salt)
                        .frame(egui::Frame::NONE)
                        .font(FontId::new(12.0, FontFamily::Proportional))
                        .hint_text(RichText::new(hint).size(12.0).color(p.tertiary))
                        .desired_width(input_rect.width()),
                )
            },
        )
        .inner;

    let stroke = if edit_resp.has_focus() {
        Stroke::new(1.2, p.accent.gamma_multiply(0.85))
    } else {
        Stroke::new(1.0, p.hairline)
    };
    ui.painter().set(bg_idx, Shape::rect_filled(rect, radius, fill));
    ui.painter()
        .set(stroke_idx, Shape::rect_stroke(rect, radius, stroke, StrokeKind::Inside));

    let btn_resp = ui
        .interact(btn_rect, ui.make_persistent_id((id_salt, "submit")), Sense::click())
        .on_hover_text(btn_tip);
    if ui.is_rect_visible(btn_rect) {
        if btn_resp.hovered() {
            ui.painter().rect_filled(btn_rect, CornerRadius::same(5), p.hover);
        }
        let fg = if !text.trim().is_empty() {
            p.accent
        } else if btn_resp.hovered() {
            p.text
        } else {
            p.tertiary
        };
        icons::paint(
            ui.painter(),
            Rect::from_center_size(btn_rect.center(), Vec2::splat(11.5)),
            btn_icon,
            fg,
        );
    }

    let enter = edit_resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    enter || btn_resp.clicked()
}

/// Compact selectable list row with optional icon, trailing subtitle/badge, dimmed style, and optional delete `×`.
/// Returns `(row_clicked, delete_clicked)`.
#[allow(clippy::too_many_arguments)]
fn selectable_list_row(
    ui: &mut Ui,
    p: &Palette,
    id: impl std::hash::Hash + std::fmt::Debug,
    icon: Option<Icon>,
    label: &str,
    badge: Option<&str>,
    selected: bool,
    deletable: bool,
    dimmed: bool,
) -> (bool, bool) {
    let w = ui.available_width().max(80.0);
    let h = 24.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    let row_id = ui.make_persistent_id(("inspector-list-row", id));

    let del_rect = deletable.then(|| {
        Rect::from_center_size(Pos2::new(rect.right() - 12.0, rect.center().y), Vec2::splat(16.0))
    });
    let del_resp = del_rect.map(|r| ui.interact(r, row_id.with("del"), Sense::click()));
    let deleted = del_resp.as_ref().is_some_and(Response::clicked);
    let clicked = resp.clicked() && !deleted;

    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered() || del_resp.as_ref().is_some_and(Response::hovered);
        let radius = CornerRadius::same(6);
        let bg = if selected {
            p.accent.gamma_multiply(if p.dark { 0.25 } else { 0.15 })
        } else if hovered {
            p.hover
        } else {
            Color32::TRANSPARENT
        };
        if bg != Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, radius, bg);
        }

        let mut x = rect.left() + 7.0;
        if let Some(ic) = icon {
            let ic_fg = if selected {
                p.accent
            } else if dimmed {
                p.tertiary
            } else {
                p.secondary
            };
            let ic_rect = Rect::from_center_size(Pos2::new(x + 6.0, rect.center().y), Vec2::splat(12.0));
            icons::paint(ui.painter(), ic_rect, ic, ic_fg);
            x += 18.0;
        }

        let mut right_limit = del_rect.map_or(rect.right() - 7.0, |dr| dr.left() - 4.0);
        if let Some(b) = badge
            && !b.is_empty()
        {
            let bg_galley = ui.painter().layout_no_wrap(
                b.to_owned(),
                FontId::new(10.5, FontFamily::Monospace),
                p.tertiary,
            );
            let bx = (right_limit - bg_galley.size().x).max(x + 8.0);
            ui.painter()
                .galley(Pos2::new(bx, rect.center().y - bg_galley.size().y * 0.5), bg_galley, p.tertiary);
            right_limit = bx - 6.0;
        }

        let text_w = (right_limit - x).max(0.0);
        if text_w > 4.0 {
            let font = FontId::new(12.0, if selected { semibold() } else { FontFamily::Proportional });
            let fg = if selected {
                p.text
            } else if dimmed {
                p.tertiary
            } else {
                p.text.gamma_multiply(0.92)
            };
            let mut job = egui::text::LayoutJob::single_section(
                label.to_owned(),
                egui::text::TextFormat { font_id: font, color: fg, ..Default::default() },
            );
            job.wrap = egui::text::TextWrapping {
                max_width: text_w,
                max_rows: 1,
                break_anywhere: true,
                overflow_character: Some('…'),
            };
            let galley = ui.painter().layout_job(job);
            ui.painter()
                .galley(Pos2::new(x, rect.center().y - galley.size().y * 0.5), galley, fg);
        }

        if let (Some(dr), Some(dresp)) = (del_rect, del_resp.as_ref()) {
            let del_fg = if dresp.hovered() {
                p.danger
            } else if hovered {
                p.secondary
            } else {
                p.tertiary
            };
            if dresp.hovered() {
                ui.painter().circle_filled(dr.center(), 7.5, p.hover);
            }
            icons::paint(
                ui.painter(),
                Rect::from_center_size(dr.center(), Vec2::splat(9.0)),
                Icon::Close,
                del_fg,
            );
        }
    }

    (clicked, deleted)
}

/// Smoothly rotating disclosure chevron (`openness`: 0.0 = right, 1.0 = down).
fn paint_animated_chevron(painter: &egui::Painter, center: Pos2, openness: f32, color: Color32) {
    let angle = openness.clamp(0.0, 1.0) * FRAC_PI_2;
    let (s, c) = angle.sin_cos();
    let rot = |dx: f32, dy: f32| Pos2::new(center.x + dx * c - dy * s, center.y + dx * s + dy * c);
    let pts = vec![rot(-1.7, -3.0), rot(1.7, 0.0), rot(-1.7, 3.0)];
    painter.add(Shape::Path(PathShape::line(pts, Stroke::new(1.3, color))));
}

/// Crisp horizontal minus glyph for Delete Layer.
fn paint_minus_glyph(painter: &egui::Painter, rect: Rect, color: Color32) {
    let s = rect.width().min(rect.height());
    if s <= 0.5 {
        return;
    }
    let half = s * 0.34;
    let cy = rect.center().y;
    let sw = (s * 0.12).clamp(1.2, 1.6);
    painter.line_segment(
        [Pos2::new(rect.center().x - half, cy), Pos2::new(rect.center().x + half, cy)],
        Stroke::new(sw, color),
    );
}

/// Crisp SF Symbols–style `photo` glyph for the Image Layer row and Navigator placeholder.
fn paint_photo_glyph(painter: &egui::Painter, rect: Rect, color: Color32) {
    let s = rect.width().min(rect.height());
    if s <= 0.5 {
        return;
    }
    let sq = Rect::from_center_size(rect.center(), Vec2::splat(s));
    let sw = (s * 0.095).clamp(1.15, 1.5);
    let pt = |u: f32, v: f32| Pos2::new(sq.min.x + u * s, sq.min.y + v * s);
    let frame = Rect::from_min_max(pt(0.08, 0.16), pt(0.92, 0.84));
    painter.rect_stroke(frame, CornerRadius::same((s * 0.14).round().clamp(1.0, 3.0) as u8), Stroke::new(sw, color), StrokeKind::Middle);
    // Mountain ridge polyline
    let ridge = vec![pt(0.14, 0.76), pt(0.38, 0.48), pt(0.56, 0.66), pt(0.68, 0.54), pt(0.86, 0.76)];
    painter.add(Shape::Path(PathShape::line(ridge, Stroke::new((sw * 0.9).max(1.0), color))));
    // Small sun dot
    painter.circle_filled(pt(0.68, 0.33), (s * 0.075).max(1.0), color);
}

/// Crisp half-filled circle glyph matching SF Symbols `circle.lefthalf.filled` for Mask Invert.
fn paint_invert_glyph(painter: &egui::Painter, rect: Rect, color: Color32) {
    let s = rect.width().min(rect.height());
    if s <= 0.5 {
        return;
    }
    let center = rect.center();
    let r = s * 0.38;
    let sw = (s * 0.105).clamp(1.15, 1.5);
    painter.circle_stroke(center, r, Stroke::new(sw, color));
    // Fill left semicircle
    let mut pts = Vec::with_capacity(13);
    for i in 0..=12 {
        let a = FRAC_PI_2 + (i as f32 / 12.0) * std::f32::consts::PI;
        pts.push(Pos2::new(center.x + a.cos() * (r - 0.5), center.y + a.sin() * (r - 0.5)));
    }
    painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
}

// ============================================================================
// Formatting Helpers
// ============================================================================

fn tr_or(tr: &crate::i18n::Tr, id: &str, fallback: &str) -> String {
    let s = tr.t(id);
    if s == id { fallback.to_owned() } else { s }
}

fn kind_label(tr: &crate::i18n::Tr, kind: MediaKind) -> String {
    tr.t(match kind {
        MediaKind::Image => "kind-image",
        MediaKind::Raw => "kind-raw",
        MediaKind::Video => "kind-video",
        MediaKind::Sidecar => "kind-sidecar",
    })
}

fn parent_folder_name(path: &std::path::Path) -> Option<String> {
    path.parent()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
}

fn format_dimensions_mp(w: u32, h: u32) -> String {
    let mp = (f64::from(w) * f64::from(h)) / 1_000_000.0;
    format!("{w} × {h} ({mp:.1} MP)")
}

fn format_orientation(ori: u16) -> Option<&'static str> {
    match ori {
        1 => None,
        2 => Some("Flip H"),
        3 => Some("180°"),
        4 => Some("Flip V"),
        5 => Some("90° CW + Flip"),
        6 => Some("90° CW"),
        7 => Some("90° CCW + Flip"),
        8 => Some("90° CCW"),
        _ => None,
    }
}

fn format_camera(make: Option<&str>, model: Option<&str>) -> Option<String> {
    let make = make.map(str::trim).filter(|s| !s.is_empty());
    let model = model.map(str::trim).filter(|s| !s.is_empty());
    match (make, model) {
        (Some(mk), Some(md)) => {
            if md.to_ascii_lowercase().starts_with(&mk.to_ascii_lowercase()) {
                Some(md.to_owned())
            } else {
                Some(format!("{mk} {md}"))
            }
        }
        (None, Some(md)) => Some(md.to_owned()),
        (Some(mk), None) => Some(mk.to_owned()),
        (None, None) => None,
    }
}

fn format_shutter(secs: f64) -> Option<String> {
    if !secs.is_finite() || secs <= 0.0 {
        return None;
    }
    if secs < 1.0 {
        let denom = (1.0 / secs).round().max(1.0) as u64;
        Some(format!("1/{denom} s"))
    } else if (secs - secs.round()).abs() < 0.05 {
        Some(format!("{:.0} s", secs.round()))
    } else {
        Some(format!("{secs:.1} s"))
    }
}

fn format_exposure_summary(exif: &FileMetadata) -> Option<String> {
    let mut parts = Vec::with_capacity(4);
    if let Some(focal) = exif.focal_length_mm.filter(|v| v.is_finite() && *v > 0.0) {
        parts.push(format!("{focal:.0} mm"));
    }
    if let Some(f_num) = exif.f_number.filter(|v| v.is_finite() && *v > 0.0) {
        parts.push(format!("f/{f_num:.1}"));
    }
    if let Some(shutter) = exif.exposure_time_seconds.and_then(format_shutter) {
        parts.push(shutter);
    }
    if let Some(iso) = exif.iso.filter(|&v| v > 0) {
        parts.push(format!("ISO {iso}"));
    }
    if parts.is_empty() { None } else { Some(parts.join(" · ")) }
}

fn format_epoch_secs(secs: f64, utc_offset_secs: Option<i32>) -> String {
    if !secs.is_finite() {
        return String::new();
    }
    let total = secs.round() as i64 + i64::from(utc_offset_secs.unwrap_or(0));
    let days = total.div_euclid(86_400) as i32;
    let rem = total.rem_euclid(86_400);
    format!("{} {:02}:{:02}", crate::chrome::format_day(days), rem / 3600, (rem % 3600) / 60)
}

fn format_video_info(duration: Option<f64>, codec: Option<&str>) -> Option<String> {
    let mut parts = Vec::with_capacity(2);
    if let Some(dur) = duration.filter(|d| d.is_finite() && *d >= 0.0) {
        let total = dur.round() as u64;
        let hrs = total / 3600;
        let mins = (total % 3600) / 60;
        let secs = total % 60;
        if hrs > 0 {
            parts.push(format!("{hrs}:{mins:02}:{secs:02}"));
        } else {
            parts.push(format!("{mins}:{secs:02}"));
        }
    }
    if let Some(c) = codec.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(c.to_owned());
    }
    if parts.is_empty() { None } else { Some(parts.join(" · ")) }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, UNIX_EPOCH};

    use mirume_develop::Histogram;

    use super::*;
    use crate::i18n::{Language, Tr};
    use crate::state::{
        AlbumEntry, CompareChoice, GridFilter, Settings, SidebarData, SidebarScope, SurroundBg,
    };
    use crate::theme::{Palette, SystemLook};

    fn sample_item() -> SessionItem {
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

    fn sample_second_item() -> SessionItem {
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

    fn sample_exif() -> FileMetadata {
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

    fn sample_recipe() -> EditRecipe {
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
        let h_closed = pinned_footer_height(&st, false);
        st.snapshots_open = true;
        let h_snap = pinned_footer_height(&st, false);
        assert!(h_snap > h_closed);
        st.history_open = true;
        let h_both = pinned_footer_height(&st, false);
        assert!(h_both > h_snap);
        let h_creating = pinned_footer_height(&st, true);
        assert!(h_creating > h_both);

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
            let budget = pinned_footer_height(&s, false);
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
}
