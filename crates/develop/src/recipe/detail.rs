//! Detail and optics tool groups: Clarity, Dehaze, Vignette, Burn Edges,
//! Sharpening, Noise Reduction, Film Grain, Purple Fringing, Moiré, Lens
//! Correction, and Keystone.
//!
//! Matches Swift `MirumeCore/EditRecipe+Detail.swift` while retaining M4
//! compatibility fields for downstream `crates/ui` and `crates/session`.

use serde::{Deserialize, Deserializer, Serialize};

fn default_fifty() -> f64 {
    50.0
}

fn default_one() -> f64 {
    1.0
}

fn default_hundred() -> f64 {
    100.0
}

fn default_clarity_radius() -> f64 {
    256.0
}

fn default_clarity_eps() -> f64 {
    0.05
}

fn default_clarity_sigma_r() -> f64 {
    1.2
}

fn is_zero_f64(v: &f64) -> bool {
    *v == 0.0
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

fn is_default_clarity_radius(v: &f64) -> bool {
    (*v - default_clarity_radius()).abs() < 1e-9
}

fn is_default_clarity_eps(v: &f64) -> bool {
    (*v - default_clarity_eps()).abs() < 1e-9
}

fn is_default_clarity_sigma_r(v: &f64) -> bool {
    (*v - default_clarity_sigma_r()).abs() < 1e-9
}

fn is_default_clarity_mode(m: &ClarityMode) -> bool {
    *m == ClarityMode::LocalLaplacian
}

// ---- Clarity ---------------------------------------------------------------------

/// Swift `EditRecipe.Clarity.Method`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ClarityMethod {
    /// Local contrast on luminance only, saturation untouched.
    #[default]
    Natural,
    /// Stronger, with the saturation that comes with contrast.
    Punch,
    /// Like natural, gentler on already contrasty edges.
    Neutral,
}

fn de_clarity_method<'de, D: Deserializer<'de>>(deserializer: D) -> Result<ClarityMethod, D::Error> {
    let raw = Option::<String>::deserialize(deserializer)?;
    Ok(match raw.as_deref() {
        Some("natural") => ClarityMethod::Natural,
        Some("punch") => ClarityMethod::Punch,
        Some("neutral") => ClarityMethod::Neutral,
        _ => ClarityMethod::Natural,
    })
}

/// Which local-contrast operator shapes clarity in the Rust engine.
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

/// Local contrast (clarity) and fine detail (structure).
///
/// Serializes Swift's exact keys (`method`, `clarity`, `structure`) when Rust
/// M4 tuning fields (`compress`, `radius`, `eps`, `sigma_r`, `mode`) are at
/// their defaults, and transparently decodes both Swift (`clarity`) and M4
/// (`amount`) JSON.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Clarity {
    #[serde(default, deserialize_with = "de_clarity_method")]
    pub method: ClarityMethod,
    /// Clarity strength `-100..=100` (serialized as `"clarity"`, accepts alias `"amount"`).
    #[serde(rename = "clarity", alias = "amount", default)]
    pub amount: f64,
    /// Fine structure `-100..=100`.
    #[serde(default)]
    pub structure: f64,
    /// Base compression toward mid-grey `0..=100` (M4 Rust extension).
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub compress: f64,
    /// Guided base radius in source pixels (default 256; M4 Rust extension).
    #[serde(default = "default_clarity_radius", skip_serializing_if = "is_default_clarity_radius")]
    pub radius: f64,
    /// Guided filter edge variance in stops² (default 0.05; M4 Rust extension).
    #[serde(default = "default_clarity_eps", skip_serializing_if = "is_default_clarity_eps")]
    pub eps: f64,
    /// Local Laplacian range sigma in stops (default 1.2; M4 Rust extension).
    #[serde(default = "default_clarity_sigma_r", skip_serializing_if = "is_default_clarity_sigma_r")]
    pub sigma_r: f64,
    /// Local-contrast operator mode (M4 Rust extension).
    #[serde(default, skip_serializing_if = "is_default_clarity_mode")]
    pub mode: ClarityMode,
}

impl Default for Clarity {
    fn default() -> Self {
        Self {
            method: ClarityMethod::Natural,
            amount: 0.0,
            structure: 0.0,
            compress: 0.0,
            radius: default_clarity_radius(),
            eps: default_clarity_eps(),
            sigma_r: default_clarity_sigma_r(),
            mode: ClarityMode::LocalLaplacian,
        }
    }
}

impl Clarity {
    pub fn is_identity(&self) -> bool {
        self.amount.abs() < 1e-5 && self.structure.abs() < 1e-5 && self.compress.abs() < 1e-5
    }

    /// True when every field matches its default (used by `EditRecipe::normalized()`).
    pub fn is_default(&self) -> bool {
        self.method == ClarityMethod::Natural
            && self.amount.abs() < 1e-9
            && self.structure.abs() < 1e-9
            && self.compress.abs() < 1e-9
            && is_default_clarity_radius(&self.radius)
            && is_default_clarity_eps(&self.eps)
            && is_default_clarity_sigma_r(&self.sigma_r)
            && self.mode == ClarityMode::LocalLaplacian
    }
}

// ---- Dehaze ----------------------------------------------------------------------

/// Atmospheric dehaze `-100..=100`.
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

// ---- Vignette --------------------------------------------------------------------

/// Post-crop radial vignette core fields (`amount`, `midpoint`, `feather`).
///
/// Swift's additional geometry parameters (`roundness`, `centerX`, `centerY`)
/// live in [`VignetteGeometry`] on [`crate::EditRecipe`] and are merged into
/// the single `"vignette"` JSON object so existing 3-field struct initializers
/// in `crates/ui` remain 100% compatible.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Vignette {
    /// `-100..=100`; negative darkens the corners.
    #[serde(default)]
    pub amount: f64,
    /// `0..=100`, default `50`.
    #[serde(default = "default_fifty")]
    pub midpoint: f64,
    /// `0..=100`, default `50`.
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

/// Additional Swift vignette geometry fields (`roundness`, `centerX`, `centerY`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VignetteGeometry {
    /// `-100..=100`: `-100` follows frame aspect, `100` is a circle.
    #[serde(default)]
    pub roundness: f64,
    /// `-100..=100`.
    #[serde(default)]
    pub center_x: f64,
    /// `-100..=100`.
    #[serde(default)]
    pub center_y: f64,
}

impl VignetteGeometry {
    pub fn is_default(&self) -> bool {
        self.roundness.abs() < 1e-9 && self.center_x.abs() < 1e-9 && self.center_y.abs() < 1e-9
    }
}

/// Complete 6-field Swift `EditRecipe.Vignette` view (used for wire JSON and ergonomic access).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VignetteFull {
    #[serde(default)]
    pub amount: f64,
    #[serde(default = "default_fifty")]
    pub midpoint: f64,
    #[serde(default)]
    pub roundness: f64,
    #[serde(default = "default_fifty")]
    pub feather: f64,
    #[serde(default)]
    pub center_x: f64,
    #[serde(default)]
    pub center_y: f64,
}

impl Default for VignetteFull {
    fn default() -> Self {
        Self {
            amount: 0.0,
            midpoint: 50.0,
            roundness: 0.0,
            feather: 50.0,
            center_x: 0.0,
            center_y: 0.0,
        }
    }
}

impl VignetteFull {
    pub const CENTER_MIN: f64 = -100.0;
    pub const CENTER_MAX: f64 = 100.0;

    pub fn is_identity(&self) -> bool {
        self.amount == 0.0
    }

    pub fn is_default(&self) -> bool {
        self.amount.abs() < 1e-9
            && (self.midpoint - 50.0).abs() < 1e-9
            && self.roundness.abs() < 1e-9
            && (self.feather - 50.0).abs() < 1e-9
            && self.center_x.abs() < 1e-9
            && self.center_y.abs() < 1e-9
    }
}

// ---- BurnEdges -------------------------------------------------------------------

/// One edge of [`BurnEdges`].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BurnEdge {
    /// `0..=100`: how dark the border gets.
    #[serde(default)]
    pub strength: f64,
    /// `0..=100`: how far in the burn reaches (default `50`).
    #[serde(default = "default_fifty")]
    pub size: f64,
    /// `0..=100`: edge softness (default `50`).
    #[serde(default = "default_fifty")]
    pub transition: f64,
}

impl Default for BurnEdge {
    fn default() -> Self {
        Self { strength: 0.0, size: 50.0, transition: 50.0 }
    }
}

impl BurnEdge {
    pub fn new(strength: f64, size: f64, transition: f64) -> Self {
        Self { strength, size, transition }
    }

    pub fn is_identity(&self) -> bool {
        self.strength <= 0.0 || self.size <= 0.0
    }
}

/// Print darkened from its four borders inwards.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BurnEdges {
    #[serde(default)]
    pub left: BurnEdge,
    #[serde(default)]
    pub right: BurnEdge,
    #[serde(default)]
    pub top: BurnEdge,
    #[serde(default)]
    pub bottom: BurnEdge,
}

impl BurnEdges {
    pub fn is_identity(&self) -> bool {
        self.left.is_identity()
            && self.right.is_identity()
            && self.top.is_identity()
            && self.bottom.is_identity()
    }
}

// ---- Sharpening ------------------------------------------------------------------

/// Luminance unsharp masking.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Sharpening {
    /// `0..=1000` (Capture One scale).
    #[serde(default)]
    pub amount: f64,
    /// Source pixels, `0.2..=2.5` (default `1`).
    #[serde(default = "default_one")]
    pub radius: f64,
    /// Contrast threshold, `0..=10` (default `1`).
    #[serde(default = "default_one")]
    pub threshold: f64,
    /// `0..=100`: halo suppression at strong edges.
    #[serde(default)]
    pub halo_suppression: f64,
}

impl Default for Sharpening {
    fn default() -> Self {
        Self { amount: 0.0, radius: 1.0, threshold: 1.0, halo_suppression: 0.0 }
    }
}

impl Sharpening {
    pub const AMOUNT_MIN: f64 = 0.0;
    pub const AMOUNT_MAX: f64 = 1000.0;
    pub const RADIUS_MIN: f64 = 0.2;
    pub const RADIUS_MAX: f64 = 2.5;
    pub const THRESHOLD_MIN: f64 = 0.0;
    pub const THRESHOLD_MAX: f64 = 10.0;

    pub fn is_identity(&self) -> bool {
        self.amount == 0.0
    }

    pub fn is_default(&self) -> bool {
        self.amount.abs() < 1e-9
            && (self.radius - 1.0).abs() < 1e-9
            && (self.threshold - 1.0).abs() < 1e-9
            && self.halo_suppression.abs() < 1e-9
    }
}

// ---- NoiseReduction --------------------------------------------------------------

/// `None` means "decoder's default" for RAW (and none otherwise); `Some(0.0)` means explicitly off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoiseReduction {
    /// `0..=100`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub luminance: Option<f64>,
    /// `0..=100`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<f64>,
    /// `0..=100`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<f64>,
}

impl NoiseReduction {
    pub fn is_default(&self) -> bool {
        self.luminance.is_none() && self.color.is_none() && self.detail.is_none()
    }

    pub fn is_identity(&self) -> bool {
        self.is_default()
    }
}

// ---- Grain -----------------------------------------------------------------------

/// Swift `EditRecipe.Grain.Kind`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GrainKind {
    #[default]
    Fine,
    Soft,
    Harsh,
    Film,
}

fn de_grain_kind<'de, D: Deserializer<'de>>(deserializer: D) -> Result<GrainKind, D::Error> {
    let raw = Option::<String>::deserialize(deserializer)?;
    Ok(match raw.as_deref() {
        Some("fine") => GrainKind::Fine,
        Some("soft") => GrainKind::Soft,
        Some("harsh") => GrainKind::Harsh,
        Some("film") => GrainKind::Film,
        _ => GrainKind::Fine,
    })
}

/// Seeded procedural film grain core fields (`amount`, `size` / granularity, `seed`).
///
/// Swift's `kind` and `hardness` live in [`GrainStyle`] on [`crate::EditRecipe`]
/// and merge into the single `"grain"` JSON object so 3-field initializers in
/// `crates/ui` remain 100% compatible.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Grain {
    /// `0..=100`.
    #[serde(default)]
    pub amount: f64,
    /// Grain size / granularity `0..=100` (default `50` matching Swift).
    #[serde(rename = "granularity", alias = "size", default = "default_fifty")]
    pub size: f64,
    /// Deterministic seed (M4 Rust extension, omitted when 0).
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub seed: u32,
}

impl Default for Grain {
    fn default() -> Self {
        Self { amount: 0.0, size: default_fifty(), seed: 0 }
    }
}

impl Grain {
    pub fn is_identity(&self) -> bool {
        self.amount.abs() < 1e-5
    }
}

/// Additional Swift grain fields (`kind`, `hardness`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrainStyle {
    #[serde(default, deserialize_with = "de_grain_kind")]
    pub kind: GrainKind,
    /// `-100..=100`, film kind only.
    #[serde(default)]
    pub hardness: f64,
}

impl GrainStyle {
    pub fn is_default(&self) -> bool {
        self.kind == GrainKind::Fine && self.hardness.abs() < 1e-9
    }
}

/// Complete Swift `EditRecipe.Grain` view (used for wire JSON and ergonomic access).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrainFull {
    #[serde(default, deserialize_with = "de_grain_kind")]
    pub kind: GrainKind,
    #[serde(default)]
    pub amount: f64,
    #[serde(alias = "size", default = "default_fifty")]
    pub granularity: f64,
    #[serde(default)]
    pub hardness: f64,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub seed: u32,
}

impl Default for GrainFull {
    fn default() -> Self {
        Self { kind: GrainKind::Fine, amount: 0.0, granularity: 50.0, hardness: 0.0, seed: 0 }
    }
}

impl GrainFull {
    pub fn is_identity(&self) -> bool {
        self.amount == 0.0
    }

    pub fn is_default(&self) -> bool {
        self.kind == GrainKind::Fine
            && self.amount.abs() < 1e-9
            && (self.granularity - 50.0).abs() < 1e-9
            && self.hardness.abs() < 1e-9
            && self.seed == 0
    }
}

// ---- PurpleFringe, Moire, LensCorrection, Keystone -------------------------------

/// Desaturates purple and magenta fringes along high-contrast edges (`0..=100`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PurpleFringe {
    #[serde(default)]
    pub amount: f64,
}

impl PurpleFringe {
    pub fn is_identity(&self) -> bool {
        self.amount.abs() < 1e-9
    }
}

/// RAW decoder moiré suppression (`0..=100`; `None` = decoder default, `Some(0.0)` = off).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Moire {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<f64>,
}

impl Moire {
    pub fn is_default(&self) -> bool {
        self.amount.is_none()
    }

    pub fn is_identity(&self) -> bool {
        self.is_default()
    }
}

/// Manual lens correction applied before geometry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LensCorrection {
    /// `-100..=100`.
    #[serde(default)]
    pub distortion: f64,
    /// `-100..=100`.
    #[serde(default)]
    pub red_cyan: f64,
    /// `-100..=100`.
    #[serde(default)]
    pub blue_yellow: f64,
    /// `-100..=100`.
    #[serde(default)]
    pub light_falloff: f64,
}

impl LensCorrection {
    pub fn is_default(&self) -> bool {
        self.distortion.abs() < 1e-9
            && self.red_cyan.abs() < 1e-9
            && self.blue_yellow.abs() < 1e-9
            && self.light_falloff.abs() < 1e-9
    }

    pub fn is_identity(&self) -> bool {
        self.is_default()
    }
}

/// Perspective (keystone) correction applied before straighten and crop.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Keystone {
    /// `-100..=100`.
    #[serde(default)]
    pub vertical: f64,
    /// `-100..=100`.
    #[serde(default)]
    pub horizontal: f64,
    /// `0..=100`, default `100`.
    #[serde(default = "default_hundred")]
    pub aspect: f64,
}

impl Default for Keystone {
    fn default() -> Self {
        Self { vertical: 0.0, horizontal: 0.0, aspect: 100.0 }
    }
}

impl Keystone {
    pub fn is_identity(&self) -> bool {
        self.vertical == 0.0 && self.horizontal == 0.0
    }

    pub fn is_default(&self) -> bool {
        self.vertical.abs() < 1e-9 && self.horizontal.abs() < 1e-9 && (self.aspect - 100.0).abs() < 1e-9
    }
}
