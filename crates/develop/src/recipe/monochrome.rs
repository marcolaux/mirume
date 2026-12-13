//! Monochrome structure & darkroom toning, Tonality Protection, Adaptive Tone,
//! and the 12 built-in Monochrome Styles.
//!
//! Matches Swift `MirumeCore/EditRecipe+Monochrome.swift`,
//! `EditRecipe+Protection.swift`, `EditRecipe+AdaptiveTone.swift`, and
//! `MirumeDevelop/MonochromeStyles.swift`.

use serde::{Deserialize, Serialize};

use super::{
    BlackAndWhite, BurnEdge, BurnEdges, ColorFilter, CurvePoint, Curves, EditRecipe, GrainFull, GrainKind, Vignette,
};

fn default_silver_hue() -> f64 {
    60.0
}

fn default_paper_hue() -> f64 {
    85.0
}

// ---- Toning & Presets ------------------------------------------------------------

/// Darkroom toning split into silver (dark tones) and paper (light tones).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Toning {
    #[serde(default = "default_silver_hue")]
    pub silver_hue: f64,
    /// `0..=100`.
    #[serde(default)]
    pub silver_strength: f64,
    #[serde(default = "default_paper_hue")]
    pub paper_hue: f64,
    /// `0..=100`.
    #[serde(default)]
    pub paper_strength: f64,
    /// `-100..=100`.
    #[serde(default)]
    pub balance: f64,
}

impl Default for Toning {
    fn default() -> Self {
        Self {
            silver_hue: default_silver_hue(),
            silver_strength: 0.0,
            paper_hue: default_paper_hue(),
            paper_strength: 0.0,
            balance: 0.0,
        }
    }
}

impl Toning {
    pub const fn new(
        silver_hue: f64,
        silver_strength: f64,
        paper_hue: f64,
        paper_strength: f64,
        balance: f64,
    ) -> Self {
        Self { silver_hue, silver_strength, paper_hue, paper_strength, balance }
    }

    pub fn is_identity(&self) -> bool {
        self.silver_strength == 0.0 && self.paper_strength == 0.0
    }
}

/// The 8 classic darkroom toning presets (`EditRecipe+Monochrome.swift`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ToningPreset {
    Neutral,
    Selenium,
    Sepia,
    Gold,
    Cyanotype,
    Platinum,
    Coffee,
    Copper,
}

impl ToningPreset {
    pub const ALL: [Self; 8] = [
        Self::Neutral,
        Self::Selenium,
        Self::Sepia,
        Self::Gold,
        Self::Cyanotype,
        Self::Platinum,
        Self::Coffee,
        Self::Copper,
    ];

    pub const fn toning(self) -> Toning {
        match self {
            Self::Neutral => Toning::new(60.0, 0.0, 85.0, 0.0, 0.0),
            Self::Selenium => Toning::new(350.0, 22.0, 85.0, 4.0, -20.0),
            Self::Sepia => Toning::new(62.0, 45.0, 85.0, 22.0, 20.0),
            Self::Gold => Toning::new(250.0, 20.0, 80.0, 12.0, -10.0),
            Self::Cyanotype => Toning::new(245.0, 70.0, 230.0, 25.0, 40.0),
            Self::Platinum => Toning::new(70.0, 18.0, 90.0, 14.0, 30.0),
            Self::Coffee => Toning::new(65.0, 12.0, 78.0, 34.0, 0.0),
            Self::Copper => Toning::new(35.0, 48.0, 70.0, 14.0, 10.0),
        }
    }
}

// ---- Monochrome ------------------------------------------------------------------

/// 5-band structure by tonal range plus darkroom toning.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Monochrome {
    /// `-100..=100`.
    #[serde(default)]
    pub structure: f64,
    /// `-100..=100`.
    #[serde(default)]
    pub structure_shadows: f64,
    /// `-100..=100`.
    #[serde(default)]
    pub structure_midtones: f64,
    /// `-100..=100`.
    #[serde(default)]
    pub structure_highlights: f64,
    /// `-100..=100`.
    #[serde(default)]
    pub fine_structure: f64,
    #[serde(default)]
    pub toning: Toning,
}

impl Monochrome {
    pub fn has_structure(&self) -> bool {
        self.structure != 0.0
            || self.structure_shadows != 0.0
            || self.structure_midtones != 0.0
            || self.structure_highlights != 0.0
            || self.fine_structure != 0.0
    }

    /// Copy with structure sliders only (toning reset to neutral; used inside layers).
    pub fn structure_only(&self) -> Self {
        Self { toning: Toning::default(), ..*self }
    }

    pub fn reset_structure(&mut self) {
        self.structure = 0.0;
        self.structure_shadows = 0.0;
        self.structure_midtones = 0.0;
        self.structure_highlights = 0.0;
        self.fine_structure = 0.0;
    }

    pub fn is_identity(&self) -> bool {
        !self.has_structure() && self.toning.is_identity()
    }
}

// ---- TonalityProtection ----------------------------------------------------------

/// Toe and shoulder protection at the shadow and highlight ends (`0..=100` each).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TonalityProtection {
    #[serde(default)]
    pub shadows: f64,
    #[serde(default)]
    pub highlights: f64,
}

impl TonalityProtection {
    pub const fn new(shadows: f64, highlights: f64) -> Self {
        Self { shadows, highlights }
    }

    pub fn is_identity(&self) -> bool {
        self.shadows <= 0.0 && self.highlights <= 0.0
    }
}

// ---- AdaptiveTone ----------------------------------------------------------------

/// Surroundings-aware tone controls (`EditRecipe+AdaptiveTone.swift`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdaptiveTone {
    /// `-100..=100`.
    #[serde(default)]
    pub dynamic_brightness: f64,
    /// `0..=100`.
    #[serde(default)]
    pub amplify_whites: f64,
    /// `0..=100`.
    #[serde(default)]
    pub amplify_blacks: f64,
    /// `-100..=100`.
    #[serde(default)]
    pub soft_contrast: f64,
}

impl AdaptiveTone {
    pub fn is_identity(&self) -> bool {
        self.dynamic_brightness == 0.0
            && self.amplify_whites <= 0.0
            && self.amplify_blacks <= 0.0
            && self.soft_contrast == 0.0
    }
}

// ---- MonochromeStyle (12 built-in B&W styles) ------------------------------------

/// The 12 built-in black-and-white styles (`MirumeDevelop/MonochromeStyles.swift`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MonochromeStyle {
    Neutral,
    Fine,
    Classic,
    Pushed,
    SoftPortrait,
    Dramatic,
    LowKey,
    HighKey,
    RedFilter,
    Selenium,
    Sepia,
    Cyanotype,
}

impl MonochromeStyle {
    pub const ALL: [Self; 12] = [
        Self::Neutral,
        Self::Fine,
        Self::Classic,
        Self::Pushed,
        Self::SoftPortrait,
        Self::Dramatic,
        Self::LowKey,
        Self::HighKey,
        Self::RedFilter,
        Self::Selenium,
        Self::Sepia,
        Self::Cyanotype,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Neutral => "neutral",
            Self::Fine => "fine",
            Self::Classic => "classic",
            Self::Pushed => "pushed",
            Self::SoftPortrait => "softPortrait",
            Self::Dramatic => "dramatic",
            Self::LowKey => "lowKey",
            Self::HighKey => "highKey",
            Self::RedFilter => "redFilter",
            Self::Selenium => "selenium",
            Self::Sepia => "sepia",
            Self::Cyanotype => "cyanotype",
        }
    }

    /// Applies this monochrome style on top of `edit`, preserving the untouched half
    /// of `monochrome` (structure vs. toning) and existing `black_and_white` split toning.
    pub fn applied(self, edit: &EditRecipe, monochrome_sensor: bool) -> EditRecipe {
        let style = self.recipe(monochrome_sensor);
        let mut out = edit.applying_style(&style);
        if let (Some(mut mine), Some(had)) = (style.monochrome, edit.monochrome) {
            if mine.toning.is_identity() {
                mine.toning = had.toning;
            }
            if !mine.has_structure() {
                mine.structure = had.structure;
                mine.structure_shadows = had.structure_shadows;
                mine.structure_midtones = had.structure_midtones;
                mine.structure_highlights = had.structure_highlights;
                mine.fine_structure = had.fine_structure;
            }
            out.monochrome = Some(mine);
        }
        if let (Some(mut mine), Some(had)) = (style.black_and_white, edit.black_and_white) {
            mine.highlight_hue = had.highlight_hue;
            mine.highlight_saturation = had.highlight_saturation;
            mine.shadow_hue = had.shadow_hue;
            mine.shadow_saturation = had.shadow_saturation;
            out.black_and_white = Some(mine);
        }
        out
    }

    /// Builds the partial recipe for this built-in monochrome style.
    pub fn recipe(self, monochrome_sensor: bool) -> EditRecipe {
        let mut r = EditRecipe::default();
        let mut mix = BlackAndWhite { enabled: true, ..Default::default() };

        let set_luma_curve = |r: &mut EditRecipe, pts: &[(f64, f64)]| {
            let c = Curves { luma: pts.iter().map(|&(x, y)| CurvePoint { x, y }).collect(), ..Default::default() };
            r.set_curves(Some(c));
        };
        let set_grain = |r: &mut EditRecipe, amount: f64, granularity: f64, hardness: f64| {
            r.set_grain_full(Some(GrainFull {
                kind: GrainKind::Film,
                amount,
                granularity,
                hardness,
                seed: 0,
            }));
        };
        let set_structure = |r: &mut EditRecipe, master: f64, fine: f64, shadows: f64| {
            let mut m = r.monochrome.unwrap_or_default();
            m.structure = master;
            m.fine_structure = fine;
            m.structure_shadows = shadows;
            r.monochrome = Some(m);
        };
        let set_toning = |r: &mut EditRecipe, preset: ToningPreset| {
            let mut m = r.monochrome.unwrap_or_default();
            m.toning = preset.toning();
            r.monochrome = Some(m);
        };
        let set_vignette = |r: &mut EditRecipe, amount: f64| {
            r.vignette = Some(Vignette { amount, ..Default::default() });
        };
        let set_burn = |r: &mut EditRecipe, strength: f64, size: f64| {
            let edge = BurnEdge::new(strength, size, 100.0);
            r.burn_edges = Some(BurnEdges { left: edge, right: edge, top: edge, bottom: edge });
        };

        match self {
            Self::Neutral => {}
            Self::Fine => {
                set_luma_curve(&mut r, &[(0.0, 0.0), (0.25, 0.235), (0.75, 0.765), (1.0, 1.0)]);
                set_grain(&mut r, 12.0, 15.0, 30.0);
                set_structure(&mut r, 0.0, 25.0, 0.0);
            }
            Self::Classic => {
                set_luma_curve(&mut r, &[(0.0, 0.0), (0.2, 0.17), (0.5, 0.5), (0.8, 0.84), (1.0, 1.0)]);
                set_grain(&mut r, 30.0, 40.0, 0.0);
                mix = ColorFilter::Yellow.applied(mix, 20.0);
            }
            Self::Pushed => {
                set_luma_curve(&mut r, &[(0.0, 0.0), (0.18, 0.09), (0.5, 0.5), (0.78, 0.9), (1.0, 1.0)]);
                set_grain(&mut r, 60.0, 75.0, 40.0);
                set_structure(&mut r, 15.0, 0.0, 0.0);
            }
            Self::SoftPortrait => {
                set_luma_curve(&mut r, &[(0.0, 0.02), (0.25, 0.28), (0.75, 0.78), (1.0, 0.98)]);
                set_grain(&mut r, 15.0, 30.0, -40.0);
                set_structure(&mut r, 0.0, -20.0, 0.0);
                mix = ColorFilter::Orange.applied(mix, 25.0);
                r.protection = Some(TonalityProtection::new(30.0, 50.0));
            }
            Self::Dramatic => {
                set_structure(&mut r, 35.0, 0.0, 15.0);
                r.adaptive_tone = Some(AdaptiveTone {
                    soft_contrast: 30.0,
                    amplify_blacks: 20.0,
                    ..Default::default()
                });
                set_burn(&mut r, 35.0, 30.0);
                mix = ColorFilter::Red.applied(mix, 35.0);
                r.protection = Some(TonalityProtection::new(40.0, 40.0));
            }
            Self::LowKey => {
                r.adaptive_tone = Some(AdaptiveTone {
                    dynamic_brightness: -45.0,
                    amplify_blacks: 25.0,
                    ..Default::default()
                });
                set_structure(&mut r, 0.0, 0.0, 30.0);
                set_vignette(&mut r, -25.0);
                r.protection = Some(TonalityProtection::new(50.0, 0.0));
            }
            Self::HighKey => {
                r.adaptive_tone = Some(AdaptiveTone {
                    dynamic_brightness: 40.0,
                    amplify_whites: 25.0,
                    soft_contrast: -20.0,
                    ..Default::default()
                });
                set_structure(&mut r, 0.0, -10.0, 0.0);
                r.protection = Some(TonalityProtection::new(0.0, 60.0));
            }
            Self::RedFilter => {
                mix = ColorFilter::Red.applied(mix, 60.0);
                set_luma_curve(&mut r, &[(0.0, 0.0), (0.25, 0.22), (0.75, 0.79), (1.0, 1.0)]);
            }
            Self::Selenium => {
                set_toning(&mut r, ToningPreset::Selenium);
                set_luma_curve(&mut r, &[(0.0, 0.0), (0.2, 0.17), (0.5, 0.5), (0.8, 0.83), (1.0, 1.0)]);
                set_burn(&mut r, 20.0, 25.0);
            }
            Self::Sepia => {
                set_toning(&mut r, ToningPreset::Sepia);
                set_luma_curve(&mut r, &[(0.0, 0.03), (0.25, 0.27), (0.75, 0.77), (1.0, 0.97)]);
                set_grain(&mut r, 25.0, 50.0, -20.0);
                set_vignette(&mut r, -20.0);
            }
            Self::Cyanotype => {
                set_toning(&mut r, ToningPreset::Cyanotype);
                set_luma_curve(&mut r, &[(0.0, 0.02), (0.3, 0.27), (0.7, 0.76), (1.0, 0.98)]);
            }
        }

        if !monochrome_sensor {
            r.black_and_white = Some(mix);
        }
        r.normalized()
    }
}
