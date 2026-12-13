//! LUT stack and Match a Look tool groups.
//!
//! Matches Swift `MirumeCore/EditRecipe+LUT.swift` and `EditRecipe+LookMatch.swift`.

use serde::{Deserialize, Deserializer, Serialize};

fn default_true() -> bool {
    true
}

fn default_hundred() -> f64 {
    100.0
}

// ---- LUT -------------------------------------------------------------------------

/// The input encoding a 3D LUT expects (exact Swift rawValue strings).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LutDomain {
    #[default]
    #[serde(rename = "displaySRGB")]
    DisplaySrgb,
    #[serde(rename = "appleLog")]
    AppleLog,
    #[serde(rename = "sonySLog3")]
    SonySLog3,
    #[serde(rename = "sonySLog2")]
    SonySLog2,
    #[serde(rename = "panasonicVLog")]
    PanasonicVLog,
    #[serde(rename = "canonCLog3")]
    CanonCLog3,
    #[serde(rename = "nikonNLog")]
    NikonNLog,
    #[serde(rename = "fujiFLog2")]
    FujiFLog2,
    #[serde(rename = "djiDLogM")]
    DjiDLogM,
}

fn de_lut_domain<'de, D: Deserializer<'de>>(deserializer: D) -> Result<LutDomain, D::Error> {
    let raw = Option::<String>::deserialize(deserializer)?;
    Ok(match raw.as_deref() {
        Some("displaySRGB") => LutDomain::DisplaySrgb,
        Some("appleLog") => LutDomain::AppleLog,
        Some("sonySLog3") => LutDomain::SonySLog3,
        Some("sonySLog2") => LutDomain::SonySLog2,
        Some("panasonicVLog") => LutDomain::PanasonicVLog,
        Some("canonCLog3") => LutDomain::CanonCLog3,
        Some("nikonNLog") => LutDomain::NikonNLog,
        Some("fujiFLog2") => LutDomain::FujiFLog2,
        Some("djiDLogM") => LutDomain::DjiDLogM,
        _ => LutDomain::DisplaySrgb,
    })
}

/// One 3D LUT applied in the `luts` stack (up to [`LutEntry::MAX_STACK`] = 4).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LutEntry {
    /// SHA-256 hex digest of the `.cube` file bytes. Empty entries normalize away.
    #[serde(default)]
    pub digest: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, deserialize_with = "de_lut_domain")]
    pub input_domain: LutDomain,
    /// `0..=100` (default `100`).
    #[serde(default = "default_hundred")]
    pub intensity: f64,
    #[serde(default = "default_true")]
    pub is_enabled: bool,
}

impl Default for LutEntry {
    fn default() -> Self {
        Self {
            digest: String::new(),
            name: String::new(),
            input_domain: LutDomain::DisplaySrgb,
            intensity: 100.0,
            is_enabled: true,
        }
    }
}

impl LutEntry {
    pub const MAX_STACK: usize = 4;

    pub fn new(digest: impl Into<String>, name: impl Into<String>) -> Self {
        Self { digest: digest.into(), name: name.into(), ..Default::default() }
    }
}

/// Convenience alias matching Swift's `EditRecipe.LUT`.
pub type Lut = LutEntry;

// ---- LookMatch -------------------------------------------------------------------

/// Smooth 3D colour residual from Match a Look (20-term OKLab basis × 3 = 60 floats).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LookMatch {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub take: String,
    /// `0..=100` (default `100`).
    #[serde(default = "default_hundred")]
    pub strength: f64,
    #[serde(default = "default_true")]
    pub is_enabled: bool,
    /// 60 smooth basis coefficients (20 terms × `[dL, dA, dB]`).
    #[serde(default)]
    pub coefficients: Vec<f32>,
}

impl Default for LookMatch {
    fn default() -> Self {
        Self {
            name: String::new(),
            take: String::new(),
            strength: 100.0,
            is_enabled: true,
            coefficients: Vec::new(),
        }
    }
}

impl LookMatch {
    pub const COEFFICIENT_COUNT: usize = 60;

    pub fn is_identity(&self) -> bool {
        self.coefficients.len() != Self::COEFFICIENT_COUNT
    }

    pub fn is_effective(&self) -> bool {
        self.is_enabled && self.strength > 0.0 && self.coefficients.len() == Self::COEFFICIENT_COUNT
    }
}

/// Non-visual provenance for Match a Look (excluded from `EditRecipe::content_hash`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LookMatchProvenance {
    pub id: String,
    pub reference_name: String,
    pub take: String,
    /// Capital `ID` matching Swift `LookMatchProvenance.savedLookID`.
    #[serde(rename = "savedLookID", default, skip_serializing_if = "Option::is_none")]
    pub saved_look_id: Option<String>,
}
