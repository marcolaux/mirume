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

#[cfg(test)]
use std::collections::BTreeSet;
use std::f32::consts::FRAC_PI_2;
use std::time::{SystemTime, UNIX_EPOCH};

use egui::epaint::{Mesh, PathShape, RectShape, Vertex};
use egui::{
    Align, Align2, Color32, CornerRadius, FontFamily, FontId, Key, Layout, Margin, Order, Popup,
    PopupCloseBehavior, Pos2, Rect, Response, RichText, Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder, Vec2,
};
use mirume_core::{FileMetadata, MediaKind, catalog};
#[cfg(test)]
use mirume_develop::params::bake_curve_lut;
#[cfg(test)]
use mirume_develop::{CurvePoint, ToneCurve};
use mirume_develop::{
    AiSelection, BrushStrokes, ColorRange, EditRecipe, FacePart, FaceRegion, Histogram, LinearGradient,
    LuminanceRange, MaskComponent, MaskComponentMode, MaskLayer, MaskShape, NormalizedPoint, RadialFalloff,
    RadialGradient, Retouch, RetouchMode, SwiftMask,
};
use mirume_session::Item as SessionItem;

use crate::icons::{self, Icon};
use crate::inspector_tabs::{self, EditDelta};
#[cfg(test)]
use crate::state::CurveChannel;
use crate::state::{
    Action, AiMaskRequestKind, CopyEntry, EditMode, Frame, InspectorFace, MaskPreviewMode, Output, OverlayTool,
    SnapshotEntry, WindowUi,
};
use crate::theme::{Palette, semibold};
use crate::widgets::{self, SliderGradient, SliderScale};

pub const MIN_WIDTH: f32 = 264.0;
pub const MAX_WIDTH: f32 = 400.0;
const INSPECTOR_MIN_W: f32 = MIN_WIDTH;
const INSPECTOR_MAX_W: f32 = MAX_WIDTH;
const HEADER_HEIGHT: f32 = 34.0;
const FOOTER_HEIGHT: f32 = 46.0;
const PILL_HEIGHT: f32 = 28.0;
const PILL_SEG_W: f32 = 34.0;
const PILL_OUTER_PAD: f32 = 3.0;
const PILL_SEG_GAP: f32 = 2.0;
const PILL_PAIR_GAP: f32 = 8.0;
const OVERVIEW_CANVAS_H: f32 = 90.0;
const OVERVIEW_NAV_CTRL_H: f32 = 22.0;
const OVERVIEW_GAP: f32 = 8.0;
const PINNED_HEADER_H: f32 = 26.0;
const PINNED_LIST_H: f32 = 68.0;

/// Strict color-grading guardrail: the Inspector background is ALWAYS `alpha = 255`
/// opaque neutral so desktop wallpaper hues never bias color judgement.
#[inline]
pub fn opaque_inspector_bg(p: &Palette) -> Color32 {
    Color32::from_rgb(p.sidebar.r(), p.sidebar.g(), p.sidebar.b())
}

/// Renders the resizable macOS Inspector panel on the right edge of the window.
pub fn show(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    show_animated(ui, st, f, out, 1.0);
}

/// Renders the Focus Mode right-edge Edge-Peek Inspector sliding over the photo canvas
/// with a strictly opaque neutral (`alpha = 255`) color-grading surface.
pub fn show_edge_peek_overlay(ui: &mut Ui, panel_rect: Rect, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let bg = opaque_inspector_bg(f.palette);
    ui.painter().rect_filled(panel_rect, CornerRadius::ZERO, bg);
    ui.scope_builder(UiBuilder::new().max_rect(panel_rect), |ui| {
        ui.set_clip_rect(panel_rect.intersect(ui.clip_rect()));
        show_inspector_contents(ui, st, f, out, panel_rect);
    });
}

/// Renders the right Inspector with a smooth macOS split-view slide animation (`open_t` in `0..=1`).
/// At `open_t >= 0.999` it behaves as a normal resizable panel; during the glide it clips cleanly
/// to the animated width while keeping the inner layout at full `st.inspector_width` (zero reflow).
pub fn show_animated(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output, open_t: f32) {
    let p = f.palette;
    let panel_bg = opaque_inspector_bg(p);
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
            .frame(egui::Frame::new().fill(panel_bg))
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
            .frame(egui::Frame::new().fill(panel_bg))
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
    // Flush any unsaved NoteEditor draft for the previously selected item BEFORE switching selection!
    sync_or_flush_notes_for_selection(ui.ctx(), st, f, out);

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
    // Empty area acts as native window drag & double-click zoom (interacted first so buttons sit on top,
    // then checked after buttons so press origins inside header buttons never hijack clicks).
    let bg = ui.interact(header_rect, ui.make_persistent_id("inspector-header-drag"), Sense::click_and_drag());

    let trailing_rect = Rect::from_min_max(
        Pos2::new(header_rect.min.x + 8.0, header_rect.min.y),
        Pos2::new((header_rect.max.x - 8.0).max(header_rect.min.x + 8.0), header_rect.max.y),
    );
    let has_selection = f.selected_item.is_some() || f.selected_count > 0;

    let mut btn_rects: [Rect; 2] = [Rect::NOTHING; 2];
    let mut any_btn_active = false;

    ui.scope_builder(
        UiBuilder::new()
            .max_rect(trailing_rect)
            .layout(Layout::right_to_left(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let insp_btn = widgets::chrome_icon_button(
                ui,
                p,
                Icon::Inspector,
                st.inspector,
                &f.tr.t("toolbar-inspector-tip"),
            );
            btn_rects[0] = insp_btn.rect;
            any_btn_active |= insp_btn.clicked() || insp_btn.is_pointer_button_down_on();
            if insp_btn.clicked() {
                out.actions.push(Action::Command(catalog::VIEW_TOGGLE_INSPECTOR, Vec::new()));
            }
            if has_selection {
                let exp_btn = widgets::chrome_icon_button(
                    ui,
                    p,
                    Icon::Export,
                    false,
                    &f.tr.t("cmd-develop-export-sheet"),
                );
                btn_rects[1] = exp_btn.rect;
                any_btn_active |= exp_btn.clicked() || exp_btn.is_pointer_button_down_on();
                if exp_btn.clicked() {
                    out.actions.push(Action::Command(catalog::DEVELOP_EXPORT_SHEET, Vec::new()));
                }
            }
        },
    );

    let press_origin = ui.ctx().input(|i| i.pointer.press_origin());
    let interact_pos = bg.interact_pointer_pos();
    let in_button = |pos: Pos2| btn_rects.iter().any(|r| r.contains(pos));
    let drag_in_button = press_origin.or(interact_pos).is_some_and(in_button);
    let click_in_button = press_origin.is_some_and(in_button) || interact_pos.is_some_and(in_button);

    if !any_btn_active {
        if bg.drag_started() && !drag_in_button {
            out.actions.push(Action::StartWindowDrag);
        }
        if bg.double_clicked() && !click_in_button {
            out.actions.push(Action::ZoomWindow);
        }
    }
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
    let solid_bg = opaque_inspector_bg(p);
    if st.inspector_face == InspectorFace::Info {
        paint_footer_fade(ui.painter(), footer_rect, solid_bg);
    } else {
        ui.painter().rect_filled(footer_rect, CornerRadius::ZERO, solid_bg);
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
                inspector_tabs::show_multi_selection_inspector(ui, st, f, out);
            } else if let Some(item) = f.selected_item {
                show_single_item_info(ui, st, f, item, out);
            }
            ui.add_space(bottom_pad);
        });
}

// ---- Multi-Selection Info (test-only legacy summary helper; live UI in inspector_tabs) ----

#[cfg(test)]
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

#[cfg(test)]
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

#[cfg(test)]
#[allow(dead_code)]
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

#[cfg(test)]
#[allow(dead_code)]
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

fn notes_baseline_id() -> egui::Id {
    egui::Id::unique("inspector-notes-loaded-baseline")
}

/// Safely synchronizes `st.notes_item_key` and `st.notes_draft` with the active selection,
/// emitting [`Action::SaveNoteForItem`] for the previous item whenever an unsaved draft exists
/// **before** overwriting `st.notes_draft` with the newly selected item's note.
pub fn sync_or_flush_notes_for_selection(
    ctx: &egui::Context,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) {
    let baseline_id = notes_baseline_id();
    let current_single_key: Option<i64> = if f.selected_count <= 1 {
        f.selected_item.map(|it| it.key)
    } else {
        None
    };

    if st.notes_item_key != current_single_key {
        if let Some(prev_key) = st.notes_item_key {
            let stored: Option<(i64, String)> = ctx.data(|d| d.get_temp(baseline_id));
            let was_dirty = match stored {
                Some((k, ref base)) if k == prev_key => st.notes_draft != *base,
                _ => st.notes_expanded || !st.notes_draft.is_empty(),
            };
            if was_dirty {
                out.actions.push(Action::SaveNoteForItem {
                    item_key: prev_key,
                    text: st.notes_draft.clone(),
                });
            }
        }

        if let Some(new_key) = current_single_key {
            let loaded = f.selected_note.unwrap_or("").to_owned();
            st.notes_item_key = Some(new_key);
            st.notes_draft = loaded.clone();
            st.notes_expanded = !loaded.is_empty();
            ctx.data_mut(|d| d.insert_temp(baseline_id, (new_key, loaded)));
        } else {
            st.notes_item_key = None;
            st.notes_draft.clear();
            st.notes_expanded = false;
            ctx.data_mut(|d| d.remove_temp::<(i64, String)>(baseline_id));
        }
    } else if let Some(cur_key) = current_single_key {
        let has_baseline = ctx
            .data(|d| d.get_temp::<(i64, String)>(baseline_id))
            .is_some_and(|(k, _)| k == cur_key);
        if !has_baseline {
            let persisted = f.selected_note.unwrap_or("").to_owned();
            ctx.data_mut(|d| d.insert_temp(baseline_id, (cur_key, persisted)));
        }
    }
}

fn render_basic_markdown_note(ui: &mut Ui, p: &Palette, text: &str) {
    if text.trim().is_empty() {
        ui.label(RichText::new("Nothing to preview").size(11.5).color(p.tertiary));
        return;
    }
    ui.spacing_mut().item_spacing.y = 3.0;
    for raw_line in text.lines() {
        let trimmed_end = raw_line.trim_end();
        if trimmed_end.trim().is_empty() {
            ui.add_space(3.0);
            continue;
        }
        let trimmed_start = trimmed_end.trim_start();
        let (prefix, content, base_size, force_bold) = if let Some(h1) = trimmed_start.strip_prefix("# ") {
            ("", h1, 14.0, true)
        } else if let Some(h2) = trimmed_start.strip_prefix("## ") {
            ("", h2, 13.0, true)
        } else if let Some(h3) = trimmed_start.strip_prefix("### ") {
            ("", h3, 12.2, true)
        } else if let Some(b) = trimmed_start.strip_prefix("- ").or_else(|| trimmed_start.strip_prefix("* ")) {
            ("• ", b, 12.0, false)
        } else {
            ("", trimmed_end, 12.0, false)
        };

        let mut job = egui::text::LayoutJob::default();
        if !prefix.is_empty() {
            job.append(
                prefix,
                0.0,
                egui::text::TextFormat {
                    font_id: FontId::new(base_size, semibold()),
                    color: p.accent,
                    ..Default::default()
                },
            );
        }

        // Parse inline `**bold**` spans cleanly
        let mut rest = content;
        while let Some(open_idx) = rest.find("**") {
            let before = &rest[..open_idx];
            if !before.is_empty() {
                job.append(
                    before,
                    0.0,
                    egui::text::TextFormat {
                        font_id: FontId::new(
                            base_size,
                            if force_bold { semibold() } else { FontFamily::Proportional },
                        ),
                        color: p.text,
                        ..Default::default()
                    },
                );
            }
            let after_open = &rest[open_idx + 2..];
            if let Some(close_idx) = after_open.find("**") {
                let bold_span = &after_open[..close_idx];
                if !bold_span.is_empty() {
                    job.append(
                        bold_span,
                        0.0,
                        egui::text::TextFormat {
                            font_id: FontId::new(base_size, semibold()),
                            color: p.text,
                            ..Default::default()
                        },
                    );
                }
                rest = &after_open[close_idx + 2..];
            } else {
                // Unmatched `**`: emit remainder literally
                rest = &rest[open_idx..];
                break;
            }
        }
        if !rest.is_empty() {
            job.append(
                rest,
                0.0,
                egui::text::TextFormat {
                    font_id: FontId::new(
                        base_size,
                        if force_bold { semibold() } else { FontFamily::Proportional },
                    ),
                    color: p.text,
                    ..Default::default()
                },
            );
        }

        ui.add(egui::Label::new(job).wrap());
    }
}

fn show_notes_section(
    ui: &mut Ui,
    st: &mut WindowUi,
    f: &Frame<'_>,
    item: &SessionItem,
    out: &mut Output,
) {
    let p = f.palette;
    sync_or_flush_notes_for_selection(ui.ctx(), st, f, out);

    let persisted = f.selected_note.unwrap_or("");
    let dirty = st.notes_draft != persisted;

    // Swift NoteEditor feel: when empty & collapsed, show a sleek compact "+ Add Note" button.
    if st.notes_draft.is_empty() && !st.notes_expanded {
        ui.add_space(2.0);
        if compact_action_button(ui, p, Some(Icon::Plus), &f.tr.t("inspector-add-note"), false).clicked() {
            st.notes_expanded = true;
            st.notes_preview_markdown = false;
        }
        ui.add_space(6.0);
        return;
    }

    let badge = if dirty { Some("•") } else { None };
    let baseline_id = notes_baseline_id();
    widgets::collapsible_section(ui, p, "inspector-notes-sec", &f.tr.t("inspector-notes"), true, badge, |ui| {
        // Write | Preview Markdown toggle
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if diag_micro_pill(ui, p, "Write", !st.notes_preview_markdown).clicked() {
                st.notes_preview_markdown = false;
            }
            if diag_micro_pill(ui, p, "Preview", st.notes_preview_markdown).clicked() {
                st.notes_preview_markdown = true;
            }
        });
        ui.add_space(4.0);

        let fill = if p.dark { Color32::from_rgb(0x1b, 0x1b, 0x1e) } else { Color32::WHITE };

        if st.notes_preview_markdown {
            egui::Frame::NONE
                .fill(fill)
                .stroke(Stroke::new(1.0, p.hairline))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::same(8))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    render_basic_markdown_note(ui, p, &st.notes_draft);
                });
        } else {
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
                    ui.ctx()
                        .data_mut(|d| d.insert_temp(baseline_id, (item.key, st.notes_draft.clone())));
                }
                if st.notes_draft.trim().is_empty() {
                    st.notes_expanded = false;
                }
            }
        }

        if st.notes_draft != persisted {
            ui.add_space(4.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if compact_action_button(ui, p, None, &f.tr.t("inspector-save"), true).clicked() {
                    out.actions.push(Action::SaveNote(st.notes_draft.clone()));
                    ui.ctx()
                        .data_mut(|d| d.insert_temp(baseline_id, (item.key, st.notes_draft.clone())));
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
    let layer_count = recipe.effective_mask_layers().len();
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

    // ── Top 1 (Advanced only): 7-Icon Tab Bar + 1px Hairline ────────────────
    if st.edit_mode == EditMode::Advanced {
        egui::Frame::NONE
            .inner_margin(Margin { left: 10, right: 10, top: 4, bottom: 5 })
            .show(ui, |ui| {
                inspector_tabs::show_advanced_tab_bar_7(ui, p, &mut st.advanced_tab);
            });
        paint_full_hairline(ui, p, full_rect.x_range());
    }

    // ── Top 2 (Pinned Overview): Histogram + Navigator + 11-Zone + Diagnostics ─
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

    // ── Top 4 (Advanced only): Pinned Unlimited Layers & Masks Panel ────────
    if st.edit_mode == EditMode::Advanced {
        show_pinned_layers_panel(ui, p, st, f, &mut recipe, &mut delta, out);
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
                    .id_salt(("inspector-edit-scroll", st.edit_mode as u8, st.advanced_tab as u8))
                    .max_height(scroll_rect.height().max(40.0))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        match st.edit_mode {
                            EditMode::Easy => {
                                inspector_tabs::show_easy_mode_6(ui, p, st, f, &mut recipe, &mut delta, out);
                            }
                            EditMode::Advanced => {
                                show_advanced_mode_v2(ui, p, st, f, &mut recipe, &mut delta, out);
                            }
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

const ZONE_ROMAN: [&str; 11] = ["0", "I", "II", "III", "IV", "V", "VI", "VII", "VIII", "IX", "X"];

fn smooth_hist_bins(raw: &[u32; 256]) -> [f32; 256] {
    let mut out = [0.0f32; 256];
    out[0] = raw[0] as f32 * 0.75 + raw[1] as f32 * 0.25;
    for i in 1..255 {
        out[i] = raw[i - 1] as f32 * 0.25 + raw[i] as f32 * 0.50 + raw[i + 1] as f32 * 0.25;
    }
    out[255] = raw[254] as f32 * 0.25 + raw[255] as f32 * 0.75;
    out
}

/// Computes the `sqrt`-normalized peak denominator for [`Histogram`], strictly excluding
/// extreme clipping bins `0` and `255` (`1..=254`) so clipped highlights or crushed shadows
/// never squash midtone curves flat. Falls back to `0..=255` only if all interior bins are zero.
pub fn histogram_interior_sqrt_peak(hist: &Histogram) -> f32 {
    let interior_max = (1..=254)
        .map(|i| hist.r[i].max(hist.g[i]).max(hist.b[i]).max(hist.luma[i]) as f32)
        .fold(0.0f32, f32::max);
    let raw_peak = if interior_max > 0.0 {
        interior_max
    } else {
        (0..256)
            .map(|i| hist.r[i].max(hist.g[i]).max(hist.b[i]).max(hist.luma[i]) as f32)
            .fold(0.0f32, f32::max)
    };
    raw_peak.max(0.0).sqrt()
}

fn paint_sqrt_histogram_channel(
    painter: &egui::Painter,
    plot: Rect,
    bins: &[f32; 256],
    sqrt_peak: f32,
    fill: Color32,
    stroke: Color32,
) {
    if sqrt_peak <= 0.0 {
        return;
    }
    let mut mesh = Mesh::default();
    let mut crest = Vec::with_capacity(256);
    let w = plot.width().max(1.0);
    let h = plot.height().max(1.0);
    let base_y = plot.bottom();

    for (i, &v) in bins.iter().enumerate() {
        let t = i as f32 / 255.0;
        let x = plot.left() + t * w;
        let norm = (v.max(0.0).sqrt() / sqrt_peak).clamp(0.0, 1.0);
        let y = base_y - norm * h;
        crest.push(Pos2::new(x, y));
        mesh.vertices.push(Vertex { pos: Pos2::new(x, y), uv: egui::epaint::WHITE_UV, color: fill });
        mesh.vertices.push(Vertex { pos: Pos2::new(x, base_y), uv: egui::epaint::WHITE_UV, color: fill });
    }
    for i in 0..255u32 {
        let a = i * 2;
        mesh.indices.extend_from_slice(&[a, a + 1, a + 2, a + 1, a + 3, a + 2]);
    }
    painter.add(Shape::mesh(mesh));
    painter.add(Shape::Path(PathShape::line(crest, Stroke::new(1.1, stroke))));
}

/// Inspector RGB + Luma histogram with `sqrt` normalization excluding bins `0` and `255`,
/// clickable top-left shadow & top-right highlight clipping warning triangles, and live
/// `st.extra.pointer_rgb_zone` vertical markers + `R / G / B % · Zone` readout.
fn show_inspector_histogram(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    hist: Option<&Histogram>,
    height: f32,
    out: &mut Output,
) {
    let h = height.max(48.0);
    let w = ui.available_width().max(80.0);
    let (rect, outer_resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());

    // Clickable top-left shadow & top-right highlight clipping triangles
    let tri_hit = Vec2::splat(16.0);
    let left_tri_rect = Rect::from_min_size(rect.left_top(), tri_hit);
    let right_tri_rect = Rect::from_min_size(Pos2::new(rect.right() - tri_hit.x, rect.top()), tri_hit);
    let left_resp = ui
        .interact(left_tri_rect, outer_resp.id.with("shadow-clip-tri"), Sense::click())
        .on_hover_text("Shadow Clipping Warning (W)");
    let right_resp = ui
        .interact(right_tri_rect, outer_resp.id.with("highlight-clip-tri"), Sense::click())
        .on_hover_text("Highlight Clipping Warning (W)");
    if left_resp.clicked() || right_resp.clicked() {
        st.diagnostics.clipping_warnings = !st.diagnostics.clipping_warnings;
        out.actions.push(Action::SetDiagnostics(st.diagnostics));
    }

    if !ui.is_rect_visible(rect) {
        return;
    }

    let painter = ui.painter();
    let radius = CornerRadius::same(6);
    let bg = if p.dark { Color32::from_rgb(0x13, 0x13, 0x15) } else { Color32::from_rgb(0x1c, 0x1c, 0x1f) };
    painter.rect_filled(rect, radius, bg);

    let plot = rect.shrink2(Vec2::new(4.0, 5.0));

    // Vertical quartile guide lines at 25%, 50%, 75%
    let guide_stroke = Stroke::new(1.0, Color32::from_white_alpha(18));
    for frac in [0.25f32, 0.50, 0.75] {
        let gx = plot.left() + plot.width() * frac;
        painter.line_segment([Pos2::new(gx, rect.top() + 2.0), Pos2::new(gx, rect.bottom() - 2.0)], guide_stroke);
    }

    let mut shadow_clip = false;
    let mut highlight_clip = false;

    if let Some(hist) = hist {
        let r = smooth_hist_bins(&hist.r);
        let g = smooth_hist_bins(&hist.g);
        let b = smooth_hist_bins(&hist.b);
        let luma = smooth_hist_bins(&hist.luma);

        // Interior sqrt peak (excluding bins 0 and 255 from denominator!)
        let interior_smoothed_max = (1..=254)
            .map(|i| r[i].max(g[i]).max(b[i]).max(luma[i]))
            .fold(0.0f32, f32::max);
        let sqrt_peak = if interior_smoothed_max > 0.0 {
            interior_smoothed_max.sqrt()
        } else {
            histogram_interior_sqrt_peak(hist)
        };

        if sqrt_peak > 0.0 {
            paint_sqrt_histogram_channel(
                painter,
                plot,
                &r,
                sqrt_peak,
                Color32::from_rgba_unmultiplied(235, 66, 61, 108),
                Color32::from_rgba_unmultiplied(245, 96, 90, 210),
            );
            paint_sqrt_histogram_channel(
                painter,
                plot,
                &g,
                sqrt_peak,
                Color32::from_rgba_unmultiplied(61, 198, 98, 108),
                Color32::from_rgba_unmultiplied(96, 224, 130, 210),
            );
            paint_sqrt_histogram_channel(
                painter,
                plot,
                &b,
                sqrt_peak,
                Color32::from_rgba_unmultiplied(64, 146, 248, 114),
                Color32::from_rgba_unmultiplied(104, 174, 255, 215),
            );
            paint_sqrt_histogram_channel(
                painter,
                plot,
                &luma,
                sqrt_peak,
                Color32::from_rgba_unmultiplied(235, 235, 242, 58),
                Color32::from_rgba_unmultiplied(245, 245, 250, 185),
            );
        }

        let total: u64 = hist.luma.iter().map(|&v| u64::from(v)).sum();
        if total > 0 {
            let threshold = ((total as f64) * 0.002).max(1.0);
            shadow_clip = (hist.r[0].max(hist.g[0]).max(hist.b[0]).max(hist.luma[0]) as f64) >= threshold;
            highlight_clip =
                (hist.r[255].max(hist.g[255]).max(hist.b[255]).max(hist.luma[255]) as f64) >= threshold;
        }
    } else {
        painter.line_segment(
            [Pos2::new(plot.left(), plot.bottom() - 1.0), Pos2::new(plot.right(), plot.bottom() - 1.0)],
            Stroke::new(1.0, Color32::from_white_alpha(26)),
        );
    }

    // Live hovered photo RGB markers & compact overlaid readout when hovering photo canvas
    if let Some(([pr, pg, pb], pzone)) = st.extra.pointer_rgb_zone {
        for (val, col) in [
            (pr, Color32::from_rgba_unmultiplied(255, 96, 90, 175)),
            (pg, Color32::from_rgba_unmultiplied(96, 230, 132, 175)),
            (pb, Color32::from_rgba_unmultiplied(104, 178, 255, 175)),
        ] {
            let x = plot.left() + val.clamp(0.0, 1.0) * plot.width();
            painter.line_segment([Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())], Stroke::new(1.0, col));
        }

        let r_pct = (pr.clamp(0.0, 1.0) * 100.0).round() as u32;
        let g_pct = (pg.clamp(0.0, 1.0) * 100.0).round() as u32;
        let b_pct = (pb.clamp(0.0, 1.0) * 100.0).round() as u32;
        let z_lbl = ZONE_ROMAN[usize::from(pzone.min(10))];
        let badge_txt = if rect.width() >= 152.0 {
            format!("R {r_pct}% G {g_pct}% B {b_pct}% · Z{z_lbl}")
        } else {
            format!("{r_pct}/{g_pct}/{b_pct}% Z{z_lbl}")
        };
        let fg = Color32::from_rgb(0xf2, 0xf2, 0xf6);
        let galley = painter.layout_no_wrap(badge_txt, FontId::new(9.5, FontFamily::Monospace), fg);
        let bw = (galley.size().x + 8.0).min(rect.width() - 6.0);
        let bh = galley.size().y + 3.0;
        let badge_rect = Rect::from_center_size(Pos2::new(rect.center().x, rect.bottom() - bh * 0.5 - 3.0), Vec2::new(bw, bh));
        painter.rect_filled(badge_rect, CornerRadius::same(3), Color32::from_black_alpha(178));
        painter.galley(
            Pos2::new(badge_rect.center().x - galley.size().x * 0.5, badge_rect.center().y - galley.size().y * 0.5),
            galley,
            fg,
        );
    }

    // Paint top-left shadow clipping & top-right highlight clipping indicator triangles
    let warn_on = st.diagnostics.clipping_warnings;
    let s_pts = vec![
        Pos2::new(rect.left() + 3.5, rect.top() + 3.5),
        Pos2::new(rect.left() + 12.5, rect.top() + 3.5),
        Pos2::new(rect.left() + 3.5, rect.top() + 12.5),
    ];
    let s_fill = if shadow_clip {
        Color32::from_rgb(0x4d, 0xa3, 0xff)
    } else if warn_on || left_resp.hovered() {
        Color32::from_white_alpha(86)
    } else {
        Color32::from_white_alpha(34)
    };
    let s_stroke = if warn_on {
        Stroke::new(1.1, Color32::WHITE)
    } else {
        Stroke::NONE
    };
    painter.add(Shape::convex_polygon(s_pts, s_fill, s_stroke));

    let h_pts = vec![
        Pos2::new(rect.right() - 3.5, rect.top() + 3.5),
        Pos2::new(rect.right() - 12.5, rect.top() + 3.5),
        Pos2::new(rect.right() - 3.5, rect.top() + 12.5),
    ];
    let h_fill = if highlight_clip {
        Color32::from_rgb(0xff, 0x58, 0x4d)
    } else if warn_on || right_resp.hovered() {
        Color32::from_white_alpha(86)
    } else {
        Color32::from_white_alpha(34)
    };
    let h_stroke = if warn_on {
        Stroke::new(1.1, Color32::WHITE)
    } else {
        Stroke::NONE
    };
    painter.add(Shape::convex_polygon(h_pts, h_fill, h_stroke));

    painter.rect_stroke(rect, radius, Stroke::new(1.0, p.pill_stroke), StrokeKind::Inside);
}

/// 11-Zone Ansel Adams strip (`0`, `I`..`X`) supporting multi-zone click toggle,
/// `Shift`-click range selection via `st.diagnostics.toggle_zone(z, shift)`, and right-click clear.
fn show_multi_zone_strip(ui: &mut Ui, p: &Palette, st: &mut WindowUi, out: &mut Output) {
    const ZONE_TIPS: [&str; 11] = [
        "Zone 0 (Pure Black) · Click toggle, Shift-click range, Right-click clear",
        "Zone I · Click toggle, Shift-click range, Right-click clear",
        "Zone II · Click toggle, Shift-click range, Right-click clear",
        "Zone III · Click toggle, Shift-click range, Right-click clear",
        "Zone IV · Click toggle, Shift-click range, Right-click clear",
        "Zone V (Middle Grey) · Click toggle, Shift-click range, Right-click clear",
        "Zone VI · Click toggle, Shift-click range, Right-click clear",
        "Zone VII · Click toggle, Shift-click range, Right-click clear",
        "Zone VIII · Click toggle, Shift-click range, Right-click clear",
        "Zone IX · Click toggle, Shift-click range, Right-click clear",
        "Zone X (Pure White) · Click toggle, Shift-click range, Right-click clear",
    ];
    let h = 15.0;
    let w = ui.available_width().max(80.0);
    let gap = 2.5f32;
    let (rect, outer_resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    let chip_w = ((rect.width() - gap * 10.0) / 11.0).max(4.0);
    let shift_held = ui.input(|i| i.modifiers.shift);
    let pointer_zone = st.extra.pointer_rgb_zone.map(|(_, z)| z).or(st.diagnostics.hovered_zone);

    for (i, (&short, &tip)) in ZONE_ROMAN.iter().zip(ZONE_TIPS.iter()).enumerate() {
        let z = i as u8;
        let x0 = rect.left() + (i as f32) * (chip_w + gap);
        let x1 = if i == 10 { rect.right() } else { (x0 + chip_w).min(rect.right()) };
        let chip = Rect::from_min_max(Pos2::new(x0, rect.top()), Pos2::new(x1, rect.bottom()));
        let resp = ui
            .interact(chip, outer_resp.id.with(("multi-zone-chip", i)), Sense::click())
            .on_hover_text(tip);

        if resp.clicked() {
            st.diagnostics.toggle_zone(z, shift_held);
            out.actions.push(Action::SetDiagnostics(st.diagnostics));
        } else if resp.secondary_clicked() && st.diagnostics.effective_zones_mask() != 0 {
            st.diagnostics.clear_zones();
            out.actions.push(Action::SetDiagnostics(st.diagnostics));
        }

        if ui.is_rect_visible(chip) {
            let painter = ui.painter();
            let active = st.diagnostics.is_zone_active(z);
            let hovered = resp.hovered() || pointer_zone == Some(z);
            let luma = (((z as f32 + 0.5) / 11.0) * 255.0).round().clamp(0.0, 255.0) as u8;
            let fill = Color32::from_gray(luma);
            let r = CornerRadius::same(3);
            painter.rect_filled(chip, r, fill);

            if active {
                painter.rect_stroke(chip.expand(0.6), r, Stroke::new(1.6, p.accent), StrokeKind::Outside);
            } else if hovered {
                painter.rect_stroke(chip, r, Stroke::new(1.2, Color32::WHITE), StrokeKind::Inside);
            } else {
                painter.rect_stroke(chip, r, Stroke::new(1.0, p.hairline), StrokeKind::Inside);
            }

            if chip.width() >= 9.0 && (active || hovered || i == 0 || i == 5 || i == 10) {
                let text_col = if luma > 135 {
                    Color32::from_rgb(0x16, 0x16, 0x18)
                } else {
                    Color32::from_rgb(0xf2, 0xf2, 0xf6)
                };
                painter.text(
                    chip.center(),
                    Align2::CENTER_CENTER,
                    short,
                    FontId::new(8.0, if active { semibold() } else { FontFamily::Monospace }),
                    text_col,
                );
            }
        }
    }
}

fn format_active_zones_summary(mask: u16) -> String {
    let active: Vec<u8> = (0..=10u8).filter(|&z| (mask & (1u16 << z)) != 0).collect();
    match active.as_slice() {
        [] => String::new(),
        [single] => format!("Zone {} · Clear", ZONE_ROMAN[usize::from(*single)]),
        many => {
            let first = many[0];
            let last = *many.last().unwrap_or(&first);
            let contiguous = usize::from(last - first) + 1 == many.len();
            if contiguous {
                format!(
                    "Zones {}–{} · Clear",
                    ZONE_ROMAN[usize::from(first)],
                    ZONE_ROMAN[usize::from(last)]
                )
            } else {
                format!("{} Zones · Clear", many.len())
            }
        }
    }
}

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
                show_inspector_histogram(ui, p, st, f.histogram.map(|h| h.as_ref()), OVERVIEW_CANVAS_H, out);
                ui.add_space(4.0);
                show_multi_zone_strip(ui, p, st, out);
            });
            ui.scope_builder(UiBuilder::new().max_rect(right_col), |ui| {
                show_navigator_canvas(ui, p, st, f, item, OVERVIEW_CANVAS_H, out);
                ui.add_space(4.0);
                show_navigator_controls(ui, p, st, f, OVERVIEW_NAV_CTRL_H, out);
            });
        }
        (true, false) => {
            show_inspector_histogram(ui, p, st, f.histogram.map(|h| h.as_ref()), OVERVIEW_CANVAS_H, out);
            ui.add_space(4.0);
            show_multi_zone_strip(ui, p, st, out);
        }
        (false, true) => {
            show_navigator_canvas(ui, p, st, f, item, OVERVIEW_CANVAS_H, out);
            ui.add_space(4.0);
            show_navigator_controls(ui, p, st, f, OVERVIEW_NAV_CTRL_H, out);
        }
        (false, false) => {}
    }

    // Live hovered pointer RGB % + Ansel Adams Zone readout line when hovering the photo
    if let Some(([pr, pg, pb], pzone)) = st.extra.pointer_rgb_zone {
        ui.add_space(3.0);
        let r_pct = (pr.clamp(0.0, 1.0) * 100.0).round() as u32;
        let g_pct = (pg.clamp(0.0, 1.0) * 100.0).round() as u32;
        let b_pct = (pb.clamp(0.0, 1.0) * 100.0).round() as u32;
        let z_lbl = ZONE_ROMAN[usize::from(pzone.min(10))];
        ui.label(
            RichText::new(format!("R {r_pct}%  G {g_pct}%  B {b_pct}%  ·  Zone {z_lbl}"))
                .font(FontId::new(10.0, FontFamily::Monospace))
                .color(p.secondary),
        );
    }

    // Quick Diagnostic Pill Toggles: Focus Peaking (P) + Strength Popover, Clipping (W), 100% Loupe, Active Zones Clear
    ui.add_space(5.0);
    let mut peaking_gear_rect = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
        if diag_micro_pill(ui, p, "Peaking (P)", st.diagnostics.focus_peaking).clicked() {
            st.diagnostics.focus_peaking = !st.diagnostics.focus_peaking;
            out.actions.push(Action::SetDiagnostics(st.diagnostics));
        }
        let gear_resp = diag_micro_pill(
            ui,
            p,
            &format!("{}% ▾", st.diagnostics.focus_peaking_strength_pct.clamp(10, 100)),
            st.focus_peaking_popover_open,
        )
        .on_hover_text("Focus Peaking Strength");
        peaking_gear_rect = Some(gear_resp.rect);
        if gear_resp.clicked() {
            st.focus_peaking_popover_open = !st.focus_peaking_popover_open;
        }

        if diag_micro_pill(ui, p, "Clipping (W)", st.diagnostics.clipping_warnings).clicked() {
            st.diagnostics.clipping_warnings = !st.diagnostics.clipping_warnings;
            out.actions.push(Action::SetDiagnostics(st.diagnostics));
        }
        if diag_micro_pill(ui, p, "100% Loupe", st.diagnostics.loupe_100).clicked() {
            st.diagnostics.loupe_100 = !st.diagnostics.loupe_100;
            out.actions.push(Action::SetDiagnostics(st.diagnostics));
        }

        let zones_mask = st.diagnostics.effective_zones_mask();
        if zones_mask != 0 {
            let lbl = format_active_zones_summary(zones_mask);
            if diag_micro_pill(ui, p, &lbl, true)
                .on_hover_text("Clear active Ansel Adams zone highlights")
                .clicked()
            {
                st.diagnostics.clear_zones();
                out.actions.push(Action::SetDiagnostics(st.diagnostics));
            }
        }
    });

    // Focus Peaking Strength Popover (floating Area -> ZERO overview height shift!)
    if st.focus_peaking_popover_open
        && let Some(anchor) = peaking_gear_rect
    {
        let pop_w = 212.0f32;
        let max_x = (ui.max_rect().right() - pop_w - 4.0).max(4.0);
        let pop_pos = Pos2::new(anchor.left().min(max_x).max(4.0), anchor.bottom() + 4.0);
        let area_resp = egui::Area::new(egui::Id::unique("inspector-focus-peaking-popover"))
            .order(Order::Foreground)
            .fixed_pos(pop_pos)
            .show(ui.ctx(), |ui| {
                egui::Frame::NONE
                    .fill(opaque_inspector_bg(p))
                    .stroke(Stroke::new(1.0, p.pill_stroke))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(pop_w - 16.0);
                        ui.spacing_mut().item_spacing.y = 5.0;
                        ui.horizontal(|ui| {
                            let mut en = st.diagnostics.focus_peaking;
                            if ui.checkbox(&mut en, "Focus Peaking (P)").changed() {
                                st.diagnostics.focus_peaking = en;
                                out.actions.push(Action::SetDiagnostics(st.diagnostics));
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if widgets::chrome_icon_button(ui, p, Icon::Close, false, "Close").clicked() {
                                    st.focus_peaking_popover_open = false;
                                }
                            });
                        });
                        let mut strength = f32::from(st.diagnostics.focus_peaking_strength_pct.clamp(10, 100));
                        let r = widgets::precision_slider(
                            ui,
                            p,
                            "diag-peaking-strength",
                            "Strength",
                            &mut strength,
                            10.0..=100.0,
                            50.0,
                            0,
                            "%",
                        );
                        if r.changed || r.stopped {
                            st.diagnostics.focus_peaking_strength_pct = strength.round().clamp(10.0, 100.0) as u8;
                            out.actions.push(Action::SetDiagnostics(st.diagnostics));
                        }
                    });
            });

        if ui.input(|i| i.key_pressed(Key::Escape))
            || (ui.input(|i| i.pointer.any_pressed())
                && ui
                    .input(|i| i.pointer.interact_pos())
                    .is_some_and(|pos| !area_resp.response.rect.contains(pos) && !anchor.contains(pos)))
        {
            st.focus_peaking_popover_open = false;
        }
    }
}

fn diag_micro_pill(ui: &mut Ui, p: &Palette, label: &str, active: bool) -> Response {
    let font = FontId::new(10.0, if active { semibold() } else { FontFamily::Proportional });
    let fg = if active { p.accent } else { p.secondary };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, fg);
    let w = galley.size().x + 12.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 18.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let r = CornerRadius::same(9);
        let bg = if active {
            p.accent.gamma_multiply(if p.dark { 0.24 } else { 0.14 })
        } else if resp.hovered() {
            p.hover
        } else {
            p.surface_elevated
        };
        let stroke = if active {
            Stroke::new(1.0, p.accent.gamma_multiply(0.5))
        } else {
            Stroke::new(1.0, p.hairline)
        };
        ui.painter().rect_filled(rect, r, bg);
        ui.painter().rect_stroke(rect, r, stroke, StrokeKind::Inside);
        ui.painter().galley(
            Pos2::new(rect.center().x - galley.size().x * 0.5, rect.center().y - galley.size().y * 0.5),
            galley,
            if resp.hovered() && !active { p.text } else { fg },
        );
    }
    resp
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
    st: &WindowUi,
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
    // Prefer live edited preview texture when its `file_key` matches `item.key`!
    let edited_match = st.extra.edited_preview_tex.filter(|(k, _, _)| *k == item.key);
    let (nav_tex, thumb_size) = if let Some((_, tex_id, size)) = edited_match {
        (Some(tex_id), Some(size))
    } else {
        (
            f.filmstrip_thumbs.get(&item.key).copied(),
            f.filmstrip_thumb_sizes.get(&item.key).copied(),
        )
    };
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

    if let Some(tex_id) = nav_tex {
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

fn show_navigator_controls(ui: &mut Ui, p: &Palette, st: &mut WindowUi, f: &Frame<'_>, height: f32, out: &mut Output) {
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
            if diag_micro_pill(ui, p, "Loupe", st.diagnostics.loupe_100).clicked() {
                st.diagnostics.loupe_100 = !st.diagnostics.loupe_100;
                out.actions.push(Action::SetDiagnostics(st.diagnostics));
            }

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

// ---- Unlimited Layers & Masks Panel (`MaskLayer` / `SwiftMask` / `MaskComponent`) ----

/// Promotes any legacy M4 `recipe.layers` into `recipe.mask_layers` and returns
/// a mutable reference to the unlimited `Vec<MaskLayer>`.
pub fn ensure_mask_layers(recipe: &mut EditRecipe) -> &mut Vec<MaskLayer> {
    if recipe.mask_layers.is_none() {
        let converted = recipe.effective_mask_layers();
        recipe.layers = None;
        recipe.mask_layers = Some(converted);
    }
    recipe.mask_layers.as_mut().expect("mask_layers initialized")
}

fn mask_shape_short_label(shape: &MaskShape) -> &'static str {
    match shape {
        MaskShape::Full => "Full",
        MaskShape::Brush(_) => "Brush",
        MaskShape::Linear(_) => "Linear",
        MaskShape::Radial(g) if g.falloff == RadialFalloff::Bell => "Control Pt",
        MaskShape::Radial(_) => "Radial",
        MaskShape::Subject => "AI Subject",
        MaskShape::People => "AI People",
        MaskShape::Select(_) => "AI Select",
        MaskShape::ColorRange(_) => "Color",
        MaskShape::LuminanceRange(_) => "Luma",
        MaskShape::Face(fr) => match fr.part {
            FacePart::Skin => "Skin",
            FacePart::Eyes => "Eyes",
            FacePart::Irises => "Irises",
            FacePart::Teeth => "Teeth",
            FacePart::Lips => "Lips",
        },
    }
}

fn mask_layer_badge(layer: &MaskLayer) -> String {
    if let Some(ref ret) = layer.retouch {
        return match ret.mode {
            RetouchMode::Heal => "Heal".to_owned(),
            RetouchMode::Clone => "Clone".to_owned(),
        };
    }
    let count = layer.mask.components.len();
    let first = layer.mask.components.first().map_or("Empty", |c| mask_shape_short_label(&c.shape));
    if count > 1 {
        format!("{first} +{count}")
    } else if layer.mask.components.first().is_some_and(|c| c.is_inverted) {
        format!("{first} · Inv")
    } else {
        first.to_owned()
    }
}

fn component_mode_label(mode: MaskComponentMode) -> &'static str {
    match mode {
        MaskComponentMode::Add => "Add",
        MaskComponentMode::Subtract => "Sub",
        MaskComponentMode::Intersect => "Int",
    }
}

fn next_component_mode(mode: MaskComponentMode) -> MaskComponentMode {
    match mode {
        MaskComponentMode::Add => MaskComponentMode::Subtract,
        MaskComponentMode::Subtract => MaskComponentMode::Intersect,
        MaskComponentMode::Intersect => MaskComponentMode::Add,
    }
}

#[derive(Clone, Copy, Debug)]
enum NewLayerPreset {
    Brush,
    Linear,
    Radial,
    ControlPoint,
    AiSubject,
    AiPeople,
    AiSelect,
    ColorRange,
    LuminanceRange,
    FacePart(FacePart),
    Heal,
    Clone,
}

impl NewLayerPreset {
    fn create_shape(self) -> MaskShape {
        match self {
            Self::Brush | Self::Heal | Self::Clone => MaskShape::Brush(BrushStrokes::default()),
            Self::Linear => MaskShape::Linear(LinearGradient {
                start: NormalizedPoint::new(0.5, 0.05),
                end: NormalizedPoint::new(0.5, 0.55),
                tone: 0.0,
                color: 0.0,
            }),
            Self::Radial => MaskShape::Radial(RadialGradient {
                center: NormalizedPoint::new(0.5, 0.5),
                radius_x: 0.30,
                radius_y: 0.30,
                angle: 0.0,
                feather: 50.0,
                falloff: RadialFalloff::Plain,
                tone: 0.0,
                color: 0.0,
            }),
            Self::ControlPoint => MaskShape::Radial(RadialGradient {
                center: NormalizedPoint::new(0.5, 0.5),
                radius_x: 0.22,
                radius_y: 0.22,
                angle: 0.0,
                feather: 60.0,
                falloff: RadialFalloff::Bell,
                tone: 55.0,
                color: 55.0,
            }),
            Self::AiSubject => MaskShape::Subject,
            Self::AiPeople => MaskShape::People,
            Self::AiSelect => MaskShape::Select(AiSelection::default()),
            Self::ColorRange => MaskShape::ColorRange(ColorRange { hue: 200.0, width: 30.0, smoothness: 20.0 }),
            Self::LuminanceRange => {
                MaskShape::LuminanceRange(LuminanceRange { low: 0.55, high: 1.0, softness: 0.15 })
            }
            Self::FacePart(part) => MaskShape::Face(FaceRegion { part, face: None }),
        }
    }

    fn base_name(self) -> &'static str {
        match self {
            Self::Brush => "Brush",
            Self::Linear => "Linear Gradient",
            Self::Radial => "Radial Gradient",
            Self::ControlPoint => "Control Point",
            Self::AiSubject => "AI Subject",
            Self::AiPeople => "AI People",
            Self::AiSelect => "AI Select",
            Self::ColorRange => "Color Range",
            Self::LuminanceRange => "Luminance Range",
            Self::FacePart(FacePart::Skin) => "Face · Skin",
            Self::FacePart(FacePart::Eyes) => "Face · Eyes",
            Self::FacePart(FacePart::Irises) => "Face · Irises",
            Self::FacePart(FacePart::Teeth) => "Face · Teeth",
            Self::FacePart(FacePart::Lips) => "Face · Lips",
            Self::Heal => "Heal",
            Self::Clone => "Clone",
        }
    }

    fn overlay_tool(self) -> Option<OverlayTool> {
        match self {
            Self::Brush => Some(OverlayTool::MaskBrush),
            Self::Linear => Some(OverlayTool::MaskLinear),
            Self::Radial => Some(OverlayTool::MaskRadial),
            Self::ControlPoint => Some(OverlayTool::MaskControlPoint),
            Self::AiSelect => Some(OverlayTool::MaskAiSelect),
            Self::ColorRange => Some(OverlayTool::EyedropperColorRange),
            Self::Heal => Some(OverlayTool::Heal),
            Self::Clone => Some(OverlayTool::Clone),
            _ => None,
        }
    }
}

fn add_new_mask_layer(
    preset: NewLayerPreset,
    st: &mut WindowUi,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    out: &mut Output,
) {
    let layers = ensure_mask_layers(recipe);
    let n = layers.len() + 1;
    let name = format!("{} {n}", preset.base_name());
    let mask = SwiftMask { components: vec![MaskComponent::new(preset.create_shape())], feather: 0.0 };
    let mut layer = MaskLayer::new(name, mask, EditRecipe::default());
    layer.retouch = match preset {
        NewLayerPreset::Heal => Some(Retouch { mode: RetouchMode::Heal, offset: NormalizedPoint::new(0.06, 0.0) }),
        NewLayerPreset::Clone => Some(Retouch { mode: RetouchMode::Clone, offset: NormalizedPoint::new(0.06, 0.0) }),
        _ => None,
    };
    layers.push(layer);
    let idx = layers.len() - 1;
    st.active_layer_idx = Some(idx);
    st.active_component_idx = 0;
    st.renaming_layer_idx = None;
    delta.commit = true;

    if let Some(tool) = preset.overlay_tool() {
        st.overlay_tool = tool;
        out.actions.push(Action::SetOverlayTool(tool));
    }
    match preset {
        NewLayerPreset::AiSubject => {
            out.actions.push(Action::RequestAiMask { layer_idx: idx, kind: AiMaskRequestKind::Subject });
        }
        NewLayerPreset::AiPeople => {
            out.actions.push(Action::RequestAiMask { layer_idx: idx, kind: AiMaskRequestKind::People });
        }
        NewLayerPreset::FacePart(part) => {
            out.actions.push(Action::RequestAiFaceMaskForFace {
                layer_idx: idx,
                part,
                face_idx: st.selected_face_idx,
            });
        }
        _ => {}
    }
}

/// Returns true if `layer` already contains a single untouched component of `preset`'s shape
/// (so clicking the quick-mask toolbar button toggles/activates its `OverlayTool` instead of
/// creating duplicate empty layers!).
fn layer_has_single_untouched_preset(layer: &MaskLayer, preset: NewLayerPreset) -> bool {
    if layer.mask.components.len() != 1 {
        return false;
    }
    let comp = &layer.mask.components[0];
    if comp.is_inverted {
        return false;
    }
    match preset {
        NewLayerPreset::Brush => {
            layer.retouch.is_none() && matches!(&comp.shape, MaskShape::Brush(b) if b.strokes.is_empty())
        }
        NewLayerPreset::Heal => {
            layer.retouch.as_ref().is_some_and(|r| r.mode == RetouchMode::Heal)
                && matches!(&comp.shape, MaskShape::Brush(b) if b.strokes.is_empty())
        }
        NewLayerPreset::Clone => {
            layer.retouch.as_ref().is_some_and(|r| r.mode == RetouchMode::Clone)
                && matches!(&comp.shape, MaskShape::Brush(b) if b.strokes.is_empty())
        }
        NewLayerPreset::Linear => layer.retouch.is_none() && comp.shape == NewLayerPreset::Linear.create_shape(),
        NewLayerPreset::Radial => layer.retouch.is_none() && comp.shape == NewLayerPreset::Radial.create_shape(),
        NewLayerPreset::ControlPoint => {
            layer.retouch.is_none() && comp.shape == NewLayerPreset::ControlPoint.create_shape()
        }
        _ => false,
    }
}

fn show_pinned_layers_panel(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    out: &mut Output,
) {
    let layer_count = recipe.effective_mask_layers().len();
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

            // 1. Quick Mask Tool Bar: Brush (B) | Linear | Radial | Control Pt | Heal (H) | Show Mask (M)
            show_layer_quick_tools(ui, p, st, recipe, delta, out);

            // 1b. Mask Overlay Mode Selector: Off | Red | Green | B&W (synced with st.show_mask_overlay)
            show_mask_preview_mode_row(ui, p, st);

            // 2. Layers header line: "Layers" + 12-item "+" Add Layer menu + Duplicate + ↑/↓ Reorder + "-" Delete
            show_layers_header_line(ui, p, st, f, recipe, delta, out);

            // 3. Unlimited Layers scrollable list (newest top-down + Image Layer at bottom)
            show_layers_outline_box(ui, p, st, f, recipe, delta, out);

            // 4. Active layer Opacity, Feather, Retouch Heal/Clone, AI Select, and Multi-Component Boolean Stack
            show_active_layer_controls(ui, p, st, f, recipe, delta, out);
        });
}

fn show_mask_preview_mode_row(ui: &mut Ui, p: &Palette, st: &mut WindowUi) {
    let effective = if !st.show_mask_overlay {
        MaskPreviewMode::Off
    } else if st.mask_preview_mode != MaskPreviewMode::Off {
        st.mask_preview_mode
    } else {
        MaskPreviewMode::Red
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.label(RichText::new("Overlay").size(10.5).color(p.secondary));
        for (m, lbl) in [
            (MaskPreviewMode::Off, "Off"),
            (MaskPreviewMode::Red, "Red"),
            (MaskPreviewMode::Green, "Green"),
            (MaskPreviewMode::BlackAndWhite, "B&W"),
        ] {
            if diag_micro_pill(ui, p, lbl, effective == m).clicked() {
                st.mask_preview_mode = m;
                st.show_mask_overlay = m != MaskPreviewMode::Off;
            }
        }
    });
}

fn show_layer_quick_tools(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    out: &mut Output,
) {
    let avail_w = ui.available_width().max(120.0);
    let h = 24.0;
    let tools = [
        (Icon::Brush, "Brush (B)", NewLayerPreset::Brush, OverlayTool::MaskBrush),
        (Icon::MaskLinear, "Linear Gradient", NewLayerPreset::Linear, OverlayTool::MaskLinear),
        (Icon::MaskRadial, "Radial Gradient", NewLayerPreset::Radial, OverlayTool::MaskRadial),
        (Icon::Focus, "Control Point", NewLayerPreset::ControlPoint, OverlayTool::MaskControlPoint),
        (Icon::Heal, "Heal (H)", NewLayerPreset::Heal, OverlayTool::Heal),
    ];
    let gap = 2.0;
    let count = tools.len() + 1; // + Show Mask (M)
    let btn_w = ((avail_w - gap * (count as f32 - 1.0)) / count as f32).max(22.0);
    let (row_rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, h), Sense::hover());

    for (i, (icon, tip, preset, tool)) in tools.into_iter().enumerate() {
        let r = Rect::from_min_size(Pos2::new(row_rect.left() + (i as f32) * (btn_w + gap), row_rect.top()), Vec2::new(btn_w, h));
        let resp = ui.interact(r, ui.make_persistent_id(("u-layer-tool", i)), Sense::click()).on_hover_text(tip);
        let active = st.overlay_tool == tool;
        if resp.clicked() {
            let existing_layers = recipe.effective_mask_layers();
            let reuse_selected = st
                .active_layer_idx
                .and_then(|idx| existing_layers.get(idx))
                .is_some_and(|layer| layer_has_single_untouched_preset(layer, preset));
            if reuse_selected {
                let next = if st.overlay_tool == tool { OverlayTool::None } else { tool };
                st.overlay_tool = next;
                st.active_component_idx = 0;
                out.actions.push(Action::SetOverlayTool(next));
            } else {
                add_new_mask_layer(preset, st, recipe, delta, out);
            }
        }
        if ui.is_rect_visible(r) {
            paint_flat_tool_button(ui.painter(), p, r, icon, active, resp.hovered(), true);
        }
    }

    // Show Mask Overlay toggle (`M`, preserves preferred `st.mask_preview_mode`)
    let mx = row_rect.left() + (tools.len() as f32) * (btn_w + gap);
    let mr = Rect::from_min_size(Pos2::new(mx, row_rect.top()), Vec2::new((row_rect.right() - mx).max(22.0), h));
    let m_resp = ui
        .interact(mr, ui.make_persistent_id("u-layer-show-mask"), Sense::click())
        .on_hover_text("Toggle Mask Overlay (M)");
    if m_resp.clicked() {
        if st.show_mask_overlay {
            st.show_mask_overlay = false;
        } else {
            if st.mask_preview_mode == MaskPreviewMode::Off {
                st.mask_preview_mode = MaskPreviewMode::Red;
            }
            st.show_mask_overlay = true;
        }
    }
    if ui.is_rect_visible(mr) {
        let now_visible = st.show_mask_overlay;
        let icon = if now_visible { Icon::Eye } else { Icon::EyeOff };
        paint_flat_tool_button(ui.painter(), p, mr, icon, now_visible, m_resp.hovered(), true);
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
    icons::paint(painter, Rect::from_center_size(rect.center(), Vec2::splat(13.0)), icon, fg);
}

#[allow(clippy::too_many_arguments)]
fn show_layers_header_line(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    out: &mut Output,
) {
    let has_active_layer = st.active_layer_idx.is_some();

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.label(RichText::new(f.tr.t("inspector-layers")).size(11.5).color(p.secondary));

        // "+" 12-item Add Layer Popup Menu
        let add_tip = tr_or(f.tr, "edit-add-layer", "Add Layer");
        let add_resp = micro_glyph_button(ui, p, "layers-add-btn", true, false, &add_tip, |painter, rect, fg| {
            icons::paint(painter, Rect::from_center_size(rect.center(), Vec2::splat(11.0)), Icon::Plus, fg);
        });
        Popup::menu(&add_resp)
            .id(ui.make_persistent_id("layers-add-popup-12"))
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_min_width(168.0);
                for (lbl, preset) in [
                    ("Brush (B)", NewLayerPreset::Brush),
                    ("Linear Gradient", NewLayerPreset::Linear),
                    ("Radial Gradient", NewLayerPreset::Radial),
                    ("Control Point", NewLayerPreset::ControlPoint),
                ] {
                    if ui.button(lbl).clicked() {
                        add_new_mask_layer(preset, st, recipe, delta, out);
                        ui.close();
                    }
                }
                ui.separator();
                for (lbl, preset) in [
                    ("AI Subject", NewLayerPreset::AiSubject),
                    ("AI People", NewLayerPreset::AiPeople),
                    ("AI Select", NewLayerPreset::AiSelect),
                ] {
                    if ui.button(lbl).clicked() {
                        add_new_mask_layer(preset, st, recipe, delta, out);
                        ui.close();
                    }
                }
                ui.separator();
                for (lbl, preset) in [
                    ("Color Range", NewLayerPreset::ColorRange),
                    ("Luminance Range", NewLayerPreset::LuminanceRange),
                ] {
                    if ui.button(lbl).clicked() {
                        add_new_mask_layer(preset, st, recipe, delta, out);
                        ui.close();
                    }
                }
                ui.menu_button("Portrait Face Part", |ui| {
                    for (lbl, part) in [
                        ("Skin", FacePart::Skin),
                        ("Eyes", FacePart::Eyes),
                        ("Irises", FacePart::Irises),
                        ("Teeth", FacePart::Teeth),
                        ("Lips", FacePart::Lips),
                    ] {
                        if ui.button(lbl).clicked() {
                            add_new_mask_layer(NewLayerPreset::FacePart(part), st, recipe, delta, out);
                            ui.close();
                        }
                    }
                });
                ui.separator();
                for (lbl, preset) in [("Heal (H)", NewLayerPreset::Heal), ("Clone", NewLayerPreset::Clone)] {
                    if ui.button(lbl).clicked() {
                        add_new_mask_layer(preset, st, recipe, delta, out);
                        ui.close();
                    }
                }
            });

        // Duplicate active layer
        let dup_resp = micro_glyph_button(ui, p, "layers-dup-btn", has_active_layer, false, "Duplicate Layer", |painter, rect, fg| {
            icons::paint(painter, Rect::from_center_size(rect.center(), Vec2::splat(11.0)), Icon::Copy, fg);
        });
        if has_active_layer
            && dup_resp.clicked()
            && let Some(idx) = st.active_layer_idx
        {
            let layers = ensure_mask_layers(recipe);
            if let Some(src) = layers.get(idx).cloned() {
                let mut copy = src;
                copy.id = mirume_develop::recipe::new_swift_uuid();
                copy.name = format!("{} Copy", copy.name);
                layers.push(copy);
                st.active_layer_idx = Some(layers.len() - 1);
                delta.commit = true;
            }
        }

        // Layer Reorder ↑ (move higher in stack) / ↓ (move lower in stack)
        let layer_len = recipe.effective_mask_layers().len();
        let can_move_up = st.active_layer_idx.is_some_and(|i| i + 1 < layer_len);
        let can_move_down = st.active_layer_idx.is_some_and(|i| i > 0 && layer_len > 1);

        let up_resp = micro_glyph_button(ui, p, "layers-up-btn", can_move_up, false, "Move Layer Up", |painter, rect, fg| {
            paint_arrow_v_glyph(painter, Rect::from_center_size(rect.center(), Vec2::splat(10.5)), true, fg);
        });
        if can_move_up
            && up_resp.clicked()
            && let Some(idx) = st.active_layer_idx
        {
            let to = idx + 1;
            let layers = ensure_mask_layers(recipe);
            if to < layers.len() {
                layers.swap(idx, to);
            }
            st.active_layer_idx = Some(to);
            out.actions.push(Action::ReorderMaskLayer { from: idx, to });
        }

        let down_resp = micro_glyph_button(ui, p, "layers-down-btn", can_move_down, false, "Move Layer Down", |painter, rect, fg| {
            paint_arrow_v_glyph(painter, Rect::from_center_size(rect.center(), Vec2::splat(10.5)), false, fg);
        });
        if can_move_down
            && down_resp.clicked()
            && let Some(idx) = st.active_layer_idx
        {
            let to = idx - 1;
            let layers = ensure_mask_layers(recipe);
            if idx < layers.len() {
                layers.swap(idx, to);
            }
            st.active_layer_idx = Some(to);
            out.actions.push(Action::ReorderMaskLayer { from: idx, to });
        }

        // "-" Delete active layer button
        let del_tip = tr_or(f.tr, "edit-delete-layer", "Delete Layer");
        let del_resp = micro_glyph_button(ui, p, "layers-del-btn", has_active_layer, false, &del_tip, |painter, rect, fg| {
            paint_minus_glyph(painter, Rect::from_center_size(rect.center(), Vec2::splat(11.0)), fg);
        });
        if has_active_layer
            && del_resp.clicked()
            && let Some(idx) = st.active_layer_idx
        {
            delete_layer_at(st, recipe, idx);
            delta.commit = true;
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
    let layers = ensure_mask_layers(recipe);
    if idx < layers.len() {
        layers.remove(idx);
        st.active_layer_idx = match st.active_layer_idx {
            Some(a) if a == idx => None,
            Some(a) if a > idx => Some(a - 1),
            other => other,
        };
        st.active_component_idx = 0;
        st.renaming_layer_idx = None;
        if layers.is_empty() {
            recipe.mask_layers = None;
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
    out: &mut Output,
) {
    let snapshot_layers = recipe.effective_mask_layers();
    let total_rows = snapshot_layers.len() + 1; // unlimited layers + Image Layer at bottom
    let box_h = ((total_rows as f32) * 24.0 + 6.0).clamp(32.0, 148.0);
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
    let mut duplicate_idx: Option<usize> = None;
    let mut delete_idx: Option<usize> = None;
    let mut commit_rename: Option<(usize, String)> = None;
    let mut reorder_op: Option<(usize, usize)> = None;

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

                for idx in (0..snapshot_layers.len()).rev() {
                    let layer = &snapshot_layers[idx];
                    let selected = st.active_layer_idx == Some(idx);
                    let is_renaming = st.renaming_layer_idx == Some(idx);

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

                        let eye_ic = if layer.is_enabled { Icon::Eye } else { Icon::EyeOff };
                        let eye_fg = if eye_resp.hovered() {
                            p.text
                        } else if layer.is_enabled {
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

                    let tag_text = mask_layer_badge(layer);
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
                            st.active_component_idx = 0;
                            st.renaming_layer_idx = Some(idx);
                            st.layer_rename_draft = layer.name.clone();
                            ui.ctx().data_mut(|d| d.insert_temp(rename_focus_id, idx));
                        } else if name_resp.clicked() || (row_resp.clicked() && !eye_resp.clicked()) {
                            st.active_layer_idx = Some(idx);
                            st.active_component_idx = 0;
                            st.renaming_layer_idx = None;
                        }

                        let layer_len = snapshot_layers.len();
                        let mut ctx_menu = |ui: &mut Ui| {
                            if ui.button("Rename").clicked() {
                                st.active_layer_idx = Some(idx);
                                st.renaming_layer_idx = Some(idx);
                                st.layer_rename_draft = layer.name.clone();
                                ui.ctx().data_mut(|d| d.insert_temp(rename_focus_id, idx));
                                ui.close();
                            }
                            if ui.button("Duplicate").clicked() {
                                duplicate_idx = Some(idx);
                                ui.close();
                            }
                            if idx + 1 < layer_len && ui.button("Move Up ↑").clicked() {
                                reorder_op = Some((idx, idx + 1));
                                ui.close();
                            }
                            if idx > 0 && ui.button("Move Down ↓").clicked() {
                                reorder_op = Some((idx, idx - 1));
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
                            let fg = if !layer.is_enabled {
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

                // Image Layer (Background / Master) pinned at the bottom of the stack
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

    if let Some(idx) = toggle_vis_idx {
        let layers = ensure_mask_layers(recipe);
        if let Some(layer) = layers.get_mut(idx) {
            layer.is_enabled = !layer.is_enabled;
            delta.commit = true;
        }
    }
    if let Some(idx) = duplicate_idx {
        let layers = ensure_mask_layers(recipe);
        if let Some(src) = layers.get(idx).cloned() {
            let mut copy = src;
            copy.id = mirume_develop::recipe::new_swift_uuid();
            copy.name = format!("{} Copy", copy.name);
            layers.push(copy);
            st.active_layer_idx = Some(layers.len() - 1);
            delta.commit = true;
        }
    }
    if let Some((idx, new_name)) = commit_rename {
        let layers = ensure_mask_layers(recipe);
        if let Some(layer) = layers.get_mut(idx) {
            layer.name = new_name;
            delta.commit = true;
        }
    }
    if let Some((from, to)) = reorder_op {
        let layers = ensure_mask_layers(recipe);
        if from < layers.len() && to < layers.len() {
            layers.swap(from, to);
        }
        st.active_layer_idx = Some(to);
        out.actions.push(Action::ReorderMaskLayer { from, to });
    }
    if let Some(idx) = delete_idx {
        delete_layer_at(st, recipe, idx);
        delta.commit = true;
    }
}

#[allow(clippy::too_many_arguments)]
fn show_active_layer_controls(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    out: &mut Output,
) {
    ui.spacing_mut().item_spacing.y = 3.0;
    let Some(idx) = st.active_layer_idx else {
        ui.add_enabled_ui(false, |ui| {
            let mut op = 100.0f32;
            let _ = widgets::precision_slider(
                ui, p, "pinned-layer-op-dis", &f.tr.t("edit-opacity"), &mut op, 0.0..=100.0, 100.0, 0, "%",
            );
            let mut fth = 0.0f32;
            let _ = widgets::precision_slider(
                ui, p, "pinned-layer-fth-dis", &tr_or(f.tr, "edit-feather", "Feather"), &mut fth, 0.0..=100.0, 0.0, 0, "%",
            );
        });
        return;
    };

    let layers = ensure_mask_layers(recipe);
    let Some(layer) = layers.get_mut(idx) else {
        return;
    };

    // Retouch Layer Mode Toggle: Heal <-> Clone
    let retouch_mode_opt = layer.retouch.as_ref().map(|r| r.mode);
    if let Some(cur_retouch_mode) = retouch_mode_opt {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.label(RichText::new("Retouch Mode").size(10.5).color(p.secondary));
            for (m, lbl, tool) in [
                (RetouchMode::Heal, "Heal", OverlayTool::Heal),
                (RetouchMode::Clone, "Clone", OverlayTool::Clone),
            ] {
                if diag_micro_pill(ui, p, lbl, cur_retouch_mode == m).clicked()
                    && let Some(ref mut ret) = layer.retouch
                {
                    ret.mode = m;
                    delta.commit = true;
                    if matches!(st.overlay_tool, OverlayTool::Heal | OverlayTool::Clone) || cur_retouch_mode != m {
                        st.overlay_tool = tool;
                        out.actions.push(Action::SetOverlayTool(tool));
                    }
                }
            }
        });
        ui.add_space(2.0);
    }

    // Layer Opacity (0..=100%) & Overall Mask Feather (0..=100%)
    let mut opacity_pct = layer.opacity as f32;
    let r = widgets::precision_slider(
        ui, p, ("pinned-layer-op", idx), &f.tr.t("edit-opacity"), &mut opacity_pct, 0.0..=100.0, 100.0, 0, "%",
    );
    if r.changed {
        layer.opacity = f64::from(opacity_pct);
    }
    delta.record(r, false);

    let mut feather_pct = layer.mask.feather as f32;
    let r = widgets::precision_slider(
        ui,
        p,
        ("pinned-layer-fth", idx),
        &tr_or(f.tr, "edit-feather", "Feather"),
        &mut feather_pct,
        0.0..=100.0,
        0.0,
        0,
        "%",
    );
    if r.changed {
        layer.mask.feather = f64::from(feather_pct);
    }
    delta.record(r, false);

    // Multi-Component Boolean Stack (`Add`, `Subtract`, `Intersect`, per-component `Invert`)
    ui.add_space(3.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new("Mask Components").size(10.5).color(p.secondary));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let add_comp_btn = diag_micro_pill(ui, p, "+ Component", false);
            Popup::menu(&add_comp_btn)
                .id(ui.make_persistent_id(("layer-add-comp-menu", idx)))
                .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| {
                    for (lbl, preset) in [
                        ("Brush", NewLayerPreset::Brush),
                        ("Linear Gradient", NewLayerPreset::Linear),
                        ("Radial Gradient", NewLayerPreset::Radial),
                        ("Control Point", NewLayerPreset::ControlPoint),
                        ("Color Range", NewLayerPreset::ColorRange),
                        ("Luminance Range", NewLayerPreset::LuminanceRange),
                        ("AI Subject", NewLayerPreset::AiSubject),
                    ] {
                        if ui.button(lbl).clicked() {
                            layer.mask.components.push(MaskComponent::new(preset.create_shape()));
                            st.active_component_idx = layer.mask.components.len() - 1;
                            delta.commit = true;
                            ui.close();
                        }
                    }
                });
        });
    });

    let mut remove_comp: Option<usize> = None;
    let comp_count = layer.mask.components.len();
    for (ci, comp) in layer.mask.components.iter_mut().enumerate() {
        let is_sel = st.active_component_idx == ci;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            if diag_micro_pill(ui, p, component_mode_label(comp.mode), comp.mode != MaskComponentMode::Add)
                .on_hover_text("Cycle Boolean Mode (Add / Subtract / Intersect)")
                .clicked()
            {
                comp.mode = next_component_mode(comp.mode);
                delta.commit = true;
            }
            if diag_micro_pill(ui, p, mask_shape_short_label(&comp.shape), is_sel).clicked() {
                st.active_component_idx = ci;
            }
            let inv_resp = micro_glyph_button(ui, p, "comp-inv", true, comp.is_inverted, "Invert Component", |painter, rect, fg| {
                paint_invert_glyph(painter, Rect::from_center_size(rect.center(), Vec2::splat(10.5)), fg);
            });
            if inv_resp.clicked() {
                comp.is_inverted = !comp.is_inverted;
                delta.commit = true;
            }
            if comp_count > 1 {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::chrome_icon_button(ui, p, Icon::Close, false, "Delete Component").clicked() {
                        remove_comp = Some(ci);
                    }
                });
            }
        });
    }
    if let Some(ci) = remove_comp {
        layer.mask.components.remove(ci);
        st.active_component_idx = st.active_component_idx.min(layer.mask.components.len().saturating_sub(1));
        delta.commit = true;
    }

    // Active component shape-specific sliders (Control Point Tone/Color Selectivity, Color Range + Eyedropper, Luma Range, Brush)
    let active_ci = st.active_component_idx.min(layer.mask.components.len().saturating_sub(1));
    if let Some(comp) = layer.mask.components.get_mut(active_ci) {
        match &mut comp.shape {
            MaskShape::Radial(g) => {
                let mut tone = g.tone as f32;
                let r = widgets::precision_slider(
                    ui, p, ("cp-tone", idx, active_ci), "Tone Selectivity", &mut tone, 0.0..=100.0, 0.0, 0, "",
                );
                if r.changed { g.tone = f64::from(tone); }
                delta.record(r, false);

                let mut col = g.color as f32;
                let r = widgets::precision_slider(
                    ui, p, ("cp-col", idx, active_ci), "Color Selectivity", &mut col, 0.0..=100.0, 0.0, 0, "",
                );
                if r.changed { g.color = f64::from(col); }
                delta.record(r, false);
            }
            MaskShape::Linear(g) => {
                let mut tone = g.tone as f32;
                let r = widgets::precision_slider(
                    ui, p, ("lin-tone", idx, active_ci), "Tone Selectivity", &mut tone, 0.0..=100.0, 0.0, 0, "",
                );
                if r.changed { g.tone = f64::from(tone); }
                delta.record(r, false);

                let mut col = g.color as f32;
                let r = widgets::precision_slider(
                    ui, p, ("lin-col", idx, active_ci), "Color Selectivity", &mut col, 0.0..=100.0, 0.0, 0, "",
                );
                if r.changed { g.color = f64::from(col); }
                delta.record(r, false);
            }
            MaskShape::ColorRange(cr) => {
                let eye_on = st.overlay_tool == OverlayTool::EyedropperColorRange;
                if diag_micro_pill(ui, p, "Pick Color Range", eye_on).clicked() {
                    let next = if eye_on { OverlayTool::None } else { OverlayTool::EyedropperColorRange };
                    st.overlay_tool = next;
                    out.actions.push(Action::SetOverlayTool(next));
                }
                let mut hue = cr.hue as f32;
                let r = widgets::edit_slider_v2(
                    ui, p, ("cr-hue", idx, active_ci), "Hue", &mut hue, 0.0..=360.0, 200.0, 0, "°", SliderGradient::Hue, SliderScale::Linear,
                );
                if r.changed { cr.hue = f64::from(hue); }
                delta.record(r, false);

                let mut width = cr.width as f32;
                let r = widgets::precision_slider(ui, p, ("cr-width", idx, active_ci), "Range Width", &mut width, 4.0..=180.0, 30.0, 0, "°");
                if r.changed { cr.width = f64::from(width); }
                delta.record(r, false);

                let mut smooth = cr.smoothness as f32;
                let r = widgets::precision_slider(ui, p, ("cr-sm", idx, active_ci), "Smoothness", &mut smooth, 0.0..=100.0, 20.0, 0, "");
                if r.changed { cr.smoothness = f64::from(smooth); }
                delta.record(r, false);
            }
            MaskShape::LuminanceRange(lr) => {
                let mut lo = (lr.low * 100.0) as f32;
                let r = widgets::precision_slider(ui, p, ("lr-lo", idx, active_ci), "Luma Low", &mut lo, 0.0..=100.0, 55.0, 0, "%");
                if r.changed {
                    lr.low = (f64::from(lo) / 100.0).clamp(0.0, 1.0);
                    if lr.high < lr.low { lr.high = lr.low; }
                }
                delta.record(r, false);

                let mut hi = (lr.high * 100.0) as f32;
                let r = widgets::precision_slider(ui, p, ("lr-hi", idx, active_ci), "Luma High", &mut hi, 0.0..=100.0, 100.0, 0, "%");
                if r.changed {
                    lr.high = (f64::from(hi) / 100.0).clamp(0.0, 1.0);
                    if lr.low > lr.high { lr.low = lr.high; }
                }
                delta.record(r, false);

                let mut soft = (lr.softness * 100.0) as f32;
                let r = widgets::precision_slider(ui, p, ("lr-soft", idx, active_ci), "Softness", &mut soft, 0.0..=50.0, 15.0, 0, "%");
                if r.changed { lr.softness = (f64::from(soft) / 100.0).clamp(0.0, 0.5); }
                delta.record(r, false);
            }
            MaskShape::Brush(_) => {
                let target_tool = match layer.retouch.as_ref().map(|r| r.mode) {
                    Some(RetouchMode::Heal) => OverlayTool::Heal,
                    Some(RetouchMode::Clone) => OverlayTool::Clone,
                    None => OverlayTool::MaskBrush,
                };
                let paint_lbl = match target_tool {
                    OverlayTool::Heal => "Heal (H)",
                    OverlayTool::Clone => "Clone",
                    _ => "Paint (B)",
                };
                ui.horizontal(|ui| {
                    let brush_on = st.overlay_tool == target_tool;
                    if diag_micro_pill(ui, p, paint_lbl, brush_on).clicked() {
                        let next = if brush_on { OverlayTool::None } else { target_tool };
                        st.overlay_tool = next;
                        out.actions.push(Action::SetOverlayTool(next));
                    }
                    if diag_micro_pill(ui, p, "Eraser (E)", st.brush_erase).clicked() {
                        st.brush_erase = !st.brush_erase;
                    }
                });
                let mut rad = st.brush_radius_norm * 100.0;
                let _ = widgets::precision_slider(ui, p, "brush-rad", "Radius", &mut rad, 0.5..=25.0, 4.0, 1, "%");
                st.brush_radius_norm = (rad / 100.0).clamp(0.005, 0.25);

                let mut hard = st.brush_hardness * 100.0;
                let _ = widgets::precision_slider(ui, p, "brush-hard", "Hardness", &mut hard, 0.0..=100.0, 55.0, 0, "%");
                st.brush_hardness = (hard / 100.0).clamp(0.0, 1.0);

                let mut flow = st.brush_flow * 100.0;
                let _ = widgets::precision_slider(ui, p, "brush-flow", "Flow", &mut flow, 5.0..=100.0, 80.0, 0, "%");
                st.brush_flow = (flow / 100.0).clamp(0.05, 1.0);
            }
            MaskShape::Select(sel) => {
                let tool_on = st.overlay_tool == OverlayTool::MaskAiSelect;

                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                    if diag_micro_pill(ui, p, "+ Include", tool_on && !st.ai_select_exclude)
                        .on_hover_text("Click subject points on the photo to include in AI mask")
                        .clicked()
                    {
                        st.ai_select_exclude = false;
                        st.overlay_tool = OverlayTool::MaskAiSelect;
                        out.actions.push(Action::SetOverlayTool(OverlayTool::MaskAiSelect));
                    }
                    if diag_micro_pill(ui, p, "- Exclude", tool_on && st.ai_select_exclude)
                        .on_hover_text("Click points on the photo to exclude from AI mask (or ⌥-Click / Right-click)")
                        .clicked()
                    {
                        st.ai_select_exclude = true;
                        st.overlay_tool = OverlayTool::MaskAiSelect;
                        out.actions.push(Action::SetOverlayTool(OverlayTool::MaskAiSelect));
                    }
                    let has_pts = !sel.include.is_empty() || !sel.exclude.is_empty();
                    ui.add_enabled_ui(has_pts, |ui| {
                        if diag_micro_pill(ui, p, "Clear Points", false).clicked() {
                            sel.include.clear();
                            sel.exclude.clear();
                            delta.commit = true;
                            out.actions.push(Action::RequestAiMask {
                                layer_idx: idx,
                                kind: AiMaskRequestKind::Select {
                                    positive: Vec::new(),
                                    negative: Vec::new(),
                                },
                            });
                        }
                    });
                });
                ui.label(
                    RichText::new(format!(
                        "{} +Include · {} −Exclude pins",
                        sel.include.len(),
                        sel.exclude.len()
                    ))
                    .size(10.0)
                    .color(p.tertiary),
                );
            }
            _ => {}
        }
    }
}

// ---- Advanced Mode Dispatcher (Global OR Layer-Scoped via Tool::LAYER_TOOLS) ------

fn show_advanced_mode_v2(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    out: &mut Output,
) {
    if let Some(layer_idx) = st.active_layer_idx {
        let count = recipe.effective_mask_layers().len();
        if layer_idx < count {
            let layers = ensure_mask_layers(recipe);
            let layer_name = layers[layer_idx].name.clone();
            let mut layer_adj = (*layers[layer_idx].adjustments).clone();
            inspector_tabs::show_advanced_tabs(
                ui,
                p,
                st,
                f,
                &mut layer_adj,
                Some(&layer_name),
                delta,
                out,
            );
            if delta.preview || delta.commit {
                *layers[layer_idx].adjustments = layer_adj.layer_adjustments();
            }
            return;
        }
    }

    inspector_tabs::show_advanced_tabs(ui, p, st, f, recipe, None, delta, out);
}

// ---- Interactive Tone Curve Editor (ZERO Layout Jump!) ---------------------------

#[cfg(test)]
fn curve_channel_color(ch: CurveChannel) -> Color32 {
    match ch {
        CurveChannel::Rgb => Color32::from_rgb(0xf2, 0xf2, 0xf6),
        CurveChannel::Luma => Color32::from_rgb(0xd8, 0xd8, 0xe0),
        CurveChannel::Red => Color32::from_rgb(0xff, 0x5c, 0x52),
        CurveChannel::Green => Color32::from_rgb(0x4c, 0xd9, 0x7b),
        CurveChannel::Blue => Color32::from_rgb(0x52, 0xa2, 0xff),
    }
}

#[cfg(test)]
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

#[cfg(test)]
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

#[cfg(test)]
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
                                    show_pinned_snapshot_row(ui, p, st, snap, out);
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
                                    show_pinned_history_row(ui, p, idx, entry, is_current, is_future, out);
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

fn show_pinned_snapshot_row(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    snap: &SnapshotEntry,
    out: &mut Output,
) {
    let w = ui.available_width().max(60.0);
    let h = 20.0;
    let rename_focus_id = egui::Id::unique("inspector-snapshot-rename-focus");

    let is_renaming = st
        .renaming_snapshot
        .as_ref()
        .is_some_and(|(id, _)| id == &snap.id);

    if is_renaming {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
        let edit_box = rect.shrink2(Vec2::new(2.0, 1.0));
        let fill = if p.dark { Color32::from_rgb(0x1b, 0x1b, 0x1e) } else { Color32::WHITE };
        ui.painter().rect_filled(edit_box, CornerRadius::same(4), fill);
        ui.painter().rect_stroke(
            edit_box,
            CornerRadius::same(4),
            Stroke::new(1.1, p.accent.gamma_multiply(0.85)),
            StrokeKind::Inside,
        );

        let mut draft = st
            .renaming_snapshot
            .as_ref()
            .map_or_else(|| snap.name.clone(), |(_, d)| d.clone());
        let edit_resp = ui
            .scope_builder(
                UiBuilder::new()
                    .max_rect(edit_box.shrink2(Vec2::new(4.0, 0.0)))
                    .layout(Layout::left_to_right(Align::Center)),
                |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut draft)
                            .id_salt(("snapshot-rename-input", snap.id.as_str()))
                            .frame(egui::Frame::NONE)
                            .font(FontId::new(11.5, FontFamily::Proportional))
                            .desired_width(edit_box.width().max(24.0)),
                    )
                },
            )
            .inner;

        if let Some((_, ref mut stored_draft)) = st.renaming_snapshot {
            *stored_draft = draft.clone();
        }

        let need_focus: Option<String> = ui.ctx().data(|d| d.get_temp(rename_focus_id));
        if need_focus.as_deref() == Some(snap.id.as_str()) {
            edit_resp.request_focus();
            ui.ctx().data_mut(|d| d.remove_temp::<String>(rename_focus_id));
        } else {
            let enter = ui.input(|i| i.key_pressed(Key::Enter));
            let esc = ui.input(|i| i.key_pressed(Key::Escape));
            if esc {
                st.renaming_snapshot = None;
            } else if enter || edit_resp.lost_focus() {
                let trimmed = draft.trim().to_owned();
                if !trimmed.is_empty() && trimmed != snap.name {
                    out.actions.push(Action::RenameSnapshot {
                        id: snap.id.clone(),
                        name: trimmed,
                    });
                }
                st.renaming_snapshot = None;
            }
        }
        return;
    }

    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    let row_id = ui.make_persistent_id(("pinned-snapshot-row", snap.id.as_str()));

    if snap.created_at > 0.0 {
        let ts = format_epoch_secs(snap.created_at, None);
        if !ts.is_empty() {
            resp = resp.on_hover_text(format!("{} · {ts}", snap.name));
        }
    }

    let del_rect = Rect::from_center_size(Pos2::new(rect.right() - 9.0, rect.center().y), Vec2::splat(15.0));
    let ren_rect = Rect::from_center_size(Pos2::new(del_rect.left() - 9.0, rect.center().y), Vec2::splat(15.0));
    let upd_rect = Rect::from_center_size(Pos2::new(ren_rect.left() - 9.0, rect.center().y), Vec2::splat(15.0));

    let del_resp = ui.interact(del_rect, row_id.with("del"), Sense::click()).on_hover_text("Delete Snapshot");
    let ren_resp = ui.interact(ren_rect, row_id.with("ren"), Sense::click()).on_hover_text("Rename Snapshot");
    let upd_resp = ui
        .interact(upd_rect, row_id.with("upd"), Sense::click())
        .on_hover_text("Update with Current Edits");

    let hovered = resp.hovered() || del_resp.hovered() || ren_resp.hovered() || upd_resp.hovered();

    if del_resp.clicked() {
        out.actions.push(Action::DeleteSnapshot(snap.id.clone()));
    } else if ren_resp.clicked() || resp.double_clicked() {
        st.renaming_snapshot = Some((snap.id.clone(), snap.name.clone()));
        ui.ctx().data_mut(|d| d.insert_temp(rename_focus_id, snap.id.clone()));
    } else if upd_resp.clicked() {
        out.actions.push(Action::UpdateSnapshot(snap.id.clone()));
    } else if resp.clicked() {
        out.actions.push(Action::ApplySnapshot(snap.id.clone()));
    }

    resp.context_menu(|ui| {
        if ui.button("Apply").clicked() {
            out.actions.push(Action::ApplySnapshot(snap.id.clone()));
            ui.close();
        }
        if ui.button("Update with Current Edits").clicked() {
            out.actions.push(Action::UpdateSnapshot(snap.id.clone()));
            ui.close();
        }
        if ui.button("Rename").clicked() {
            st.renaming_snapshot = Some((snap.id.clone(), snap.name.clone()));
            ui.ctx().data_mut(|d| d.insert_temp(rename_focus_id, snap.id.clone()));
            ui.close();
        }
        ui.separator();
        if ui.button("Delete").clicked() {
            out.actions.push(Action::DeleteSnapshot(snap.id.clone()));
            ui.close();
        }
    });

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if hovered {
            painter.rect_filled(rect, CornerRadius::same(4), p.hover);
        }
        let ic_rect = Rect::from_center_size(Pos2::new(rect.left() + 10.0, rect.center().y), Vec2::splat(10.5));
        icons::paint(painter, ic_rect, Icon::Pin, p.secondary);

        let text_x = rect.left() + 20.0;
        let text_right = if hovered { upd_rect.left() - 3.0 } else { rect.right() - 5.0 };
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
            let upd_fg = if upd_resp.hovered() { p.accent } else { p.secondary };
            icons::paint(painter, Rect::from_center_size(upd_rect.center(), Vec2::splat(9.5)), Icon::Reset, upd_fg);

            let ren_fg = if ren_resp.hovered() { p.text } else { p.secondary };
            paint_pencil_glyph(painter, Rect::from_center_size(ren_rect.center(), Vec2::splat(9.5)), ren_fg);

            let del_fg = if del_resp.hovered() { p.danger } else { p.secondary };
            icons::paint(painter, Rect::from_center_size(del_rect.center(), Vec2::splat(8.5)), Icon::Close, del_fg);
        }
    }
}

fn show_pinned_history_row(
    ui: &mut Ui,
    p: &Palette,
    idx: usize,
    entry: &str,
    is_current: bool,
    is_future: bool,
    out: &mut Output,
) {
    let w = ui.available_width().max(60.0);
    let h = 20.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    let row_id = ui.make_persistent_id(("pinned-history-row", idx));

    let snap_btn_rect = Rect::from_center_size(Pos2::new(rect.right() - 10.0, rect.center().y), Vec2::splat(15.0));
    let snap_btn_resp = ui
        .interact(snap_btn_rect, row_id.with("snap-from-step"), Sense::click())
        .on_hover_text("Snapshot from Step");
    let hovered = resp.hovered() || snap_btn_resp.hovered();

    let snap_name_for_step = || -> String {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            format!("Step #{}", idx + 1)
        } else {
            format!("{trimmed} (#{})", idx + 1)
        }
    };

    if snap_btn_resp.clicked() {
        out.actions.push(Action::CreateSnapshotFromHistory {
            index: idx,
            name: snap_name_for_step(),
        });
    } else if resp.clicked() && !is_current {
        out.actions.push(Action::DevelopJumpHistory(idx));
    }

    resp.context_menu(|ui| {
        if !is_current && ui.button("Jump to Step").clicked() {
            out.actions.push(Action::DevelopJumpHistory(idx));
            ui.close();
        }
        if ui.button("Snapshot from Step").clicked() {
            out.actions.push(Action::CreateSnapshotFromHistory {
                index: idx,
                name: snap_name_for_step(),
            });
            ui.close();
        }
    });

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let radius = CornerRadius::same(4);
        if is_current {
            painter.rect_filled(rect, radius, p.accent.gamma_multiply(if p.dark { 0.24 } else { 0.16 }));
        } else if hovered {
            painter.rect_filled(rect, radius, p.hover);
        }

        let right_edge = if hovered {
            let pin_fg = if snap_btn_resp.hovered() { p.accent } else { p.secondary };
            icons::paint(
                painter,
                Rect::from_center_size(snap_btn_rect.center(), Vec2::splat(9.5)),
                Icon::Pin,
                pin_fg,
            );
            snap_btn_rect.left() - 3.0
        } else {
            rect.right() - 5.0
        };

        let step_txt = format!("#{}", idx + 1);
        let step_galley = painter.layout_no_wrap(step_txt, FontId::new(10.0, FontFamily::Monospace), p.tertiary);
        let step_x = right_edge - step_galley.size().x;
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

/// Crisp vertical arrow (`↑` when `up == true`, `↓` when `up == false`) for Layer Reorder.
fn paint_arrow_v_glyph(painter: &egui::Painter, rect: Rect, up: bool, color: Color32) {
    let s = rect.width().min(rect.height());
    if s <= 0.5 {
        return;
    }
    let c = rect.center();
    let half_h = s * 0.36;
    let wing = s * 0.26;
    let sw = (s * 0.115).clamp(1.15, 1.5);
    let stroke = Stroke::new(sw, color);
    let top_y = c.y - half_h;
    let bot_y = c.y + half_h;
    painter.line_segment([Pos2::new(c.x, top_y), Pos2::new(c.x, bot_y)], stroke);
    if up {
        painter.add(Shape::Path(PathShape::line(
            vec![Pos2::new(c.x - wing, top_y + wing), Pos2::new(c.x, top_y), Pos2::new(c.x + wing, top_y + wing)],
            stroke,
        )));
    } else {
        painter.add(Shape::Path(PathShape::line(
            vec![Pos2::new(c.x - wing, bot_y - wing), Pos2::new(c.x, bot_y), Pos2::new(c.x + wing, bot_y - wing)],
            stroke,
        )));
    }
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

    use mirume_develop::{
        BlackAndWhite, Clarity, Dehaze, Exposure, Grain, HighDynamicRange, Histogram, Layer, LayerAdjustments,
        Levels, Mask, Vignette, WhiteBalance,
    };

    use super::*;
    use crate::i18n::{Language, Tr};
    use crate::state::{
        AlbumEntry, CompareChoice, EditTab, GridFilter, Settings, SidebarData, SidebarScope, StyleEntry, SurroundBg,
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

        // 2. Press & drag on empty header space (x = 40, y = 17) DOES start window drag.
        let empty_start = Pos2::new(40.0, 17.0);
        let empty_end = Pos2::new(60.0, 17.0);
        let mut saw_drag_from_empty = false;
        for (t, pos, btn) in [
            (0.20, empty_start, Some(true)),
            (0.22, empty_end, None),
            (0.24, empty_end, Some(false)),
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
}
