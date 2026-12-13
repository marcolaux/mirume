//! Local adjustment layers, composable masks (SE-0295 `MaskShape`), retouch,
//! skin smoothing, and transitional M4 compatibility layer types.
//!
//! Matches Swift `MirumeCore/EditRecipe+Layers.swift` byte-for-byte on the JSON
//! wire while preserving M4's `Layer` / `Mask` / `LayerAdjustments` Rust types
//! so `crates/ui` and `crates/session` compile unchanged.

use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::{Clarity, EditRecipe, Exposure, WhiteBalance, new_swift_uuid};

fn default_true() -> bool {
    true
}

fn default_one() -> f64 {
    1.0
}

fn default_fifty() -> f64 {
    50.0
}

fn default_hundred() -> f64 {
    100.0
}

fn default_thirty() -> f64 {
    30.0
}

fn default_twenty() -> f64 {
    20.0
}

fn default_softness() -> f64 {
    0.1
}

fn default_feather_f32() -> f32 {
    0.5
}

fn default_luma_feather_f32() -> f32 {
    0.15
}

// ---- Normalized geometry point ---------------------------------------------------

/// A point in normalised picture coordinates (`0..=1`, origin top-left).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct NormalizedPoint {
    pub x: f64,
    pub y: f64,
}

impl NormalizedPoint {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

// ---- Retouch & Smoothing ---------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RetouchMode {
    Heal,
    Clone,
}

/// Heal or clone source offset in normalised mask space.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Retouch {
    pub mode: RetouchMode,
    pub offset: NormalizedPoint,
}

/// Skin smoothing (frequency separation), meaningful inside a layer.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Smoothing {
    /// `0..=100`.
    #[serde(default)]
    pub amount: f64,
    /// `0..=100` (default `50`).
    #[serde(default = "default_fifty")]
    pub texture: f64,
}

impl Default for Smoothing {
    fn default() -> Self {
        Self { amount: 0.0, texture: 50.0 }
    }
}

impl Smoothing {
    pub fn is_default(&self) -> bool {
        self.amount.abs() < 1e-9 && (self.texture - 50.0).abs() < 1e-9
    }

    pub fn is_identity(&self) -> bool {
        self.amount.abs() < 1e-9
    }
}

// ---- Brush strokes ---------------------------------------------------------------

/// Pen-pressure mapping floors matching Swift `EditRecipe.BrushPressure`.
pub struct BrushPressure;

impl BrushPressure {
    pub const SIZE_FLOOR: f64 = 0.2;
    pub const FLOW_FLOOR: f64 = 0.05;

    pub fn size(pressure: f64) -> f64 {
        Self::SIZE_FLOOR + (1.0 - Self::SIZE_FLOOR) * pressure.clamp(0.0, 1.0)
    }

    pub fn flow(pressure: f64) -> f64 {
        Self::FLOW_FLOOR + (1.0 - Self::FLOW_FLOOR) * pressure.clamp(0.0, 1.0)
    }
}

/// One brush stroke. Serializes `pressures`, `pressureSizes`, and `pressureFlows`
/// ONLY when `pressures.is_some()` (matching Swift `BrushStrokes.Stroke.encode`).
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrushStroke {
    #[serde(default)]
    pub points: Vec<NormalizedPoint>,
    pub radius: f64,
    #[serde(default = "default_fifty")]
    pub hardness: f64,
    #[serde(default = "default_hundred")]
    pub flow: f64,
    #[serde(default)]
    pub is_eraser: bool,
    #[serde(default)]
    pub pressures: Option<Vec<f64>>,
    #[serde(default = "default_true")]
    pub pressure_sizes: bool,
    #[serde(default = "default_true")]
    pub pressure_flows: bool,
}

impl BrushStroke {
    pub fn new(points: Vec<NormalizedPoint>, radius: f64) -> Self {
        Self {
            points,
            radius,
            hardness: 50.0,
            flow: 100.0,
            is_eraser: false,
            pressures: None,
            pressure_sizes: true,
            pressure_flows: true,
        }
    }

    pub fn pressure_at(&self, index: usize) -> f64 {
        self.pressures
            .as_ref()
            .and_then(|ps| ps.get(index))
            .copied()
            .map_or(1.0, |p| p.clamp(0.0, 1.0))
    }

    pub fn radius_at(&self, index: usize) -> f64 {
        if self.pressure_sizes {
            self.radius * BrushPressure::size(self.pressure_at(index))
        } else {
            self.radius
        }
    }

    pub fn flow_at(&self, index: usize) -> f64 {
        if self.pressure_flows {
            self.flow * BrushPressure::flow(self.pressure_at(index))
        } else {
            self.flow
        }
    }
}

impl Serialize for BrushStroke {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let len = if self.pressures.is_some() { 8 } else { 5 };
        let mut s = serializer.serialize_struct("BrushStroke", len)?;
        s.serialize_field("points", &self.points)?;
        s.serialize_field("radius", &self.radius)?;
        s.serialize_field("hardness", &self.hardness)?;
        s.serialize_field("flow", &self.flow)?;
        s.serialize_field("isEraser", &self.is_eraser)?;
        if let Some(ref pressures) = self.pressures {
            s.serialize_field("pressures", pressures)?;
            s.serialize_field("pressureSizes", &self.pressure_sizes)?;
            s.serialize_field("pressureFlows", &self.pressure_flows)?;
        }
        s.end()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrushStrokes {
    #[serde(default)]
    pub strokes: Vec<BrushStroke>,
}

// ---- Mask shape payloads ---------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinearGradient {
    pub start: NormalizedPoint,
    pub end: NormalizedPoint,
    #[serde(default)]
    pub tone: f64,
    #[serde(default)]
    pub color: f64,
}

impl LinearGradient {
    pub fn is_selective(&self) -> bool {
        self.tone > 0.0 || self.color > 0.0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RadialFalloff {
    #[default]
    Plain,
    Bell,
}

fn de_radial_falloff<'de, D: Deserializer<'de>>(deserializer: D) -> Result<RadialFalloff, D::Error> {
    let raw = Option::<String>::deserialize(deserializer)?;
    Ok(match raw.as_deref() {
        Some("plain") => RadialFalloff::Plain,
        Some("bell") => RadialFalloff::Bell,
        _ => RadialFalloff::Plain,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RadialGradient {
    pub center: NormalizedPoint,
    pub radius_x: f64,
    pub radius_y: f64,
    #[serde(default)]
    pub angle: f64,
    #[serde(default = "default_fifty")]
    pub feather: f64,
    #[serde(default, deserialize_with = "de_radial_falloff")]
    pub falloff: RadialFalloff,
    #[serde(default)]
    pub tone: f64,
    #[serde(default)]
    pub color: f64,
}

impl RadialGradient {
    pub fn is_selective(&self) -> bool {
        self.tone > 0.0 || self.color > 0.0
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiSelection {
    #[serde(default)]
    pub include: Vec<NormalizedPoint>,
    #[serde(default)]
    pub exclude: Vec<NormalizedPoint>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ColorRange {
    pub hue: f64,
    #[serde(default = "default_thirty")]
    pub width: f64,
    #[serde(default = "default_twenty")]
    pub smoothness: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LuminanceRange {
    #[serde(default)]
    pub low: f64,
    #[serde(default = "default_one")]
    pub high: f64,
    #[serde(default = "default_softness")]
    pub softness: f64,
}

impl Default for LuminanceRange {
    fn default() -> Self {
        Self { low: 0.0, high: 1.0, softness: 0.1 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FacePart {
    Skin,
    Eyes,
    Irises,
    Teeth,
    Lips,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FaceRegion {
    pub part: FacePart,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub face: Option<i32>,
}

// ---- SE-0295 MaskShape wire format -----------------------------------------------

/// Swift `EditRecipe.MaskShape`, using Swift SE-0295 JSON wire encoding:
/// - Unit cases: `{"full":{}}`, `{"subject":{}}`, `{"people":{}}`
/// - Payload cases: `{"linear":{"_0":{...}}}`, `{"radial":{"_0":{...}}}`, etc.
#[derive(Clone, Debug, PartialEq)]
pub enum MaskShape {
    Full,
    Brush(BrushStrokes),
    Linear(LinearGradient),
    Radial(RadialGradient),
    Subject,
    People,
    Select(AiSelection),
    ColorRange(ColorRange),
    LuminanceRange(LuminanceRange),
    Face(FaceRegion),
}

impl MaskShape {
    pub fn reads_picture(&self) -> bool {
        match self {
            Self::ColorRange(_) | Self::LuminanceRange(_) => true,
            Self::Radial(g) => g.is_selective(),
            Self::Linear(g) => g.is_selective(),
            Self::Full | Self::Brush(_) | Self::Subject | Self::People | Self::Select(_) | Self::Face(_) => false,
        }
    }

    pub fn is_control_point(&self) -> bool {
        matches!(self, Self::Radial(g) if g.falloff == RadialFalloff::Bell)
    }
}

#[derive(Serialize, Deserialize)]
struct EmptyObj {}

#[derive(Serialize, Deserialize)]
struct Wrapped0<T> {
    #[serde(rename = "_0")]
    v: T,
}

impl Serialize for MaskShape {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut s = serializer.serialize_struct("MaskShape", 1)?;
        match self {
            Self::Full => s.serialize_field("full", &EmptyObj {})?,
            Self::Brush(v) => s.serialize_field("brush", &Wrapped0 { v })?,
            Self::Linear(v) => s.serialize_field("linear", &Wrapped0 { v })?,
            Self::Radial(v) => s.serialize_field("radial", &Wrapped0 { v })?,
            Self::Subject => s.serialize_field("subject", &EmptyObj {})?,
            Self::People => s.serialize_field("people", &EmptyObj {})?,
            Self::Select(v) => s.serialize_field("select", &Wrapped0 { v })?,
            Self::ColorRange(v) => s.serialize_field("colorRange", &Wrapped0 { v })?,
            Self::LuminanceRange(v) => s.serialize_field("luminanceRange", &Wrapped0 { v })?,
            Self::Face(v) => s.serialize_field("face", &Wrapped0 { v })?,
        }
        s.end()
    }
}

impl<'de> Deserialize<'de> for MaskShape {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let map = serde_json::Map::<String, serde_json::Value>::deserialize(deserializer)?;
        let (key, val) = map
            .into_iter()
            .next()
            .ok_or_else(|| serde::de::Error::custom("empty MaskShape object"))?;

        fn unwrap_payload<T: for<'a> Deserialize<'a>, E: serde::de::Error>(val: serde_json::Value) -> Result<T, E> {
            // Support both Swift SE-0295 `{"_0": {...}}` and direct payload `{...}`.
            if let Some(inner) = val.as_object().and_then(|o| o.get("_0")).cloned() {
                serde_json::from_value(inner).map_err(E::custom)
            } else {
                serde_json::from_value(val).map_err(E::custom)
            }
        }

        match key.as_str() {
            "full" => Ok(Self::Full),
            "subject" => Ok(Self::Subject),
            "people" => Ok(Self::People),
            "brush" => Ok(Self::Brush(unwrap_payload(val)?)),
            "linear" => Ok(Self::Linear(unwrap_payload(val)?)),
            "radial" => Ok(Self::Radial(unwrap_payload(val)?)),
            "select" => Ok(Self::Select(unwrap_payload(val)?)),
            "colorRange" => Ok(Self::ColorRange(unwrap_payload(val)?)),
            "luminanceRange" => Ok(Self::LuminanceRange(unwrap_payload(val)?)),
            "face" => Ok(Self::Face(unwrap_payload(val)?)),
            other => Err(serde::de::Error::custom(format!("unknown MaskShape variant `{other}`"))),
        }
    }
}

// ---- MaskComponent, SwiftMask, MaskLayer -----------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MaskComponentMode {
    #[default]
    Add,
    Subtract,
    Intersect,
}

fn de_mask_component_mode<'de, D: Deserializer<'de>>(deserializer: D) -> Result<MaskComponentMode, D::Error> {
    let raw = Option::<String>::deserialize(deserializer)?;
    Ok(match raw.as_deref() {
        Some("add") => MaskComponentMode::Add,
        Some("subtract") => MaskComponentMode::Subtract,
        Some("intersect") => MaskComponentMode::Intersect,
        _ => MaskComponentMode::Add,
    })
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MaskComponent {
    #[serde(default = "new_swift_uuid")]
    pub id: String,
    #[serde(default, deserialize_with = "de_mask_component_mode")]
    pub mode: MaskComponentMode,
    #[serde(default)]
    pub is_inverted: bool,
    pub shape: MaskShape,
    #[serde(default)]
    pub feather: f64,
}

impl MaskComponent {
    pub fn new(shape: MaskShape) -> Self {
        Self {
            id: new_swift_uuid(),
            mode: MaskComponentMode::Add,
            is_inverted: false,
            shape,
            feather: 0.0,
        }
    }
}

/// Composable Swift mask (`components` + overall `feather`).
///
/// Unknown component shapes written by future versions are dropped leniently
/// rather than failing the whole recipe (matching `EditRecipe+Layers.swift:430-441`).
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SwiftMask {
    pub components: Vec<MaskComponent>,
    pub feather: f64,
}

impl<'de> Deserialize<'de> for SwiftMask {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct RawMask {
            #[serde(default)]
            components: Vec<serde_json::Value>,
            #[serde(default)]
            feather: f64,
        }
        let raw = RawMask::deserialize(deserializer)?;
        let components = raw
            .components
            .into_iter()
            .filter_map(|v| serde_json::from_value::<MaskComponent>(v).ok())
            .collect();
        Ok(Self { components, feather: raw.feather })
    }
}

fn de_opt_retouch<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Retouch>, D::Error> {
    let val = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(val.and_then(|v| serde_json::from_value::<Retouch>(v).ok()))
}

/// Complete Swift `EditRecipe.Layer`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MaskLayer {
    #[serde(default = "new_swift_uuid")]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_true")]
    pub is_enabled: bool,
    /// `0..=100` (default `100`).
    #[serde(default = "default_hundred")]
    pub opacity: f64,
    #[serde(default)]
    pub mask: SwiftMask,
    #[serde(default)]
    pub adjustments: Box<EditRecipe>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_opt_retouch")]
    pub retouch: Option<Retouch>,
}

impl MaskLayer {
    pub fn new(name: impl Into<String>, mask: SwiftMask, adjustments: EditRecipe) -> Self {
        Self {
            id: new_swift_uuid(),
            name: name.into(),
            is_enabled: true,
            opacity: 100.0,
            mask,
            adjustments: Box::new(adjustments),
            retouch: None,
        }
    }

    /// Whether the layer can visually change the picture (matches Swift `Layer.isEffective`).
    pub fn is_effective(&self) -> bool {
        self.is_enabled
            && self.opacity > 0.0
            && !self.mask.components.is_empty()
            && (self.retouch.is_some() || !self.adjustments.layer_adjustments().is_identity())
    }
}

// ---- Transitional M4 Layer / Mask / LayerAdjustments (UI & Session compat) -------

/// Transitional M4 geometric/tonal mask (kept exact for `crates/ui` and `crates/session`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Mask {
    /// Smooth transition from `start` (mask = 1) to `end` (mask = 0).
    LinearGradient {
        start: [f32; 2],
        end: [f32; 2],
        #[serde(default)]
        invert: bool,
    },
    /// Elliptical radial mask centred at `center` with half-axes `radius` and `feather` (`0..=1`).
    RadialGradient {
        center: [f32; 2],
        radius: [f32; 2],
        #[serde(default = "default_feather_f32")]
        feather: f32,
        #[serde(default)]
        invert: bool,
    },
    /// Smooth luminance range mask in display-like `[0, 1]` luminance.
    LuminanceRange {
        low: f32,
        high: f32,
        #[serde(default = "default_luma_feather_f32")]
        feather: f32,
        #[serde(default)]
        invert: bool,
    },
}

/// Transitional M4 per-layer local adjustments (kept exact for `crates/ui` and `crates/session`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayerAdjustments {
    /// Exposure stops (`-4..=4`).
    #[serde(default)]
    pub exposure: f64,
    /// Contrast (`-100..=100`).
    #[serde(default)]
    pub contrast: f64,
    /// Saturation (`-100..=100`).
    #[serde(default)]
    pub saturation: f64,
    /// Guided clarity (`-100..=100`).
    #[serde(default)]
    pub clarity: f64,
    /// Warmth shift (`-100..=100`).
    #[serde(default)]
    pub warmth: f64,
    /// Tint shift (`-100..=100`).
    #[serde(default)]
    pub tint: f64,
}

impl LayerAdjustments {
    pub fn is_identity(&self) -> bool {
        self.exposure.abs() < 1e-5
            && self.contrast.abs() < 1e-5
            && self.saturation.abs() < 1e-5
            && self.clarity.abs() < 1e-5
            && self.warmth.abs() < 1e-5
            && self.tint.abs() < 1e-5
    }
}

/// Transitional M4 masked local adjustment layer (kept exact for `crates/ui` and `crates/session`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Layer {
    pub id: String,
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_one")]
    pub opacity: f64,
    pub mask: Mask,
    #[serde(default)]
    pub adjustments: LayerAdjustments,
}

impl Layer {
    pub fn is_identity(&self) -> bool {
        !self.enabled || self.opacity.abs() < 1e-5 || self.adjustments.is_identity()
    }

    /// Converts an M4 `Layer` into the canonical Swift [`MaskLayer`] representation.
    pub fn to_mask_layer(&self) -> MaskLayer {
        let (shape, is_inverted) = match self.mask {
            Mask::LinearGradient { start, end, invert } => (
                MaskShape::Linear(LinearGradient {
                    start: NormalizedPoint::new(f64::from(start[0]), f64::from(start[1])),
                    end: NormalizedPoint::new(f64::from(end[0]), f64::from(end[1])),
                    tone: 0.0,
                    color: 0.0,
                }),
                invert,
            ),
            Mask::RadialGradient { center, radius, feather, invert } => (
                MaskShape::Radial(RadialGradient {
                    center: NormalizedPoint::new(f64::from(center[0]), f64::from(center[1])),
                    radius_x: f64::from(radius[0]),
                    radius_y: f64::from(radius[1]),
                    angle: 0.0,
                    feather: (f64::from(feather) * 100.0).clamp(0.0, 100.0),
                    falloff: RadialFalloff::Plain,
                    tone: 0.0,
                    color: 0.0,
                }),
                invert,
            ),
            Mask::LuminanceRange { low, high, feather, invert } => (
                MaskShape::LuminanceRange(LuminanceRange {
                    low: f64::from(low),
                    high: f64::from(high),
                    softness: f64::from(feather),
                }),
                invert,
            ),
        };

        let mut comp = MaskComponent::new(shape);
        comp.is_inverted = is_inverted;

        let mut adj = EditRecipe::default();
        let a = self.adjustments;
        if a.exposure.abs() > 1e-9 || a.contrast.abs() > 1e-9 || a.saturation.abs() > 1e-9 {
            adj.exposure = Some(Exposure {
                exposure: a.exposure,
                contrast: a.contrast,
                brightness: 0.0,
                saturation: a.saturation,
            });
        }
        if a.clarity.abs() > 1e-9 {
            adj.clarity = Some(Clarity { amount: a.clarity, ..Default::default() });
        }
        if a.warmth.abs() > 1e-9 || a.tint.abs() > 1e-9 {
            adj.white_balance = Some(WhiteBalance {
                temperature: (a.warmth.abs() > 1e-9).then_some(6500.0 + a.warmth * 30.0),
                tint: (a.tint.abs() > 1e-9).then_some(a.tint),
            });
        }

        MaskLayer {
            id: self.id.clone(),
            name: self.name.clone(),
            is_enabled: self.enabled,
            opacity: (self.opacity * 100.0).clamp(0.0, 100.0),
            mask: SwiftMask { components: vec![comp], feather: 0.0 },
            adjustments: Box::new(adj.layer_adjustments()),
            retouch: None,
        }
    }
}

/// Detects whether a raw JSON layer object uses legacy M4 encoding.
pub(crate) fn is_legacy_m4_layer_json(v: &serde_json::Value) -> bool {
    let Some(obj) = v.as_object() else { return false };
    if obj.get("mask").and_then(|m| m.get("kind")).is_some() {
        return true;
    }
    if obj.contains_key("enabled") && !obj.contains_key("isEnabled") {
        return true;
    }
    if let Some(adj) = obj.get("adjustments").and_then(|a| a.as_object())
        && (adj.get("exposure").is_some_and(serde_json::Value::is_number)
            || adj.get("warmth").is_some_and(serde_json::Value::is_number))
    {
        return true;
    }
    false
}
