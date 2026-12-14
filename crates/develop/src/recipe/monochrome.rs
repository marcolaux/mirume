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

    /// Human-readable name displayed in the inspector and preset browser.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Neutral => "Neutral",
            Self::Fine => "Fine Grain",
            Self::Classic => "Classic",
            Self::Pushed => "Pushed",
            Self::SoftPortrait => "Soft Portrait",
            Self::Dramatic => "Dramatic",
            Self::LowKey => "Low Key",
            Self::HighKey => "High Key",
            Self::RedFilter => "Red Filter",
            Self::Selenium => "Selenium",
            Self::Sepia => "Sepia",
            Self::Cyanotype => "Cyanotype",
        }
    }

    /// Short photographer description for tooltips.
    pub const fn description(self) -> &'static str {
        match self {
            Self::Neutral => "Clean monochrome conversion with no extra curve, grain, structure, or toning",
            Self::Fine => "Delicate S-curve, subtle fine grain, and crisp micro-detail",
            Self::Classic => "Timeless medium-contrast silver gelatin curve with yellow filtration and classic grain",
            Self::Pushed => "High-ISO push-processed contrast, punchy blacks, and bold gritty grain",
            Self::SoftPortrait => "Flattering orange skin-brightening filter, lifted shadows, and soft fine texture",
            Self::Dramatic => "Deep red-filtered skies, strong tonal structure, burned edges, and protected extremes",
            Self::LowKey => "Moody darkened midtones, rich shadow structure, and subtle edge vignette",
            Self::HighKey => "Luminous lifted exposure, airy soft contrast, and delicate highlight protection",
            Self::RedFilter => "Strong optical red filter for dramatic dark skies and bright architectural contrast",
            Self::Selenium => "Cool plum-black selenium darkroom bath with crisp contrast and subtle edge burn",
            Self::Sepia => "Warm archival sepia darkroom toning, gentle matte tone curve, and soft vignette",
            Self::Cyanotype => "Prussian-blue iron-salt print toning with luminous highlights",
        }
    }

    /// Applies this monochrome style cleanly on top of `edit`, clearing any previous
    /// style-owned B&W tools (`curves`, `grain`, `adaptive_tone`, `burn_edges`,
    /// `vignette`, `protection`, `monochrome`) so switching between styles never
    /// leaks leftover grain, edge burn, adaptive tone, or toning from the prior preset.
    ///
    /// Preserves user exposure, white balance, HDR, levels, geometry/crop, lens/keystone,
    /// sharpening, noise reduction, clarity, dehaze, LUTs, layers, and existing
    /// `black_and_white` split toning (`highlight_hue/sat`, `shadow_hue/sat`).
    pub fn applied_clean(self, edit: &EditRecipe, monochrome_sensor: bool) -> EditRecipe {
        let mut base = edit.clone();
        base.set_curves(None);
        base.set_grain_full(None);
        base.adaptive_tone = None;
        base.burn_edges = None;
        base.set_vignette_full(None);
        base.protection = None;
        base.monochrome = None;

        let style = self.recipe(monochrome_sensor);
        let mut out = base.applying_style(&style);
        if let (Some(mut mine), Some(had)) = (style.black_and_white, edit.black_and_white) {
            mine.highlight_hue = had.highlight_hue;
            mine.highlight_saturation = had.highlight_saturation;
            mine.shadow_hue = had.shadow_hue;
            mine.shadow_saturation = had.shadow_saturation;
            out.black_and_white = Some(mine);
        }
        out.normalized()
    }

    /// Returns `true` when `edit`'s style-owned B&W tools match this style's recipe
    /// (ignoring unrelated user edits like exposure, crop, WB, layers, and B&W split toning).
    pub fn matches_recipe(self, edit: &EditRecipe, monochrome_sensor: bool) -> bool {
        let expected = self.recipe(monochrome_sensor);
        let norm = edit.normalized();
        style_owned_fields_match(&norm, &expected, monochrome_sensor)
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

fn style_owned_fields_match(norm: &EditRecipe, expected: &EditRecipe, monochrome_sensor: bool) -> bool {
    let bw_matches = if monochrome_sensor {
        true
    } else {
        match (norm.black_and_white, expected.black_and_white) {
            (Some(a), Some(b)) => {
                a.enabled == b.enabled
                    && (a.red - b.red).abs() < 1e-4
                    && (a.yellow - b.yellow).abs() < 1e-4
                    && (a.green - b.green).abs() < 1e-4
                    && (a.cyan - b.cyan).abs() < 1e-4
                    && (a.blue - b.blue).abs() < 1e-4
                    && (a.magenta - b.magenta).abs() < 1e-4
            }
            (None, None) => true,
            _ => false,
        }
    };
    bw_matches
        && norm.curves == expected.curves
        && norm.grain_full() == expected.grain_full()
        && norm.adaptive_tone == expected.adaptive_tone
        && norm.burn_edges == expected.burn_edges
        && norm.vignette_full() == expected.vignette_full()
        && norm.protection == expected.protection
        && norm.monochrome == expected.monochrome
}

// ---- BwFilmStock (6 classic black-and-white film stock recipes) ------------------

/// Six signature darkroom / analog black-and-white film stock emulations surfaced in
/// the Looks → `B&W` browser alongside [`MonochromeStyle`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BwFilmStock {
    TriX400,
    Hp5Plus400,
    Acros100II,
    DoubleX5222,
    OrthoPlus80,
    Infrared720,
}

impl BwFilmStock {
    pub const ALL: [Self; 6] = [
        Self::TriX400,
        Self::Hp5Plus400,
        Self::Acros100II,
        Self::DoubleX5222,
        Self::OrthoPlus80,
        Self::Infrared720,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TriX400 => "trix400",
            Self::Hp5Plus400 => "hp5plus400",
            Self::Acros100II => "acros100ii",
            Self::DoubleX5222 => "doublex5222",
            Self::OrthoPlus80 => "orthoplus80",
            Self::Infrared720 => "infrared720",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::TriX400 => "Tri-X 400",
            Self::Hp5Plus400 => "HP5 Plus 400",
            Self::Acros100II => "Acros 100 II",
            Self::DoubleX5222 => "Double-X 5222",
            Self::OrthoPlus80 => "Ortho Plus 80",
            Self::Infrared720 => "Infrared 720nm",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::TriX400 => "Punchy reportage contrast, crisp blacks, subtle yellow bias, and classic cubic grain",
            Self::Hp5Plus400 => "Wide latitude, gentle shadow toe, open midtones, and smooth medium grain",
            Self::Acros100II => "Ultra-fine orthopanchromatic grain, luminous highlights, and deep tonal separation",
            Self::DoubleX5222 => "Classic cinema monochrome with silver midtone sheen, rich shadows, and crisp grit",
            Self::OrthoPlus80 => "Red-blind orthochromatic response: deep reds/lips, crisp blues, and fine micro-detail",
            Self::Infrared720 => "720nm infrared Wood effect: glowing foliage, obsidian skies, and luminous highlights",
        }
    }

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
        let set_mono = |r: &mut EditRecipe, master: f64, fine: f64, shadows: f64, midtones: f64, highlights: f64| {
            r.monochrome = Some(Monochrome {
                structure: master,
                structure_shadows: shadows,
                structure_midtones: midtones,
                structure_highlights: highlights,
                fine_structure: fine,
                toning: Toning::default(),
            });
        };

        match self {
            Self::TriX400 => {
                mix.red = 18.0;
                mix.yellow = 22.0;
                mix.green = -4.0;
                mix.cyan = -18.0;
                mix.blue = -26.0;
                mix.magenta = 6.0;
                set_luma_curve(&mut r, &[(0.0, 0.0), (0.16, 0.10), (0.48, 0.49), (0.80, 0.87), (1.0, 1.0)]);
                set_grain(&mut r, 42.0, 56.0, 28.0);
                set_mono(&mut r, 16.0, 10.0, 12.0, 8.0, 0.0);
                r.protection = Some(TonalityProtection::new(15.0, 20.0));
            }
            Self::Hp5Plus400 => {
                mix.red = 8.0;
                mix.yellow = 10.0;
                mix.green = 6.0;
                mix.cyan = -6.0;
                mix.blue = -10.0;
                mix.magenta = 2.0;
                set_luma_curve(&mut r, &[(0.0, 0.025), (0.24, 0.25), (0.55, 0.57), (0.82, 0.84), (1.0, 0.985)]);
                set_grain(&mut r, 34.0, 44.0, -10.0);
                set_mono(&mut r, 6.0, 0.0, 8.0, 10.0, -4.0);
                r.protection = Some(TonalityProtection::new(35.0, 35.0));
            }
            Self::Acros100II => {
                mix.red = -6.0;
                mix.yellow = 14.0;
                mix.green = 18.0;
                mix.cyan = 6.0;
                mix.blue = -14.0;
                mix.magenta = -8.0;
                set_luma_curve(&mut r, &[(0.0, 0.0), (0.22, 0.20), (0.52, 0.54), (0.78, 0.83), (1.0, 1.0)]);
                set_grain(&mut r, 10.0, 14.0, 24.0);
                set_mono(&mut r, 8.0, 26.0, 4.0, 8.0, 10.0);
                r.protection = Some(TonalityProtection::new(20.0, 40.0));
            }
            Self::DoubleX5222 => {
                mix.red = 12.0;
                mix.yellow = 18.0;
                mix.green = 4.0;
                mix.cyan = -14.0;
                mix.blue = -22.0;
                mix.magenta = 4.0;
                set_luma_curve(&mut r, &[(0.0, 0.01), (0.20, 0.14), (0.50, 0.52), (0.78, 0.85), (1.0, 0.99)]);
                set_grain(&mut r, 36.0, 48.0, 16.0);
                set_mono(&mut r, 14.0, 8.0, 16.0, 14.0, 6.0);
                r.adaptive_tone = Some(AdaptiveTone {
                    soft_contrast: 18.0,
                    amplify_blacks: 14.0,
                    ..Default::default()
                });
                r.vignette = Some(Vignette { amount: -14.0, ..Default::default() });
            }
            Self::OrthoPlus80 => {
                mix.red = -62.0;
                mix.yellow = -14.0;
                mix.green = 26.0;
                mix.cyan = 40.0;
                mix.blue = 34.0;
                mix.magenta = -40.0;
                set_luma_curve(&mut r, &[(0.0, 0.0), (0.24, 0.21), (0.52, 0.53), (0.80, 0.84), (1.0, 1.0)]);
                set_grain(&mut r, 14.0, 18.0, 32.0);
                set_mono(&mut r, 12.0, 22.0, 6.0, 10.0, 4.0);
            }
            Self::Infrared720 => {
                mix.red = 55.0;
                mix.yellow = 82.0;
                mix.green = 90.0;
                mix.cyan = -65.0;
                mix.blue = -92.0;
                mix.magenta = 12.0;
                set_luma_curve(&mut r, &[(0.0, 0.0), (0.22, 0.16), (0.50, 0.52), (0.76, 0.86), (1.0, 1.0)]);
                set_grain(&mut r, 22.0, 30.0, -15.0);
                set_mono(&mut r, 10.0, -8.0, 14.0, 4.0, -12.0);
                r.adaptive_tone = Some(AdaptiveTone {
                    amplify_whites: 24.0,
                    amplify_blacks: 22.0,
                    soft_contrast: 16.0,
                    ..Default::default()
                });
                r.protection = Some(TonalityProtection::new(15.0, 45.0));
            }
        }

        if !monochrome_sensor {
            r.black_and_white = Some(mix);
        }
        r.normalized()
    }

    /// Applies this B&W film stock cleanly, replacing any previous style-owned B&W tools
    /// while preserving user exposure, WB, crop, geometry, layers, and split toning.
    pub fn applied_clean(self, edit: &EditRecipe, monochrome_sensor: bool) -> EditRecipe {
        let mut base = edit.clone();
        base.set_curves(None);
        base.set_grain_full(None);
        base.adaptive_tone = None;
        base.burn_edges = None;
        base.set_vignette_full(None);
        base.protection = None;
        base.monochrome = None;

        let style = self.recipe(monochrome_sensor);
        let mut out = base.applying_style(&style);
        if let (Some(mut mine), Some(had)) = (style.black_and_white, edit.black_and_white) {
            mine.highlight_hue = had.highlight_hue;
            mine.highlight_saturation = had.highlight_saturation;
            mine.shadow_hue = had.shadow_hue;
            mine.shadow_saturation = had.shadow_saturation;
            out.black_and_white = Some(mine);
        }
        out.normalized()
    }

    pub fn matches_recipe(self, edit: &EditRecipe, monochrome_sensor: bool) -> bool {
        let expected = self.recipe(monochrome_sensor);
        let norm = edit.normalized();
        style_owned_fields_match(&norm, &expected, monochrome_sensor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipe::Exposure;

    #[test]
    fn applied_clean_clears_prior_style_leakage_and_preserves_user_edits() {
        let mut base = EditRecipe {
            exposure: Some(Exposure { exposure: 0.45, ..Default::default() }),
            ..Default::default()
        };
        base.black_and_white = Some(BlackAndWhite {
            enabled: true,
            highlight_hue: 42.0,
            highlight_saturation: 18.0,
            shadow_hue: 220.0,
            shadow_saturation: 12.0,
            ..Default::default()
        });

        let dramatic = MonochromeStyle::Dramatic.applied_clean(&base, false);
        assert!(dramatic.burn_edges.is_some());
        assert!(dramatic.adaptive_tone.is_some());
        assert!(MonochromeStyle::Dramatic.matches_recipe(&dramatic, false));

        // Switching Dramatic -> Fine must clear burn_edges, adaptive_tone, protection,
        // and replace red filter with neutral sensitivities, while keeping exposure & split toning.
        let fine = MonochromeStyle::Fine.applied_clean(&dramatic, false);
        assert!(fine.burn_edges.is_none());
        assert!(fine.adaptive_tone.is_none());
        assert!(fine.protection.is_none());
        assert_eq!(fine.exposure.unwrap().exposure, 0.45);
        assert_eq!(fine.black_and_white.unwrap().highlight_saturation, 18.0);
        assert!(MonochromeStyle::Fine.matches_recipe(&fine, false));
        assert!(!MonochromeStyle::Dramatic.matches_recipe(&fine, false));

        // Switching Pushed -> Neutral cleanly resets grain, curves, and structure.
        let pushed = MonochromeStyle::Pushed.applied_clean(&fine, false);
        let neutral = MonochromeStyle::Neutral.applied_clean(&pushed, false);
        assert!(neutral.grain.is_none());
        assert!(neutral.curves.is_none());
        assert!(neutral.monochrome.is_none());
        assert!(MonochromeStyle::Neutral.matches_recipe(&neutral, false));
    }

    #[test]
    fn bw_film_stocks_are_distinct_and_match_cleanly() {
        let base = EditRecipe::default();
        for stock in BwFilmStock::ALL {
            let applied = stock.applied_clean(&base, false);
            assert!(applied.black_and_white.is_some_and(|b| b.enabled));
            assert!(stock.matches_recipe(&applied, false));
            for other in BwFilmStock::ALL {
                if other != stock {
                    assert!(!other.matches_recipe(&applied, false));
                }
            }
        }
    }
}
