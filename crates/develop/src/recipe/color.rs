//! Colour tool groups: Color Balance, Color Editor, Black & White, and Color Filter.
//!
//! Matches Swift `MirumeCore/EditRecipe+Color.swift` and `MirumeDevelop/ColorFilter.swift`.
//! Hues are OKLCh hue angles in degrees (`0..360`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::new_swift_uuid;

fn default_true() -> bool {
    true
}

fn default_thirty() -> f64 {
    30.0
}

fn default_twenty() -> f64 {
    20.0
}

fn default_highlight_hue() -> f64 {
    50.0
}

fn default_shadow_hue() -> f64 {
    230.0
}

fn default_target_chroma() -> f64 {
    0.08
}

fn default_target_lightness() -> f64 {
    0.7
}

fn is_zero_f64(v: &f64) -> bool {
    *v == 0.0
}

// ---- ColorBalance ----------------------------------------------------------------

/// One tonal zone of [`ColorBalance`] (master, shadows, midtones, or highlights).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ColorBalanceZone {
    /// Direction of the tint in OKLCh degrees.
    #[serde(default)]
    pub hue: f64,
    /// Strength of the tint, `0..=100` (wheel radius).
    #[serde(default)]
    pub amount: f64,
    /// The zone's own saturation, `-100..=100`.
    #[serde(default)]
    pub saturation: f64,
    /// The zone's lightness, `-100..=100`.
    #[serde(default)]
    pub lightness: f64,
}

impl ColorBalanceZone {
    pub fn new(hue: f64, amount: f64, saturation: f64, lightness: f64) -> Self {
        Self { hue, amount, saturation, lightness }
    }

    pub fn is_identity(&self) -> bool {
        self.amount == 0.0 && self.saturation == 0.0 && self.lightness == 0.0
    }
}

/// Tints by tonal zone: a master wheel plus 3-way shadows, midtones, and highlights.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ColorBalance {
    #[serde(default)]
    pub master: ColorBalanceZone,
    #[serde(default)]
    pub shadows: ColorBalanceZone,
    #[serde(default)]
    pub midtones: ColorBalanceZone,
    #[serde(default)]
    pub highlights: ColorBalanceZone,
}

impl ColorBalance {
    pub fn is_identity(&self) -> bool {
        self.master.is_identity()
            && self.shadows.is_identity()
            && self.midtones.is_identity()
            && self.highlights.is_identity()
    }
}

// ---- ColorEditor -----------------------------------------------------------------

/// Changes to one colour range: hue shift (`-30..=30°`), saturation (`-100..=100`), lightness (`-100..=100`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ColorAdjustment {
    /// Degrees, `-30..=30`.
    #[serde(default)]
    pub hue: f64,
    /// `-100..=100`.
    #[serde(default)]
    pub saturation: f64,
    /// `-100..=100`.
    #[serde(default)]
    pub lightness: f64,
}

impl ColorAdjustment {
    pub fn new(hue: f64, saturation: f64, lightness: f64) -> Self {
        Self { hue, saturation, lightness }
    }

    pub fn is_identity(&self) -> bool {
        self.hue == 0.0 && self.saturation == 0.0 && self.lightness == 0.0
    }
}

/// The Basic tab's eight hue swatches in [`ColorEditor`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ColorBand {
    Red,
    Orange,
    Yellow,
    Green,
    Cyan,
    Blue,
    Purple,
    Magenta,
}

impl ColorBand {
    pub const ALL: [Self; 8] = [
        Self::Red,
        Self::Orange,
        Self::Yellow,
        Self::Green,
        Self::Cyan,
        Self::Blue,
        Self::Purple,
        Self::Magenta,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Red => "red",
            Self::Orange => "orange",
            Self::Yellow => "yellow",
            Self::Green => "green",
            Self::Cyan => "cyan",
            Self::Blue => "blue",
            Self::Purple => "purple",
            Self::Magenta => "magenta",
        }
    }

    /// Centre hue in OKLCh degrees.
    pub const fn hue(self) -> f64 {
        match self {
            Self::Red => 29.0,
            Self::Orange => 62.0,
            Self::Yellow => 110.0,
            Self::Green => 142.0,
            Self::Cyan => 195.0,
            Self::Blue => 264.0,
            Self::Purple => 300.0,
            Self::Magenta => 340.0,
        }
    }
}

/// A user-placed range on the OKLCh hue circle with soft edges.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ColorEditorRange {
    #[serde(default = "new_swift_uuid")]
    pub id: String,
    #[serde(default = "default_true")]
    pub is_enabled: bool,
    /// Centre hue in OKLCh degrees.
    #[serde(default)]
    pub hue: f64,
    /// Full width of the fully affected core, degrees (`4..=180`).
    #[serde(default = "default_thirty")]
    pub width: f64,
    /// Feather on each side, `0..=100`.
    #[serde(default = "default_twenty")]
    pub smoothness: f64,
    #[serde(default)]
    pub adjustment: ColorAdjustment,
}

impl ColorEditorRange {
    pub fn new(hue: f64, width: f64, smoothness: f64, adjustment: ColorAdjustment) -> Self {
        Self { id: new_swift_uuid(), is_enabled: true, hue, width, smoothness, adjustment }
    }
}

impl Default for ColorEditorRange {
    fn default() -> Self {
        Self::new(0.0, 30.0, 20.0, ColorAdjustment::default())
    }
}

fn default_skin_range() -> ColorEditorRange {
    ColorEditorRange::new(50.0, 40.0, 25.0, ColorAdjustment::default())
}

/// Skin-tone range plus uniformity controls.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkinTone {
    #[serde(default = "default_skin_range")]
    pub range: ColorEditorRange,
    /// `0..=100` each.
    #[serde(default)]
    pub uniformity_hue: f64,
    #[serde(default)]
    pub uniformity_saturation: f64,
    #[serde(default)]
    pub uniformity_lightness: f64,
    /// Target OKLCh chroma and lightness.
    #[serde(default = "default_target_chroma")]
    pub target_chroma: f64,
    #[serde(default = "default_target_lightness")]
    pub target_lightness: f64,
}

impl Default for SkinTone {
    fn default() -> Self {
        Self {
            range: default_skin_range(),
            uniformity_hue: 0.0,
            uniformity_saturation: 0.0,
            uniformity_lightness: 0.0,
            target_chroma: default_target_chroma(),
            target_lightness: default_target_lightness(),
        }
    }
}

impl SkinTone {
    pub fn is_identity(&self) -> bool {
        self.range.adjustment.is_identity()
            && self.uniformity_hue == 0.0
            && self.uniformity_saturation == 0.0
            && self.uniformity_lightness == 0.0
    }

    pub fn is_default_values(&self) -> bool {
        self.is_identity()
            && self.range.is_enabled
            && (self.range.hue - 50.0).abs() < 1e-9
            && (self.range.width - 40.0).abs() < 1e-9
            && (self.range.smoothness - 25.0).abs() < 1e-9
            && (self.target_chroma - 0.08).abs() < 1e-9
            && (self.target_lightness - 0.7).abs() < 1e-9
    }
}

/// Eight fixed bands (Basic), arbitrary user-placed ranges (Advanced), and one skin-tone range.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ColorEditor {
    /// Keyed by `ColorBand::as_str()`; absent band is untouched.
    #[serde(default)]
    pub bands: BTreeMap<String, ColorAdjustment>,
    #[serde(default)]
    pub ranges: Vec<ColorEditorRange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skin_tone: Option<SkinTone>,
}

impl ColorEditor {
    pub fn band(&self, band: ColorBand) -> ColorAdjustment {
        self.bands.get(band.as_str()).copied().unwrap_or_default()
    }

    pub fn set_band(&mut self, band: ColorBand, adjustment: ColorAdjustment) {
        if adjustment.is_identity() {
            self.bands.remove(band.as_str());
        } else {
            self.bands.insert(band.as_str().to_owned(), adjustment);
        }
    }

    pub fn is_identity(&self) -> bool {
        self.bands.values().all(ColorAdjustment::is_identity)
            && self.ranges.iter().all(|r| !r.is_enabled || r.adjustment.is_identity())
            && self.skin_tone.as_ref().is_none_or(SkinTone::is_identity)
    }
}

// ---- BlackAndWhite ---------------------------------------------------------------

/// Monochrome conversion with 6-colour sensitivity mixer and split toning.
///
/// Serializes using Swift's exact camelCase keys (`isEnabled`, `red`, `yellow`,
/// `green`, `cyan`, `blue`, `magenta`, `highlightHue`, `highlightSaturation`,
/// `shadowHue`, `shadowSaturation`) while preserving backwards-compatible
/// aliases and transitional `tone_hue` / `tone_strength` fields for M4 callers.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlackAndWhite {
    #[serde(rename = "isEnabled", alias = "enabled", default)]
    pub enabled: bool,
    /// How bright each colour turns out in grey, `-100..=100`.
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
    /// Split toning highlight hue in OKLCh degrees (default `50`).
    #[serde(default = "default_highlight_hue")]
    pub highlight_hue: f64,
    /// Split toning highlight saturation `0..=100`.
    #[serde(default)]
    pub highlight_saturation: f64,
    /// Split toning shadow hue in OKLCh degrees (default `230`).
    #[serde(default = "default_shadow_hue")]
    pub shadow_hue: f64,
    /// Split toning shadow saturation `0..=100`.
    #[serde(default)]
    pub shadow_saturation: f64,
    /// Legacy M4 single-hue monochrome tint angle `0..360` (skipped when 0).
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub tone_hue: f64,
    /// Legacy M4 single-hue monochrome tint strength `0..=100` (skipped when 0).
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub tone_strength: f64,
}

impl Default for BlackAndWhite {
    fn default() -> Self {
        Self {
            enabled: false,
            red: 0.0,
            yellow: 0.0,
            green: 0.0,
            cyan: 0.0,
            blue: 0.0,
            magenta: 0.0,
            highlight_hue: default_highlight_hue(),
            highlight_saturation: 0.0,
            shadow_hue: default_shadow_hue(),
            shadow_saturation: 0.0,
            tone_hue: 0.0,
            tone_strength: 0.0,
        }
    }
}

impl BlackAndWhite {
    /// True when this group equals its untouched default (used by `EditRecipe::normalized()`
    /// so an off-but-mixed B&W group is kept, matching Swift).
    pub fn is_default(&self) -> bool {
        !self.enabled
            && self.red.abs() < 1e-9
            && self.yellow.abs() < 1e-9
            && self.green.abs() < 1e-9
            && self.cyan.abs() < 1e-9
            && self.blue.abs() < 1e-9
            && self.magenta.abs() < 1e-9
            && (self.highlight_hue - default_highlight_hue()).abs() < 1e-9
            && self.highlight_saturation.abs() < 1e-9
            && (self.shadow_hue - default_shadow_hue()).abs() < 1e-9
            && self.shadow_saturation.abs() < 1e-9
            && self.tone_hue.abs() < 1e-9
            && self.tone_strength.abs() < 1e-9
    }

    /// True when disabled and all sensitivities/toning are neutral.
    pub fn is_identity(&self) -> bool {
        !self.enabled
            && self.red.abs() < 1e-5
            && self.yellow.abs() < 1e-5
            && self.green.abs() < 1e-5
            && self.cyan.abs() < 1e-5
            && self.blue.abs() < 1e-5
            && self.magenta.abs() < 1e-5
            && self.highlight_saturation.abs() < 1e-5
            && self.shadow_saturation.abs() < 1e-5
            && self.tone_strength.abs() < 1e-5
    }

    /// True when the engine should run B&W conversion (Swift `isEnabled`).
    pub fn is_effective(&self) -> bool {
        self.enabled
    }
}

// ---- ColorFilter (MirumeDevelop/ColorFilter.swift) -------------------------------

/// Coloured glass filter presets mapped onto [`BlackAndWhite`]'s 6 sensitivities.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ColorFilter {
    Neutral,
    Red,
    Orange,
    Yellow,
    Green,
    Blue,
}

impl ColorFilter {
    pub const ALL: [Self; 6] = [Self::Neutral, Self::Red, Self::Orange, Self::Yellow, Self::Green, Self::Blue];
    pub const DEFAULT_STRENGTH: f64 = 50.0;

    pub const fn hue(self) -> Option<f64> {
        match self {
            Self::Neutral => None,
            Self::Red => Some(0.0),
            Self::Orange => Some(30.0),
            Self::Yellow => Some(60.0),
            Self::Green => Some(120.0),
            Self::Blue => Some(240.0),
        }
    }

    /// Six sensitivities `(red, yellow, green, cyan, blue, magenta)` for `hue` at `strength` (`0..=100`).
    pub fn sensitivities(hue: f64, strength: f64) -> [f64; 6] {
        let s = strength.clamp(0.0, 100.0);
        let mut out = [0.0; 6];
        for (i, slot) in out.iter_mut().enumerate() {
            let colour = (i as f64) * 60.0;
            *slot = (s * ((colour - hue) * std::f64::consts::PI / 180.0).cos()).round();
        }
        out
    }

    /// Applies this colour filter onto `mix`, enabling Black & White while preserving split toning.
    pub fn applied(self, mix: BlackAndWhite, strength: f64) -> BlackAndWhite {
        let mut next = mix;
        next.enabled = true;
        let values = self.hue().map_or([0.0; 6], |h| Self::sensitivities(h, strength));
        next.red = values[0];
        next.yellow = values[1];
        next.green = values[2];
        next.cyan = values[3];
        next.blue = values[4];
        next.magenta = values[5];
        next
    }

    pub fn matches(self, mix: BlackAndWhite, strength: f64) -> bool {
        let set = self.applied(mix, strength);
        mix.enabled
            && [mix.red, mix.yellow, mix.green, mix.cyan, mix.blue, mix.magenta]
                == [set.red, set.yellow, set.green, set.cyan, set.blue, set.magenta]
    }
}
