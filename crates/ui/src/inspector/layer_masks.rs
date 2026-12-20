use egui::{
    Align, Color32, CornerRadius, FontFamily, FontId, Key, Layout, Popup, PopupCloseBehavior, Pos2, Rect, Response,
    RichText, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2,
};
use mirume_develop::{
    ColorRange, EditRecipe, LuminanceRange, MaskComponentMode, MaskShape, RadialFalloff, RetouchMode,
};

use super::info::tr_or;
use super::layers::{
    NewLayerPreset, add_component_to_layer, component_mode_short_glyph, delete_layer_at, ensure_mask_layers,
    mask_shape_icon, mask_shape_short_label, next_component_mode, show_add_mask_menu_items,
    sync_overlay_tool_for_selection,
};
use super::overview::diag_micro_pill;
use super::{opaque_inspector_bg, opaque_tint, paint_invert_glyph, paint_photo_glyph};
use crate::ctx_menu;
use crate::design;
use crate::icons::{self, Icon};
use crate::inspector_tabs::EditDelta;
use crate::lucide::Lucide;
use crate::state::{Action, AiMaskRequestKind, Frame, Output, OverlayTool, WindowUi};
use crate::theme::{Palette, semibold};
use crate::widgets::{self, SliderGradient, SliderScale};

/// Swift `LayersOutline`: unified outline listing each layer (topmost first) with its indented
/// `MaskRow` components directly beneath it, and `"Image Layer"` pinned at the bottom.
pub(super) fn show_layers_outline_box(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    out: &mut Output,
) {
    let snapshot_layers = recipe.effective_mask_layers();
    let total_rows: usize = snapshot_layers.iter().map(|l| 1 + l.mask.components.len()).sum::<usize>() + 1;
    let box_h = ((total_rows as f32) * 23.0 + 6.0).clamp(32.0, 160.0);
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
    let mut add_comp_op: Option<(usize, NewLayerPreset)> = None;
    let mut cycle_comp_mode: Option<(usize, usize)> = None;
    let mut toggle_comp_inv: Option<(usize, usize)> = None;
    let mut delete_comp_op: Option<(usize, usize)> = None;
    let mut select_op: Option<(Option<usize>, usize, bool)> = None;

    let inner_rect = box_rect.shrink(3.0);
    ui.scope_builder(UiBuilder::new().max_rect(inner_rect), |ui| {
        ui.set_clip_rect(inner_rect.intersect(ui.clip_rect()));
        egui::ScrollArea::vertical()
            .id_salt("layers-outline-scroll")
            .max_height(inner_rect.height().max(24.0))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 1.5;

                for idx in (0..snapshot_layers.len()).rev() {
                    let layer = &snapshot_layers[idx];
                    let layer_selected = st.active_layer_idx == Some(idx);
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

                    // Trailing per-layer "+" Add Mask Component button (Swift `LayerRow` trailing `plus.circle`)
                    let plus_rect = Rect::from_min_size(
                        Pos2::new(row_rect.right() - 20.0, row_rect.top() + 2.0),
                        Vec2::new(18.0, 18.0),
                    );
                    let plus_resp = ui
                        .interact(plus_rect, row_id.with("add-comp"), Sense::click())
                        .on_hover_text("Add Mask Component");
                    Popup::menu(&plus_resp)
                        .id(row_id.with("add-comp-menu"))
                        .style(design::macos_menu_style(p))
                        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                        .show(|ui| {
                            show_add_mask_menu_items(ui, false, &mut |preset| {
                                add_comp_op = Some((idx, preset));
                            });
                        });

                    if ui.is_rect_visible(row_rect) {
                        let hovered = row_resp.hovered() || eye_resp.hovered() || plus_resp.hovered();
                        let radius = CornerRadius::same(5);
                        if layer_selected {
                            ui.painter().rect_filled(
                                row_rect,
                                radius,
                                opaque_tint(p, p.accent, if p.dark { 0.22 } else { 0.14 }),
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
                        let plus_r = CornerRadius::same(design::Radius::MICRO);
                        if plus_resp.hovered() {
                            ui.painter().rect_filled(
                                plus_rect,
                                plus_r,
                                opaque_tint(p, p.accent, if p.dark { 0.24 } else { 0.14 }),
                            );
                            ui.painter().rect_stroke(
                                plus_rect,
                                plus_r,
                                Stroke::new(1.0, opaque_tint(p, p.accent, 0.50)),
                                StrokeKind::Inside,
                            );
                        } else if layer_selected || hovered {
                            ui.painter().rect_filled(
                                plus_rect,
                                plus_r,
                                design::blend_over_opaque(opaque_inspector_bg(p), p.surface_elevated, 0.55),
                            );
                            ui.painter().rect_stroke(
                                plus_rect,
                                plus_r,
                                Stroke::new(1.0, p.hairline),
                                StrokeKind::Inside,
                            );
                        }
                        let plus_fg = if plus_resp.hovered() {
                            p.accent
                        } else if layer_selected || hovered {
                            p.text
                        } else {
                            p.secondary
                        };
                        icons::paint(
                            ui.painter(),
                            Rect::from_center_size(plus_rect.center(), Vec2::splat(10.0)),
                            Icon::Plus,
                            plus_fg,
                        );
                    }

                    let badge_icon = if layer.retouch.is_some() {
                        Some(Icon::Heal)
                    } else if layer.mask.components.iter().any(|c| matches!(c.shape, MaskShape::Face(_))) {
                        Some(Icon::Person)
                    } else {
                        None
                    };
                    let badge_w = if badge_icon.is_some() && !is_renaming { 16.0 } else { 0.0 };
                    let name_rect = Rect::from_min_max(
                        Pos2::new(eye_rect.right() + 2.0, row_rect.top()),
                        Pos2::new((plus_rect.left() - badge_w - 4.0).max(eye_rect.right() + 20.0), row_rect.bottom()),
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
                            st.active_component_idx = layer.mask.components.len().saturating_sub(1);
                            st.renaming_layer_idx = Some(idx);
                            st.layer_rename_draft = layer.name.clone();
                            ui.ctx().data_mut(|d| d.insert_temp(rename_focus_id, idx));
                        } else if name_resp.clicked()
                            || (row_resp.clicked() && !eye_resp.clicked() && !plus_resp.clicked())
                        {
                            select_op = Some((Some(idx), layer.mask.components.len().saturating_sub(1), false));
                        }

                        let layer_len = snapshot_layers.len();
                        let mut layer_menu = |ui: &mut Ui| {
                            if ctx_menu::item(ui, Lucide::Pencil, f.tr.t("ctx-rename")).clicked() {
                                st.active_layer_idx = Some(idx);
                                st.renaming_layer_idx = Some(idx);
                                st.layer_rename_draft = layer.name.clone();
                                ui.ctx().data_mut(|d| d.insert_temp(rename_focus_id, idx));
                                ui.close();
                            }
                            if ctx_menu::item(ui, Lucide::Copy, f.tr.t("ctx-duplicate")).clicked() {
                                duplicate_idx = Some(idx);
                                ui.close();
                            }
                            if idx + 1 < layer_len && ctx_menu::item(ui, Lucide::ArrowUp, f.tr.t("ctx-move-up")).clicked() {
                                reorder_op = Some((idx, idx + 1));
                                ui.close();
                            }
                            if idx > 0 && ctx_menu::item(ui, Lucide::ArrowDown, f.tr.t("ctx-move-down")).clicked() {
                                reorder_op = Some((idx, idx - 1));
                                ui.close();
                            }
                            ctx_menu::separator(ui);
                            if ctx_menu::item(ui, Lucide::Trash, tr_or(f.tr, "edit-delete-layer", "Delete Layer")).clicked() {
                                delete_idx = Some(idx);
                                ui.close();
                            }
                        };
                        ctx_menu::context_menu(&name_resp, p, &mut layer_menu);
                        ctx_menu::context_menu(&row_resp, p, &mut layer_menu);

                        if ui.is_rect_visible(row_rect) {
                            let fg = if !layer.is_enabled {
                                p.tertiary
                            } else if layer_selected {
                                p.text
                            } else {
                                p.text.gamma_multiply(0.92)
                            };
                            let font =
                                FontId::new(11.5, if layer_selected { semibold() } else { FontFamily::Proportional });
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
                            if let Some(b_ic) = badge_icon {
                                let bc = Pos2::new(plus_rect.left() - 9.0, row_rect.center().y);
                                icons::paint(ui.painter(), Rect::from_center_size(bc, Vec2::splat(10.5)), b_ic, p.secondary);
                            }
                        }
                    }

                    // Indented Mask Component rows directly beneath this layer (Swift `MaskRow`)
                    let comp_count = layer.mask.components.len();
                    for (ci, comp) in layer.mask.components.iter().enumerate() {
                        let comp_selected = layer_selected
                            && st.active_component_idx.min(comp_count.saturating_sub(1)) == ci;
                        let comp_row_w = ui.available_width().max(60.0);
                        let (c_rect, c_resp) = ui.allocate_exact_size(Vec2::new(comp_row_w, 21.0), Sense::click());
                        let cid = ui.make_persistent_id(("layers-mask-row", idx, ci));

                        let del_w = if comp_count > 1 { 18.0 } else { 0.0 };
                        let del_r = Rect::from_min_size(
                            Pos2::new(c_rect.right() - del_w, c_rect.top() + 1.5),
                            Vec2::new(del_w, 18.0),
                        );
                        let inv_r = Rect::from_min_size(
                            Pos2::new(del_r.left() - 20.0, c_rect.top() + 1.5),
                            Vec2::new(18.0, 18.0),
                        );
                        let mode_r = Rect::from_min_size(
                            Pos2::new(inv_r.left() - 20.0, c_rect.top() + 1.5),
                            Vec2::new(18.0, 18.0),
                        );

                        let mode_resp = ui
                            .interact(mode_r, cid.with("mode"), Sense::click())
                            .on_hover_text("Combine Mode: Add (+) / Subtract (−) / Intersect (∩)");
                        let inv_resp = ui
                            .interact(inv_r, cid.with("inv"), Sense::click())
                            .on_hover_text(tr_or(f.tr, "edit-invert-mask", "Invert Mask"));
                        let del_resp = if comp_count > 1 {
                            Some(
                                ui.interact(del_r, cid.with("del"), Sense::click())
                                    .on_hover_text("Delete Mask Component"),
                            )
                        } else {
                            None
                        };

                        if mode_resp.clicked() {
                            cycle_comp_mode = Some((idx, ci));
                        } else if inv_resp.clicked() {
                            toggle_comp_inv = Some((idx, ci));
                        } else if del_resp.as_ref().is_some_and(Response::clicked) {
                            delete_comp_op = Some((idx, ci));
                        } else if c_resp.clicked() {
                            select_op = Some((Some(idx), ci, true));
                        }

                        if ui.is_rect_visible(c_rect) {
                            let radius = CornerRadius::same(4);
                            let hovered = c_resp.hovered()
                                || mode_resp.hovered()
                                || inv_resp.hovered()
                                || del_resp.as_ref().is_some_and(Response::hovered);
                            if comp_selected {
                                ui.painter().rect_filled(
                                    c_rect,
                                    radius,
                                    opaque_tint(p, p.accent, if p.dark { 0.16 } else { 0.10 }),
                                );
                            } else if hovered {
                                ui.painter().rect_filled(c_rect, radius, p.hover);
                            }

                            let ic_center = Pos2::new(c_rect.left() + 26.0, c_rect.center().y);
                            icons::paint(
                                ui.painter(),
                                Rect::from_center_size(ic_center, Vec2::splat(10.5)),
                                mask_shape_icon(&comp.shape),
                                if comp_selected { p.accent } else { p.secondary },
                            );

                            let lbl_x = c_rect.left() + 38.0;
                            let lbl_w = (mode_r.left() - lbl_x - 4.0).max(16.0);
                            let fg = if comp_selected { p.text } else { p.secondary };
                            let mut job = egui::text::LayoutJob::single_section(
                                mask_shape_short_label(&comp.shape).to_owned(),
                                egui::text::TextFormat {
                                    font_id: FontId::new(11.0, FontFamily::Proportional),
                                    color: fg,
                                    ..Default::default()
                                },
                            );
                            job.wrap = egui::text::TextWrapping {
                                max_width: lbl_w,
                                max_rows: 1,
                                break_anywhere: true,
                                overflow_character: Some('…'),
                            };
                            let g = ui.painter().layout_job(job);
                            ui.painter().galley(Pos2::new(lbl_x, c_rect.center().y - g.size().y * 0.5), g, fg);

                            // Mode glyph (`+` secondary, `−`/`∩` orange)
                            let mode_col = if comp.mode == MaskComponentMode::Add {
                                if mode_resp.hovered() { p.text } else { p.secondary }
                            } else {
                                Color32::from_rgb(0xff, 0x9f, 0x0a)
                            };
                            if mode_resp.hovered() {
                                ui.painter().rect_filled(mode_r, CornerRadius::same(4), p.hover);
                            }
                            ui.painter().text(
                                mode_r.center(),
                                egui::Align2::CENTER_CENTER,
                                component_mode_short_glyph(comp.mode),
                                FontId::new(11.5, semibold()),
                                mode_col,
                            );

                            // Invert glyph
                            if comp.is_inverted {
                                ui.painter().rect_filled(
                                    inv_r,
                                    CornerRadius::same(4),
                                    opaque_tint(p, p.accent, if p.dark { 0.28 } else { 0.18 }),
                                );
                            } else if inv_resp.hovered() {
                                ui.painter().rect_filled(inv_r, CornerRadius::same(4), p.hover);
                            }
                            let inv_fg = if comp.is_inverted {
                                p.accent
                            } else if inv_resp.hovered() {
                                p.text
                            } else {
                                p.secondary
                            };
                            paint_invert_glyph(
                                ui.painter(),
                                Rect::from_center_size(inv_r.center(), Vec2::splat(10.0)),
                                inv_fg,
                            );

                            if let Some(ref dr) = del_resp {
                                if dr.hovered() {
                                    ui.painter().rect_filled(del_r, CornerRadius::same(4), p.hover);
                                }
                                icons::paint(
                                    ui.painter(),
                                    Rect::from_center_size(del_r.center(), Vec2::splat(9.0)),
                                    Icon::Close,
                                    if dr.hovered() { p.text } else { p.tertiary },
                                );
                            }
                        }
                    }
                }

                // Image Layer (Background / Master) pinned at the bottom of the stack
                let img_w = ui.available_width().max(60.0);
                let img_h = 22.0;
                let (img_rect, img_resp) = ui.allocate_exact_size(Vec2::new(img_w, img_h), Sense::click());
                let img_selected = st.active_layer_idx.is_none();
                if img_resp.clicked() {
                    select_op = Some((None, 0, false));
                }
                if ui.is_rect_visible(img_rect) {
                    let radius = CornerRadius::same(5);
                    if img_selected {
                        ui.painter().rect_filled(
                            img_rect,
                            radius,
                            opaque_tint(p, p.accent, if p.dark { 0.22 } else { 0.14 }),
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

    if let Some((li_opt, ci, is_component)) = select_op {
        st.active_layer_idx = li_opt;
        st.active_component_idx = ci;
        st.layer_component_selected = li_opt.is_some() && is_component;
        st.brush_erase = false;
        st.renaming_layer_idx = None;
        sync_overlay_tool_for_selection(st, recipe, out);
    }
    if let Some((li, preset)) = add_comp_op {
        add_component_to_layer(li, preset, st, recipe, delta, out);
    }
    if let Some((li, ci)) = cycle_comp_mode {
        let layers = ensure_mask_layers(recipe);
        if let Some(c) = layers.get_mut(li).and_then(|l| l.mask.components.get_mut(ci)) {
            c.mode = next_component_mode(c.mode);
            delta.commit = true;
        }
    }
    if let Some((li, ci)) = toggle_comp_inv {
        let layers = ensure_mask_layers(recipe);
        if let Some(c) = layers.get_mut(li).and_then(|l| l.mask.components.get_mut(ci)) {
            c.is_inverted = !c.is_inverted;
            delta.commit = true;
        }
    }
    if let Some((li, ci)) = delete_comp_op {
        let layers = ensure_mask_layers(recipe);
        if let Some(layer) = layers.get_mut(li)
            && layer.mask.components.len() > 1
            && ci < layer.mask.components.len()
        {
            layer.mask.components.remove(ci);
            st.active_component_idx = st.active_component_idx.min(layer.mask.components.len().saturating_sub(1));
            delta.commit = true;
            sync_overlay_tool_for_selection(st, recipe, out);
        }
    }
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
            st.active_component_idx = 0;
            st.layer_component_selected = false;
            delta.commit = true;
            sync_overlay_tool_for_selection(st, recipe, out);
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
        sync_overlay_tool_for_selection(st, recipe, out);
        delta.commit = true;
    }
}

/// Compact bottom Opacity (layer) & Feather (active component) sliders in the pinned Layers panel
/// (exact mirror of Swift `LayersPanel.swift:372-412`).
pub(super) fn show_pinned_opacity_and_feather(
    ui: &mut Ui,
    p: &Palette,
    st: &WindowUi,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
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
    let Some(layer) = layers.get_mut(idx) else { return };

    let mut opacity_pct = layer.opacity as f32;
    let r = widgets::precision_slider(
        ui, p, ("pinned-layer-op", idx), &f.tr.t("edit-opacity"), &mut opacity_pct, 0.0..=100.0, 100.0, 0, "%",
    );
    if r.changed {
        layer.opacity = f64::from(opacity_pct);
    }
    delta.record(r, false);

    let active_ci = st.active_component_idx.min(layer.mask.components.len().saturating_sub(1));
    if let Some(comp) = layer.mask.components.get_mut(active_ci) {
        let mut feather_pct = comp.feather as f32;
        let r = widgets::precision_slider(
            ui,
            p,
            ("pinned-comp-fth", idx, active_ci),
            &tr_or(f.tr, "edit-feather", "Feather"),
            &mut feather_pct,
            0.0..=100.0,
            0.0,
            0,
            "%",
        );
        if r.changed {
            comp.feather = f64::from(feather_pct);
        }
        delta.record(r, false);
    } else {
        ui.add_enabled_ui(false, |ui| {
            let mut fth = 0.0f32;
            let _ = widgets::precision_slider(
                ui, p, "pinned-comp-fth-dis", &tr_or(f.tr, "edit-feather", "Feather"), &mut fth, 0.0..=100.0, 0.0, 0, "%",
            );
        });
    }
}

/// Interactive Swift-parity Luminance Range bar (`LuminanceRangeBar`, `height: 22`):
/// black-to-white gradient, accent active band, and two draggable white thumbs.
fn show_luminance_range_bar(
    ui: &mut Ui,
    p: &Palette,
    id: egui::Id,
    lr: &mut LuminanceRange,
    delta: &mut EditDelta,
) {
    let w = ui.available_width().max(80.0);
    let h = 22.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click_and_drag());
    let drag_thumb_id = id.with("thumb");

    if (resp.drag_started() || resp.clicked())
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let t = f64::from(((pos.x - rect.min.x) / rect.width().max(1.0)).clamp(0.0, 1.0));
        let pick_low = (t - lr.low).abs() <= (t - lr.high).abs();
        ui.ctx().data_mut(|d| d.insert_temp(drag_thumb_id, pick_low));
        if pick_low {
            lr.low = t.min(lr.high);
        } else {
            lr.high = t.max(lr.low);
        }
        if resp.clicked() {
            delta.commit = true;
        } else {
            delta.preview = true;
        }
    }
    if resp.dragged()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let t = f64::from(((pos.x - rect.min.x) / rect.width().max(1.0)).clamp(0.0, 1.0));
        let pick_low = ui.ctx().data(|d| d.get_temp::<bool>(drag_thumb_id)).unwrap_or(true);
        if pick_low {
            lr.low = t.min(lr.high);
        } else {
            lr.high = t.max(lr.low);
        }
        delta.preview = true;
    }
    if resp.drag_stopped() {
        ui.ctx().data_mut(|d| d.remove_temp::<bool>(drag_thumb_id));
        delta.commit = true;
    }

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let steps = 24usize;
        let seg_w = rect.width() / steps as f32;
        for i in 0..steps {
            let v = ((i as f32 + 0.5) / steps as f32 * 255.0).round() as u8;
            let seg = Rect::from_min_max(
                Pos2::new(rect.min.x + i as f32 * seg_w, rect.min.y + 2.0),
                Pos2::new(rect.min.x + (i + 1) as f32 * seg_w + 0.5, rect.max.y - 2.0),
            );
            painter.rect_filled(seg, CornerRadius::ZERO, Color32::from_gray(v));
        }
        painter.rect_stroke(rect.shrink2(Vec2::new(0.0, 2.0)), CornerRadius::same(4), Stroke::new(1.0, p.hairline), StrokeKind::Inside);

        let x_lo = rect.min.x + (lr.low as f32) * rect.width();
        let x_hi = rect.min.x + (lr.high as f32) * rect.width();
        let band = Rect::from_min_max(
            Pos2::new(x_lo, rect.min.y + 2.0),
            Pos2::new(x_hi.max(x_lo + 2.0), rect.max.y - 2.0),
        );
        painter.rect_stroke(band, CornerRadius::ZERO, Stroke::new(2.0, p.accent), StrokeKind::Inside);

        for tx in [x_lo, x_hi] {
            let tr = Rect::from_center_size(Pos2::new(tx.clamp(rect.min.x + 4.0, rect.max.x - 4.0), rect.center().y), Vec2::new(8.0, 20.0));
            painter.rect_filled(tr.translate(Vec2::new(0.0, 0.5)), CornerRadius::same(3), Color32::from_black_alpha(100));
            painter.rect_filled(tr, CornerRadius::same(3), Color32::WHITE);
            painter.rect_stroke(tr, CornerRadius::same(3), Stroke::new(0.8, Color32::from_black_alpha(90)), StrokeKind::Inside);
        }
    }
}

/// Visual Swift-parity Color Range hue band strip (`HueBandStrip`, `height: 16`).
fn show_hue_band_strip(ui: &mut Ui, p: &Palette, cr: &ColorRange) {
    let w = ui.available_width().max(80.0);
    let h = 16.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter();
    let steps = 36usize;
    let seg_w = rect.width() / steps as f32;
    let half_w = (cr.width * 0.5).max(0.5);
    for i in 0..steps {
        let deg = (i as f64 + 0.5) * (360.0 / steps as f64);
        // Use perceptual OKLCh matching `ColorRange` shader & `ColorEditor` hue wheel!
        let rad = (deg as f32).to_radians();
        let l = 0.70_f32;
        let c = 0.14_f32;
        let a = c * rad.cos();
        let b = c * rad.sin();
        let l_ = l + 0.396_337_78 * a + 0.215_803_76 * b;
        let m_ = l - 0.105_561_35 * a - 0.063_854_17 * b;
        let s_ = l - 0.089_484_18 * a - 1.291_485_5 * b;
        let (lc, mc, sc) = (l_ * l_ * l_, m_ * m_ * m_, s_ * s_ * s_);
        let enc = |lin: f32| -> u8 {
            let v = lin.clamp(0.0, 1.0);
            let sr = if v <= 0.003_130_8 { 12.92 * v } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
            (sr * 255.0).round().clamp(0.0, 255.0) as u8
        };
        let rgb = Color32::from_rgb(
            enc(4.076_741_7 * lc - 3.307_711_6 * mc + 0.230_969_93 * sc),
            enc(-1.268_438 * lc + 2.609_757_4 * mc - 0.341_319_4 * sc),
            enc(-0.004_196_086_3 * lc - 0.703_418_6 * mc + 1.707_614_7 * sc),
        );
        let seg = Rect::from_min_max(
            Pos2::new(rect.min.x + i as f32 * seg_w, rect.min.y),
            Pos2::new(rect.min.x + (i + 1) as f32 * seg_w + 0.5, rect.max.y),
        );
        painter.rect_filled(seg, CornerRadius::ZERO, rgb);
        let d = ((deg - cr.hue + 540.0).rem_euclid(360.0) - 180.0).abs();
        if d > half_w {
            painter.rect_filled(seg, CornerRadius::ZERO, Color32::from_black_alpha(140));
        }
    }
    let start_deg = (cr.hue - half_w).rem_euclid(360.0);
    let end_deg = (cr.hue + half_w).rem_euclid(360.0);
    let draw_span = |a: f64, b: f64| {
        let r = Rect::from_min_max(
            Pos2::new(rect.min.x + (a / 360.0) as f32 * rect.width(), rect.min.y),
            Pos2::new(rect.min.x + (b / 360.0) as f32 * rect.width(), rect.max.y),
        );
        painter.rect_stroke(r, CornerRadius::ZERO, Stroke::new(1.5, Color32::WHITE), StrokeKind::Inside);
    };
    if start_deg < end_deg {
        draw_span(start_deg, end_deg);
    } else {
        draw_span(start_deg, 360.0);
        draw_span(0.0, end_deg);
    }
    painter.rect_stroke(rect, CornerRadius::same(4), Stroke::new(1.0, p.hairline), StrokeKind::Inside);
}

/// Scrollable Swift `LayerMaskSection` (`EditLayers.swift`) shown at the top of every Advanced tab
/// when a layer is active — keeps the pinned Layers panel compact while giving full mask controls!
#[allow(clippy::too_many_arguments)]
pub(super) fn show_layer_mask_section(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    layer_idx: usize,
    delta: &mut EditDelta,
    out: &mut Output,
) {
    // Only true monochrome sensors lack colour filter data; B&W conversions of colour
    // photos still have pre-Stage-3 scene colour available for Color Selectivity masks!
    let is_mono = st.extra.is_monochrome_sensor;
    let layers = ensure_mask_layers(recipe);
    let Some(layer) = layers.get_mut(layer_idx) else { return };
    let active_ci = st.active_component_idx.min(layer.mask.components.len().saturating_sub(1));
    let has_controls = layer.retouch.is_some()
        || layer.mask.components.get(active_ci).is_some_and(|c| {
            !matches!(c.shape, MaskShape::Full | MaskShape::Face(_))
        });
    if !has_controls {
        return;
    }

    let sec_title = format!("Mask: {}", layer.name);
    let _ = widgets::collapsible_section_reset(ui, p, ("layer-mask-sec", layer_idx), &sec_title, true, false, |ui| {
        ui.spacing_mut().item_spacing.y = 5.0;

        // Retouch Mode switcher (Heal | Clone)
        let retouch_mode_opt = layer.retouch.as_ref().map(|r| r.mode);
        if let Some(cur_retouch_mode) = retouch_mode_opt {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for (m, lbl, tool) in [
                    (RetouchMode::Heal, "Heal", OverlayTool::Heal),
                    (RetouchMode::Clone, "Clone", OverlayTool::Clone),
                ] {
                    if diag_micro_pill(ui, p, lbl, cur_retouch_mode == m).clicked()
                        && let Some(ref mut ret) = layer.retouch
                    {
                        ret.mode = m;
                        delta.commit = true;
                        st.overlay_tool = tool;
                        out.actions.push(Action::SetOverlayTool(tool));
                    }
                }
            });
            ui.label(
                RichText::new("Paint over blemish · ⌥-click sets source · Drag ring to adjust.")
                    .size(10.0)
                    .color(p.tertiary),
            );
        }

        if let Some(comp) = layer.mask.components.get_mut(active_ci) {
            ui.horizontal(|ui| {
                let (ir, _) = ui.allocate_exact_size(Vec2::splat(11.0), Sense::hover());
                icons::paint(ui.painter(), ir, mask_shape_icon(&comp.shape), p.secondary);
                ui.label(RichText::new(mask_shape_short_label(&comp.shape)).size(11.0).color(p.secondary));
            });

            match &mut comp.shape {
                MaskShape::Radial(g) => {
                    // Falloff picker: Even (Plain) | Bell (Control Point) — Swift `EditLayers.swift`
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        ui.label(RichText::new("Falloff").size(11.0).color(p.secondary));
                        for (falloff, lbl) in [(RadialFalloff::Plain, "Even"), (RadialFalloff::Bell, "Bell")] {
                            if diag_micro_pill(ui, p, lbl, g.falloff == falloff).clicked() {
                                g.falloff = falloff;
                                delta.commit = true;
                            }
                        }
                    });

                    let mut rf = g.feather as f32;
                    let r = widgets::precision_slider(
                        ui, p, ("rad-fth", layer_idx, active_ci), "Gradient Feather", &mut rf, 0.0..=100.0, 50.0, 0, "%",
                    );
                    if r.changed { g.feather = f64::from(rf); }
                    delta.record(r, false);

                    let mut ang = g.angle as f32;
                    let r = widgets::precision_slider(
                        ui, p, ("rad-ang", layer_idx, active_ci), "Angle", &mut ang, -180.0..=180.0, 0.0, 0, "°",
                    );
                    if r.changed { g.angle = f64::from(ang); }
                    delta.record(r, false);

                    let mut tone = g.tone as f32;
                    let r = widgets::precision_slider(
                        ui, p, ("cp-tone", layer_idx, active_ci), "Tone Selectivity", &mut tone, 0.0..=100.0, 0.0, 0, "",
                    );
                    if r.changed { g.tone = f64::from(tone); }
                    delta.record(r, false);

                    if !is_mono {
                        let mut col = g.color as f32;
                        let r = widgets::precision_slider(
                            ui, p, ("cp-col", layer_idx, active_ci), "Color Selectivity", &mut col, 0.0..=100.0, 0.0, 0, "",
                        );
                        if r.changed { g.color = f64::from(col); }
                        delta.record(r, false);
                    }
                }
                MaskShape::Linear(g) => {
                    let mut tone = g.tone as f32;
                    let r = widgets::precision_slider(
                        ui, p, ("lin-tone", layer_idx, active_ci), "Tone Selectivity", &mut tone, 0.0..=100.0, 0.0, 0, "",
                    );
                    if r.changed { g.tone = f64::from(tone); }
                    delta.record(r, false);

                    if !is_mono {
                        let mut col = g.color as f32;
                        let r = widgets::precision_slider(
                            ui, p, ("lin-col", layer_idx, active_ci), "Color Selectivity", &mut col, 0.0..=100.0, 0.0, 0, "",
                        );
                        if r.changed { g.color = f64::from(col); }
                        delta.record(r, false);
                    }
                    ui.label(
                        RichText::new("Drag lines to slide · Inside to move · Outside to rotate (⇧ 15°) · ⌘-drag new.")
                            .size(10.0)
                            .color(p.tertiary),
                    );
                }
                MaskShape::ColorRange(cr) => {
                    show_hue_band_strip(ui, p, cr);
                    let mut hue = cr.hue as f32;
                    let r = widgets::edit_slider_v2(
                        ui, p, ("cr-hue", layer_idx, active_ci), "Hue", &mut hue, 0.0..=360.0, 30.0, 0, "°", SliderGradient::Hue, SliderScale::Linear,
                    );
                    if r.changed { cr.hue = f64::from(hue); }
                    delta.record(r, false);

                    let mut width = cr.width as f32;
                    let r = widgets::precision_slider(ui, p, ("cr-width", layer_idx, active_ci), "Width", &mut width, 1.0..=180.0, 30.0, 0, "°");
                    if r.changed { cr.width = f64::from(width); }
                    delta.record(r, false);

                    let mut smooth = cr.smoothness as f32;
                    let r = widgets::precision_slider(ui, p, ("cr-sm", layer_idx, active_ci), "Smoothness", &mut smooth, 0.0..=100.0, 20.0, 0, "");
                    if r.changed { cr.smoothness = f64::from(smooth); }
                    delta.record(r, false);

                    let eye_on = st.overlay_tool == OverlayTool::EyedropperColorRange;
                    if diag_micro_pill(ui, p, "Pick from Picture", eye_on).clicked() {
                        let next = if eye_on { OverlayTool::None } else { OverlayTool::EyedropperColorRange };
                        st.overlay_tool = next;
                        out.actions.push(Action::SetOverlayTool(next));
                    }
                }
                MaskShape::LuminanceRange(lr) => {
                    show_luminance_range_bar(ui, p, ui.make_persistent_id(("luma-bar", layer_idx, active_ci)), lr, delta);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("Low {:.0}", lr.low * 100.0))
                                .font(FontId::new(10.5, FontFamily::Monospace))
                                .color(p.secondary),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("High {:.0}", lr.high * 100.0))
                                    .font(FontId::new(10.5, FontFamily::Monospace))
                                    .color(p.secondary),
                            );
                        });
                    });

                    let mut soft = (lr.softness * 100.0) as f32;
                    let r = widgets::precision_slider(ui, p, ("lr-soft", layer_idx, active_ci), "Softness", &mut soft, 0.0..=50.0, 10.0, 0, "%");
                    if r.changed { lr.softness = (f64::from(soft) / 100.0).clamp(0.0, 0.5); }
                    delta.record(r, false);

                    let eye_on = st.overlay_tool == OverlayTool::EyedropperLuminanceRange;
                    if diag_micro_pill(ui, p, "Pick from Picture", eye_on).clicked() {
                        let next = if eye_on { OverlayTool::None } else { OverlayTool::EyedropperLuminanceRange };
                        st.overlay_tool = next;
                        out.actions.push(Action::SetOverlayTool(next));
                    }
                }
                MaskShape::Brush(_) => {
                    let mut rad = st.brush_radius_norm * 100.0;
                    let _ = widgets::precision_slider(ui, p, "brush-rad", "Size", &mut rad, 0.2..=25.0, 4.0, 1, "%");
                    st.brush_radius_norm = (rad / 100.0).clamp(0.002, 0.25);

                    let mut hard = st.brush_hardness * 100.0;
                    let _ = widgets::precision_slider(ui, p, "brush-hard", "Hardness", &mut hard, 0.0..=100.0, 50.0, 0, "%");
                    st.brush_hardness = (hard / 100.0).clamp(0.0, 1.0);

                    let mut flow = st.brush_flow * 100.0;
                    let _ = widgets::precision_slider(ui, p, "brush-flow", "Flow", &mut flow, 1.0..=100.0, 100.0, 0, "%");
                    st.brush_flow = (flow / 100.0).clamp(0.01, 1.0);

                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if diag_micro_pill(ui, p, "Erase (E)", st.brush_erase).clicked() {
                            st.brush_erase = !st.brush_erase;
                        }
                        ui.checkbox(&mut st.brush_pressure_sizes, RichText::new("Pressure Size").size(10.5));
                        ui.checkbox(&mut st.brush_pressure_flows, RichText::new("Flow").size(10.5));
                    });
                }
                MaskShape::Select(sel) => {
                    let tool_on = st.overlay_tool == OverlayTool::MaskAiSelect;
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        if diag_micro_pill(ui, p, "+ Include", tool_on && !st.ai_select_exclude).clicked() {
                            st.ai_select_exclude = false;
                            st.overlay_tool = OverlayTool::MaskAiSelect;
                            out.actions.push(Action::SetOverlayTool(OverlayTool::MaskAiSelect));
                        }
                        if diag_micro_pill(ui, p, "− Exclude", tool_on && st.ai_select_exclude).clicked() {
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
                                    layer_idx,
                                    component_idx: active_ci,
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
                            "{} +Include · {} −Exclude · Click dot to remove",
                            sel.include.len(),
                            sel.exclude.len()
                        ))
                        .size(10.0)
                        .color(p.tertiary),
                    );
                }
                MaskShape::Subject | MaskShape::People => {
                    ui.label(
                        RichText::new("AI selection mask. Use Brush or Erase to refine.")
                            .size(10.0)
                            .color(p.tertiary),
                    );
                }
                _ => {}
            }
        }

        // Combined mask feather (shown when multiple components or non-zero)
        if layer.mask.components.len() > 1 || layer.mask.feather > 0.0 {
            let mut mf = layer.mask.feather as f32;
            let r = widgets::precision_slider(
                ui,
                p,
                ("mask-wide-fth", layer_idx),
                "Combined Feather",
                &mut mf,
                0.0..=100.0,
                0.0,
                0,
                "%",
            );
            if r.changed {
                layer.mask.feather = f64::from(mf);
            }
            delta.record(r, false);
        }
        let _ = f;
    });
}

