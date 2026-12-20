use egui::epaint::{Mesh, PathShape, RectShape, Vertex};
use egui::{
    Align, Align2, Color32, CornerRadius, FontFamily, FontId, Key, Layout, Margin, Order, Pos2, Rect, Response,
    RichText, Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder, Vec2,
};
use mirume_core::catalog;
use mirume_develop::Histogram;
use mirume_session::Item as SessionItem;

use super::info::tr_or;
use super::{
    FOOTER_HEIGHT, LABELED_PILL_MIN_W, OVERVIEW_CANVAS_H, OVERVIEW_GAP, OVERVIEW_NAV_CTRL_H, PILL_HEIGHT,
    PILL_OUTER_PAD, PILL_PAIR_GAP, PILL_SEG_GAP, PILL_SEG_W, compact_action_button, opaque_inspector_bg, opaque_tint,
    paint_animated_chevron, paint_photo_glyph,
};
use crate::icons::{self, Icon};
use crate::state::{Action, EditMode, Frame, InspectorFace, Output, OverlayTool, WindowUi};
use crate::theme::{Palette, lerp_color, semibold};
use crate::widgets;

// ============================================================================
// Top 34 pt Borderless Header
// ============================================================================

pub(super) fn show_inspector_header(ui: &mut Ui, header_rect: Rect, st: &WindowUi, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;
    // Empty area acts as native window drag & double-click zoom (interacted first so buttons sit on top,
    // then checked after buttons so press origins inside header buttons never hijack clicks).
    let bg = ui.interact(header_rect, ui.make_persistent_id("inspector-header-drag"), Sense::click_and_drag());

    let trailing_rect = Rect::from_min_max(
        Pos2::new(header_rect.min.x + 8.0, header_rect.min.y),
        Pos2::new((header_rect.max.x - 8.0).max(header_rect.min.x + 8.0), header_rect.max.y),
    );
    let has_selection = f.selected_item.is_some() || f.selected_count > 0;

    let mut btn_rects: [Rect; 3] = [Rect::NOTHING; 3];
    let mut any_btn_active = false;
    let mut trailing_left = header_rect.max.x - 8.0;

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
            trailing_left = trailing_left.min(insp_btn.rect.min.x);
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
                trailing_left = trailing_left.min(exp_btn.rect.min.x);
                any_btn_active |= exp_btn.clicked() || exp_btn.is_pointer_button_down_on();
                if exp_btn.clicked() {
                    out.actions.push(Action::Command(catalog::DEVELOP_EXPORT_SHEET, Vec::new()));
                }
            }
        },
    );

    // Two-Home Rule (Swift `StatusStrip(home: .panel)`): while the right Inspector
    // is open in single-item full view, mount the animated JPG|RAW / LOG|709 +
    // 5-star rating strip directly in the panel's top header band.
    if crate::status_strip::inspector_hosts_viewer_status_strip(st, f)
        && let Some(item) = f.selected_item
    {
        let strip_left = header_rect.min.x + 10.0;
        let strip_right = (trailing_left - 6.0).max(strip_left);
        let strip_rect = Rect::from_min_max(
            Pos2::new(strip_left, header_rect.min.y),
            Pos2::new(strip_right, header_rect.max.y),
        );
        let pane_id = st.extra.workspace_tree.focused_pane_id;
        let painted_strip =
            crate::status_strip::paint_panel_header_strip(ui, strip_rect, p, pane_id, item, st, f, out);
        if painted_strip.is_positive() {
            btn_rects[2] = painted_strip.expand(2.0);
            // Subtle band hairline under the strip controls, stopping before the trailing corner buttons.
            ui.painter().hline(
                strip_left..=strip_right,
                header_rect.max.y - 0.5,
                Stroke::new(1.0, p.hairline),
            );
        }
    }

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
pub(super) fn paint_pencil_glyph(painter: &egui::Painter, rect: Rect, color: Color32) {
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

fn single_pill_width(count: usize, seg_w: f32) -> f32 {
    PILL_OUTER_PAD * 2.0 + seg_w * (count as f32) + PILL_SEG_GAP * (count.saturating_sub(1) as f32)
}

#[allow(clippy::too_many_arguments)]
fn icon_mode_pill<T: Copy + PartialEq>(
    ui: &mut Ui,
    p: &Palette,
    id_salt: &str,
    current: &mut T,
    items: &[(T, PillGlyph, &str, String, bool)],
    seg_w: f32,
    show_labels: bool,
    reduce_motion: bool,
    alpha: f32,
) -> bool {
    if items.is_empty() || alpha <= 0.01 {
        return false;
    }
    let alpha = alpha.clamp(0.0, 1.0);
    let seg_h = PILL_HEIGHT - PILL_OUTER_PAD * 2.0;
    let total_w = single_pill_width(items.len(), seg_w);
    let (outer_rect, _) = ui.allocate_exact_size(Vec2::new(total_w, PILL_HEIGHT), Sense::hover());
    let outer_id = ui.make_persistent_id(id_salt);
    let outer_radius = CornerRadius::same((PILL_HEIGHT * 0.5).round() as u8);

    // Collect interactions first so the active slide animation starts on the click frame.
    let step = seg_w + PILL_SEG_GAP;
    let mut changed = false;
    let mut seg_rects = Vec::with_capacity(items.len());
    let mut seg_hovered = Vec::with_capacity(items.len());
    let interactive = alpha > 0.5;

    for (idx, (val, _glyph, _short_lbl, tip, enabled)) in items.iter().enumerate() {
        let x = outer_rect.left() + PILL_OUTER_PAD + (idx as f32) * step;
        let seg_rect = Rect::from_min_size(Pos2::new(x, outer_rect.top() + PILL_OUTER_PAD), Vec2::new(seg_w, seg_h));
        let seg_interactive = interactive && *enabled;
        let sense = if seg_interactive { Sense::click() } else { Sense::hover() };
        let mut resp = ui.interact(seg_rect, outer_id.with(idx), sense);
        if interactive && !tip.is_empty() {
            resp = resp.on_hover_text(tip);
        }
        if seg_interactive && resp.clicked() && *current != *val {
            *current = *val;
            changed = true;
        }
        seg_rects.push(seg_rect);
        seg_hovered.push(seg_interactive && resp.hovered());
    }

    let active_idx = items.iter().position(|(v, _, _, _, _)| *v == *current).unwrap_or(0);
    let anim_idx = if reduce_motion {
        active_idx as f32
    } else {
        ui.ctx().animate_value_with_time(outer_id.with("slide"), active_idx as f32, 0.16)
    };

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
            Rect::from_min_size(Pos2::new(capsule_x, outer_rect.top() + PILL_OUTER_PAD), Vec2::new(seg_w, seg_h));
        painter.rect_filled(capsule_rect, seg_radius, p.pill_active.gamma_multiply(alpha));
        let rim = if p.dark { Color32::from_white_alpha(26) } else { Color32::from_black_alpha(18) };
        painter.rect_stroke(
            capsule_rect,
            seg_radius,
            Stroke::new(1.0, rim.gamma_multiply(alpha)),
            StrokeKind::Inside,
        );

        // Icons (+ crisp short labels when inspector width >= 280 pt) painted over the sliding capsule
        let icon_size = if show_labels { 11.5 } else { 13.5 };
        for (idx, ((_val, glyph, short_lbl, _tip, enabled), (&seg_rect, &hovered))) in
            items.iter().zip(seg_rects.iter().zip(seg_hovered.iter())).enumerate()
        {
            let weight = (1.0 - (anim_idx - idx as f32).abs()).clamp(0.0, 1.0);
            let base_fg = if !*enabled {
                opaque_tint(p, p.secondary, 0.35)
            } else if hovered {
                p.text
            } else {
                lerp_color(p.secondary, p.text, weight)
            };
            let fg = base_fg.gamma_multiply(alpha);
            if show_labels && !short_lbl.is_empty() {
                let font = FontId::new(11.0, if weight > 0.5 { semibold() } else { FontFamily::Proportional });
                let galley = painter.layout_no_wrap((*short_lbl).to_owned(), font, fg);
                let gap = 3.5;
                let content_w = icon_size + gap + galley.size().x;
                let start_x = seg_rect.center().x - content_w * 0.5;
                let icon_rect = Rect::from_center_size(
                    Pos2::new(start_x + icon_size * 0.5, seg_rect.center().y),
                    Vec2::splat(icon_size),
                );
                paint_pill_glyph(painter, icon_rect, *glyph, fg);
                painter.galley(
                    Pos2::new(start_x + icon_size + gap, seg_rect.center().y - galley.size().y * 0.5),
                    galley,
                    fg,
                );
            } else {
                let icon_rect = Rect::from_center_size(seg_rect.center(), Vec2::splat(icon_size));
                paint_pill_glyph(painter, icon_rect, *glyph, fg);
            }
        }
    }

    changed
}

pub(super) fn show_footer_pills(ui: &mut Ui, p: &Palette, panel_rect: Rect, st: &mut WindowUi, f: &Frame<'_>) {
    let footer_rect = Rect::from_min_max(
        Pos2::new(panel_rect.min.x + 1.0, (panel_rect.max.y - FOOTER_HEIGHT).max(panel_rect.min.y)),
        panel_rect.max,
    );

    let edit_disabled = st.extra.edit_mode_disabled;
    let effective_face = if edit_disabled {
        InspectorFace::Info
    } else {
        st.inspector_face
    };

    // Info face scrolls behind the floating pills (soft top fade); Edit face pins Snapshots/History above them.
    let solid_bg = opaque_inspector_bg(p);
    if effective_face == InspectorFace::Info {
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

    let show_labels = panel_rect.width() >= LABELED_PILL_MIN_W;
    let info_lbl = tr_or(f.tr, "inspector-pill-info", "Info");
    let edit_lbl = tr_or(f.tr, "inspector-pill-edit", "Edit");
    let easy_lbl = tr_or(f.tr, "inspector-pill-easy", "Easy");
    let pro_lbl = tr_or(f.tr, "inspector-pill-pro", "Pro");

    let seg_w = if show_labels {
        let max_seg_w = ((footer_rect.width() - 16.0 - PILL_PAIR_GAP - PILL_OUTER_PAD * 4.0 - PILL_SEG_GAP * 2.0) / 4.0)
            .clamp(48.0, 68.0);
        let font = FontId::new(11.0, semibold());
        let max_text_w = [info_lbl.as_str(), edit_lbl.as_str(), easy_lbl.as_str(), pro_lbl.as_str()]
            .into_iter()
            .map(|lbl| ui.painter().layout_no_wrap(lbl.to_owned(), font.clone(), p.text).size().x)
            .fold(0.0_f32, f32::max);
        (max_text_w + 11.5 + 3.5 + 14.0).clamp(52.0, max_seg_w)
    } else {
        PILL_SEG_W
    };
    let pill_w = single_pill_width(2, seg_w);
    let pair_w = pill_w * 2.0 + PILL_PAIR_GAP;
    let bottom_margin = 9.0;
    let pill_top = (footer_rect.max.y - bottom_margin - PILL_HEIGHT).max(footer_rect.min.y + 4.0);
    let pair_left = footer_rect.center().x - pair_w * 0.5;

    let left_rect = Rect::from_min_size(Pos2::new(pair_left, pill_top), Vec2::new(pill_w, PILL_HEIGHT));
    let right_rect =
        Rect::from_min_size(Pos2::new(pair_left + pill_w + PILL_PAIR_GAP, pill_top), Vec2::new(pill_w, PILL_HEIGHT));

    let edit_tip = if edit_disabled {
        f.tr.t("viewer-edit-disabled-multi")
    } else {
        f.tr.t("inspector-tab-edit")
    };
    let face_items = [
        (InspectorFace::Info, PillGlyph::Icon(Icon::Info), info_lbl.as_str(), f.tr.t("inspector-tab-info"), true),
        (InspectorFace::Edit, PillGlyph::Pencil, edit_lbl.as_str(), edit_tip, !edit_disabled),
    ];
    let mode_items = [
        (EditMode::Easy, PillGlyph::Icon(Icon::Sparkles), easy_lbl.as_str(), f.tr.t("inspector-mode-easy"), true),
        (EditMode::Advanced, PillGlyph::Icon(Icon::Sliders), pro_lbl.as_str(), f.tr.t("inspector-mode-advanced"), true),
    ];

    // Left pill always stays at the exact same horizontal slot (zero jump when toggling Info <-> Edit).
    let mut display_face = effective_face;
    let reduce_motion = st.extra.reduce_motion;
    ui.scope_builder(UiBuilder::new().max_rect(left_rect), |ui| {
        if icon_mode_pill(
            ui,
            p,
            "inspector-face-pill",
            &mut display_face,
            &face_items,
            seg_w,
            show_labels,
            reduce_motion,
            1.0,
        ) {
            st.inspector_face = display_face;
        }
    });

    // Right pill smoothly fades in/out inside the reserved slot on the Edit face (hidden when edit is disabled).
    let edit_alpha = ui.ctx().animate_bool_with_time(
        egui::Id::unique("inspector-edit-mode-pill-alpha"),
        !edit_disabled && display_face == InspectorFace::Edit,
        if reduce_motion { 0.0 } else { 0.14 },
    );
    if edit_alpha > 0.01 {
        let prev_mode = st.edit_mode;
        ui.scope_builder(UiBuilder::new().max_rect(right_rect), |ui| {
            icon_mode_pill(
                ui,
                p,
                "inspector-edit-mode-pill",
                &mut st.edit_mode,
                &mode_items,
                seg_w,
                show_labels,
                reduce_motion,
                edit_alpha,
            );
        });
        // Switching Advanced -> Easy clears any selected local layer & mask overlay tool
        // so Easy sliders never silently edit a hidden layer mask.
        if prev_mode == EditMode::Advanced && st.edit_mode == EditMode::Easy {
            st.active_layer_idx = None;
            if matches!(
                st.overlay_tool,
                OverlayTool::MaskBrush
                    | OverlayTool::MaskLinear
                    | OverlayTool::MaskRadial
                    | OverlayTool::MaskControlPoint
                    | OverlayTool::MaskAiSelect
                    | OverlayTool::Heal
                    | OverlayTool::Clone
            ) {
                st.overlay_tool = OverlayTool::None;
            }
        }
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
                let hover_stroke = if z >= 8 { Color32::from_rgb(0x16, 0x16, 0x18) } else { Color32::WHITE };
                painter.rect_stroke(chip, r, Stroke::new(1.2, hover_stroke), StrokeKind::Inside);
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

pub(super) fn show_overview_section(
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

    if st.histogram_open || st.navigator_open {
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

pub(super) fn diag_micro_pill(ui: &mut Ui, p: &Palette, label: &str, active: bool) -> Response {
    let font = FontId::new(10.0, if active { semibold() } else { FontFamily::Proportional });
    let fg = if active { p.accent } else { p.secondary };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, fg);
    let w = galley.size().x + 12.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 18.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let r = CornerRadius::same(9);
        let bg = if active {
            opaque_tint(p, p.accent, if p.dark { 0.24 } else { 0.14 })
        } else if resp.hovered() {
            p.hover
        } else {
            p.surface_elevated
        };
        let stroke = if active {
            Stroke::new(1.0, opaque_tint(p, p.accent, 0.5))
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

pub(super) fn navigator_fitted_rect(inner: Rect, item: &SessionItem, thumb_size: Option<[u32; 2]>) -> Rect {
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
    if nav_active {
        if resp.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        } else if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
    }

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

    // Viewport visible rectangle overlay when viewer or split is active (hidden while cropping)
    if nav_active && st.overlay_tool != OverlayTool::Crop {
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

fn show_navigator_controls(ui: &mut Ui, p: &Palette, _st: &mut WindowUi, f: &Frame<'_>, height: f32, out: &mut Output) {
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
            opaque_tint(p, p.surface_elevated, 0.5)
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

pub(super) fn show_sync_bar(ui: &mut Ui, p: &Palette, f: &Frame<'_>, out: &mut Output) {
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

