//! Authentic macOS Mirume Inspector (`InspectorPanel.swift` / `MetadataInspectorView.swift` /
//! `MultiSelectionInspectorView.swift` / `EditPanel.swift` parity).
//!
//! Renders the resizable right panel with:
//! - Top 34 pt borderless header with native window drag/zoom, Export button,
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

mod history_footer;
mod info;
mod layer_masks;
mod layers;
mod overview;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_interactions;

use std::f32::consts::FRAC_PI_2;

use egui::epaint::PathShape;
use egui::{
    Align, Color32, CornerRadius, FontFamily, FontId, Key, Layout, Margin, Popup, Pos2, Rect, Response, RichText,
    Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder, Vec2,
};
use mirume_develop::EditRecipe;

use crate::design;
use crate::icons::{self, Icon};
use crate::inspector_tabs::{self, EditDelta};
use crate::state::{Action, EditMode, Frame, InspectorFace, KeyboardFocusArea, Output, WindowUi};
use crate::theme::{Palette, semibold};

pub use info::sync_or_flush_notes_for_selection;
pub(crate) use layers::delete_selected_layer_or_mask;
pub use layers::ensure_mask_layers;
pub use overview::histogram_interior_sqrt_peak;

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
const PINNED_LIST_H: f32 = 112.0;
/// A pinned list is never shorter than one row / the empty hint.
const PINNED_LIST_MIN_H: f32 = 36.0;
/// Row pitch inside a pinned list (20 pt row + 2 pt gap).
const PINNED_ROW_PITCH: f32 = 22.0;
/// The tool scroll area keeps at least this much height before the pinned
/// lists start to shrink.
const MIN_TOOL_SCROLL_H: f32 = 184.0;
/// Inspector width threshold at or above which `Info | Edit` and `Easy | Pro`
/// segmented pills display crisp short text labels alongside their icons.
const LABELED_PILL_MIN_W: f32 = 280.0;

/// Height of a pinned snapshots/history list holding `rows` rows: content-sized,
/// at least one row (or the empty hint), at most `cap` (≤ [`PINNED_LIST_H`]).
fn pinned_list_height(rows: usize, cap: f32) -> f32 {
    (rows as f32 * PINNED_ROW_PITCH + 6.0).clamp(PINNED_LIST_MIN_H, cap.clamp(PINNED_LIST_MIN_H, PINNED_LIST_H))
}

/// Largest per-list cap (112 → 36 pt) for which the footer still leaves the
/// tool scroll area [`MIN_TOOL_SCROLL_H`] out of `available` height.
fn pinned_list_cap(st: &WindowUi, snap_creating: bool, n_snap: usize, n_hist: usize, available: f32) -> f32 {
    let budget = available - MIN_TOOL_SCROLL_H;
    let mut cap = PINNED_LIST_H;
    while cap > PINNED_LIST_MIN_H && history_footer::pinned_footer_height(st, snap_creating, n_snap, n_hist, cap) > budget {
        cap -= 8.0;
    }
    cap.max(PINNED_LIST_MIN_H)
}

/// Strict color-grading guardrail: the Inspector background is ALWAYS `alpha = 255`
/// opaque neutral so desktop wallpaper hues never bias color judgement.
#[inline]
pub fn opaque_inspector_bg(p: &Palette) -> Color32 {
    Color32::from_rgb(p.sidebar.r(), p.sidebar.g(), p.sidebar.b())
}

/// Blends a semantic tint cleanly over the strictly opaque inspector surface.
#[inline]
fn opaque_tint(p: &Palette, tint: Color32, alpha: f32) -> Color32 {
    design::blend_over_opaque(opaque_inspector_bg(p), tint, alpha)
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
    if !st.has_open_modal()
        && !Popup::is_any_open(ui.ctx())
        && ui.ctx().input(|i| {
            (i.pointer.button_pressed(egui::PointerButton::Primary)
                || i.pointer.button_pressed(egui::PointerButton::Secondary))
                && i.pointer.interact_pos().is_some_and(|pos| panel_rect.contains(pos))
        })
    {
        st.focus_area = KeyboardFocusArea::Inspector;
    }
    // Flush any unsaved NoteEditor draft for the previously selected item BEFORE switching selection!
    sync_or_flush_notes_for_selection(ui.ctx(), st, f, out);

    // Crisp 1 px left hairline matching macOS split view divider.
    ui.painter().vline(panel_rect.min.x + 0.5, panel_rect.y_range(), Stroke::new(1.0, p.hairline));

    // Top 34 pt borderless macOS header inside Inspector.
    let header_rect = Rect::from_min_max(
        Pos2::new(panel_rect.min.x + 1.0, panel_rect.min.y),
        Pos2::new(panel_rect.max.x, (panel_rect.min.y + HEADER_HEIGHT).min(panel_rect.max.y)),
    );
    overview::show_inspector_header(ui, header_rect, st, f, out);

    let content_rect = Rect::from_min_max(
        Pos2::new(panel_rect.min.x + 1.0, header_rect.max.y),
        panel_rect.max,
    );

    let effective_face = if st.extra.edit_mode_disabled {
        InspectorFace::Info
    } else {
        st.inspector_face
    };

    ui.scope_builder(UiBuilder::new().max_rect(content_rect), |ui| match effective_face {
        InspectorFace::Info => {
            egui::Frame::NONE
                .inner_margin(Margin { left: 10, right: 10, top: 4, bottom: 0 })
                .show(ui, |ui| info::show_info_face(ui, st, f, out, FOOTER_HEIGHT + 12.0));
        }
        InspectorFace::Edit => {
            show_edit_face(ui, st, f, out, FOOTER_HEIGHT + 4.0);
        }
    });

    // Floating icon-only segmented pills pinned at the bottom of the inspector.
    overview::show_footer_pills(ui, p, panel_rect, st, f);
}


// ============================================================================
// EDIT FACE
// ============================================================================

fn show_edit_face(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output, bottom_clearance: f32) {
    if st.extra.edit_mode_disabled {
        return;
    }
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
        st.layer_component_selected = false;
    }
    if st.renaming_layer_idx.is_some_and(|i| i >= layer_count) {
        st.renaming_layer_idx = None;
    }

    let snap_creating_id = egui::Id::unique("inspector-pinned-snap-creating");
    let snap_creating = ui.ctx().data(|d| d.get_temp::<bool>(snap_creating_id)).unwrap_or(false);

    let full_rect = ui.max_rect();
    let footer_bottom = (full_rect.max.y - bottom_clearance).max(full_rect.min.y + 80.0);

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
            overview::show_overview_section(ui, p, st, f, item, out);
        });

    // ── Top 3 (Multi-Selection Sync Bar) ────────────────────────────────────
    if f.selected_count > 1 {
        egui::Frame::NONE
            .inner_margin(Margin { left: 10, right: 10, top: 0, bottom: 6 })
            .show(ui, |ui| {
                overview::show_sync_bar(ui, p, f, out);
            });
    }

    paint_full_hairline(ui, p, full_rect.x_range());

    // ── Top 4 (Advanced only): Pinned Unlimited Layers & Masks Panel ────────
    if st.edit_mode == EditMode::Advanced {
        layers::show_pinned_layers_panel(ui, p, st, f, &mut recipe, &mut delta, out);
        paint_full_hairline(ui, p, full_rect.x_range());

        // Pressing Backspace / Delete with a layer or mask selected (when focus is in
        // Inspector or Viewer, not typing or renaming) deletes the selected layer / mask.
        if st.active_layer_idx.is_some()
            && st.renaming_layer_idx.is_none()
            && matches!(st.focus_area, KeyboardFocusArea::Inspector | KeyboardFocusArea::Viewer)
            && !st.has_open_modal()
            && !Popup::is_any_open(ui.ctx())
            && !ui.ctx().egui_wants_keyboard_input()
        {
            let delete_pressed = ui.ctx().input_mut(|input| {
                input.consume_key(egui::Modifiers::NONE, Key::Backspace)
                    || input.consume_key(egui::Modifiers::NONE, Key::Delete)
            });
            if delete_pressed && delete_selected_layer_or_mask(st, &mut recipe, out) {
                delta.commit = true;
            }
        }
    }

    // ── Middle (Scrollable Tool Area) — exact height above Pinned Footer ────
    let current_y = ui.cursor().top();
    let (n_snap, n_hist) = (f.selected_snapshots.len(), f.history_entries.len());
    let list_cap = pinned_list_cap(st, snap_creating, n_snap, n_hist, footer_bottom - current_y);
    let footer_h = history_footer::pinned_footer_height(st, snap_creating, n_snap, n_hist, list_cap);
    let ideal_footer_top = (footer_bottom - footer_h).max(full_rect.min.y + 80.0);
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
            history_footer::show_pinned_history_footer(ui, p, st, f, out, snap_creating_id, snap_creating, list_cap);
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
            // Scrollable Swift `LayerMaskSection` sits at the top of the tab body (never crushes tools!)
            layer_masks::show_layer_mask_section(ui, p, st, f, recipe, layer_idx, delta, out);
            ui.add_space(4.0);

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
                .rect_filled(rect, radius, opaque_tint(p, p.accent, if p.dark { 0.24 } else { 0.14 }));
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
            opaque_tint(p, p.danger, if hovered { 0.30 } else { 0.22 })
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
                .rect_stroke(rect, radius, Stroke::new(1.0, opaque_tint(p, p.danger, 0.5)), StrokeKind::Inside);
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
            if hovered { opaque_tint(p, p.accent, 0.92) } else { p.accent }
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
            opaque_tint(p, p.accent, if p.dark { 0.25 } else { 0.15 })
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
#[allow(dead_code)]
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

