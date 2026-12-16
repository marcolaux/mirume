//! Swift-parity floating on-canvas quick settings (`LayerSliderStack`) for ANY active mask layer.
//!
//! Mirrors `App/Mirume/Develop/Layers/LayerSliderStackView.swift` & `Sources/MirumeDevelop/LayerSliders.swift`:
//! - Shown in Advanced Edit mode whenever an active layer is selected, Compare is Off,
//!   and the user is not actively drawing/dragging a mask handle (`!st.is_mask_dragging`).
//! - Positioned beside the active mask component's screen bounding box (Right → Left → Above → Below,
//!   falling back to upper-right docked for full-frame/AI/range masks); frozen while dragging a slider.
//! - Shows up to 8 scalar sliders (default 5: Exposure, Contrast, Highlights, Shadows, + Saturation or
//!   Structure on monochrome), customizable via right-click `"Keep on the Picture"` context menu,
//!   plus any other non-zero layer slider (kept sticky until switching layers), chips for multi-value
//!   tools (`WB`, `Levels`, `Curve`, `Color Balance`, `Color Editor`) + `+N` overflow, hairline, and `Opacity`.
//! - Relative horizontal drag (`78 pt` = full span, `⌥` = `0.1×` fine), double-click resets to neutral,
//!   and Bare-Photo Judge Rule dims other rows to `0.12`, card chrome to `0.25`, and hides handles & mask.

use egui::{
    Align2, Area, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Id, Order, Pos2, Rect, Sense,
    Stroke, StrokeKind, Ui, Vec2,
};
use mirume_develop::{EditRecipe, MaskComponent, MaskLayer, MaskShape, NormalizedPoint};

use crate::ctx_menu;
use crate::overlays::{frame_size_for, radial_local_to_screen, source_to_screen};
use crate::state::{CompareChoice, EditMode, Frame, InspectorFace, Output, OverlayTool, WindowUi};
use crate::widgets;

pub const STACK_WIDTH: f32 = 196.0;
const ROW_HEIGHT: f32 = 16.0;
const ROW_SPACING: f32 = 1.0;
const PADDING: f32 = 6.0;
const SEPARATOR_H: f32 = 7.0;
const LABEL_WIDTH: f32 = 66.0;
const VALUE_WIDTH: f32 = 30.0;
const ROW_GAP: f32 = 5.0;
const DRAG_TRAVEL_PT: f32 = 78.0;
const PLACE_MARGIN: f32 = 12.0;
const PLACE_GAP: f32 = 16.0;
const PLACE_TOP_CLEARANCE: f32 = 56.0;
const SLIDER_CAP: usize = 8;

/// All 21 single-number adjustments supported directly on the picture (Swift `LayerSlider`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LayerSlider {
    Exposure,
    Contrast,
    Highlights,
    Shadows,
    Structure,
    Saturation,
    Brightness,
    Whites,
    Blacks,
    Clarity,
    Dehaze,
    FineStructure,
    DynamicBrightness,
    SoftContrast,
    AmplifyWhites,
    AmplifyBlacks,
    StructureShadows,
    StructureMidtones,
    StructureHighlights,
    ClarityStructure,
    Smoothing,
}

impl LayerSlider {
    pub const ALL: [Self; 21] = [
        Self::Exposure,
        Self::Contrast,
        Self::Highlights,
        Self::Shadows,
        Self::Structure,
        Self::Saturation,
        Self::Brightness,
        Self::Whites,
        Self::Blacks,
        Self::Clarity,
        Self::Dehaze,
        Self::FineStructure,
        Self::DynamicBrightness,
        Self::SoftContrast,
        Self::AmplifyWhites,
        Self::AmplifyBlacks,
        Self::StructureShadows,
        Self::StructureMidtones,
        Self::StructureHighlights,
        Self::ClarityStructure,
        Self::Smoothing,
    ];

    pub const fn key(self) -> &'static str {
        match self {
            Self::Exposure => "exposure",
            Self::Contrast => "contrast",
            Self::Highlights => "highlights",
            Self::Shadows => "shadows",
            Self::Structure => "structure",
            Self::Saturation => "saturation",
            Self::Brightness => "brightness",
            Self::Whites => "whites",
            Self::Blacks => "blacks",
            Self::Clarity => "clarity",
            Self::Dehaze => "dehaze",
            Self::FineStructure => "fineStructure",
            Self::DynamicBrightness => "dynamicBrightness",
            Self::SoftContrast => "softContrast",
            Self::AmplifyWhites => "amplifyWhites",
            Self::AmplifyBlacks => "amplifyBlacks",
            Self::StructureShadows => "structureShadows",
            Self::StructureMidtones => "structureMidtones",
            Self::StructureHighlights => "structureHighlights",
            Self::ClarityStructure => "clarityStructure",
            Self::Smoothing => "smoothing",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::Exposure => "Exposure",
            Self::Contrast => "Contrast",
            Self::Highlights => "Highlights",
            Self::Shadows => "Shadows",
            Self::Structure => "Structure",
            Self::Saturation => "Saturation",
            Self::Brightness => "Brightness",
            Self::Whites => "Whites",
            Self::Blacks => "Blacks",
            Self::Clarity => "Clarity",
            Self::Dehaze => "Dehaze",
            Self::FineStructure => "Fine Struct.",
            Self::DynamicBrightness => "Dyn. Bright.",
            Self::SoftContrast => "Soft Contr.",
            Self::AmplifyWhites => "Amp. Whites",
            Self::AmplifyBlacks => "Amp. Blacks",
            Self::StructureShadows => "Struct. Sh.",
            Self::StructureMidtones => "Struct. Mid.",
            Self::StructureHighlights => "Struct. Hi.",
            Self::ClarityStructure => "Clarity Str.",
            Self::Smoothing => "Smoothing",
        }
    }

    pub const fn range(self) -> (f64, f64) {
        match self {
            Self::Exposure => (-4.0, 4.0),
            Self::AmplifyWhites | Self::AmplifyBlacks | Self::Smoothing => (0.0, 100.0),
            _ => (-100.0, 100.0),
        }
    }

    pub const fn decimals(self) -> usize {
        match self {
            Self::Exposure => 2,
            _ => 0,
        }
    }

    pub const fn needs_color(self) -> bool {
        matches!(self, Self::Saturation)
    }

    /// Highlights recovery is stored positive-darkens; negated on screen (Swift `isNegatedOnScreen`).
    pub const fn is_negated_on_screen(self) -> bool {
        matches!(self, Self::Highlights)
    }

    pub fn defaults(monochrome: bool) -> [Self; 5] {
        if monochrome {
            [Self::Exposure, Self::Contrast, Self::Highlights, Self::Shadows, Self::Structure]
        } else {
            [Self::Exposure, Self::Contrast, Self::Highlights, Self::Shadows, Self::Saturation]
        }
    }

    pub fn screen_value(self, adj: &EditRecipe) -> f64 {
        let raw = match self {
            Self::Exposure => adj.exposure.map_or(0.0, |e| e.exposure),
            Self::Contrast => adj.exposure.map_or(0.0, |e| e.contrast),
            Self::Brightness => adj.exposure.map_or(0.0, |e| e.brightness),
            Self::Saturation => adj.exposure.map_or(0.0, |e| e.saturation),
            Self::Highlights => adj.high_dynamic_range.map_or(0.0, |h| h.highlights),
            Self::Shadows => adj.high_dynamic_range.map_or(0.0, |h| h.shadows),
            Self::Whites => adj.high_dynamic_range.map_or(0.0, |h| h.whites),
            Self::Blacks => adj.high_dynamic_range.map_or(0.0, |h| h.blacks),
            Self::Structure => adj.monochrome.as_ref().map_or(0.0, |m| m.structure),
            Self::FineStructure => adj.monochrome.as_ref().map_or(0.0, |m| m.fine_structure),
            Self::StructureShadows => adj.monochrome.as_ref().map_or(0.0, |m| m.structure_shadows),
            Self::StructureMidtones => adj.monochrome.as_ref().map_or(0.0, |m| m.structure_midtones),
            Self::StructureHighlights => adj.monochrome.as_ref().map_or(0.0, |m| m.structure_highlights),
            Self::Clarity => adj.clarity.map_or(0.0, |c| c.amount),
            Self::ClarityStructure => adj.clarity.map_or(0.0, |c| c.structure),
            Self::Dehaze => adj.dehaze.map_or(0.0, |d| d.amount),
            Self::DynamicBrightness => adj.adaptive_tone.map_or(0.0, |a| a.dynamic_brightness),
            Self::SoftContrast => adj.adaptive_tone.map_or(0.0, |a| a.soft_contrast),
            Self::AmplifyWhites => adj.adaptive_tone.map_or(0.0, |a| a.amplify_whites),
            Self::AmplifyBlacks => adj.adaptive_tone.map_or(0.0, |a| a.amplify_blacks),
            Self::Smoothing => adj.smoothing.map_or(0.0, |s| s.amount),
        };
        let v = if self.is_negated_on_screen() { -raw } else { raw };
        if v.abs() < 1e-9 { 0.0 } else { v }
    }

    pub fn set_screen_value(self, adj: &mut EditRecipe, screen_val: f64) {
        let (lo, hi) = self.range();
        let clamped = screen_val.clamp(lo, hi);
        let stored = if self.is_negated_on_screen() { -clamped } else { clamped };
        let stored = if stored.abs() < 1e-9 { 0.0 } else { stored };
        match self {
            Self::Exposure | Self::Contrast | Self::Brightness | Self::Saturation => {
                let mut e = adj.exposure.unwrap_or_default();
                match self {
                    Self::Exposure => e.exposure = stored,
                    Self::Contrast => e.contrast = stored,
                    Self::Brightness => e.brightness = stored,
                    Self::Saturation => e.saturation = stored,
                    _ => {}
                }
                adj.exposure = (!e.is_identity()).then_some(e);
            }
            Self::Highlights | Self::Shadows | Self::Whites | Self::Blacks => {
                let mut h = adj.high_dynamic_range.unwrap_or_default();
                match self {
                    Self::Highlights => h.highlights = stored,
                    Self::Shadows => h.shadows = stored,
                    Self::Whites => h.whites = stored,
                    Self::Blacks => h.blacks = stored,
                    _ => {}
                }
                adj.high_dynamic_range = (!h.is_identity()).then_some(h);
            }
            Self::Structure
            | Self::FineStructure
            | Self::StructureShadows
            | Self::StructureMidtones
            | Self::StructureHighlights => {
                let mut m = adj.monochrome.unwrap_or_default();
                match self {
                    Self::Structure => m.structure = stored,
                    Self::FineStructure => m.fine_structure = stored,
                    Self::StructureShadows => m.structure_shadows = stored,
                    Self::StructureMidtones => m.structure_midtones = stored,
                    Self::StructureHighlights => m.structure_highlights = stored,
                    _ => {}
                }
                let stripped = m.structure_only();
                adj.monochrome = (!stripped.is_identity()).then_some(stripped);
            }
            Self::Clarity | Self::ClarityStructure => {
                let mut c = adj.clarity.unwrap_or_default();
                match self {
                    Self::Clarity => c.amount = stored,
                    Self::ClarityStructure => c.structure = stored,
                    _ => {}
                }
                adj.clarity = (!c.is_identity()).then_some(c);
            }
            Self::Dehaze => {
                let mut d = adj.dehaze.unwrap_or_default();
                d.amount = stored;
                adj.dehaze = (!d.is_identity()).then_some(d);
            }
            Self::DynamicBrightness | Self::SoftContrast | Self::AmplifyWhites | Self::AmplifyBlacks => {
                let mut a = adj.adaptive_tone.unwrap_or_default();
                match self {
                    Self::DynamicBrightness => a.dynamic_brightness = stored,
                    Self::SoftContrast => a.soft_contrast = stored,
                    Self::AmplifyWhites => a.amplify_whites = stored,
                    Self::AmplifyBlacks => a.amplify_blacks = stored,
                    _ => {}
                }
                adj.adaptive_tone = (!a.is_identity()).then_some(a);
            }
            Self::Smoothing => {
                let mut s = adj.smoothing.unwrap_or_default();
                s.amount = stored;
                adj.smoothing = (!s.is_identity()).then_some(s);
            }
        }
    }
}

/// Computes the visible rows (capped at `SLIDER_CAP = 8`) and overflow count.
pub fn select_slider_rows(
    adj: &EditRecipe,
    monochrome: bool,
    pins_added: &[String],
    pins_removed: &[String],
    sticky_keys: &mut Vec<String>,
) -> (Vec<LayerSlider>, usize) {
    let defaults = LayerSlider::defaults(monochrome);
    let mut base: Vec<LayerSlider> = Vec::with_capacity(SLIDER_CAP);
    for s in defaults {
        if !pins_removed.iter().any(|k| k == s.key()) {
            base.push(s);
        }
    }
    for s in LayerSlider::ALL {
        if monochrome && s.needs_color() {
            continue;
        }
        if pins_added.iter().any(|k| k == s.key()) && !base.contains(&s) {
            base.push(s);
        }
    }

    let mut extra: Vec<LayerSlider> = Vec::new();
    for s in LayerSlider::ALL {
        if monochrome && s.needs_color() {
            continue;
        }
        if base.contains(&s) {
            continue;
        }
        let non_zero = s.screen_value(adj).abs() > 1e-6;
        if non_zero && !sticky_keys.iter().any(|k| k == s.key()) {
            sticky_keys.push(s.key().to_owned());
        }
        if non_zero || sticky_keys.iter().any(|k| k == s.key()) {
            extra.push(s);
        }
    }

    let mut all = base;
    all.extend(extra);
    let overflow = all.len().saturating_sub(SLIDER_CAP);
    all.truncate(SLIDER_CAP);
    (all, overflow)
}

/// Returns compact chip labels for non-scalar tools active on this layer.
pub fn active_tool_chips(adj: &EditRecipe, overflow: usize) -> Vec<String> {
    let mut chips = Vec::new();
    if adj.white_balance.is_some_and(|w| !w.is_identity()) {
        chips.push("WB".to_owned());
    }
    if adj.levels.as_ref().is_some_and(|l| !l.is_identity()) {
        chips.push("Levels".to_owned());
    }
    if adj.curves.as_ref().is_some_and(|c| !c.is_identity()) {
        chips.push("Curve".to_owned());
    }
    if adj.color_balance.as_ref().is_some_and(|c| !c.is_identity()) {
        chips.push("Color Bal.".to_owned());
    }
    if adj.color_editor.as_ref().is_some_and(|c| !c.is_identity()) {
        chips.push("Color Ed.".to_owned());
    }
    if overflow > 0 {
        chips.push(format!("+{overflow}"));
    }
    chips
}

/// Computes the screen-space bounding rectangle of a mask component's outline, if geometric.
fn component_screen_rect(
    comp: &MaskComponent,
    image_rect: Rect,
    recipe: &EditRecipe,
    frame_size: (f64, f64),
) -> Option<Rect> {
    let geom = recipe.geometry.as_ref();
    let ks = recipe.keystone.as_ref();
    let map = |pt: NormalizedPoint| source_to_screen(pt, image_rect, geom, ks, frame_size);

    match &comp.shape {
        MaskShape::Linear(g) => {
            let a = map(g.start);
            let b = map(g.end);
            Some(Rect::from_two_pos(a, b))
        }
        MaskShape::Radial(g) => {
            let long = frame_size.0.max(frame_size.1).max(1.0);
            let rx_px = (g.radius_x * long).max(1.0);
            let ry_px = (g.radius_y * long).max(1.0);
            let mut r = Rect::NOTHING;
            for i in 0..16 {
                let a = std::f64::consts::TAU * (i as f64 / 16.0);
                let sp = radial_local_to_screen(g, rx_px * a.cos(), ry_px * a.sin(), image_rect, geom, ks, frame_size);
                r.extend_with(sp);
            }
            r.is_positive().then_some(r)
        }
        MaskShape::Brush(strokes) => {
            let mut r = Rect::NOTHING;
            let mut max_rad = 0.0_f64;
            for s in &strokes.strokes {
                if s.is_eraser {
                    continue;
                }
                max_rad = max_rad.max(s.radius);
                for pt in &s.points {
                    r.extend_with(map(*pt));
                }
            }
            if !r.is_finite() || r == Rect::NOTHING {
                return None;
            }
            let pad = crate::overlays::source_long_edge_to_screen_px(max_rad as f32, image_rect, geom, frame_size);
            Some(r.expand(pad))
        }
        MaskShape::Select(sel) => {
            if sel.include.is_empty() {
                return None;
            }
            let mut r = Rect::NOTHING;
            for pt in &sel.include {
                r.extend_with(map(*pt));
            }
            Some(r.expand(10.0))
        }
        MaskShape::Full
        | MaskShape::Subject
        | MaskShape::People
        | MaskShape::ColorRange(_)
        | MaskShape::LuminanceRange(_)
        | MaskShape::Face(_) => None,
    }
}

/// Places a `size` card beside `selection` inside `bounds` (y-down screen coordinates):
/// Right → Left → Above → Below (`gap = 16 pt`), else docked upper-right.
pub fn place_slider_stack(bounds: Rect, selection: Option<Rect>, size: Vec2) -> Rect {
    let room = Rect::from_min_max(
        Pos2::new(bounds.min.x + PLACE_MARGIN, bounds.min.y + PLACE_TOP_CLEARANCE),
        Pos2::new(bounds.max.x - PLACE_MARGIN, bounds.max.y - PLACE_MARGIN),
    );
    let docked_x = (room.max.x - size.x).max(room.min.x);
    let docked_y = room.min.y;
    let docked = Rect::from_min_size(Pos2::new(docked_x, docked_y), size);

    if room.width() < size.x || room.height() < size.y {
        return docked;
    }
    let Some(sel) = selection else {
        return docked;
    };
    let seen = sel.intersect(bounds);
    if !seen.is_positive() {
        return docked;
    }

    let clamp_y = |y: f32| y.clamp(room.min.y, (room.max.y - size.y).max(room.min.y));
    let clamp_x = |x: f32| x.clamp(room.min.x, (room.max.x - size.x).max(room.min.x));

    // 1. Right
    if seen.max.x + PLACE_GAP + size.x <= room.max.x {
        return Rect::from_min_size(Pos2::new(seen.max.x + PLACE_GAP, clamp_y(seen.center().y - size.y * 0.5)), size);
    }
    // 2. Left
    if seen.min.x - PLACE_GAP - size.x >= room.min.x {
        return Rect::from_min_size(
            Pos2::new(seen.min.x - PLACE_GAP - size.x, clamp_y(seen.center().y - size.y * 0.5)),
            size,
        );
    }
    // 3. Above (y-down: smaller y is visually above)
    if seen.min.y - PLACE_GAP - size.y >= room.min.y {
        return Rect::from_min_size(
            Pos2::new(clamp_x(seen.center().x - size.x * 0.5), seen.min.y - PLACE_GAP - size.y),
            size,
        );
    }
    // 4. Below
    if seen.max.y + PLACE_GAP + size.y <= room.max.y {
        return Rect::from_min_size(Pos2::new(clamp_x(seen.center().x - size.x * 0.5), seen.max.y + PLACE_GAP), size);
    }
    docked
}

/// Returns `true` when the floating on-canvas `LayerSliderStack` should be displayed
/// (matching Swift `DevelopModel.showsLayerSliders`).
pub fn should_show_layer_sliders(st: &WindowUi, f: &Frame<'_>) -> bool {
    if st.active_layer_idx.is_none() || st.is_mask_dragging {
        return false;
    }
    if f.compare != CompareChoice::Off {
        return false;
    }
    // Hide during geometry / eyedropper tools; allow during None and all mask tools.
    if matches!(
        st.overlay_tool,
        OverlayTool::Crop
            | OverlayTool::Keystone
            | OverlayTool::EyedropperWb
            | OverlayTool::EyedropperColorRange
            | OverlayTool::EyedropperLuminanceRange
            | OverlayTool::EyedropperSkinTone
    ) {
        return false;
    }
    // Show when Edit Inspector is open in Advanced mode, OR when a mask tool is actively engaged.
    let edit_advanced_open = st.inspector && st.inspector_face == InspectorFace::Edit && st.edit_mode == EditMode::Advanced;
    let mask_tool_active = matches!(
        st.overlay_tool,
        OverlayTool::MaskLinear
            | OverlayTool::MaskRadial
            | OverlayTool::MaskControlPoint
            | OverlayTool::MaskBrush
            | OverlayTool::MaskAiSelect
            | OverlayTool::Heal
            | OverlayTool::Clone
    );
    edit_advanced_open || mask_tool_active
}

#[derive(Clone, Copy, Debug, Default)]
struct StackDragSession {
    active_key: &'static str,
    start_val: f64,
    start_x: f32,
    was_alt: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct LayerSliderStackResult {
    pub rect: Rect,
    pub changed: bool,
    pub committed: bool,
    pub dragging: bool,
}

impl Default for LayerSliderStackResult {
    fn default() -> Self {
        Self {
            rect: Rect::NOTHING,
            changed: false,
            committed: false,
            dragging: false,
        }
    }
}

/// Renders the universal Swift-parity floating `LayerSliderStack` over `photo_rect`.
/// Uses an elevated egui `Area` (`Order::Foreground`) so it always wins hit-testing over the
/// canvas overlay interaction rect underneath, and sets `CursorIcon::Default` (arrow) when hovered.
#[allow(clippy::too_many_arguments)]
pub fn show_layer_slider_stack(
    ui: &mut Ui,
    photo_rect: Rect,
    image_rect: Rect,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
    recipe: &mut EditRecipe,
    layer_idx: usize,
) -> LayerSliderStackResult {
    let mut result = LayerSliderStackResult::default();
    let Some(layers) = recipe.mask_layers.as_ref() else {
        st.bare_photo_judging = false;
        return result;
    };
    let Some(layer) = layers.get(layer_idx) else {
        st.bare_photo_judging = false;
        return result;
    };

    // Reset sticky keys when switching layers.
    if st.layer_slider_sticky_layer_id.as_deref() != Some(layer.id.as_str()) {
        st.layer_slider_sticky_layer_id = Some(layer.id.clone());
        st.layer_slider_sticky_keys.clear();
    }

    let monochrome = st.extra.is_monochrome_sensor || recipe.black_and_white.is_some_and(|b| b.enabled);
    let (rows, overflow) = select_slider_rows(
        &layer.adjustments,
        monochrome,
        &st.layer_slider_pins_added,
        &st.layer_slider_pins_removed,
        &mut st.layer_slider_sticky_keys,
    );
    let chips = active_tool_chips(&layer.adjustments, overflow);
    let has_chips = !chips.is_empty();
    let lines = rows.len() + usize::from(has_chips) + 1; // +1 for Opacity
    let stack_h = 2.0 * PADDING
        + (lines as f32) * ROW_HEIGHT
        + (lines.saturating_sub(1) as f32) * ROW_SPACING
        + SEPARATOR_H;
    let stack_size = Vec2::new(STACK_WIDTH, stack_h);

    // Compute selection rect from active component (fallback to first geometric component).
    let frame_size = frame_size_for(f);
    let selection = layer
        .mask
        .components
        .get(st.active_component_idx)
        .and_then(|c| component_screen_rect(c, image_rect, recipe, frame_size))
        .or_else(|| {
            layer
                .mask
                .components
                .iter()
                .find_map(|c| component_screen_rect(c, image_rect, recipe, frame_size))
        });

    let drag_state_id = Id::unique("mirume-layer-slider-stack-drag");
    let frozen_rect_id = Id::unique("mirume-layer-slider-stack-frozen-rect");
    let current_drag = ui.ctx().data(|d| d.get_temp::<StackDragSession>(drag_state_id));
    let is_dragging = current_drag.is_some();

    let card_rect = if is_dragging {
        ui.ctx()
            .data(|d| d.get_temp::<Rect>(frozen_rect_id))
            .unwrap_or_else(|| place_slider_stack(photo_rect, selection, stack_size))
    } else {
        let r = place_slider_stack(photo_rect, selection, stack_size);
        ui.ctx().data_mut(|d| d.insert_temp(frozen_rect_id, r));
        r
    };
    result.rect = card_rect;

    let glass_active = f.settings.liquid_glass_transparency && !st.extra.reduce_transparency;
    let is_light = f.surround_bg.is_light();
    let bg_alpha_mul: f32 = if is_dragging { 0.25 } else { 1.0 };

    // Emit Liquid Glass card primitive (dimmed during drag for Bare-Photo Judge Rule).
    if glass_active {
        let hovered = ui.rect_contains_pointer(card_rect);
        widgets::emit_glass_card(
            out,
            card_rect,
            9.0,
            ui.ctx().pixels_per_point(),
            is_light,
            if hovered { 0.5 } else { 0.0 },
            bg_alpha_mul,
        );
    }

    let area_resp = Area::new(Id::unique("mirume-layer-slider-stack-area"))
        .order(Order::Foreground)
        .fixed_pos(card_rect.min)
        .interactable(true)
        .show(ui.ctx(), |ui| {
            ui.set_min_size(card_rect.size());
            ui.set_max_size(card_rect.size());

            let painter = ui.painter();
            // Never double-paint a dark opaque fill on top of active Liquid Glass;
            // paint a surround-adaptive fallback surface only when glass is off.
            if !glass_active {
                let fill_alpha = (224.0_f32 * bg_alpha_mul).round() as u8;
                let border_alpha = (38.0_f32 * bg_alpha_mul).round() as u8;
                let (bg_col, border_col) = if is_light {
                    (
                        Color32::from_rgba_unmultiplied(0xF2, 0xF2, 0xF4, fill_alpha),
                        Color32::from_black_alpha(border_alpha),
                    )
                } else {
                    (
                        Color32::from_rgba_unmultiplied(0x14, 0x14, 0x18, fill_alpha),
                        Color32::from_white_alpha(border_alpha),
                    )
                };
                painter.rect_filled(card_rect, CornerRadius::same(9), bg_col);
                painter.rect_stroke(card_rect, CornerRadius::same(9), Stroke::new(1.0, border_col), StrokeKind::Inside);
            }

            // Context menu on the card ("Keep on the Picture") for pinning/unpinning sliders.
            let bg_resp = ui.interact(card_rect, Id::unique("mirume-layer-slider-stack-bg"), Sense::click());
            if bg_resp.hovered() || ui.rect_contains_pointer(card_rect) {
                ui.ctx().set_cursor_icon(CursorIcon::Default);
            }
            ctx_menu::context_menu(&bg_resp, f.palette, |ui| {
                ctx_menu::heading(ui, &f.tr.t("ctx-keep-on-picture"));
                ctx_menu::separator(ui);
                let defaults = LayerSlider::defaults(monochrome);
                for s in LayerSlider::ALL {
                    if monochrome && s.needs_color() {
                        continue;
                    }
                    let key = s.key();
                    let is_default = defaults.contains(&s);
                    let pinned = if is_default {
                        !st.layer_slider_pins_removed.iter().any(|k| k == key)
                    } else {
                        st.layer_slider_pins_added.iter().any(|k| k == key)
                    };
                    if ctx_menu::check(ui, s.title(), pinned).clicked() {
                        let pinned = !pinned;
                        if is_default {
                            if pinned {
                                st.layer_slider_pins_removed.retain(|k| k != key);
                            } else if !st.layer_slider_pins_removed.iter().any(|k| k == key) {
                                st.layer_slider_pins_removed.push(key.to_owned());
                            }
                        } else if pinned {
                            if !st.layer_slider_pins_added.iter().any(|k| k == key) {
                                st.layer_slider_pins_added.push(key.to_owned());
                            }
                        } else {
                            st.layer_slider_pins_added.retain(|k| k != key);
                        }
                    }
                }
            });

            let mut y = card_rect.min.y + PADDING;
            let row_x0 = card_rect.min.x + PADDING;
            let row_w = STACK_WIDTH - 2.0 * PADDING;
            let mut next_drag = current_drag;
            let alt_held = ui.ctx().input(|i| i.modifiers.alt);

            if let Some(layers) = recipe.mask_layers.as_mut()
                && let Some(layer) = layers.get_mut(layer_idx)
            {
                for slider in &rows {
                    let row_rect = Rect::from_min_size(Pos2::new(row_x0, y), Vec2::new(row_w, ROW_HEIGHT));
                    let row_alpha = if let Some(d) = current_drag {
                        if d.active_key == slider.key() { 1.0 } else { 0.12 }
                    } else {
                        1.0
                    };
                    let mut val = slider.screen_value(&layer.adjustments);
                    let (lo, hi) = slider.range();
                    let row_res = draw_canvas_slider_row(
                        ui,
                        row_rect,
                        slider.key(),
                        slider.title(),
                        &mut val,
                        lo,
                        hi,
                        0.0,
                        slider.decimals(),
                        row_alpha,
                        is_light,
                        alt_held,
                        &mut next_drag,
                    );
                    if row_res.changed {
                        slider.set_screen_value(&mut layer.adjustments, val);
                        result.changed = true;
                    }
                    result.committed |= row_res.committed;
                    y += ROW_HEIGHT + ROW_SPACING;
                }

                // Multi-value tool chips row (WB, Levels, Curve, Color Bal., Color Ed., +N).
                // Clicking any chip opens the Edit Inspector in Advanced mode on that tool's tab.
                if has_chips {
                    let chip_alpha: f32 = if is_dragging { 0.12 } else { 1.0 };
                    let mut cx = row_x0;
                    let cy = y + ROW_HEIGHT * 0.5;
                    let chip_font = FontId::new(9.5, FontFamily::Proportional);
                    for (ci, chip) in chips.iter().enumerate() {
                        let ink = if is_light {
                            Color32::from_black_alpha((220.0_f32 * chip_alpha).round() as u8)
                        } else {
                            Color32::from_white_alpha((220.0_f32 * chip_alpha).round() as u8)
                        };
                        let galley = ui.painter().layout_no_wrap(chip.clone(), chip_font.clone(), ink);
                        let cw = galley.size().x + 10.0;
                        if cx + cw > row_x0 + row_w + 1.0 {
                            break;
                        }
                        let crect = Rect::from_min_size(Pos2::new(cx, cy - 6.5), Vec2::new(cw, 13.0));
                        let cresp = ui.interact(
                            crect,
                            Id::unique(("mirume-layer-slider-chip", ci)),
                            Sense::click(),
                        );
                        if cresp.hovered() {
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        }
                        if cresp.clicked() {
                            st.inspector = true;
                            st.inspector_face = InspectorFace::Edit;
                            st.edit_mode = EditMode::Advanced;
                            st.advanced_tab = match chip.as_str() {
                                "Color Bal." | "Color Ed." => crate::state::AdvancedEditTab::Color,
                                _ => crate::state::AdvancedEditTab::Tone,
                            };
                        }
                        let pill_a = if cresp.hovered() { 64.0_f32 } else { 36.0_f32 } * chip_alpha;
                        let pill_bg = if is_light {
                            Color32::from_black_alpha(pill_a.round() as u8)
                        } else {
                            Color32::from_white_alpha(pill_a.round() as u8)
                        };
                        ui.painter().rect_filled(crect, CornerRadius::same(7), pill_bg);
                        ui.painter().galley(
                            Pos2::new(crect.min.x + 5.0, crect.center().y - galley.size().y * 0.5),
                            galley,
                            ink,
                        );
                        cx += cw + 3.0;
                    }
                    y += ROW_HEIGHT + ROW_SPACING;
                }

                // Hairline separator before Opacity.
                let sep_alpha: f32 = if is_dragging { 0.12 * 40.0 } else { 40.0 };
                let sep_y = y + SEPARATOR_H * 0.5 - ROW_SPACING * 0.5;
                let sep_col = if is_light {
                    Color32::from_black_alpha(sep_alpha.round() as u8)
                } else {
                    Color32::from_white_alpha(sep_alpha.round() as u8)
                };
                ui.painter().line_segment(
                    [Pos2::new(row_x0, sep_y), Pos2::new(row_x0 + row_w, sep_y)],
                    Stroke::new(1.0, sep_col),
                );
                y += SEPARATOR_H;

                // Opacity row (always last, neutral = 100).
                let op_rect = Rect::from_min_size(Pos2::new(row_x0, y), Vec2::new(row_w, ROW_HEIGHT));
                let op_alpha = if let Some(d) = current_drag {
                    if d.active_key == "__opacity" { 1.0 } else { 0.12 }
                } else {
                    1.0
                };
                let mut op = layer.opacity;
                let op_res = draw_canvas_slider_row(
                    ui,
                    op_rect,
                    "__opacity",
                    "Opacity",
                    &mut op,
                    0.0,
                    100.0,
                    100.0,
                    0,
                    op_alpha,
                    is_light,
                    alt_held,
                    &mut next_drag,
                );
                if op_res.changed {
                    layer.opacity = op.clamp(0.0, 100.0);
                    result.changed = true;
                }
                result.committed |= op_res.committed;
            }

            if let Some(d) = next_drag {
                ui.ctx().data_mut(|data| data.insert_temp(drag_state_id, d));
                result.dragging = true;
            } else {
                ui.ctx().data_mut(|data| data.remove_temp::<StackDragSession>(drag_state_id));
                result.dragging = false;
            }
        });

    let _ = area_resp;
    st.bare_photo_judging = result.dragging;
    result
}

struct RowInteractResult {
    changed: bool,
    committed: bool,
}

#[allow(clippy::too_many_arguments)]
fn draw_canvas_slider_row(
    ui: &mut Ui,
    rect: Rect,
    key: &'static str,
    title: &str,
    value: &mut f64,
    lo: f64,
    hi: f64,
    neutral: f64,
    decimals: usize,
    alpha: f32,
    is_light: bool,
    alt_held: bool,
    drag_session: &mut Option<StackDragSession>,
) -> RowInteractResult {
    let mut res = RowInteractResult { changed: false, committed: false };
    let resp = ui.interact(rect, Id::unique(("mirume-layer-slider-row", key)), Sense::click_and_drag());

    if resp.hovered() || resp.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
    }

    // Double-click resets cleanly to neutral as a single undo commit.
    if resp.double_clicked() {
        if (*value - neutral).abs() > 1e-6 {
            *value = neutral;
            res.changed = true;
            res.committed = true;
        }
        *drag_session = None;
    } else if resp.drag_started() {
        let start_x = ui
            .ctx()
            .input(|i| i.pointer.press_origin())
            .or_else(|| resp.interact_pointer_pos())
            .map_or(rect.center().x, |p| p.x);
        *drag_session = Some(StackDragSession {
            active_key: key,
            start_val: *value,
            start_x,
            was_alt: alt_held,
        });
    } else if resp.dragged()
        && let Some(mut sess) = *drag_session
        && sess.active_key == key
        && let Some(pos) = resp.interact_pointer_pos()
    {
        // Re-anchor BEFORE computing delta whenever Option toggles mid-drag (zero jump).
        if alt_held != sess.was_alt {
            sess.start_val = *value;
            sess.start_x = pos.x;
            sess.was_alt = alt_held;
            *drag_session = Some(sess);
        }
        let span = (hi - lo).max(1e-6);
        let dx = f64::from(pos.x - sess.start_x);
        let scale = if alt_held { 0.1 } else { 1.0 };
        let next = (sess.start_val + (dx / f64::from(DRAG_TRAVEL_PT)) * span * scale).clamp(lo, hi);
        let rounded = if decimals == 0 { next.round() } else { (next * 100.0).round() / 100.0 };
        if (rounded - *value).abs() > 1e-6 {
            *value = rounded;
            res.changed = true;
        }
    }

    if resp.drag_stopped() && drag_session.is_some_and(|s| s.active_key == key) {
        *drag_session = None;
        res.committed = true;
    }

    // Paint compact Swift CanvasSliderRow: [Label 66pt] [gap 5pt] [Track] [gap 5pt] [Value 30pt]
    let painter = ui.painter();
    let ink = |a: f32| -> Color32 {
        let u = (a * alpha).round() as u8;
        if is_light { Color32::from_black_alpha(u) } else { Color32::from_white_alpha(u) }
    };
    if resp.hovered() && !resp.dragged() {
        painter.rect_filled(rect.expand2(Vec2::new(3.0, 1.0)), CornerRadius::same(4), ink(16.0));
    }
    let mid_y = rect.center().y;

    let label_x = rect.min.x + LABEL_WIDTH;
    painter.text(
        Pos2::new(label_x, mid_y),
        Align2::RIGHT_CENTER,
        title,
        FontId::new(10.0, FontFamily::Proportional),
        ink(232.0),
    );

    let track_x0 = label_x + ROW_GAP;
    let track_x1 = (rect.max.x - VALUE_WIDTH - ROW_GAP).max(track_x0 + 16.0);
    let track_w = track_x1 - track_x0;
    let track_rect = Rect::from_min_max(Pos2::new(track_x0, mid_y - 1.5), Pos2::new(track_x1, mid_y + 1.5));
    painter.rect_filled(track_rect, CornerRadius::same(2), ink(56.0));

    let span = (hi - lo).max(1e-6);
    let frac = ((*value - lo) / span).clamp(0.0, 1.0) as f32;
    let neutral_frac = ((neutral - lo) / span).clamp(0.0, 1.0) as f32;
    let fill_x0 = track_x0 + frac.min(neutral_frac) * track_w;
    let fill_x1 = track_x0 + frac.max(neutral_frac) * track_w;
    if fill_x1 - fill_x0 > 0.5 {
        painter.rect_filled(
            Rect::from_min_max(Pos2::new(fill_x0, mid_y - 1.5), Pos2::new(fill_x1, mid_y + 1.5)),
            CornerRadius::same(2),
            ink(178.0),
        );
    }

    let thumb_x = track_x0 + frac * track_w;
    painter.circle_filled(
        Pos2::new(thumb_x, mid_y + 0.5),
        4.5,
        Color32::from_black_alpha((102.0 * alpha).round() as u8),
    );
    painter.circle_filled(
        Pos2::new(thumb_x, mid_y),
        4.0,
        if is_light {
            Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, (242.0 * alpha).round() as u8)
        } else {
            Color32::from_white_alpha((232.0 * alpha).round() as u8)
        },
    );

    let is_neutral = (*value - neutral).abs() < 1e-6;
    let formatted = if decimals == 0 {
        format!("{:.0}", if value.abs() < 0.5 { 0.0 } else { *value })
    } else {
        format!("{:.2}", if value.abs() < 0.005 { 0.0 } else { *value })
    };
    painter.text(
        Pos2::new(rect.max.x, mid_y),
        Align2::RIGHT_CENTER,
        formatted,
        FontId::new(10.0, FontFamily::Monospace),
        ink(if is_neutral { 138.0 } else { 232.0 }),
    );

    res
}

/// Helper for tests / inspector to check if a mask layer has any visible non-empty geometry.
pub fn has_layer_sliders(layer: &MaskLayer) -> bool {
    !layer.mask.components.is_empty() || layer.retouch.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slider_rows_monochrome_defaults_sticky_cap_and_highlights_negation() {
        let mut adj = EditRecipe::default();
        // Color defaults: Exposure, Contrast, Highlights, Shadows, Saturation
        let mut sticky = Vec::new();
        let (rows, ov) = select_slider_rows(&adj, false, &[], &[], &mut sticky);
        assert_eq!(ov, 0);
        assert_eq!(
            rows,
            vec![
                LayerSlider::Exposure,
                LayerSlider::Contrast,
                LayerSlider::Highlights,
                LayerSlider::Shadows,
                LayerSlider::Saturation,
            ]
        );

        // Monochrome defaults swap Saturation for Structure and exclude color-only sliders.
        let (mono_rows, _) = select_slider_rows(&adj, true, &["saturation".to_owned()], &[], &mut sticky);
        assert!(mono_rows.contains(&LayerSlider::Structure));
        assert!(!mono_rows.contains(&LayerSlider::Saturation));

        // Highlights is negated on screen (Swift `isNegatedOnScreen`).
        LayerSlider::Highlights.set_screen_value(&mut adj, -40.0);
        assert!((adj.high_dynamic_range.unwrap().highlights - 40.0).abs() < 1e-6);
        assert!((LayerSlider::Highlights.screen_value(&adj) - (-40.0)).abs() < 1e-6);

        // Extra non-zero sliders appear and stay sticky even when dragged back to 0.
        LayerSlider::Clarity.set_screen_value(&mut adj, 25.0);
        let (rows2, _) = select_slider_rows(&adj, false, &[], &[], &mut sticky);
        assert!(rows2.contains(&LayerSlider::Clarity));
        LayerSlider::Clarity.set_screen_value(&mut adj, 0.0);
        let (rows3, _) = select_slider_rows(&adj, false, &[], &[], &mut sticky);
        assert!(rows3.contains(&LayerSlider::Clarity), "sticky extra row must stay visible until layer switch");
    }

    #[test]
    fn placement_prefers_right_then_left_then_above_then_below_then_docked() {
        let bounds = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 800.0));
        let size = Vec2::new(196.0, 140.0);

        // Selection in middle -> placed to the right with 16 pt gap.
        let mid_sel = Rect::from_min_size(Pos2::new(300.0, 300.0), Vec2::new(120.0, 120.0));
        let r_right = place_slider_stack(bounds, Some(mid_sel), size);
        assert!((r_right.min.x - (mid_sel.max.x + 16.0)).abs() < 0.5);

        // Selection near right edge -> placed to the left.
        let right_sel = Rect::from_min_size(Pos2::new(820.0, 300.0), Vec2::new(160.0, 120.0));
        let r_left = place_slider_stack(bounds, Some(right_sel), size);
        assert!((r_left.max.x - (right_sel.min.x - 16.0)).abs() < 0.5);

        // Full-frame / AI mask (None selection) -> docked upper-right respecting 56 pt top clearance.
        let r_dock = place_slider_stack(bounds, None, size);
        assert!((r_dock.max.x - (1000.0 - 12.0)).abs() < 0.5);
        assert!((r_dock.min.y - 56.0).abs() < 0.5);
    }
}
