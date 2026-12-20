use egui::{
    Align, Color32, CornerRadius, FontFamily, FontId, Layout, Margin, Popup, PopupCloseBehavior, Pos2, Rect, Response,
    RichText, Sense, Stroke, StrokeKind, Ui, Vec2,
};
use mirume_develop::{
    AiSelection, BrushStrokes, ColorRange, EditRecipe, FacePart, FaceRegion, LinearGradient, LuminanceRange,
    MaskComponent, MaskComponentMode, MaskLayer, MaskShape, NormalizedPoint, RadialFalloff, RadialGradient, Retouch,
    RetouchMode, SwiftMask,
};

use super::info::tr_or;
use super::overview::diag_micro_pill;
use super::{opaque_inspector_bg, opaque_tint, paint_animated_chevron, paint_minus_glyph};
use crate::design;
use crate::icons::{self, Icon};
use crate::inspector_tabs::EditDelta;
use crate::state::{Action, AiMaskRequestKind, Frame, MaskPreviewMode, Output, OverlayTool, WindowUi};
use crate::theme::{Palette, semibold};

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

pub(super) fn mask_shape_short_label(shape: &MaskShape) -> &'static str {
    match shape {
        MaskShape::Full => "Everything",
        MaskShape::Brush(_) => "Brush",
        MaskShape::Linear(_) => "Linear Gradient",
        MaskShape::Radial(g) if g.falloff == RadialFalloff::Bell => "Control Point",
        MaskShape::Radial(_) => "Radial Gradient",
        MaskShape::Subject => "Subject",
        MaskShape::People => "People",
        MaskShape::Select(_) => "AI Select",
        MaskShape::ColorRange(_) => "Color Range",
        MaskShape::LuminanceRange(_) => "Luminance Range",
        MaskShape::Face(fr) => match fr.part {
            FacePart::Skin => "Skin",
            FacePart::Eyes => "Eyes",
            FacePart::Irises => "Irises",
            FacePart::Teeth => "Teeth",
            FacePart::Lips => "Lips",
        },
    }
}

pub(super) fn mask_shape_icon(shape: &MaskShape) -> Icon {
    match shape {
        MaskShape::Full => Icon::Layers,
        MaskShape::Brush(_) => Icon::Brush,
        MaskShape::Linear(_) => Icon::MaskLinear,
        MaskShape::Radial(g) if g.falloff == RadialFalloff::Bell => Icon::Focus,
        MaskShape::Radial(_) => Icon::MaskRadial,
        MaskShape::Subject | MaskShape::People | MaskShape::Select(_) => Icon::Sparkles,
        MaskShape::ColorRange(_) => Icon::Palette,
        MaskShape::LuminanceRange(_) => Icon::MaskLuma,
        MaskShape::Face(_) => Icon::Person,
    }
}

pub(super) fn overlay_tool_for_component(layer: &MaskLayer, comp: &MaskComponent) -> OverlayTool {
    if let Some(ref ret) = layer.retouch {
        return match ret.mode {
            RetouchMode::Heal => OverlayTool::Heal,
            RetouchMode::Clone => OverlayTool::Clone,
        };
    }
    match &comp.shape {
        MaskShape::Brush(_) => OverlayTool::MaskBrush,
        MaskShape::Linear(_) => OverlayTool::MaskLinear,
        MaskShape::Radial(g) if g.falloff == RadialFalloff::Bell => OverlayTool::MaskControlPoint,
        MaskShape::Radial(_) => OverlayTool::MaskRadial,
        MaskShape::Select(_) => OverlayTool::MaskAiSelect,
        _ => OverlayTool::None,
    }
}

pub(super) fn sync_overlay_tool_for_selection(st: &mut WindowUi, recipe: &EditRecipe, out: &mut Output) {
    let next = st
        .active_layer_idx
        .and_then(|li| recipe.effective_mask_layers().get(li).cloned())
        .and_then(|layer| {
            let ci = st.active_component_idx.min(layer.mask.components.len().saturating_sub(1));
            layer
                .mask
                .components
                .get(ci)
                .map(|c| overlay_tool_for_component(&layer, c))
        })
        .unwrap_or(OverlayTool::None);
    if st.overlay_tool != next {
        st.overlay_tool = next;
        out.actions.push(Action::SetOverlayTool(next));
    }
}

pub(super) fn component_mode_short_glyph(mode: MaskComponentMode) -> &'static str {
    match mode {
        MaskComponentMode::Add => "+",
        MaskComponentMode::Subtract => "−",
        MaskComponentMode::Intersect => "∩",
    }
}

pub(super) fn next_component_mode(mode: MaskComponentMode) -> MaskComponentMode {
    match mode {
        MaskComponentMode::Add => MaskComponentMode::Subtract,
        MaskComponentMode::Subtract => MaskComponentMode::Intersect,
        MaskComponentMode::Intersect => MaskComponentMode::Add,
    }
}

pub(super) fn paint_eraser_glyph(painter: &egui::Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let s = (rect.width().min(rect.height()) * 0.42).max(3.5);
    let pts = vec![
        Pos2::new(c.x - s * 0.2, c.y - s * 0.85),
        Pos2::new(c.x + s * 0.95, c.y + s * 0.05),
        Pos2::new(c.x + s * 0.15, c.y + s * 0.85),
        Pos2::new(c.x - s * 0.95, c.y - s * 0.05),
        Pos2::new(c.x - s * 0.2, c.y - s * 0.85),
    ];
    painter.add(egui::Shape::line(pts, Stroke::new(1.3, color)));
    painter.line_segment(
        [Pos2::new(c.x - s * 0.35, c.y + s * 0.85), Pos2::new(c.x + s * 0.95, c.y + s * 0.85)],
        Stroke::new(1.2, color),
    );
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NewLayerPreset {
    Brush,
    Linear,
    Radial,
    ControlPoint,
    AiSubject,
    AiBackground,
    AiPeople,
    AiSelect,
    Full,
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
                start: NormalizedPoint::new(0.5, 0.35),
                end: NormalizedPoint::new(0.5, 0.65),
                tone: 0.0,
                color: 0.0,
            }),
            Self::Radial => MaskShape::Radial(RadialGradient {
                center: NormalizedPoint::new(0.5, 0.5),
                radius_x: 0.25,
                radius_y: 0.18,
                angle: 0.0,
                feather: 50.0,
                falloff: RadialFalloff::Plain,
                tone: 0.0,
                color: 0.0,
            }),
            Self::ControlPoint => MaskShape::Radial(RadialGradient {
                center: NormalizedPoint::new(0.5, 0.5),
                radius_x: 0.12,
                radius_y: 0.12,
                angle: 0.0,
                feather: 100.0,
                falloff: RadialFalloff::Bell,
                tone: 50.0,
                color: 50.0,
            }),
            Self::AiSubject | Self::AiBackground => MaskShape::Subject,
            Self::AiPeople => MaskShape::People,
            Self::AiSelect => MaskShape::Select(AiSelection::default()),
            Self::Full => MaskShape::Full,
            Self::ColorRange => MaskShape::ColorRange(ColorRange { hue: 30.0, width: 30.0, smoothness: 20.0 }),
            Self::LuminanceRange => {
                MaskShape::LuminanceRange(LuminanceRange { low: 0.6, high: 1.0, softness: 0.1 })
            }
            Self::FacePart(part) => MaskShape::Face(FaceRegion { part, face: None }),
        }
    }

    pub(super) fn create_component(self) -> MaskComponent {
        let mut comp = MaskComponent::new(self.create_shape());
        if self == Self::AiBackground {
            comp.is_inverted = true;
        }
        comp
    }

    fn is_ai(self) -> bool {
        matches!(self, Self::AiSubject | Self::AiBackground | Self::AiPeople | Self::AiSelect)
    }

    fn base_name(self) -> &'static str {
        match self {
            Self::Brush | Self::Linear | Self::Radial | Self::ControlPoint | Self::AiSelect | Self::Full
            | Self::ColorRange | Self::LuminanceRange => "Layer",
            Self::AiSubject => "Subject",
            Self::AiBackground => "Background",
            Self::AiPeople => "People",
            Self::FacePart(FacePart::Skin) => "Portrait · Skin",
            Self::FacePart(FacePart::Eyes) => "Portrait · Eyes",
            Self::FacePart(FacePart::Irises) => "Portrait · Irises",
            Self::FacePart(FacePart::Teeth) => "Portrait · Teeth",
            Self::FacePart(FacePart::Lips) => "Portrait · Lips",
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
            Self::Heal => Some(OverlayTool::Heal),
            Self::Clone => Some(OverlayTool::Clone),
            _ => None,
        }
    }

    fn matches_component(self, comp: &MaskComponent) -> bool {
        match (self, &comp.shape) {
            (Self::Brush, MaskShape::Brush(_)) => comp.mode == MaskComponentMode::Add,
            (Self::Linear, MaskShape::Linear(_)) => true,
            (Self::Radial, MaskShape::Radial(g)) => g.falloff == RadialFalloff::Plain,
            (Self::ControlPoint, MaskShape::Radial(g)) => g.falloff == RadialFalloff::Bell,
            (Self::AiSelect, MaskShape::Select(_)) => true,
            _ => false,
        }
    }
}

fn next_unique_layer_name(layers: &[MaskLayer], base: &str) -> String {
    if !layers.iter().any(|l| l.name == base) {
        return base.to_owned();
    }
    let mut n = 2usize;
    loop {
        let candidate = format!("{base} {n}");
        if !layers.iter().any(|l| l.name == candidate) {
            return candidate;
        }
        n += 1;
    }
}

fn emit_preset_side_effects(
    preset: NewLayerPreset,
    layer_idx: usize,
    component_idx: usize,
    st: &mut WindowUi,
    out: &mut Output,
) {
    if preset.is_ai() {
        if st.mask_preview_mode == MaskPreviewMode::Off {
            st.mask_preview_mode = MaskPreviewMode::Red;
        }
        st.show_mask_overlay = true;
    }
    let tool = preset.overlay_tool().unwrap_or(OverlayTool::None);
    st.overlay_tool = tool;
    out.actions.push(Action::SetOverlayTool(tool));

    match preset {
        NewLayerPreset::AiSubject | NewLayerPreset::AiBackground => {
            out.actions.push(Action::RequestAiMask {
                layer_idx,
                component_idx,
                kind: AiMaskRequestKind::Subject,
            });
        }
        NewLayerPreset::AiPeople => {
            out.actions.push(Action::RequestAiMask {
                layer_idx,
                component_idx,
                kind: AiMaskRequestKind::People,
            });
        }
        NewLayerPreset::FacePart(part) => {
            out.actions.push(Action::RequestAiFaceMaskForFace {
                layer_idx,
                part,
                face_idx: st.selected_face_idx,
            });
        }
        _ => {}
    }
}

pub(super) fn add_new_mask_layer(
    preset: NewLayerPreset,
    st: &mut WindowUi,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    out: &mut Output,
) {
    let layers = ensure_mask_layers(recipe);
    let name = next_unique_layer_name(layers, preset.base_name());
    let mask = SwiftMask { components: vec![preset.create_component()], feather: 0.0 };
    let mut layer = MaskLayer::new(name, mask, EditRecipe::default());
    layer.retouch = match preset {
        NewLayerPreset::Heal => Some(Retouch { mode: RetouchMode::Heal, offset: NormalizedPoint::new(0.03, 0.0) }),
        NewLayerPreset::Clone => Some(Retouch { mode: RetouchMode::Clone, offset: NormalizedPoint::new(0.03, 0.0) }),
        _ => None,
    };
    layers.push(layer);
    let idx = layers.len() - 1;
    st.active_layer_idx = Some(idx);
    st.active_component_idx = 0;
    st.layer_component_selected = false;
    st.brush_erase = false;
    st.renaming_layer_idx = None;
    delta.commit = true;
    emit_preset_side_effects(preset, idx, 0, st, out);
}

pub(super) fn add_component_to_layer(
    layer_idx: usize,
    preset: NewLayerPreset,
    st: &mut WindowUi,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    out: &mut Output,
) {
    let layers = ensure_mask_layers(recipe);
    let Some(layer) = layers.get_mut(layer_idx) else { return };
    layer.mask.components.push(preset.create_component());
    let ci = layer.mask.components.len() - 1;
    st.active_layer_idx = Some(layer_idx);
    st.active_component_idx = ci;
    st.layer_component_selected = true;
    st.brush_erase = false;
    st.renaming_layer_idx = None;
    delta.commit = true;
    emit_preset_side_effects(preset, layer_idx, ci, st, out);
}

/// Swift `LayersPanel.useTool`: if no active layer, creates a new layer; if a layer is active,
/// selects the first matching component (unless `⌥` is held, which always appends a new component).
fn use_quick_mask_tool(
    preset: NewLayerPreset,
    force_new_component: bool,
    st: &mut WindowUi,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    out: &mut Output,
) {
    if let Some(idx) = st.active_layer_idx {
        let layers = recipe.effective_mask_layers();
        if let Some(layer) = layers.get(idx) {
            if !force_new_component
                && let Some(ci) = layer.mask.components.iter().position(|c| preset.matches_component(c))
            {
                st.active_component_idx = ci;
                st.brush_erase = false;
                if let Some(tool) = preset.overlay_tool() {
                    st.overlay_tool = tool;
                    out.actions.push(Action::SetOverlayTool(tool));
                }
                if preset.is_ai() {
                    if st.mask_preview_mode == MaskPreviewMode::Off {
                        st.mask_preview_mode = MaskPreviewMode::Red;
                    }
                    st.show_mask_overlay = true;
                }
                return;
            }
            add_component_to_layer(idx, preset, st, recipe, delta, out);
            return;
        }
    }
    add_new_mask_layer(preset, st, recipe, delta, out);
}

/// Swift `LayersPanel.useAI`: adds AI component to active layer if one is selected, else new AI layer.
fn use_ai_mask_tool(
    preset: NewLayerPreset,
    st: &mut WindowUi,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    out: &mut Output,
) {
    if let Some(idx) = st.active_layer_idx
        && idx < recipe.effective_mask_layers().len()
    {
        add_component_to_layer(idx, preset, st, recipe, delta, out);
    } else {
        add_new_mask_layer(preset, st, recipe, delta, out);
    }
}

/// Swift `LayersPanel.toggleErase`: on a brush-only layer toggles `st.brush_erase`; on mixed/non-brush
/// layers (e.g. Subject or Gradient), selects or appends a `.subtract` Brush component so erasing cuts in.
fn toggle_smart_erase(
    st: &mut WindowUi,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    out: &mut Output,
) {
    let Some(idx) = st.active_layer_idx else { return };
    let layers = ensure_mask_layers(recipe);
    let Some(layer) = layers.get_mut(idx) else { return };
    let cur_ci = st.active_component_idx.min(layer.mask.components.len().saturating_sub(1));
    let currently_erasing = layer.mask.components.get(cur_ci).is_some_and(|c| {
        matches!(c.shape, MaskShape::Brush(_)) && (st.brush_erase || c.mode == MaskComponentMode::Subtract)
    });

    if currently_erasing {
        st.brush_erase = false;
        if let Some(add_brush) = layer
            .mask
            .components
            .iter()
            .position(|c| matches!(c.shape, MaskShape::Brush(_)) && c.mode == MaskComponentMode::Add)
        {
            st.active_component_idx = add_brush;
        } else if let Some(first_non_sub) = layer
            .mask
            .components
            .iter()
            .position(|c| !(matches!(c.shape, MaskShape::Brush(_)) && c.mode == MaskComponentMode::Subtract))
        {
            st.active_component_idx = first_non_sub;
        }
        sync_overlay_tool_for_selection(st, recipe, out);
        return;
    }

    let brush_only = !layer.mask.components.is_empty()
        && layer.mask.components.iter().all(|c| matches!(c.shape, MaskShape::Brush(_)));
    if brush_only
        && let Some(add_brush) = layer
            .mask
            .components
            .iter()
            .position(|c| matches!(c.shape, MaskShape::Brush(_)) && c.mode == MaskComponentMode::Add)
    {
        st.active_component_idx = add_brush;
        st.brush_erase = true;
        let tool = match layer.retouch.as_ref().map(|r| r.mode) {
            Some(RetouchMode::Heal) => OverlayTool::Heal,
            Some(RetouchMode::Clone) => OverlayTool::Clone,
            None => OverlayTool::MaskBrush,
        };
        st.overlay_tool = tool;
        out.actions.push(Action::SetOverlayTool(tool));
    } else {
        st.brush_erase = false;
        if let Some(sub_brush) = layer
            .mask
            .components
            .iter()
            .position(|c| matches!(c.shape, MaskShape::Brush(_)) && c.mode == MaskComponentMode::Subtract)
        {
            st.active_component_idx = sub_brush;
        } else {
            let mut sub = MaskComponent::new(MaskShape::Brush(BrushStrokes::default()));
            sub.mode = MaskComponentMode::Subtract;
            layer.mask.components.push(sub);
            st.active_component_idx = layer.mask.components.len() - 1;
            delta.commit = true;
        }
        st.overlay_tool = OverlayTool::MaskBrush;
        out.actions.push(Action::SetOverlayTool(OverlayTool::MaskBrush));
    }
}

pub(super) fn show_pinned_layers_panel(
    ui: &mut Ui,
    p: &Palette,
    st: &mut WindowUi,
    f: &Frame<'_>,
    recipe: &mut EditRecipe,
    delta: &mut EditDelta,
    out: &mut Output,
) {
    let layer_count = recipe.effective_mask_layers().len();
    let hdr_id = ui.make_persistent_id("pinned-layers-header");
    let override_key = hdr_id.with("user-override");
    let prev_count_key = hdr_id.with("prev-count");
    let prev_open_key = hdr_id.with("prev-open");

    let prev_count: Option<usize> = ui.ctx().data(|d| d.get_temp(prev_count_key));
    let prev_open: Option<bool> = ui.ctx().data(|d| d.get_temp(prev_open_key));
    let mut user_override: Option<bool> = ui.ctx().data(|d| d.get_temp(override_key));

    match prev_open {
        None => {
            // Respect initial persisted `prefs.layers_open == true` even on an empty recipe.
            if st.layers_open && layer_count == 0 {
                user_override = Some(true);
            }
        }
        Some(prev) if st.layers_open != prev => {
            // External open/close (e.g. Easy-mode "Show in Advanced" -> Layers) clears any
            // manual collapse override so programmatic opening is never permanently blocked.
            user_override = if st.layers_open {
                if layer_count == 0 { Some(true) } else { None }
            } else if layer_count > 0 {
                Some(false)
            } else {
                None
            };
        }
        Some(_) => {
            // When emptiness flips (0 <-> >0), clear manual override so empty recipes reclaim
            // laptop vertical space (~28 pt summary bar) and populated recipes show their layers.
            if let Some(prev) = prev_count
                && (prev == 0) != (layer_count == 0)
            {
                user_override = None;
            }
        }
    }

    let mut effective_open = match user_override {
        Some(v) => v,
        None => layer_count > 0,
    };
    st.layers_open = effective_open;

    let is_compact_empty = layer_count == 0 && !effective_open;
    let title = if is_compact_empty {
        format!("{} (0)", f.tr.t("inspector-layers"))
    } else {
        tr_or(f.tr, "edit-layers-title", "Layers & Masks")
    };
    let badge = (!is_compact_empty && layer_count > 0).then(|| format!("({layer_count})"));
    let mut added_preset: Option<NewLayerPreset> = None;

    // Collapsible header (~28 pt exact when compact/collapsed) with animated chevron + quick "+" chip
    egui::Frame::NONE
        .inner_margin(Margin { left: 10, right: 10, top: 3, bottom: if effective_open { 2 } else { 3 } })
        .show(ui, |ui| {
            let w = ui.available_width().max(80.0);
            let h = 22.0;
            let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());

            let show_quick_add = !effective_open;
            let plus_rect = show_quick_add.then(|| {
                Rect::from_center_size(Pos2::new(rect.right() - 10.0, rect.center().y), Vec2::new(20.0, 18.0))
            });
            let toggle_right = plus_rect.map_or(rect.right(), |pr| (pr.left() - 4.0).max(rect.left()));
            let toggle_rect = Rect::from_min_max(rect.min, Pos2::new(toggle_right, rect.max.y));

            let resp = ui.interact(toggle_rect, hdr_id.with("toggle"), Sense::click());
            if resp.clicked() {
                effective_open = !effective_open;
                user_override = Some(effective_open);
                st.layers_open = effective_open;
            }

            let plus_resp = plus_rect.map(|pr| {
                let add_tip = tr_or(f.tr, "edit-add-layer", "Add Layer");
                let r = ui
                    .interact(pr, hdr_id.with("quick-add"), Sense::click())
                    .on_hover_text(add_tip);
                Popup::menu(&r)
                    .id(hdr_id.with("quick-add-menu"))
                    .style(design::macos_menu_style(p))
                    .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| {
                        show_add_mask_menu_items(ui, true, &mut |preset| {
                            added_preset = Some(preset);
                        });
                    });
                r
            });

            let openness = if st.extra.reduce_motion {
                if effective_open { 1.0 } else { 0.0 }
            } else {
                ui.ctx().animate_bool_with_time(hdr_id.with("anim"), effective_open, 0.16)
            };

            if ui.is_rect_visible(rect) {
                let painter = ui.painter();
                if resp.hovered() {
                    painter.rect_filled(toggle_rect, CornerRadius::same(design::Radius::MICRO), p.hover);
                }
                let chev_fg = if resp.hovered() || effective_open { p.text } else { p.secondary };
                paint_animated_chevron(painter, Pos2::new(rect.left() + 6.5, rect.center().y), openness, chev_fg);

                let title_fg = if is_compact_empty && !resp.hovered() { p.secondary } else { p.text };
                let title_galley = painter.layout_no_wrap(title, FontId::new(12.0, semibold()), title_fg);
                let title_x = rect.left() + 17.0;
                let title_y = rect.center().y - title_galley.size().y * 0.5;
                let title_w = title_galley.size().x;
                painter.galley(Pos2::new(title_x, title_y), title_galley, title_fg);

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

                if let (Some(pr), Some(pr_resp)) = (plus_rect, plus_resp.as_ref()) {
                    let chip_r = CornerRadius::same(design::Radius::MICRO);
                    let chip_bg = if pr_resp.hovered() {
                        opaque_tint(p, p.accent, if p.dark { 0.24 } else { 0.14 })
                    } else {
                        design::blend_over_opaque(opaque_inspector_bg(p), p.surface_elevated, 0.65)
                    };
                    let chip_stroke = if pr_resp.hovered() {
                        opaque_tint(p, p.accent, 0.55)
                    } else {
                        p.hairline
                    };
                    painter.rect_filled(pr, chip_r, chip_bg);
                    painter.rect_stroke(pr, chip_r, Stroke::new(1.0, chip_stroke), StrokeKind::Inside);
                    let plus_fg = if pr_resp.hovered() { p.accent } else { p.secondary };
                    icons::paint(
                        painter,
                        Rect::from_center_size(pr.center(), Vec2::splat(10.5)),
                        Icon::Plus,
                        plus_fg,
                    );
                }

                if st.active_layer_idx.is_some() {
                    let dot_x = plus_rect.map_or(rect.right() - 7.0, |pr| pr.left() - 8.0);
                    painter.circle_filled(Pos2::new(dot_x, rect.center().y), 2.6, p.accent);
                }
            }
        });

    if let Some(preset) = added_preset {
        add_new_mask_layer(preset, st, recipe, delta, out);
        user_override = None;
        effective_open = true;
        st.layers_open = true;
    }

    let final_count = recipe.effective_mask_layers().len();
    ui.ctx().data_mut(|d| {
        d.insert_temp(prev_count_key, final_count);
        d.insert_temp(prev_open_key, st.layers_open);
        if let Some(ov) = user_override {
            d.insert_temp(override_key, ov);
        } else {
            d.remove_temp::<bool>(override_key);
        }
    });

    if !effective_open {
        return;
    }

    egui::Frame::NONE
        .inner_margin(Margin { left: 10, right: 10, top: 2, bottom: 8 })
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 5.0;

            // 1. Swift `toolRow`: Brush | Linear | Radial | Control Pt | AI Masks ▾ | divider | Erase
            show_layer_quick_tools(ui, p, st, recipe, delta, out);

            // 2. Swift `layersLine`: "Layers" + "+" Add Layer + "−" Delete + Spacer + Show Mask (M) + Edit on Picture
            show_layers_header_line(ui, p, st, f, recipe, delta, out);

            // 2b. Compact Overlay Style strip (Red | Green | B&W) — only shown when mask overlay is visible!
            if st.show_mask_overlay {
                show_mask_preview_mode_row(ui, p, st);
            }

            // 3. Swift `layerList`: Unified Layers + indented Mask Components outline + Image Layer at bottom
            super::layer_masks::show_layers_outline_box(ui, p, st, f, recipe, delta, out);

            // 4. Compact Opacity (layer) & Feather (active component) sliders (Swift `LayersPanel.swift:372-412`).
            // Detailed per-component controls (Brush, Luma/Color Range, Selectivity, AI Select, Retouch) live
            // inside the scrollable `LayerMaskSection` so the pinned panel never crushes the tools below!
            super::layer_masks::show_pinned_opacity_and_feather(ui, p, st, f, recipe, delta);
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
            (MaskPreviewMode::Red, "Red"),
            (MaskPreviewMode::Green, "Green"),
            (MaskPreviewMode::BlackAndWhite, "B&W"),
        ] {
            if diag_micro_pill(ui, p, lbl, effective == m).clicked() {
                st.mask_preview_mode = m;
                st.show_mask_overlay = true;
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
    let h = 25.0;
    let alt_held = ui.ctx().input(|i| i.modifiers.alt);
    let active_layers = recipe.effective_mask_layers();
    let active_layer = st.active_layer_idx.and_then(|i| active_layers.get(i));
    let active_comp = active_layer.and_then(|l| {
        let ci = st.active_component_idx.min(l.mask.components.len().saturating_sub(1));
        l.mask.components.get(ci)
    });
    let active_is_ai = active_comp.is_some_and(|c| {
        matches!(c.shape, MaskShape::Subject | MaskShape::People | MaskShape::Select(_))
    });
    let is_erasing = active_comp.is_some_and(|c| {
        matches!(c.shape, MaskShape::Brush(_)) && (st.brush_erase || c.mode == MaskComponentMode::Subtract)
    });

    let tools = [
        (Icon::Brush, "Brush (B) · ⌥-Click to add mask", NewLayerPreset::Brush, OverlayTool::MaskBrush),
        (Icon::MaskLinear, "Linear Gradient · ⌥-Click to add mask", NewLayerPreset::Linear, OverlayTool::MaskLinear),
        (Icon::MaskRadial, "Radial Gradient · ⌥-Click to add mask", NewLayerPreset::Radial, OverlayTool::MaskRadial),
        (Icon::Focus, "Control Point · ⌥-Click to add mask", NewLayerPreset::ControlPoint, OverlayTool::MaskControlPoint),
    ];

    let gap = 2.0;
    let div_w = 7.0;
    let btn_w = ((avail_w - gap * 5.0 - div_w) / 6.0).max(22.0);
    let (row_rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, h), Sense::hover());

    for (i, (icon, tip, preset, tool)) in tools.into_iter().enumerate() {
        let r = Rect::from_min_size(Pos2::new(row_rect.left() + (i as f32) * (btn_w + gap), row_rect.top()), Vec2::new(btn_w, h));
        let resp = ui.interact(r, ui.make_persistent_id(("u-layer-tool", i)), Sense::click()).on_hover_text(tip);
        let active = st.overlay_tool == tool && !(tool == OverlayTool::MaskBrush && is_erasing);
        if resp.clicked() {
            use_quick_mask_tool(preset, alt_held, st, recipe, delta, out);
        }
        if ui.is_rect_visible(r) {
            paint_flat_tool_button(ui.painter(), p, r, icon, active, resp.hovered(), true);
        }
    }

    // Slot 5: AI Masks Popup Menu (Subject, Background, People, ---, AI Select)
    let ai_x = row_rect.left() + 4.0 * (btn_w + gap);
    let ai_r = Rect::from_min_size(Pos2::new(ai_x, row_rect.top()), Vec2::new(btn_w, h));
    let ai_resp = ui
        .interact(ai_r, ui.make_persistent_id("u-layer-tool-ai"), Sense::click())
        .on_hover_text("AI Masks (Subject, Background, People, AI Select)");
    if ui.is_rect_visible(ai_r) {
        paint_flat_tool_button(ui.painter(), p, ai_r, Icon::Sparkles, active_is_ai, ai_resp.hovered(), true);
    }
    Popup::menu(&ai_resp)
        .id(ui.make_persistent_id("u-layer-ai-menu"))
        .style(design::macos_menu_style(p))
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_min_width(148.0);
            for (lbl, preset) in [
                ("Subject", NewLayerPreset::AiSubject),
                ("Background", NewLayerPreset::AiBackground),
                ("People", NewLayerPreset::AiPeople),
            ] {
                if ui.button(lbl).clicked() {
                    use_ai_mask_tool(preset, st, recipe, delta, out);
                    ui.close();
                }
            }
            ui.separator();
            if ui.button("AI Select").clicked() {
                use_quick_mask_tool(NewLayerPreset::AiSelect, alt_held, st, recipe, delta, out);
                ui.close();
            }
        });

    // Hairline divider before Erase
    let div_x = ai_r.right() + gap + div_w * 0.5;
    if ui.is_rect_visible(row_rect) {
        ui.painter().line_segment(
            [Pos2::new(div_x, row_rect.top() + 5.0), Pos2::new(div_x, row_rect.bottom() - 5.0)],
            Stroke::new(1.0, p.hairline),
        );
    }

    // Slot 6: Smart Erase button (disabled when no active layer)
    let ex = ai_r.right() + gap + div_w;
    let er = Rect::from_min_size(Pos2::new(ex, row_rect.top()), Vec2::new((row_rect.right() - ex).max(22.0), h));
    let erase_enabled = active_layer.is_some();
    let e_resp = ui
        .interact(
            er,
            ui.make_persistent_id("u-layer-tool-erase"),
            if erase_enabled { Sense::click() } else { Sense::hover() },
        )
        .on_hover_text("Erase Mask (E · ⌥ while brushing)");
    if erase_enabled && e_resp.clicked() {
        toggle_smart_erase(st, recipe, delta, out);
    }
    if ui.is_rect_visible(er) {
        let radius = CornerRadius::same(5);
        if is_erasing && erase_enabled {
            ui.painter()
                .rect_filled(er, radius, opaque_tint(p, p.accent, if p.dark { 0.24 } else { 0.15 }));
            ui.painter().rect_stroke(
                er,
                radius,
                Stroke::new(1.0, opaque_tint(p, p.accent, if p.dark { 0.45 } else { 0.35 })),
                StrokeKind::Inside,
            );
        } else if e_resp.hovered() && erase_enabled {
            ui.painter().rect_filled(er, radius, p.hover);
        }
        let fg = if !erase_enabled {
            opaque_tint(p, p.tertiary, 0.55)
        } else if is_erasing {
            p.accent
        } else if e_resp.hovered() {
            p.text
        } else {
            p.secondary
        };
        paint_eraser_glyph(ui.painter(), Rect::from_center_size(er.center(), Vec2::splat(13.0)), fg);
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
        painter.rect_filled(rect, radius, opaque_tint(p, p.accent, if p.dark { 0.24 } else { 0.15 }));
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, opaque_tint(p, p.accent, if p.dark { 0.45 } else { 0.35 })),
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

pub(super) fn show_add_mask_menu_items(
    ui: &mut Ui,
    include_retouch: bool,
    on_pick: &mut impl FnMut(NewLayerPreset),
) {
    ui.set_min_width(168.0);
    for (lbl, preset) in [
        ("Brush (B)", NewLayerPreset::Brush),
        ("Linear Gradient", NewLayerPreset::Linear),
        ("Radial Gradient", NewLayerPreset::Radial),
        ("Control Point", NewLayerPreset::ControlPoint),
    ] {
        if ui.button(lbl).clicked() {
            on_pick(preset);
            ui.close();
        }
    }
    ui.separator();
    for (lbl, preset) in [
        ("Subject", NewLayerPreset::AiSubject),
        ("Background", NewLayerPreset::AiBackground),
        ("People", NewLayerPreset::AiPeople),
        ("AI Select", NewLayerPreset::AiSelect),
        ("Everything", NewLayerPreset::Full),
    ] {
        if ui.button(lbl).clicked() {
            on_pick(preset);
            ui.close();
        }
    }
    ui.separator();
    for (lbl, preset) in [
        ("Color Range", NewLayerPreset::ColorRange),
        ("Luminance Range", NewLayerPreset::LuminanceRange),
    ] {
        if ui.button(lbl).clicked() {
            on_pick(preset);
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
                on_pick(NewLayerPreset::FacePart(part));
                ui.close();
            }
        }
    });
    if include_retouch {
        ui.separator();
        for (lbl, preset) in [("Heal (H)", NewLayerPreset::Heal), ("Clone", NewLayerPreset::Clone)] {
            if ui.button(lbl).clicked() {
                on_pick(preset);
                ui.close();
            }
        }
    }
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

        // "+" Add Layer chip (discoverable design-token chip + macOS menu style)
        let add_tip = tr_or(f.tr, "edit-add-layer", "Add Layer");
        let add_size = Vec2::new(22.0, 18.0);
        let (add_rect, _) = ui.allocate_exact_size(add_size, Sense::hover());
        let add_resp = ui
            .interact(add_rect, ui.make_persistent_id("layers-add-btn"), Sense::click())
            .on_hover_text(&add_tip);
        if ui.is_rect_visible(add_rect) {
            let r = CornerRadius::same(design::Radius::MICRO);
            let hovered = add_resp.hovered();
            let bg = if hovered {
                opaque_tint(p, p.accent, if p.dark { 0.24 } else { 0.14 })
            } else {
                design::blend_over_opaque(opaque_inspector_bg(p), p.surface_elevated, 0.72)
            };
            let stroke = if hovered {
                opaque_tint(p, p.accent, 0.55)
            } else {
                p.hairline
            };
            ui.painter().rect_filled(add_rect, r, bg);
            ui.painter().rect_stroke(add_rect, r, Stroke::new(1.0, stroke), StrokeKind::Inside);
            let fg = if hovered { p.accent } else { p.text };
            icons::paint(
                ui.painter(),
                Rect::from_center_size(add_rect.center(), Vec2::splat(10.5)),
                Icon::Plus,
                fg,
            );
        }
        Popup::menu(&add_resp)
            .id(ui.make_persistent_id("layers-add-popup-12"))
            .style(design::macos_menu_style(p))
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                show_add_mask_menu_items(ui, true, &mut |preset| {
                    add_new_mask_layer(preset, st, recipe, delta, out);
                });
            });

        // "−" Delete active layer button
        let del_tip = tr_or(f.tr, "edit-delete-layer", "Delete Layer");
        let del_resp = micro_glyph_button(ui, p, "layers-del-btn", has_active_layer, false, &del_tip, |painter, rect, fg| {
            paint_minus_glyph(painter, Rect::from_center_size(rect.center(), Vec2::splat(11.0)), fg);
        });
        if has_active_layer
            && del_resp.clicked()
            && let Some(idx) = st.active_layer_idx
        {
            delete_layer_at(st, recipe, idx);
            sync_overlay_tool_for_selection(st, recipe, out);
            delta.commit = true;
        }

        // Right side: Edit on Picture toggle + Show Mask (M) toggle (Swift `layersLine` right side)
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;

            let editing_on_pic = matches!(
                st.overlay_tool,
                OverlayTool::MaskBrush
                    | OverlayTool::MaskLinear
                    | OverlayTool::MaskRadial
                    | OverlayTool::MaskControlPoint
                    | OverlayTool::MaskAiSelect
                    | OverlayTool::Heal
                    | OverlayTool::Clone
            );
            let edit_resp = micro_glyph_button(
                ui,
                p,
                "layers-edit-on-pic",
                has_active_layer,
                editing_on_pic,
                "Edit Mask on Picture (Esc to finish)",
                |painter, rect, fg| {
                    icons::paint(painter, Rect::from_center_size(rect.center(), Vec2::splat(11.0)), Icon::Brush, fg);
                },
            );
            if has_active_layer && edit_resp.clicked() {
                if editing_on_pic {
                    st.overlay_tool = OverlayTool::None;
                    out.actions.push(Action::SetOverlayTool(OverlayTool::None));
                } else {
                    sync_overlay_tool_for_selection(st, recipe, out);
                }
            }

            let show_mask_tip = tr_or(f.tr, "edit-show-mask", "Show Mask (M)");
            let mask_resp = micro_glyph_button(
                ui,
                p,
                "layers-show-mask-toggle",
                has_active_layer,
                st.show_mask_overlay,
                &show_mask_tip,
                |painter, rect, fg| {
                    let ic = if st.show_mask_overlay { Icon::Eye } else { Icon::EyeOff };
                    icons::paint(painter, Rect::from_center_size(rect.center(), Vec2::splat(11.5)), ic, fg);
                },
            );
            if has_active_layer && mask_resp.clicked() {
                if st.show_mask_overlay {
                    st.show_mask_overlay = false;
                } else {
                    if st.mask_preview_mode == MaskPreviewMode::Off {
                        st.mask_preview_mode = MaskPreviewMode::Red;
                    }
                    st.show_mask_overlay = true;
                }
            }
        });
    });
}

pub(super) fn micro_glyph_button(
    ui: &mut Ui,
    p: &Palette,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    enabled: bool,
    active: bool,
    tooltip: &str,
    paint_fn: impl FnOnce(&egui::Painter, Rect, Color32),
) -> Response {
    let size = Vec2::new(20.0, 18.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let mut resp = ui.interact(
        rect,
        ui.make_persistent_id(id_salt),
        if enabled { Sense::click() } else { Sense::hover() },
    );
    if ui.is_rect_visible(rect) {
        let radius = CornerRadius::same(design::Radius::MICRO);
        if active && enabled {
            ui.painter()
                .rect_filled(rect, radius, opaque_tint(p, p.accent, if p.dark { 0.28 } else { 0.18 }));
        } else if enabled && resp.hovered() {
            ui.painter().rect_filled(rect, radius, p.hover);
        }
        let fg = if !enabled {
            opaque_tint(p, p.tertiary, 0.55)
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

pub(super) fn delete_layer_at(st: &mut WindowUi, recipe: &mut EditRecipe, idx: usize) {
    let layers = ensure_mask_layers(recipe);
    if idx < layers.len() {
        layers.remove(idx);
        st.active_layer_idx = match st.active_layer_idx {
            Some(a) if a == idx => None,
            Some(a) if a > idx => Some(a - 1),
            other => other,
        };
        st.active_component_idx = 0;
        st.layer_component_selected = false;
        st.brush_erase = false;
        st.renaming_layer_idx = None;
        if layers.is_empty() {
            recipe.mask_layers = None;
        }
    }
}

/// Deletes the currently selected mask component (when a specific mask row is
/// selected on a multi-component layer) or the entire active layer otherwise.
/// Returns `true` if `recipe` was modified.
pub(crate) fn delete_selected_layer_or_mask(
    st: &mut WindowUi,
    recipe: &mut EditRecipe,
    out: &mut Output,
) -> bool {
    let Some(idx) = st.active_layer_idx else {
        return false;
    };
    let layers = ensure_mask_layers(recipe);
    if idx >= layers.len() {
        st.active_layer_idx = None;
        st.layer_component_selected = false;
        return false;
    }
    if st.layer_component_selected && layers[idx].mask.components.len() > 1 {
        let ci = st
            .active_component_idx
            .min(layers[idx].mask.components.len().saturating_sub(1));
        layers[idx].mask.components.remove(ci);
        let remaining = layers[idx].mask.components.len();
        st.active_component_idx = ci.min(remaining.saturating_sub(1));
        if remaining <= 1 {
            st.layer_component_selected = false;
        }
        sync_overlay_tool_for_selection(st, recipe, out);
        return true;
    }
    delete_layer_at(st, recipe, idx);
    sync_overlay_tool_for_selection(st, recipe, out);
    true
}

