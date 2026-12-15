//! Versioned non-destructive edit recipes and undo/redo history.
//!
//! - **100% Swift-compatible schema:** all 28 Swift `EditRecipe` tool groups
//!   plus `lookMatchProvenance`, tolerant decoding of missing/unknown fields
//!   and enums, legacy single-`lut` and M4 recipe upgrades, and SE-0295
//!   `MaskShape` wire encoding.
//! - **Versioned processing (Design Rule 6):** every edit records its
//!   [`ProcessVersion`] (`V1` is omitted on the wire so empty recipes serialize
//!   to `{"schema":1}` byte-for-byte identically to Swift).
//! - **Canonical encoding:** recursively sorted keys, exact integer-valued
//!   floats formatted without `.0`, single-precision `f32` shortest formatting,
//!   Swift 2-digit scientific exponents (`1e-05`), `/` escaped as `\/`, and
//!   SHA-256 hex digest (`content_hash`, excluding `lookMatchProvenance`),
//!   matching Swift `EditRecipe.contentHash` byte-for-byte.

pub mod color;
pub mod detail;
pub mod layers;
pub mod lut;
pub mod monochrome;
pub mod tools;

use std::collections::BTreeMap;
use std::io::Write as _;

use serde::ser::{
    SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant, SerializeTuple, SerializeTupleStruct,
    SerializeTupleVariant,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};

pub use color::{
    BlackAndWhite, ColorAdjustment, ColorBalance, ColorBalanceZone, ColorBand, ColorEditor, ColorEditorRange,
    ColorFilter, SkinTone,
};
pub use detail::{
    BurnEdge, BurnEdges, Clarity, ClarityMethod, ClarityMode, Dehaze, Grain, GrainFull, GrainKind, GrainStyle,
    Keystone, LensCorrection, Moire, NoiseReduction, PurpleFringe, Sharpening, Vignette, VignetteFull,
    VignetteGeometry,
};
pub use layers::{
    AiSelection, BrushPressure, BrushStroke, BrushStrokes, ColorRange, FacePart, FaceRegion, Layer,
    LayerAdjustments, LinearGradient, LuminanceRange, Mask, MaskComponent, MaskComponentMode, MaskLayer, MaskShape,
    NormalizedPoint, RadialFalloff, RadialGradient, Retouch, RetouchMode, Smoothing, SwiftMask,
};
pub use lut::{LookMatch, LookMatchProvenance, Lut, LutDomain, LutEntry};
pub use monochrome::{AdaptiveTone, BwFilmStock, Monochrome, MonochromeStyle, TonalityProtection, Toning, ToningPreset};
pub use tools::Tool;

/// Mints an uppercase hyphenated UUID matching Swift's `UUID().uuidString`.
pub fn new_swift_uuid() -> String {
    uuid::Uuid::new_v4().as_hyphenated().to_string().to_ascii_uppercase()
}

fn default_one() -> f64 {
    1.0
}

fn default_true() -> bool {
    true
}

// ---- ProcessVersion --------------------------------------------------------------

/// Frozen processing engine version. Every saved recipe records which version
/// rendered it so old edits keep their exact look.
///
/// Deserializes leniently (Design Rule 6): unknown future versions (e.g. `"v2"`,
/// `"v99"`) fall back to [`ProcessVersion::CURRENT`] rather than failing to load,
/// while [`EditRecipe::unknown_process_version`] preserves the raw version string.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[repr(u32)]
pub enum ProcessVersion {
    #[default]
    #[serde(rename = "v1")]
    V1 = 1,
}

impl<'de> Deserialize<'de> for ProcessVersion {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let val = serde_json::Value::deserialize(deserializer)?;
        Ok(match val.as_str() {
            Some("v1" | "V1") => Self::V1,
            _ => Self::CURRENT,
        })
    }
}

impl ProcessVersion {
    pub const CURRENT: Self = Self::V1;

    pub fn as_u32(self) -> u32 {
        self as u32
    }

    pub fn is_v1(&self) -> bool {
        *self == Self::V1
    }
}

// ---- Core tool groups (EditRecipe.swift) -----------------------------------------

/// Swift `EditRecipe.BaseCharacteristics.ToneCurve`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BaseToneCurve {
    #[default]
    Auto,
    Linear,
}

fn de_base_tone_curve<'de, D: Deserializer<'de>>(deserializer: D) -> Result<BaseToneCurve, D::Error> {
    let raw = Option::<String>::deserialize(deserializer)?;
    Ok(match raw.as_deref() {
        Some("auto") => BaseToneCurve::Auto,
        Some("linear") => BaseToneCurve::Linear,
        _ => BaseToneCurve::Auto,
    })
}

/// Swift `EditRecipe.BaseCharacteristics.LogInterpretation`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LogInterpretation {
    #[default]
    Automatic,
    Corrected,
    AsRecorded,
}

fn de_log_interpretation<'de, D: Deserializer<'de>>(deserializer: D) -> Result<LogInterpretation, D::Error> {
    let raw = Option::<String>::deserialize(deserializer)?;
    Ok(match raw.as_deref() {
        Some("automatic") => LogInterpretation::Automatic,
        Some("corrected") => LogInterpretation::Corrected,
        Some("asRecorded") => LogInterpretation::AsRecorded,
        _ => LogInterpretation::Automatic,
    })
}

/// RAW decoder / log clip base characteristics (`EditRecipe.BaseCharacteristics`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BaseCharacteristics {
    #[serde(default, deserialize_with = "de_base_tone_curve")]
    pub tone_curve: BaseToneCurve,
    #[serde(default = "default_true")]
    pub highlight_recovery: bool,
    #[serde(default = "default_true")]
    pub vendor_lens_correction: bool,
    #[serde(default, deserialize_with = "de_log_interpretation")]
    pub log_interpretation: LogInterpretation,
    #[serde(default)]
    pub high_dynamic_range: bool,
}

impl Default for BaseCharacteristics {
    fn default() -> Self {
        Self {
            tone_curve: BaseToneCurve::Auto,
            highlight_recovery: true,
            vendor_lens_correction: true,
            log_interpretation: LogInterpretation::Automatic,
            high_dynamic_range: false,
        }
    }
}

impl BaseCharacteristics {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// White balance in Kelvin (`2000..=50000`) and green–magenta tint (`-150..=150`).
///
/// `None` means "as shot" — `Some(6500.0)` is an explicit Kelvin choice and is
/// NEVER stripped by [`EditRecipe::normalized`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WhiteBalance {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tint: Option<f64>,
}

impl WhiteBalance {
    pub const NEUTRAL_TEMP: f64 = 6500.0;
    pub const TEMP_MIN: f64 = 2000.0;
    pub const TEMP_MAX: f64 = 50000.0;
    pub const TINT_MIN: f64 = -150.0;
    pub const TINT_MAX: f64 = 150.0;

    /// True ONLY when both `temperature` and `tint` are `None` ("as shot").
    pub fn is_identity(&self) -> bool {
        self.temperature.is_none() && self.tint.is_none()
    }
}

/// Global exposure, contrast, brightness, and saturation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Exposure {
    /// Stops, `-4..=4`.
    #[serde(default)]
    pub exposure: f64,
    /// `-100..=100`.
    #[serde(default)]
    pub contrast: f64,
    /// `-100..=100`.
    #[serde(default)]
    pub brightness: f64,
    /// `-100..=100`.
    #[serde(default)]
    pub saturation: f64,
}

impl Exposure {
    pub fn is_identity(&self) -> bool {
        self.exposure.abs() < 1e-9
            && self.contrast.abs() < 1e-9
            && self.brightness.abs() < 1e-9
            && self.saturation.abs() < 1e-9
    }
}

/// Base-relative HDR tone recovery: `-100..=100` each.
/// Positive `highlights` recovers/darkens highlights; positive `shadows` lifts shadows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HighDynamicRange {
    #[serde(default)]
    pub highlights: f64,
    #[serde(default)]
    pub shadows: f64,
    #[serde(default)]
    pub whites: f64,
    #[serde(default)]
    pub blacks: f64,
}

impl HighDynamicRange {
    pub fn is_identity(&self) -> bool {
        self.highlights.abs() < 1e-9
            && self.shadows.abs() < 1e-9
            && self.whites.abs() < 1e-9
            && self.blacks.abs() < 1e-9
    }
}

// ---- Multi-channel Levels --------------------------------------------------------

/// One channel of [`Levels`] (`rgb`, `red`, `green`, or `blue`), on display-referred `0..=1`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LevelsChannel {
    #[serde(default)]
    pub input_black: f64,
    #[serde(default = "default_one")]
    pub input_white: f64,
    #[serde(default = "default_one")]
    pub midtone: f64,
    #[serde(default)]
    pub output_black: f64,
    #[serde(default = "default_one")]
    pub output_white: f64,
}

impl Default for LevelsChannel {
    fn default() -> Self {
        Self { input_black: 0.0, input_white: 1.0, midtone: 1.0, output_black: 0.0, output_white: 1.0 }
    }
}

impl LevelsChannel {
    pub fn is_identity(&self) -> bool {
        self.input_black.abs() < 1e-9
            && (self.input_white - 1.0).abs() < 1e-9
            && (self.midtone - 1.0).abs() < 1e-9
            && self.output_black.abs() < 1e-9
            && (self.output_white - 1.0).abs() < 1e-9
    }
}

/// Four-channel Levels (`rgb`, `red`, `green`, `blue`), matching Swift `EditRecipe.Levels`.
///
/// Keeps transitional flat `input_black` / `input_white` / `midtone` / `output_black` /
/// `output_white` mirror fields so existing `crates/ui` code compiles untouched.
/// Wire serialization emits ONLY Swift's 4-channel `{rgb, red, green, blue}` object,
/// while deserialization accepts both Swift 4-channel JSON and legacy M4 flat JSON.
#[derive(Clone, Copy, Debug)]
pub struct Levels {
    pub rgb: LevelsChannel,
    pub red: LevelsChannel,
    pub green: LevelsChannel,
    pub blue: LevelsChannel,
    /// Transitional M4 compatibility mirror of `rgb.input_black`.
    pub input_black: f64,
    /// Transitional M4 compatibility mirror of `rgb.input_white`.
    pub input_white: f64,
    /// Transitional M4 compatibility mirror of `rgb.midtone`.
    pub midtone: f64,
    /// Transitional M4 compatibility mirror of `rgb.output_black`.
    pub output_black: f64,
    /// Transitional M4 compatibility mirror of `rgb.output_white`.
    pub output_white: f64,
}

impl Default for Levels {
    fn default() -> Self {
        let id = LevelsChannel::default();
        Self {
            rgb: id,
            red: id,
            green: id,
            blue: id,
            input_black: id.input_black,
            input_white: id.input_white,
            midtone: id.midtone,
            output_black: id.output_black,
            output_white: id.output_white,
        }
    }
}

impl Levels {
    pub fn from_channels(rgb: LevelsChannel, red: LevelsChannel, green: LevelsChannel, blue: LevelsChannel) -> Self {
        Self {
            rgb,
            red,
            green,
            blue,
            input_black: rgb.input_black,
            input_white: rgb.input_white,
            midtone: rgb.midtone,
            output_black: rgb.output_black,
            output_white: rgb.output_white,
        }
    }

    /// Resolves the effective `rgb` channel, honoring edits made via either `rgb` or legacy flat fields.
    pub fn effective_rgb(&self) -> LevelsChannel {
        let flat = LevelsChannel {
            input_black: self.input_black,
            input_white: self.input_white,
            midtone: self.midtone,
            output_black: self.output_black,
            output_white: self.output_white,
        };
        if flat != self.rgb {
            if self.rgb.is_identity() {
                flat
            } else if flat.is_identity() {
                self.rgb
            } else {
                // Both non-identity and differ: legacy UI edited flat mirror after deserialization.
                flat
            }
        } else {
            self.rgb
        }
    }

    pub fn set_rgb(&mut self, ch: LevelsChannel) {
        self.rgb = ch;
        self.input_black = ch.input_black;
        self.input_white = ch.input_white;
        self.midtone = ch.midtone;
        self.output_black = ch.output_black;
        self.output_white = ch.output_white;
    }

    pub fn normalized(&self) -> Self {
        Self::from_channels(self.effective_rgb(), self.red, self.green, self.blue)
    }

    pub fn is_identity(&self) -> bool {
        self.effective_rgb().is_identity()
            && self.red.is_identity()
            && self.green.is_identity()
            && self.blue.is_identity()
    }
}

impl PartialEq for Levels {
    fn eq(&self, other: &Self) -> bool {
        self.effective_rgb() == other.effective_rgb()
            && self.red == other.red
            && self.green == other.green
            && self.blue == other.blue
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireLevels {
    #[serde(default)]
    rgb: LevelsChannel,
    #[serde(default)]
    red: LevelsChannel,
    #[serde(default)]
    green: LevelsChannel,
    #[serde(default)]
    blue: LevelsChannel,
}

impl Serialize for Levels {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let wire = WireLevels { rgb: self.effective_rgb(), red: self.red, green: self.green, blue: self.blue };
        wire.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Levels {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let val = serde_json::Value::deserialize(deserializer)?;
        let Some(obj) = val.as_object() else {
            return Err(serde::de::Error::custom("expected object for Levels"));
        };
        let has_swift_channels = obj.contains_key("rgb")
            || obj.contains_key("red")
            || obj.contains_key("green")
            || obj.contains_key("blue");
        let has_legacy_flat = obj.contains_key("inputBlack")
            || obj.contains_key("inputWhite")
            || obj.contains_key("midtone")
            || obj.contains_key("outputBlack")
            || obj.contains_key("outputWhite");

        if !has_swift_channels && has_legacy_flat {
            let rgb: LevelsChannel = serde_json::from_value(val).map_err(serde::de::Error::custom)?;
            let id = LevelsChannel::default();
            Ok(Self::from_channels(rgb, id, id, id))
        } else {
            let wire: WireLevels = serde_json::from_value(val).map_err(serde::de::Error::custom)?;
            Ok(Self::from_channels(wire.rgb, wire.red, wire.green, wire.blue))
        }
    }
}

// ---- Multi-channel Curves --------------------------------------------------------

/// One control point on a tone curve (`0..=1` in both axes).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CurvePoint {
    pub x: f64,
    pub y: f64,
}

impl CurvePoint {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

/// Checks whether a single point curve is the identity diagonal.
///
/// Matches Swift `EditRecipe.Curves.isIdentity` (`EditRecipe.swift:293`):
/// every point satisfies `|pt.x - pt.y| < 1e-9` (without requiring endpoints at `0` and `1`).
pub fn curve_points_are_identity(points: &[CurvePoint]) -> bool {
    points.iter().all(|p| (p.x - p.y).abs() < 1e-9)
}

/// Returns the canonical 2-point identity curve `[(0, 0), (1, 1)]`.
pub fn identity_curve_points() -> Vec<CurvePoint> {
    vec![CurvePoint { x: 0.0, y: 0.0 }, CurvePoint { x: 1.0, y: 1.0 }]
}

/// Single-channel tone curve (transitional M4 container kept for `crates/ui`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToneCurve {
    pub points: Vec<CurvePoint>,
}

impl Default for ToneCurve {
    fn default() -> Self {
        Self { points: identity_curve_points() }
    }
}

impl ToneCurve {
    pub fn is_identity(&self) -> bool {
        curve_points_are_identity(&self.points)
    }
}

/// Additional 4 channels (`luma`, `red`, `green`, `blue`) accompanying `EditRecipe.curves` (`rgb`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CurvesExtra {
    #[serde(default = "identity_curve_points")]
    pub luma: Vec<CurvePoint>,
    #[serde(default = "identity_curve_points")]
    pub red: Vec<CurvePoint>,
    #[serde(default = "identity_curve_points")]
    pub green: Vec<CurvePoint>,
    #[serde(default = "identity_curve_points")]
    pub blue: Vec<CurvePoint>,
}

impl Default for CurvesExtra {
    fn default() -> Self {
        Self {
            luma: identity_curve_points(),
            red: identity_curve_points(),
            green: identity_curve_points(),
            blue: identity_curve_points(),
        }
    }
}

impl CurvesExtra {
    pub fn is_identity(&self) -> bool {
        curve_points_are_identity(&self.luma)
            && curve_points_are_identity(&self.red)
            && curve_points_are_identity(&self.green)
            && curve_points_are_identity(&self.blue)
    }
}

/// Full 5-channel Swift `EditRecipe.Curves` (`rgb`, `luma`, `red`, `green`, `blue`).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Curves {
    pub rgb: Vec<CurvePoint>,
    pub luma: Vec<CurvePoint>,
    pub red: Vec<CurvePoint>,
    pub green: Vec<CurvePoint>,
    pub blue: Vec<CurvePoint>,
}

impl Default for Curves {
    fn default() -> Self {
        Self {
            rgb: identity_curve_points(),
            luma: identity_curve_points(),
            red: identity_curve_points(),
            green: identity_curve_points(),
            blue: identity_curve_points(),
        }
    }
}

impl Curves {
    pub fn is_identity(&self) -> bool {
        curve_points_are_identity(&self.rgb)
            && curve_points_are_identity(&self.luma)
            && curve_points_are_identity(&self.red)
            && curve_points_are_identity(&self.green)
            && curve_points_are_identity(&self.blue)
    }
}

impl<'de> Deserialize<'de> for Curves {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct RawCurves {
            rgb: Option<Vec<CurvePoint>>,
            luma: Option<Vec<CurvePoint>>,
            red: Option<Vec<CurvePoint>>,
            green: Option<Vec<CurvePoint>>,
            blue: Option<Vec<CurvePoint>>,
            // Legacy M4 flat single-curve key.
            points: Option<Vec<CurvePoint>>,
        }
        let raw = RawCurves::deserialize(deserializer)?;
        let rgb = raw.rgb.or(raw.points).unwrap_or_else(identity_curve_points);
        Ok(Self {
            rgb,
            luma: raw.luma.unwrap_or_else(identity_curve_points),
            red: raw.red.unwrap_or_else(identity_curve_points),
            green: raw.green.unwrap_or_else(identity_curve_points),
            blue: raw.blue.unwrap_or_else(identity_curve_points),
        })
    }
}

// ---- Geometry & NormalizedRect ---------------------------------------------------

/// A rectangle in normalised image coordinates (`0..=1`, origin top-left).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct NormalizedRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl NormalizedRect {
    pub const FULL: Self = Self { x: 0.0, y: 0.0, width: 1.0, height: 1.0 };

    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self { x, y, width, height }
    }
}

/// Rotation, flip, straighten angle, and optional normalised crop (`EditRecipe.Geometry`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Geometry {
    /// Clockwise quarter turns, `0..=3`.
    #[serde(default)]
    pub quarter_turns: i32,
    #[serde(default)]
    pub flip_horizontal: bool,
    #[serde(default)]
    pub flip_vertical: bool,
    /// Straighten angle in degrees, `-45..=45`.
    #[serde(default)]
    pub angle: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<NormalizedRect>,
}

impl Geometry {
    pub fn is_default(&self) -> bool {
        self.quarter_turns == 0
            && !self.flip_horizontal
            && !self.flip_vertical
            && self.angle.abs() < 1e-9
            && self.crop.is_none()
    }
}

// ---- EditRecipe ------------------------------------------------------------------

/// Complete non-destructive edit recipe covering all 28 Swift tool groups plus
/// `lookMatchProvenance`.
#[derive(Clone, Debug, PartialEq)]
pub struct EditRecipe {
    pub schema: u32,
    pub process_version: ProcessVersion,
    /// Unknown future `"processVersion"` string (e.g. `"v2"`) preserved verbatim
    /// across round-trips when loaded leniently by an older engine (Design Rule 6).
    pub unknown_process_version: Option<String>,
    pub base: Option<BaseCharacteristics>,
    pub white_balance: Option<WhiteBalance>,
    pub exposure: Option<Exposure>,
    pub high_dynamic_range: Option<HighDynamicRange>,
    pub levels: Option<Levels>,
    /// Primary RGB tone curve (kept as `Option<ToneCurve>` for `crates/ui` compatibility).
    pub curves: Option<ToneCurve>,
    /// Additional 4 curve channels (`luma`, `red`, `green`, `blue`), merged into `"curves"` JSON.
    pub curves_extra: Option<CurvesExtra>,
    pub geometry: Option<Geometry>,
    pub color_balance: Option<ColorBalance>,
    pub color_editor: Option<ColorEditor>,
    pub black_and_white: Option<BlackAndWhite>,
    pub luts: Option<Vec<LutEntry>>,
    pub look_match: Option<LookMatch>,
    pub look_match_provenance: Option<LookMatchProvenance>,
    pub clarity: Option<Clarity>,
    pub dehaze: Option<Dehaze>,
    pub vignette: Option<Vignette>,
    /// Additional Swift vignette fields (`roundness`, `centerX`, `centerY`), merged into `"vignette"` JSON.
    pub vignette_geometry: Option<VignetteGeometry>,
    pub sharpening: Option<Sharpening>,
    pub noise_reduction: Option<NoiseReduction>,
    pub grain: Option<Grain>,
    /// Additional Swift grain fields (`kind`, `hardness`), merged into `"grain"` JSON.
    pub grain_style: Option<GrainStyle>,
    pub purple_fringe: Option<PurpleFringe>,
    pub moire: Option<Moire>,
    pub lens: Option<LensCorrection>,
    pub keystone: Option<Keystone>,
    /// Transitional M4 local layers (kept as `Option<Vec<Layer>>` for `crates/ui` and `crates/session`).
    pub layers: Option<Vec<Layer>>,
    /// Full Swift local layers (`EditRecipe.Layer` + SE-0295 `MaskShape`), serialized under `"layers"`.
    pub mask_layers: Option<Vec<MaskLayer>>,
    pub smoothing: Option<Smoothing>,
    pub monochrome: Option<Monochrome>,
    pub protection: Option<TonalityProtection>,
    pub adaptive_tone: Option<AdaptiveTone>,
    pub burn_edges: Option<BurnEdges>,
    /// Unknown future tool groups preserved verbatim across round-trips.
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl Default for EditRecipe {
    fn default() -> Self {
        Self {
            schema: Self::CURRENT_SCHEMA,
            process_version: ProcessVersion::CURRENT,
            unknown_process_version: None,
            base: None,
            white_balance: None,
            exposure: None,
            high_dynamic_range: None,
            levels: None,
            curves: None,
            curves_extra: None,
            geometry: None,
            color_balance: None,
            color_editor: None,
            black_and_white: None,
            luts: None,
            look_match: None,
            look_match_provenance: None,
            clarity: None,
            dehaze: None,
            vignette: None,
            vignette_geometry: None,
            sharpening: None,
            noise_reduction: None,
            grain: None,
            grain_style: None,
            purple_fringe: None,
            moire: None,
            lens: None,
            keystone: None,
            layers: None,
            mask_layers: None,
            smoothing: None,
            monochrome: None,
            protection: None,
            adaptive_tone: None,
            burn_edges: None,
            extra: BTreeMap::new(),
        }
    }
}

impl EditRecipe {
    pub const CURRENT_SCHEMA: u32 = 1;

    /// Returns the combined 5-channel [`Curves`] if any channel is set.
    pub fn curves_all(&self) -> Option<Curves> {
        if self.curves.is_none() && self.curves_extra.is_none() {
            return None;
        }
        let rgb = self
            .curves
            .as_ref()
            .map_or_else(identity_curve_points, |c| c.points.clone());
        let extra = self.curves_extra.clone().unwrap_or_default();
        Some(Curves { rgb, luma: extra.luma, red: extra.red, green: extra.green, blue: extra.blue })
    }

    /// Sets all 5 channels of [`Curves`].
    pub fn set_curves(&mut self, curves: Option<Curves>) {
        match curves {
            None => {
                self.curves = None;
                self.curves_extra = None;
            }
            Some(c) if c.is_identity() => {
                self.curves = None;
                self.curves_extra = None;
            }
            Some(c) => {
                self.curves = Some(ToneCurve { points: c.rgb });
                let extra = CurvesExtra { luma: c.luma, red: c.red, green: c.green, blue: c.blue };
                self.curves_extra = if extra.is_identity() { None } else { Some(extra) };
            }
        }
    }

    /// Returns the combined 6-field [`VignetteFull`] if vignette is set.
    pub fn vignette_full(&self) -> Option<VignetteFull> {
        let v = self.vignette?;
        let g = self.vignette_geometry.unwrap_or_default();
        Some(VignetteFull {
            amount: v.amount,
            midpoint: v.midpoint,
            roundness: g.roundness,
            feather: v.feather,
            center_x: g.center_x,
            center_y: g.center_y,
        })
    }

    /// Sets all 6 Swift vignette parameters.
    pub fn set_vignette_full(&mut self, v: Option<VignetteFull>) {
        match v {
            None => {
                self.vignette = None;
                self.vignette_geometry = None;
            }
            Some(full) if full.is_default() => {
                self.vignette = None;
                self.vignette_geometry = None;
            }
            Some(full) => {
                self.vignette = Some(Vignette {
                    amount: full.amount,
                    midpoint: full.midpoint,
                    feather: full.feather,
                });
                let geom = VignetteGeometry {
                    roundness: full.roundness,
                    center_x: full.center_x,
                    center_y: full.center_y,
                };
                self.vignette_geometry = if geom.is_default() { None } else { Some(geom) };
            }
        }
    }

    /// Returns the combined Swift [`GrainFull`] if grain is set.
    pub fn grain_full(&self) -> Option<GrainFull> {
        let g = self.grain?;
        let s = self.grain_style.unwrap_or_default();
        Some(GrainFull {
            kind: s.kind,
            amount: g.amount,
            granularity: g.size,
            hardness: s.hardness,
            seed: g.seed,
        })
    }

    /// Sets all Swift grain parameters.
    pub fn set_grain_full(&mut self, grain: Option<GrainFull>) {
        match grain {
            None => {
                self.grain = None;
                self.grain_style = None;
            }
            Some(full) if full.is_default() => {
                self.grain = None;
                self.grain_style = None;
            }
            Some(full) => {
                self.grain = Some(Grain { amount: full.amount, size: full.granularity, seed: full.seed });
                let style = GrainStyle { kind: full.kind, hardness: full.hardness };
                self.grain_style = if style.is_default() { None } else { Some(style) };
            }
        }
    }

    /// Returns all layers in canonical Swift [`MaskLayer`] form (preferring `mask_layers`,
    /// falling back to converting transitional M4 `layers`).
    pub fn effective_mask_layers(&self) -> Vec<MaskLayer> {
        if let Some(ref ml) = self.mask_layers {
            ml.clone()
        } else if let Some(ref ls) = self.layers {
            ls.iter().map(Layer::to_mask_layer).collect()
        } else {
            Vec::new()
        }
    }

    /// Returns a canonicalised copy with default/identity tool groups stripped,
    /// matching Swift `EditRecipe.normalized` semantics exactly.
    pub fn normalized(&self) -> Self {
        let mut c = self.clone();
        c.schema = Self::CURRENT_SCHEMA;

        if c.base.as_ref().is_some_and(BaseCharacteristics::is_default) {
            c.base = None;
        }
        // WhiteBalance: drop ONLY when temperature.is_none() && tint.is_none()!
        if c.white_balance.as_ref().is_some_and(WhiteBalance::is_identity) {
            c.white_balance = None;
        }
        if c.exposure.as_ref().is_some_and(Exposure::is_identity) {
            c.exposure = None;
        }
        if c.high_dynamic_range.as_ref().is_some_and(HighDynamicRange::is_identity) {
            c.high_dynamic_range = None;
        }
        if let Some(lv) = c.levels {
            let norm_lv = lv.normalized();
            c.levels = if norm_lv.is_identity() { None } else { Some(norm_lv) };
        }
        if let Some(curves) = c.curves_all() {
            if curves.is_identity() {
                c.curves = None;
                c.curves_extra = None;
            } else {
                c.curves = Some(ToneCurve { points: curves.rgb });
                let extra = CurvesExtra {
                    luma: curves.luma,
                    red: curves.red,
                    green: curves.green,
                    blue: curves.blue,
                };
                c.curves_extra = if extra.is_identity() { None } else { Some(extra) };
            }
        }
        if c.geometry.as_ref().is_some_and(Geometry::is_default) {
            c.geometry = None;
        }
        if c.color_balance.as_ref().is_some_and(ColorBalance::is_identity) {
            c.color_balance = None;
        }
        if let Some(mut editor) = c.color_editor {
            editor.bands.retain(|_, adj| !adj.is_identity());
            if editor.skin_tone.as_ref().is_some_and(SkinTone::is_default_values) {
                editor.skin_tone = None;
            }
            c.color_editor = if editor.bands.is_empty() && editor.ranges.is_empty() && editor.skin_tone.is_none() {
                None
            } else {
                Some(editor)
            };
        }
        // Off-but-mixed B&W is preserved: drop ONLY at full default.
        if c.black_and_white.as_ref().is_some_and(BlackAndWhite::is_default) {
            c.black_and_white = None;
        }
        // LUTs: drop entries with empty digest; keep disabled entries; cap at MAX_STACK.
        if let Some(luts) = c.luts {
            let kept: Vec<LutEntry> = luts.into_iter().filter(|l| !l.digest.is_empty()).take(LutEntry::MAX_STACK).collect();
            c.luts = if kept.is_empty() { None } else { Some(kept) };
        }
        if c.look_match.as_ref().is_some_and(LookMatch::is_identity) {
            c.look_match = None;
        }
        if c.clarity.as_ref().is_some_and(Clarity::is_default) {
            c.clarity = None;
        }
        if c.dehaze.as_ref().is_some_and(Dehaze::is_identity) {
            c.dehaze = None;
        }
        if let Some(vf) = c.vignette_full() {
            if vf.is_default() {
                c.vignette = None;
                c.vignette_geometry = None;
            } else if c.vignette_geometry.as_ref().is_some_and(VignetteGeometry::is_default) {
                c.vignette_geometry = None;
            }
        } else {
            c.vignette_geometry = None;
        }
        if c.sharpening.as_ref().is_some_and(Sharpening::is_default) {
            c.sharpening = None;
        }
        if c.noise_reduction.as_ref().is_some_and(NoiseReduction::is_default) {
            c.noise_reduction = None;
        }
        if let Some(gf) = c.grain_full() {
            if gf.is_default() {
                c.grain = None;
                c.grain_style = None;
            } else if c.grain_style.as_ref().is_some_and(GrainStyle::is_default) {
                c.grain_style = None;
            }
        } else {
            c.grain_style = None;
        }
        if c.purple_fringe.as_ref().is_some_and(PurpleFringe::is_identity) {
            c.purple_fringe = None;
        }
        if c.moire.as_ref().is_some_and(Moire::is_default) {
            c.moire = None;
        }
        if c.lens.as_ref().is_some_and(LensCorrection::is_default) {
            c.lens = None;
        }
        if c.keystone.as_ref().is_some_and(Keystone::is_default) {
            c.keystone = None;
        }
        if c.smoothing.as_ref().is_some_and(Smoothing::is_default) {
            c.smoothing = None;
        }
        if c.monochrome.as_ref().is_some_and(Monochrome::is_identity) {
            c.monochrome = None;
        }
        if c.protection.as_ref().is_some_and(TonalityProtection::is_identity) {
            c.protection = None;
        }
        if c.adaptive_tone.as_ref().is_some_and(AdaptiveTone::is_identity) {
            c.adaptive_tone = None;
        }
        if c.burn_edges.as_ref().is_some_and(BurnEdges::is_identity) {
            c.burn_edges = None;
        }

        // Layers: NEVER drop disabled, 0-opacity, or unadjusted layers!
        // Only normalize layer.adjustments to LAYER_TOOLS and drop when list is empty.
        if let Some(ref mut layers) = c.layers
            && layers.is_empty()
        {
            c.layers = None;
        }
        if let Some(mut mask_layers) = c.mask_layers {
            for layer in &mut mask_layers {
                *layer.adjustments = layer.adjustments.layer_adjustments();
            }
            c.mask_layers = if mask_layers.is_empty() { None } else { Some(mask_layers) };
        }

        // Provenance alone never marks an otherwise unedited photo as edited.
        if c.look_match_provenance.is_some() {
            let mut probe = c.clone();
            probe.look_match_provenance = None;
            if probe == Self::default() {
                c.look_match_provenance = None;
            }
        }

        c
    }

    /// True when this recipe makes no visual change and carries no unknown `extra` groups.
    pub fn is_identity(&self) -> bool {
        let n = self.normalized();
        n.is_visually_neutral() && n.extra.is_empty()
    }

    /// True when none of the 28 visual tool groups are set (ignoring `look_match_provenance` and `extra`).
    pub fn is_visually_neutral(&self) -> bool {
        let n = self.normalized();
        n.base.is_none()
            && n.white_balance.is_none()
            && n.exposure.is_none()
            && n.high_dynamic_range.is_none()
            && n.levels.is_none()
            && n.curves.is_none()
            && n.curves_extra.is_none()
            && n.geometry.is_none()
            && n.color_balance.is_none()
            && n.color_editor.is_none()
            && n.black_and_white.is_none()
            && n.luts.is_none()
            && n.look_match.is_none()
            && n.clarity.is_none()
            && n.dehaze.is_none()
            && n.vignette.is_none()
            && n.vignette_geometry.is_none()
            && n.sharpening.is_none()
            && n.noise_reduction.is_none()
            && n.grain.is_none()
            && n.grain_style.is_none()
            && n.purple_fringe.is_none()
            && n.moire.is_none()
            && n.lens.is_none()
            && n.keystone.is_none()
            && n.layers.is_none()
            && n.mask_layers.is_none()
            && n.smoothing.is_none()
            && n.monochrome.is_none()
            && n.protection.is_none()
            && n.adaptive_tone.is_none()
            && n.burn_edges.is_none()
    }

    /// Canonical UTF-8 JSON bytes with recursively sorted keys, integer-valued
    /// floats without `.0`, single-precision `f32` shortest formatting, 2-digit
    /// scientific exponents (`1e-05`), and `/` escaped as `\/` (matches Swift
    /// `EditRecipe.encoded()` byte-for-byte).
    pub fn to_canonical_json_bytes(&self) -> Result<Vec<u8>, serde_json::Error> {
        let norm = self.normalized();
        let canon = norm.serialize(CanonJsonSerializer)?;
        let mut out = Vec::with_capacity(256);
        write_canon_json(&canon, &mut out);
        Ok(out)
    }

    /// Alias for [`Self::to_canonical_json_bytes`].
    pub fn canonical_json_bytes(&self) -> Result<Vec<u8>, serde_json::Error> {
        self.to_canonical_json_bytes()
    }

    /// Decodes a recipe from JSON bytes (tolerant of Swift-era and legacy M4 recipes).
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(bytes)
    }

    /// Stable SHA-256 hex digest of the canonical encoding, excluding `lookMatchProvenance`
    /// (matches Swift `EditRecipe.contentHash` byte-for-byte).
    pub fn content_hash(&self) -> String {
        let mut visual = self.normalized();
        visual.look_match_provenance = None;
        visual.extra.remove("lookMatchProvenance");
        let bytes = visual.to_canonical_json_bytes().unwrap_or_default();
        let digest = Sha256::digest(&bytes);
        mirume_core::team::hex_lower(&digest)
    }
}

/// Recursively sorts object keys and formats exact integer-valued finite floats
/// as JSON integers (`100.0` -> `100`, `-0.0` -> `0`) to match Swift's `JSONEncoder`.
pub fn canonicalize_recipe_value(val: &serde_json::Value) -> serde_json::Value {
    match val {
        serde_json::Value::Object(map) => {
            let sorted: BTreeMap<&String, serde_json::Value> =
                map.iter().map(|(k, v)| (k, canonicalize_recipe_value(v))).collect();
            let mut out = serde_json::Map::with_capacity(sorted.len());
            for (k, v) in sorted {
                out.insert(k.clone(), v);
            }
            serde_json::Value::Object(out)
        }
        serde_json::Value::Array(arr) => {
            serde_json::Value::Array(arr.iter().map(canonicalize_recipe_value).collect())
        }
        serde_json::Value::Number(n) => {
            if n.is_i64() || n.is_u64() {
                serde_json::Value::Number(n.clone())
            } else if let Some(f) = n.as_f64()
                && f.is_finite()
                && f.fract() == 0.0
                && (-9_007_199_254_740_992.0..=9_007_199_254_740_992.0).contains(&f)
            {
                let i = f as i64;
                serde_json::Value::Number(serde_json::Number::from(i))
            } else {
                serde_json::Value::Number(n.clone())
            }
        }
        other => other.clone(),
    }
}

/// Writes a [`serde_json::Value`] in Swift `JSONEncoder([.sortedKeys])` canonical
/// wire format: recursively sorted keys, exact integer-valued floats without `.0`,
/// 2-digit scientific exponents (`1e-05`), and `/` escaped as `\/`.
pub fn write_canonical_json(val: &serde_json::Value, out: &mut Vec<u8>) {
    if let Ok(canon) = val.serialize(CanonJsonSerializer) {
        write_canon_json(&canon, out);
    }
}

/// Internal canonical JSON tree that preserves `f32` vs `f64` distinctness so
/// `LookMatch.coefficients` (`Vec<f32>`) formats at single-precision shortest
/// representation matching Swift `JSONEncoder`.
enum CanonJson {
    Null,
    Bool(bool),
    I64(i64),
    U64(u64),
    F32(f32),
    F64(f64),
    Str(String),
    Array(Vec<CanonJson>),
    Object(BTreeMap<String, CanonJson>),
}

fn write_canonical_json_string(s: &str, out: &mut Vec<u8>) {
    out.push(b'"');
    for ch in s.chars() {
        match ch {
            '"' => out.extend_from_slice(br#"\""#),
            '\\' => out.extend_from_slice(br#"\\"#),
            '/' => out.extend_from_slice(br#"\/"#),
            '\x08' => out.extend_from_slice(br#"\b"#),
            '\x0c' => out.extend_from_slice(br#"\f"#),
            '\n' => out.extend_from_slice(br#"\n"#),
            '\r' => out.extend_from_slice(br#"\r"#),
            '\t' => out.extend_from_slice(br#"\t"#),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => {
                let mut buf = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
        }
    }
    out.push(b'"');
}

fn write_swift_scientific(s: &str, out: &mut Vec<u8>) {
    if let Some((mantissa, exp_str)) = s.split_once('e')
        && let Ok(exp) = exp_str.parse::<i32>()
    {
        out.extend_from_slice(mantissa.as_bytes());
        if exp < 0 {
            let _ = write!(out, "e-{:02}", exp.unsigned_abs());
        } else {
            let _ = write!(out, "e+{exp:02}");
        }
    } else {
        out.extend_from_slice(s.as_bytes());
    }
}

fn write_swift_f32(v: f32, out: &mut Vec<u8>) {
    if !v.is_finite() {
        out.extend_from_slice(b"null");
        return;
    }
    if v == 0.0 {
        out.push(b'0');
        return;
    }
    let abs = v.abs();
    if !(1e-4_f32..1e8_f32).contains(&abs) {
        write_swift_scientific(&format!("{v:e}"), out);
    } else {
        let _ = write!(out, "{v}");
    }
}

fn write_swift_f64(v: f64, out: &mut Vec<u8>) {
    if !v.is_finite() {
        out.extend_from_slice(b"null");
        return;
    }
    if v == 0.0 {
        out.push(b'0');
        return;
    }
    let abs = v.abs();
    if !(1e-4_f64..1e16_f64).contains(&abs) {
        write_swift_scientific(&format!("{v:e}"), out);
    } else {
        let _ = write!(out, "{v}");
    }
}

fn write_canon_json(val: &CanonJson, out: &mut Vec<u8>) {
    match val {
        CanonJson::Null => out.extend_from_slice(b"null"),
        CanonJson::Bool(true) => out.extend_from_slice(b"true"),
        CanonJson::Bool(false) => out.extend_from_slice(b"false"),
        CanonJson::I64(n) => {
            let _ = write!(out, "{n}");
        }
        CanonJson::U64(n) => {
            let _ = write!(out, "{n}");
        }
        CanonJson::F32(v) => write_swift_f32(*v, out),
        CanonJson::F64(v) => write_swift_f64(*v, out),
        CanonJson::Str(s) => write_canonical_json_string(s, out),
        CanonJson::Array(arr) => {
            out.push(b'[');
            for (i, item) in arr.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write_canon_json(item, out);
            }
            out.push(b']');
        }
        CanonJson::Object(map) => {
            out.push(b'{');
            for (i, (k, v)) in map.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write_canonical_json_string(k, out);
                out.push(b':');
                write_canon_json(v, out);
            }
            out.push(b'}');
        }
    }
}

struct CanonJsonSerializer;

struct CanonSeqSer {
    items: Vec<CanonJson>,
}

struct CanonTupleVariantSer {
    variant: String,
    items: Vec<CanonJson>,
}

struct CanonMapSer {
    map: BTreeMap<String, CanonJson>,
    next_key: Option<String>,
}

struct CanonStructVariantSer {
    variant: String,
    map: BTreeMap<String, CanonJson>,
}

impl SerializeSeq for CanonSeqSer {
    type Ok = CanonJson;
    type Error = serde_json::Error;

    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.items.push(value.serialize(CanonJsonSerializer)?);
        Ok(())
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        Ok(CanonJson::Array(self.items))
    }
}

impl SerializeTuple for CanonSeqSer {
    type Ok = CanonJson;
    type Error = serde_json::Error;

    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.items.push(value.serialize(CanonJsonSerializer)?);
        Ok(())
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        Ok(CanonJson::Array(self.items))
    }
}

impl SerializeTupleStruct for CanonSeqSer {
    type Ok = CanonJson;
    type Error = serde_json::Error;

    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.items.push(value.serialize(CanonJsonSerializer)?);
        Ok(())
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        Ok(CanonJson::Array(self.items))
    }
}

impl SerializeTupleVariant for CanonTupleVariantSer {
    type Ok = CanonJson;
    type Error = serde_json::Error;

    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.items.push(value.serialize(CanonJsonSerializer)?);
        Ok(())
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        let mut map = BTreeMap::new();
        map.insert(self.variant, CanonJson::Array(self.items));
        Ok(CanonJson::Object(map))
    }
}

impl SerializeMap for CanonMapSer {
    type Ok = CanonJson;
    type Error = serde_json::Error;

    fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<(), Self::Error> {
        let k = match key.serialize(CanonJsonSerializer)? {
            CanonJson::Str(s) => s,
            CanonJson::I64(n) => n.to_string(),
            CanonJson::U64(n) => n.to_string(),
            _ => return Err(serde::ser::Error::custom("JSON object key must be a string")),
        };
        self.next_key = Some(k);
        Ok(())
    }

    fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        let key = self
            .next_key
            .take()
            .ok_or_else(|| serde::ser::Error::custom("serialize_value called before serialize_key"))?;
        self.map.insert(key, value.serialize(CanonJsonSerializer)?);
        Ok(())
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        Ok(CanonJson::Object(self.map))
    }
}

impl SerializeStruct for CanonMapSer {
    type Ok = CanonJson;
    type Error = serde_json::Error;

    fn serialize_field<T: ?Sized + Serialize>(&mut self, key: &'static str, value: &T) -> Result<(), Self::Error> {
        self.map.insert(key.to_owned(), value.serialize(CanonJsonSerializer)?);
        Ok(())
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        Ok(CanonJson::Object(self.map))
    }
}

impl SerializeStructVariant for CanonStructVariantSer {
    type Ok = CanonJson;
    type Error = serde_json::Error;

    fn serialize_field<T: ?Sized + Serialize>(&mut self, key: &'static str, value: &T) -> Result<(), Self::Error> {
        self.map.insert(key.to_owned(), value.serialize(CanonJsonSerializer)?);
        Ok(())
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        let mut outer = BTreeMap::new();
        outer.insert(self.variant, CanonJson::Object(self.map));
        Ok(CanonJson::Object(outer))
    }
}

impl Serializer for CanonJsonSerializer {
    type Ok = CanonJson;
    type Error = serde_json::Error;

    type SerializeSeq = CanonSeqSer;
    type SerializeTuple = CanonSeqSer;
    type SerializeTupleStruct = CanonSeqSer;
    type SerializeTupleVariant = CanonTupleVariantSer;
    type SerializeMap = CanonMapSer;
    type SerializeStruct = CanonMapSer;
    type SerializeStructVariant = CanonStructVariantSer;

    fn serialize_bool(self, v: bool) -> Result<Self::Ok, Self::Error> {
        Ok(CanonJson::Bool(v))
    }

    fn serialize_i8(self, v: i8) -> Result<Self::Ok, Self::Error> {
        Ok(CanonJson::I64(i64::from(v)))
    }

    fn serialize_i16(self, v: i16) -> Result<Self::Ok, Self::Error> {
        Ok(CanonJson::I64(i64::from(v)))
    }

    fn serialize_i32(self, v: i32) -> Result<Self::Ok, Self::Error> {
        Ok(CanonJson::I64(i64::from(v)))
    }

    fn serialize_i64(self, v: i64) -> Result<Self::Ok, Self::Error> {
        Ok(CanonJson::I64(v))
    }

    fn serialize_u8(self, v: u8) -> Result<Self::Ok, Self::Error> {
        Ok(CanonJson::U64(u64::from(v)))
    }

    fn serialize_u16(self, v: u16) -> Result<Self::Ok, Self::Error> {
        Ok(CanonJson::U64(u64::from(v)))
    }

    fn serialize_u32(self, v: u32) -> Result<Self::Ok, Self::Error> {
        Ok(CanonJson::U64(u64::from(v)))
    }

    fn serialize_u64(self, v: u64) -> Result<Self::Ok, Self::Error> {
        Ok(CanonJson::U64(v))
    }

    fn serialize_f32(self, v: f32) -> Result<Self::Ok, Self::Error> {
        Ok(CanonJson::F32(v))
    }

    fn serialize_f64(self, v: f64) -> Result<Self::Ok, Self::Error> {
        Ok(CanonJson::F64(v))
    }

    fn serialize_char(self, v: char) -> Result<Self::Ok, Self::Error> {
        Ok(CanonJson::Str(v.to_string()))
    }

    fn serialize_str(self, v: &str) -> Result<Self::Ok, Self::Error> {
        Ok(CanonJson::Str(v.to_owned()))
    }

    fn serialize_bytes(self, v: &[u8]) -> Result<Self::Ok, Self::Error> {
        Ok(CanonJson::Array(v.iter().map(|&b| CanonJson::U64(u64::from(b))).collect()))
    }

    fn serialize_none(self) -> Result<Self::Ok, Self::Error> {
        Ok(CanonJson::Null)
    }

    fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<Self::Ok, Self::Error> {
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<Self::Ok, Self::Error> {
        Ok(CanonJson::Null)
    }

    fn serialize_unit_struct(self, _name: &'static str) -> Result<Self::Ok, Self::Error> {
        Ok(CanonJson::Null)
    }

    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
    ) -> Result<Self::Ok, Self::Error> {
        Ok(CanonJson::Str(variant.to_owned()))
    }

    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<Self::Ok, Self::Error> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<Self::Ok, Self::Error> {
        let mut map = BTreeMap::new();
        map.insert(variant.to_owned(), value.serialize(self)?);
        Ok(CanonJson::Object(map))
    }

    fn serialize_seq(self, len: Option<usize>) -> Result<Self::SerializeSeq, Self::Error> {
        Ok(CanonSeqSer { items: Vec::with_capacity(len.unwrap_or(0)) })
    }

    fn serialize_tuple(self, len: usize) -> Result<Self::SerializeTuple, Self::Error> {
        Ok(CanonSeqSer { items: Vec::with_capacity(len) })
    }

    fn serialize_tuple_struct(self, _name: &'static str, len: usize) -> Result<Self::SerializeTupleStruct, Self::Error> {
        Ok(CanonSeqSer { items: Vec::with_capacity(len) })
    }

    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Self::SerializeTupleVariant, Self::Error> {
        Ok(CanonTupleVariantSer { variant: variant.to_owned(), items: Vec::with_capacity(len) })
    }

    fn serialize_map(self, _len: Option<usize>) -> Result<Self::SerializeMap, Self::Error> {
        Ok(CanonMapSer { map: BTreeMap::new(), next_key: None })
    }

    fn serialize_struct(self, _name: &'static str, _len: usize) -> Result<Self::SerializeStruct, Self::Error> {
        Ok(CanonMapSer { map: BTreeMap::new(), next_key: None })
    }

    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeStructVariant, Self::Error> {
        Ok(CanonStructVariantSer { variant: variant.to_owned(), map: BTreeMap::new() })
    }
}

// ---- EditRecipe Serde (Swift wire format + legacy M4 upgrade) --------------------

impl Serialize for EditRecipe {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("schema", &self.schema)?;
        if let Some(ref unk) = self.unknown_process_version {
            map.serialize_entry("processVersion", unk)?;
        } else if !self.process_version.is_v1() {
            map.serialize_entry("processVersion", &self.process_version)?;
        }
        if let Some(ref v) = self.base {
            map.serialize_entry("base", v)?;
        }
        if let Some(ref v) = self.white_balance {
            map.serialize_entry("whiteBalance", v)?;
        }
        if let Some(ref v) = self.exposure {
            map.serialize_entry("exposure", v)?;
        }
        if let Some(ref v) = self.high_dynamic_range {
            map.serialize_entry("highDynamicRange", v)?;
        }
        if let Some(ref v) = self.levels {
            map.serialize_entry("levels", v)?;
        }
        if let Some(ref v) = self.curves_all() {
            map.serialize_entry("curves", v)?;
        }
        if let Some(ref v) = self.geometry {
            map.serialize_entry("geometry", v)?;
        }
        if let Some(ref v) = self.color_balance {
            map.serialize_entry("colorBalance", v)?;
        }
        if let Some(ref v) = self.color_editor {
            map.serialize_entry("colorEditor", v)?;
        }
        if let Some(ref v) = self.black_and_white {
            map.serialize_entry("blackAndWhite", v)?;
        }
        if let Some(ref v) = self.luts {
            map.serialize_entry("luts", v)?;
        }
        if let Some(ref v) = self.look_match {
            map.serialize_entry("lookMatch", v)?;
        }
        if let Some(ref v) = self.look_match_provenance {
            map.serialize_entry("lookMatchProvenance", v)?;
        }
        if let Some(ref v) = self.clarity {
            map.serialize_entry("clarity", v)?;
        }
        if let Some(ref v) = self.dehaze {
            map.serialize_entry("dehaze", v)?;
        }
        if let Some(ref v) = self.vignette_full() {
            map.serialize_entry("vignette", v)?;
        }
        if let Some(ref v) = self.sharpening {
            map.serialize_entry("sharpening", v)?;
        }
        if let Some(ref v) = self.noise_reduction {
            map.serialize_entry("noiseReduction", v)?;
        }
        if let Some(ref v) = self.grain_full() {
            map.serialize_entry("grain", v)?;
        }
        if let Some(ref v) = self.purple_fringe {
            map.serialize_entry("purpleFringe", v)?;
        }
        if let Some(ref v) = self.moire {
            map.serialize_entry("moire", v)?;
        }
        if let Some(ref v) = self.lens {
            map.serialize_entry("lens", v)?;
        }
        if let Some(ref v) = self.keystone {
            map.serialize_entry("keystone", v)?;
        }
        if let Some(ref ml) = self.mask_layers {
            map.serialize_entry("layers", ml)?;
        } else if let Some(ref ls) = self.layers {
            let converted: Vec<MaskLayer> = ls.iter().map(Layer::to_mask_layer).collect();
            map.serialize_entry("layers", &converted)?;
        }
        if let Some(ref v) = self.smoothing {
            map.serialize_entry("smoothing", v)?;
        }
        if let Some(ref v) = self.monochrome {
            map.serialize_entry("monochrome", v)?;
        }
        if let Some(ref v) = self.protection {
            map.serialize_entry("protection", v)?;
        }
        if let Some(ref v) = self.adaptive_tone {
            map.serialize_entry("adaptiveTone", v)?;
        }
        if let Some(ref v) = self.burn_edges {
            map.serialize_entry("burnEdges", v)?;
        }
        for (k, v) in &self.extra {
            map.serialize_entry(k, v)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for EditRecipe {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut raw = serde_json::Map::<String, serde_json::Value>::deserialize(deserializer)?;
        let mut r = Self::default();

        fn take_val<T: for<'a> Deserialize<'a>, E: serde::de::Error>(
            map: &mut serde_json::Map<String, serde_json::Value>,
            key: &str,
        ) -> Result<Option<T>, E> {
            match map.remove(key) {
                None | Some(serde_json::Value::Null) => Ok(None),
                Some(v) => serde_json::from_value(v).map(Some).map_err(E::custom),
            }
        }

        fn take_lenient<T: for<'a> Deserialize<'a>>(
            map: &mut serde_json::Map<String, serde_json::Value>,
            key: &str,
        ) -> Option<T> {
            match map.remove(key) {
                None | Some(serde_json::Value::Null) => None,
                Some(v) => serde_json::from_value(v).ok(),
            }
        }

        if let Some(schema) = take_val::<u32, D::Error>(&mut raw, "schema")? {
            r.schema = schema;
        }
        if let Some(pv_val) = raw.remove("processVersion")
            && !pv_val.is_null()
        {
            match pv_val {
                serde_json::Value::String(s) if s.eq_ignore_ascii_case("v1") => {
                    r.process_version = ProcessVersion::V1;
                    r.unknown_process_version = None;
                }
                serde_json::Value::String(s) => {
                    r.process_version = ProcessVersion::CURRENT;
                    r.unknown_process_version = Some(s);
                }
                serde_json::Value::Number(n) if n.as_u64() == Some(1) => {
                    r.process_version = ProcessVersion::V1;
                    r.unknown_process_version = None;
                }
                serde_json::Value::Number(n) => {
                    r.process_version = ProcessVersion::CURRENT;
                    r.unknown_process_version = Some(format!("v{n}"));
                }
                _ => {
                    r.process_version = ProcessVersion::CURRENT;
                }
            }
        }
        r.base = take_val(&mut raw, "base")?;
        r.white_balance = take_val(&mut raw, "whiteBalance")?;
        r.exposure = take_val(&mut raw, "exposure")?;
        r.high_dynamic_range = take_val(&mut raw, "highDynamicRange")?;
        r.levels = take_val(&mut raw, "levels")?;

        if let Some(curves) = take_val::<Curves, D::Error>(&mut raw, "curves")? {
            r.curves = Some(ToneCurve { points: curves.rgb });
            let extra = CurvesExtra {
                luma: curves.luma,
                red: curves.red,
                green: curves.green,
                blue: curves.blue,
            };
            r.curves_extra = if extra.is_identity() { None } else { Some(extra) };
        }

        r.geometry = take_val(&mut raw, "geometry")?;
        r.color_balance = take_val(&mut raw, "colorBalance")?;
        r.color_editor = take_val(&mut raw, "colorEditor")?;
        r.black_and_white = take_val(&mut raw, "blackAndWhite")?;

        // `luts` preferred; read-only legacy single `"lut"` upgrades to 1-element `luts`.
        let luts_val = take_val::<Vec<LutEntry>, D::Error>(&mut raw, "luts")?;
        let legacy_lut = take_val::<LutEntry, D::Error>(&mut raw, "lut")?;
        r.luts = luts_val.or_else(|| legacy_lut.map(|l| vec![l]));

        r.look_match = take_lenient(&mut raw, "lookMatch");
        r.look_match_provenance = take_lenient(&mut raw, "lookMatchProvenance");
        r.clarity = take_val(&mut raw, "clarity")?;
        r.dehaze = take_val(&mut raw, "dehaze")?;

        if let Some(vf) = take_val::<VignetteFull, D::Error>(&mut raw, "vignette")? {
            r.vignette = Some(Vignette { amount: vf.amount, midpoint: vf.midpoint, feather: vf.feather });
            let geom = VignetteGeometry {
                roundness: vf.roundness,
                center_x: vf.center_x,
                center_y: vf.center_y,
            };
            r.vignette_geometry = if geom.is_default() { None } else { Some(geom) };
        }

        r.sharpening = take_val(&mut raw, "sharpening")?;
        r.noise_reduction = take_val(&mut raw, "noiseReduction")?;

        if let Some(gf) = take_val::<GrainFull, D::Error>(&mut raw, "grain")? {
            r.grain = Some(Grain { amount: gf.amount, size: gf.granularity, seed: gf.seed });
            let style = GrainStyle { kind: gf.kind, hardness: gf.hardness };
            r.grain_style = if style.is_default() { None } else { Some(style) };
        }

        r.purple_fringe = take_val(&mut raw, "purpleFringe")?;
        r.moire = take_val(&mut raw, "moire")?;
        r.lens = take_val(&mut raw, "lens")?;
        r.keystone = take_val(&mut raw, "keystone")?;

        if let Some(layers_val) = raw.remove("layers")
            && !layers_val.is_null()
        {
            let arr = layers_val
                .as_array()
                .ok_or_else(|| serde::de::Error::custom("expected array for layers"))?;
            let mut decoded = Vec::with_capacity(arr.len());
            for elem in arr {
                if layers::is_legacy_m4_layer_json(elem) {
                    let legacy: Layer = serde_json::from_value(elem.clone()).map_err(serde::de::Error::custom)?;
                    decoded.push(legacy.to_mask_layer());
                } else {
                    let swift: MaskLayer = serde_json::from_value(elem.clone()).map_err(serde::de::Error::custom)?;
                    decoded.push(swift);
                }
            }
            r.mask_layers = Some(decoded);
        }

        r.smoothing = take_lenient(&mut raw, "smoothing");
        r.monochrome = take_lenient(&mut raw, "monochrome");
        r.protection = take_lenient(&mut raw, "protection");
        r.adaptive_tone = take_lenient(&mut raw, "adaptiveTone");
        r.burn_edges = take_lenient(&mut raw, "burnEdges");

        for (k, v) in raw {
            r.extra.insert(k, v);
        }

        Ok(r)
    }
}

// ---- Undo/redo history -----------------------------------------------------------

/// Bounded non-destructive undo/redo history for a photo's [`EditRecipe`].
#[derive(Clone, Debug)]
pub struct EditHistory {
    states: Vec<EditRecipe>,
    cursor: usize,
    limit: usize,
    /// Process-unique stamp, renewed whenever `states` change (`new`, `push`),
    /// so callers can cache derived data such as `step_labels`.
    revision: u64,
}

static HISTORY_REVISION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn next_history_revision() -> u64 {
    HISTORY_REVISION.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl Default for EditHistory {
    fn default() -> Self {
        Self::new(EditRecipe::default())
    }
}

impl EditHistory {
    pub const DEFAULT_LIMIT: usize = 128;

    pub fn new(initial: EditRecipe) -> Self {
        Self { states: vec![initial.normalized()], cursor: 0, limit: Self::DEFAULT_LIMIT, revision: next_history_revision() }
    }

    pub fn current(&self) -> &EditRecipe {
        &self.states[self.cursor]
    }

    pub fn can_undo(&self) -> bool {
        self.cursor > 0
    }

    pub fn can_redo(&self) -> bool {
        self.cursor + 1 < self.states.len()
    }

    /// Pushes a new recipe state if it differs from the current normalized state.
    pub fn push(&mut self, recipe: EditRecipe) -> bool {
        let norm = recipe.normalized();
        if self.states[self.cursor] == norm {
            return false;
        }
        self.states.truncate(self.cursor + 1);
        self.states.push(norm);
        if self.states.len() > self.limit {
            let excess = self.states.len() - self.limit;
            self.states.drain(0..excess);
        }
        self.cursor = self.states.len() - 1;
        self.revision = next_history_revision();
        true
    }

    /// Stamp that changes whenever the stored states do (not on undo/redo).
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn undo(&mut self) -> Option<&EditRecipe> {
        if self.cursor == 0 {
            return None;
        }
        self.cursor -= 1;
        Some(&self.states[self.cursor])
    }

    pub fn redo(&mut self) -> Option<&EditRecipe> {
        if self.cursor + 1 >= self.states.len() {
            return None;
        }
        self.cursor += 1;
        Some(&self.states[self.cursor])
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn jump(&mut self, index: usize) -> Option<&EditRecipe> {
        if index >= self.states.len() {
            return None;
        }
        self.cursor = index;
        Some(&self.states[self.cursor])
    }

    /// Short human-readable description for each history step, comparing each
    /// state against the preceding one.
    pub fn step_labels(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(self.states.len());
        for (idx, state) in self.states.iter().enumerate() {
            if idx == 0 {
                out.push(if state.is_identity() { "Original".to_owned() } else { "Initial Edit".to_owned() });
                continue;
            }
            let prev = &self.states[idx - 1];
            let mut changed = Vec::new();
            if state.base != prev.base {
                changed.push("Base");
            }
            if state.white_balance != prev.white_balance {
                changed.push("White Balance");
            }
            if state.exposure != prev.exposure {
                changed.push("Exposure");
            }
            if state.high_dynamic_range != prev.high_dynamic_range {
                changed.push("HDR");
            }
            if state.levels != prev.levels {
                changed.push("Levels");
            }
            if state.curves != prev.curves || state.curves_extra != prev.curves_extra {
                changed.push("Tone Curve");
            }
            if state.geometry != prev.geometry {
                changed.push("Crop & Rotate");
            }
            if state.color_balance != prev.color_balance {
                changed.push("Color Balance");
            }
            if state.color_editor != prev.color_editor {
                changed.push("Color Editor");
            }
            if state.black_and_white != prev.black_and_white {
                changed.push("B&W");
            }
            if state.luts != prev.luts {
                changed.push("LUT");
            }
            if state.look_match != prev.look_match {
                changed.push("Look Match");
            }
            if state.clarity != prev.clarity {
                changed.push("Clarity");
            }
            if state.dehaze != prev.dehaze {
                changed.push("Dehaze");
            }
            if state.vignette != prev.vignette || state.vignette_geometry != prev.vignette_geometry {
                changed.push("Vignette");
            }
            if state.sharpening != prev.sharpening {
                changed.push("Sharpening");
            }
            if state.noise_reduction != prev.noise_reduction {
                changed.push("Noise Reduction");
            }
            if state.grain != prev.grain || state.grain_style != prev.grain_style {
                changed.push("Grain");
            }
            if state.purple_fringe != prev.purple_fringe {
                changed.push("Purple Fringe");
            }
            if state.moire != prev.moire {
                changed.push("Moiré");
            }
            if state.lens != prev.lens {
                changed.push("Lens");
            }
            if state.keystone != prev.keystone {
                changed.push("Keystone");
            }
            if state.layers != prev.layers || state.mask_layers != prev.mask_layers {
                changed.push("Masks");
            }
            if state.smoothing != prev.smoothing {
                changed.push("Smoothing");
            }
            if state.monochrome != prev.monochrome {
                changed.push("Monochrome");
            }
            if state.protection != prev.protection {
                changed.push("Protection");
            }
            if state.adaptive_tone != prev.adaptive_tone {
                changed.push("Adaptive Tone");
            }
            if state.burn_edges != prev.burn_edges {
                changed.push("Burn Edges");
            }

            if state.is_identity() {
                out.push("Reset All".to_owned());
            } else if changed.is_empty() {
                out.push(format!("Step {idx}"));
            } else if changed.len() <= 2 {
                out.push(changed.join(" + "));
            } else {
                out.push(format!("{} (+{})", changed[0], changed.len() - 1));
            }
        }
        out
    }

    pub fn len(&self) -> usize {
        self.states.len()
    }

    pub fn is_empty(&self) -> bool {
        self.states.is_empty()
    }
}
