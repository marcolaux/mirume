//! Versioned non-destructive edit recipes and undo/redo history.
//!
//! - **Versioned processing (Design Rule 6):** every edit records its
//!   [`ProcessVersion`] (`V1` is frozen once shipped) so future look improvements
//!   never silently alter existing edited photographs.
//! - **Swift compatibility:** JSON field names follow Swift's `EditRecipe`
//!   camelCase schema (`whiteBalance`, `exposure`, `highDynamicRange`, `clarity`,
//!   `levels`, `curves`, `blackAndWhite`, `dehaze`, `vignette`, `grain`, `layers`).
//!   Unknown Swift tool groups (such as `lookMatch`, `keystone`, `lens`, `luts`)
//!   are preserved verbatim in `extra` so loading and saving never drops them.
//! - **Canonical encoding:** sorted keys, unescaped `/`, and SHA-256 hex digest
//!   (`content_hash`), matching Swift `EditRecipe` and `.mirume-team`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Frozen processing engine version. Every saved recipe records which version
/// rendered it so old edits keep their exact look.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(u32)]
pub enum ProcessVersion {
    #[default]
    #[serde(rename = "v1")]
    V1 = 1,
}

impl ProcessVersion {
    pub const CURRENT: Self = Self::V1;

    pub fn as_u32(self) -> u32 {
        self as u32
    }
}

fn default_schema() -> u32 {
    EditRecipe::CURRENT_SCHEMA
}

/// Complete non-destructive edit recipe for a photo.
///
/// Every tool group is optional (`None` = untouched). [`EditRecipe::normalized`]
/// strips any group equal to its default so "touched then reset" hashes
/// identically to "never touched".
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditRecipe {
    #[serde(default = "default_schema")]
    pub schema: u32,
    #[serde(default)]
    pub process_version: ProcessVersion,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub white_balance: Option<WhiteBalance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exposure: Option<Exposure>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub high_dynamic_range: Option<HighDynamicRange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clarity: Option<Clarity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub levels: Option<Levels>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub curves: Option<ToneCurve>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub black_and_white: Option<BlackAndWhite>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dehaze: Option<Dehaze>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vignette: Option<Vignette>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grain: Option<Grain>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layers: Option<Vec<Layer>>,
    /// Unknown Swift or future tool groups preserved verbatim across round-trips.
    #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl Default for EditRecipe {
    fn default() -> Self {
        Self {
            schema: Self::CURRENT_SCHEMA,
            process_version: ProcessVersion::CURRENT,
            white_balance: None,
            exposure: None,
            high_dynamic_range: None,
            clarity: None,
            levels: None,
            curves: None,
            black_and_white: None,
            dehaze: None,
            vignette: None,
            grain: None,
            layers: None,
            extra: BTreeMap::new(),
        }
    }
}

impl EditRecipe {
    pub const CURRENT_SCHEMA: u32 = 1;

    /// Returns a canonicalised copy with default/identity tool groups stripped.
    pub fn normalized(&self) -> Self {
        let mut c = self.clone();
        c.schema = Self::CURRENT_SCHEMA;
        if c.white_balance.as_ref().is_some_and(WhiteBalance::is_identity) {
            c.white_balance = None;
        }
        if c.exposure.as_ref().is_some_and(Exposure::is_identity) {
            c.exposure = None;
        }
        if c.high_dynamic_range.as_ref().is_some_and(HighDynamicRange::is_identity) {
            c.high_dynamic_range = None;
        }
        if c.clarity.as_ref().is_some_and(Clarity::is_identity) {
            c.clarity = None;
        }
        if c.levels.as_ref().is_some_and(Levels::is_identity) {
            c.levels = None;
        }
        if c.curves.as_ref().is_some_and(ToneCurve::is_identity) {
            c.curves = None;
        }
        if c.black_and_white.as_ref().is_some_and(BlackAndWhite::is_identity) {
            c.black_and_white = None;
        }
        if c.dehaze.as_ref().is_some_and(Dehaze::is_identity) {
            c.dehaze = None;
        }
        if c.vignette.as_ref().is_some_and(Vignette::is_identity) {
            c.vignette = None;
        }
        if c.grain.as_ref().is_some_and(Grain::is_identity) {
            c.grain = None;
        }
        if let Some(layers) = &mut c.layers {
            layers.retain(|l| !l.is_identity());
            if layers.is_empty() {
                c.layers = None;
            }
        }
        c
    }

    /// True when this recipe makes no visual change (ignoring unknown `extra`
    /// groups only if `extra` is also empty).
    pub fn is_identity(&self) -> bool {
        let n = self.normalized();
        n.white_balance.is_none()
            && n.exposure.is_none()
            && n.high_dynamic_range.is_none()
            && n.clarity.is_none()
            && n.levels.is_none()
            && n.curves.is_none()
            && n.black_and_white.is_none()
            && n.dehaze.is_none()
            && n.vignette.is_none()
            && n.grain.is_none()
            && n.layers.is_none()
            && n.extra.is_empty()
    }

    /// True when none of the active Rust develop tools are set (even if an
    /// unknown Swift `extra` field exists).
    pub fn is_visually_neutral(&self) -> bool {
        let n = self.normalized();
        n.white_balance.is_none()
            && n.exposure.is_none()
            && n.high_dynamic_range.is_none()
            && n.clarity.is_none()
            && n.levels.is_none()
            && n.curves.is_none()
            && n.black_and_white.is_none()
            && n.dehaze.is_none()
            && n.vignette.is_none()
            && n.grain.is_none()
            && n.layers.is_none()
    }

    /// Canonical UTF-8 JSON bytes with recursively sorted keys and unescaped `/`.
    pub fn canonical_json_bytes(&self) -> Result<Vec<u8>, serde_json::Error> {
        let norm = self.normalized();
        let val = serde_json::to_value(&norm)?;
        Ok(mirume_core::team::canonical_json_bytes(&val))
    }

    /// Decodes a recipe from JSON bytes (tolerant of Swift-era recipes).
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(bytes)
    }

    /// Stable SHA-256 hex digest of the canonical encoding (matches Swift's
    /// `EditRecipe.contentHash`).
    pub fn content_hash(&self) -> String {
        let mut visual = self.normalized();
        visual.extra.remove("lookMatchProvenance");
        let bytes = visual.canonical_json_bytes().unwrap_or_default();
        let digest = Sha256::digest(&bytes);
        let mut out = String::with_capacity(64);
        for b in digest {
            use std::fmt::Write;
            let _ = write!(&mut out, "{b:02x}");
        }
        out
    }
}

// ---- Tool groups -----------------------------------------------------------------

/// White balance in Kelvin (`2000..=50000`, D65 = 6500) and green–magenta tint (`-150..=150`).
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

    pub fn is_identity(&self) -> bool {
        let t_neutral = self.temperature.is_none_or(|t| (t - Self::NEUTRAL_TEMP).abs() < 1e-3);
        let tint_neutral = self.tint.is_none_or(|t| t.abs() < 1e-3);
        t_neutral && tint_neutral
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
        self.exposure.abs() < 1e-5
            && self.contrast.abs() < 1e-5
            && self.brightness.abs() < 1e-5
            && self.saturation.abs() < 1e-5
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
        self.highlights.abs() < 1e-5
            && self.shadows.abs() < 1e-5
            && self.whites.abs() < 1e-5
            && self.blacks.abs() < 1e-5
    }
}

/// Which local-contrast operator shapes clarity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ClarityMode {
    /// Fast Local Laplacian (Aubry et al. 2014) — halo-free multi-scale clarity.
    #[default]
    LocalLaplacian,
    /// Self-guided filter detail enhancement (He, Sun & Tang 2013 / He & Sun 2015).
    Guided,
    /// Plain box blur base (diagnostic / halo comparison only).
    Blur,
}

fn default_radius() -> f64 {
    256.0
}

fn default_eps() -> f64 {
    0.05
}

fn default_sigma_r() -> f64 {
    1.2
}

/// Local contrast, base compression, and structure.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Clarity {
    /// Clarity strength `-100..=100`.
    #[serde(default)]
    pub amount: f64,
    /// Fine structure `-100..=100` (guided high-frequency detail).
    #[serde(default)]
    pub structure: f64,
    /// Base compression toward mid-grey `0..=100`.
    #[serde(default)]
    pub compress: f64,
    /// Guided base radius in source pixels (default 256).
    #[serde(default = "default_radius")]
    pub radius: f64,
    /// Guided filter edge variance in stops² (default 0.05).
    #[serde(default = "default_eps")]
    pub eps: f64,
    /// Local Laplacian range sigma in stops (default 1.2).
    #[serde(default = "default_sigma_r")]
    pub sigma_r: f64,
    #[serde(default)]
    pub mode: ClarityMode,
}

impl Default for Clarity {
    fn default() -> Self {
        Self {
            amount: 0.0,
            structure: 0.0,
            compress: 0.0,
            radius: default_radius(),
            eps: default_eps(),
            sigma_r: default_sigma_r(),
            mode: ClarityMode::LocalLaplacian,
        }
    }
}

impl Clarity {
    pub fn is_identity(&self) -> bool {
        self.amount.abs() < 1e-5 && self.structure.abs() < 1e-5 && self.compress.abs() < 1e-5
    }
}

fn default_one() -> f64 {
    1.0
}

/// Master luminance levels (display-like 0..1 endpoints + midtone gamma).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Levels {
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

impl Default for Levels {
    fn default() -> Self {
        Self { input_black: 0.0, input_white: 1.0, midtone: 1.0, output_black: 0.0, output_white: 1.0 }
    }
}

impl Levels {
    pub fn is_identity(&self) -> bool {
        self.input_black.abs() < 1e-5
            && (self.input_white - 1.0).abs() < 1e-5
            && (self.midtone - 1.0).abs() < 1e-5
            && self.output_black.abs() < 1e-5
            && (self.output_white - 1.0).abs() < 1e-5
    }
}

/// One control point on a master tone curve (`0..=1` in both axes).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CurvePoint {
    pub x: f64,
    pub y: f64,
}

/// Monotone cubic tone curve baked to a 256-entry LUT shared by GPU and CPU.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToneCurve {
    pub points: Vec<CurvePoint>,
}

impl Default for ToneCurve {
    fn default() -> Self {
        Self { points: vec![CurvePoint { x: 0.0, y: 0.0 }, CurvePoint { x: 1.0, y: 1.0 }] }
    }
}

impl ToneCurve {
    pub fn is_identity(&self) -> bool {
        if self.points.len() < 2 {
            return true;
        }
        let first = self.points[0];
        let last = self.points[self.points.len() - 1];
        first.x.abs() < 1e-5
            && (last.x - 1.0).abs() < 1e-5
            && self.points.iter().all(|p| (p.x - p.y).abs() < 1e-5)
    }
}

/// 6-hue Black & White mixer with optional split/monochrome tint.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlackAndWhite {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub red: f64,
    #[serde(default)]
    pub yellow: f64,
    #[serde(default)]
    pub green: f64,
    #[serde(default)]
    pub cyan: f64,
    #[serde(default)]
    pub blue: f64,
    #[serde(default)]
    pub magenta: f64,
    /// Toning hue in degrees `0..360` (e.g. 42° sepia, 215° selenium/cyan).
    #[serde(default)]
    pub tone_hue: f64,
    /// Toning strength `0..=100`.
    #[serde(default)]
    pub tone_strength: f64,
}

impl BlackAndWhite {
    pub fn is_identity(&self) -> bool {
        !self.enabled
            && self.red.abs() < 1e-5
            && self.yellow.abs() < 1e-5
            && self.green.abs() < 1e-5
            && self.cyan.abs() < 1e-5
            && self.blue.abs() < 1e-5
            && self.magenta.abs() < 1e-5
            && self.tone_strength.abs() < 1e-5
    }
}

/// Base-relative atmospheric dehaze `-100..=100`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Dehaze {
    #[serde(default)]
    pub amount: f64,
}

impl Dehaze {
    pub fn is_identity(&self) -> bool {
        self.amount.abs() < 1e-5
    }
}

fn default_fifty() -> f64 {
    50.0
}

/// Radial exposure vignette (`amount`: `-100..=100`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Vignette {
    #[serde(default)]
    pub amount: f64,
    #[serde(default = "default_fifty")]
    pub midpoint: f64,
    #[serde(default = "default_fifty")]
    pub feather: f64,
}

impl Default for Vignette {
    fn default() -> Self {
        Self { amount: 0.0, midpoint: 50.0, feather: 50.0 }
    }
}

impl Vignette {
    pub fn is_identity(&self) -> bool {
        self.amount.abs() < 1e-5
    }
}

fn default_grain_size() -> f64 {
    25.0
}

/// Seeded procedural film grain in image pixel space (zoom & tile invariant).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Grain {
    /// `0..=100`.
    #[serde(default)]
    pub amount: f64,
    /// `0..=100`, default 25.
    #[serde(default = "default_grain_size")]
    pub size: f64,
    #[serde(default)]
    pub seed: u32,
}

impl Default for Grain {
    fn default() -> Self {
        Self { amount: 0.0, size: default_grain_size(), seed: 0 }
    }
}

impl Grain {
    pub fn is_identity(&self) -> bool {
        self.amount.abs() < 1e-5
    }
}

// ---- Local masks and layers ------------------------------------------------------

/// Geometric or tonal mask evaluated in normalised `[0, 1]` image coordinates.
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
        #[serde(default = "default_feather")]
        feather: f32,
        #[serde(default)]
        invert: bool,
    },
    /// Smooth luminance range mask in display-like `[0, 1]` luminance.
    LuminanceRange {
        low: f32,
        high: f32,
        #[serde(default = "default_luma_feather")]
        feather: f32,
        #[serde(default)]
        invert: bool,
    },
}

fn default_feather() -> f32 {
    0.5
}

fn default_luma_feather() -> f32 {
    0.15
}

/// Per-layer local adjustments blended through the layer's [`Mask`].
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

fn default_true() -> bool {
    true
}

/// One masked local adjustment layer.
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
}

// ---- Undo/redo history -----------------------------------------------------------

/// Bounded non-destructive undo/redo history for a photo's [`EditRecipe`].
#[derive(Clone, Debug)]
pub struct EditHistory {
    states: Vec<EditRecipe>,
    cursor: usize,
    limit: usize,
}

impl Default for EditHistory {
    fn default() -> Self {
        Self::new(EditRecipe::default())
    }
}

impl EditHistory {
    pub const DEFAULT_LIMIT: usize = 128;

    pub fn new(initial: EditRecipe) -> Self {
        Self { states: vec![initial.normalized()], cursor: 0, limit: Self::DEFAULT_LIMIT }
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
        true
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
            if state.white_balance != prev.white_balance {
                changed.push("White Balance");
            }
            if state.exposure != prev.exposure {
                changed.push("Exposure");
            }
            if state.high_dynamic_range != prev.high_dynamic_range {
                changed.push("HDR");
            }
            if state.clarity != prev.clarity {
                changed.push("Clarity");
            }
            if state.levels != prev.levels {
                changed.push("Levels");
            }
            if state.curves != prev.curves {
                changed.push("Tone Curve");
            }
            if state.black_and_white != prev.black_and_white {
                changed.push("B&W");
            }
            if state.dehaze != prev.dehaze {
                changed.push("Dehaze");
            }
            if state.vignette != prev.vignette {
                changed.push("Vignette");
            }
            if state.grain != prev.grain {
                changed.push("Grain");
            }
            if state.layers != prev.layers {
                changed.push("Masks");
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recipe_normalizes_and_preserves_swift_extra() {
        let swift_json = br#"{"exposure":{"exposure":0.75,"contrast":10,"brightness":0,"saturation":0},"lookMatch":{"strength":0.5},"schema":1}"#;
        let mut r = EditRecipe::from_json_bytes(swift_json).unwrap();
        assert_eq!(r.process_version, ProcessVersion::V1);
        assert!(r.extra.contains_key("lookMatch"));
        assert!((r.exposure.unwrap().exposure - 0.75).abs() < 1e-6);

        // Resetting exposure to defaults strips `exposure` but keeps `lookMatch`.
        r.exposure = Some(Exposure::default());
        let norm = r.normalized();
        assert!(norm.exposure.is_none());
        assert!(norm.extra.contains_key("lookMatch"));
        assert!(norm.is_visually_neutral());
        assert!(!norm.is_identity());

        // Round-trip canonical JSON has sorted keys.
        let bytes = norm.canonical_json_bytes().unwrap();
        let text = std::str::from_utf8(&bytes).unwrap();
        assert!(text.contains("\"lookMatch\""));
        assert!(text.contains("\"processVersion\":\"v1\""));
    }

    #[test]
    fn history_undo_redo_works() {
        let mut h = EditHistory::default();
        assert!(!h.can_undo());
        assert!(!h.can_redo());

        let r1 = EditRecipe { exposure: Some(Exposure { exposure: 1.0, ..Default::default() }), ..Default::default() };
        assert!(h.push(r1.clone()));
        assert!(!h.push(r1)); // duplicate ignored

        let r2 = EditRecipe { exposure: Some(Exposure { exposure: -0.5, ..Default::default() }), ..Default::default() };
        assert!(h.push(r2));

        assert!(h.can_undo());
        let u = h.undo().unwrap();
        assert!((u.exposure.unwrap().exposure - 1.0).abs() < 1e-6);
        assert!(h.can_redo());
        let u0 = h.undo().unwrap();
        assert!(u0.is_identity());
        assert!(h.undo().is_none());

        let r = h.redo().unwrap();
        assert!((r.exposure.unwrap().exposure - 1.0).abs() < 1e-6);
    }

    #[test]
    fn tone_curve_shifted_endpoints_are_not_identity() {
        assert!(ToneCurve::default().is_identity());
        let crushed = ToneCurve { points: vec![CurvePoint { x: 0.2, y: 0.0 }, CurvePoint { x: 1.0, y: 1.0 }] };
        assert!(!crushed.is_identity());
        let clamped_diag = ToneCurve { points: vec![CurvePoint { x: 0.2, y: 0.2 }, CurvePoint { x: 1.0, y: 1.0 }] };
        assert!(!clamped_diag.is_identity());
        let clipped_hi = ToneCurve { points: vec![CurvePoint { x: 0.0, y: 0.0 }, CurvePoint { x: 0.85, y: 1.0 }] };
        assert!(!clipped_hi.is_identity());
    }
}
