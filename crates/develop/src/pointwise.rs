//! Stage 3 Fused Pointwise Passes: `BaseCharacteristics` (`Auto` filmic S-curve
//! SDR/HDR vs `Linear` + `0.4` RAW highlight desaturation), `1024×1` `ToneLUT`,
//! `361×2` OKLCh `ColorLUT` (8 Basic bands + custom ranges + `SkinTone` uniformity),
//! 4-wheel `ColorBalance`, B&W 6-filter/6-hue/Duplex + 8 Darkroom Toning presets,
//! `TonalityProtection`, 4-slot Tetrahedral 3D `LutStack`, full `Vignette`
//! (roundness/center), `BurnEdges`, and 4-style `FilmGrain`.

use bytemuck::{Pod, Zeroable};
use mirume_gpu::wgpu;

use crate::look_match::bake_look_match_cube_lut;
use crate::lut::{GpuLutSlot, LutAdapter, LutResolver, LutStack, MAX_GPU_LUT_SLOTS};
use crate::params::{LUMA, effective_base_characteristics};
use crate::recipe::{
    BaseToneCurve, BlackAndWhite, BurnEdge, ColorBalanceZone, ColorBand, ColorEditor, ColorEditorRange, Curves,
    EditRecipe, GrainKind, Levels, LevelsChannel, Toning, curve_points_are_identity,
};

pub(crate) const POINTWISE_WGSL: &str = include_str!("shaders/pointwise.wgsl");

/// Length of the 1D `ToneLut1024` matching Swift `ToneLUT.size`.
pub const TONE_LUT_1024_LEN: usize = 1024;
/// Width of the 2-row OKLCh `ColorLut361` matching Swift `ColorLUT.width`.
pub const COLOR_LUT_WIDTH: usize = 361;
/// Total entries in `ColorLut361` (`361 × 2`).
pub const COLOR_LUT_LEN: usize = COLOR_LUT_WIDTH * 2;

/// Maximum OKLab chroma push for `ColorBalance` at `amount = 100`.
pub const COLOR_BALANCE_MAX_PUSH: f64 = 0.06;
/// Maximum OKLab chroma push for `BlackAndWhite` split toning at `saturation = 100`.
pub const BW_SPLIT_MAX_PUSH: f64 = 0.05;
/// OKLab chroma of darkroom silver toning at `silver_strength = 100`.
pub const TONING_SILVER_CHROMA: f64 = 0.10;
/// OKLab chroma of darkroom paper toning at `paper_strength = 100`.
pub const TONING_PAPER_CHROMA: f64 = 0.05;
/// Maximum knee reach of `TonalityProtection` at `100`.
pub const PROTECTION_REACH: f64 = 0.4;
/// Maximum corner EV shift of `VignetteFull` at `±100`.
pub const VIGNETTE_REACH: f64 = 1.5;
/// Maximum burn half-way inward reach of `BurnEdges` at `size = 100`.
pub const BURN_REACH: f64 = 0.54;
/// Film grain middle octave cell range in file pixels (`granularity = 0..100`).
pub const FILM_GRAIN_CELL_MIN: f64 = 0.4;
pub const FILM_GRAIN_CELL_MAX: f64 = 2.0;

// ---- Extended sRGB & OKLab Math (exact match to pointwise.wgsl & KernelLibrary.swift) ----

#[inline]
pub fn sstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let d = edge1 - edge0;
    if d.abs() < 1e-7 {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / d).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
pub fn encode_display_scalar(v: f32) -> f32 {
    let a = v.abs();
    let s = if v >= 0.0 { 1.0 } else { -1.0 };
    if a <= 0.0031308 {
        s * a * 12.92
    } else {
        s * (1.055 * a.powf(1.0 / 2.4) - 0.055)
    }
}

#[inline]
pub fn decode_display_scalar(v: f32) -> f32 {
    let a = v.abs();
    let s = if v >= 0.0 { 1.0 } else { -1.0 };
    if a <= 0.04045 {
        s * (a / 12.92)
    } else {
        s * ((a + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
pub fn encode_display3(c: [f32; 3]) -> [f32; 3] {
    [encode_display_scalar(c[0]), encode_display_scalar(c[1]), encode_display_scalar(c[2])]
}

#[inline]
pub fn decode_display3(c: [f32; 3]) -> [f32; 3] {
    [decode_display_scalar(c[0]), decode_display_scalar(c[1]), decode_display_scalar(c[2])]
}

#[inline]
fn signed_cbrt(v: f32) -> f32 {
    let a = v.abs();
    if a < 1e-12 {
        return 0.0;
    }
    let s = if v >= 0.0 { 1.0 } else { -1.0 };
    s * a.powf(1.0 / 3.0)
}

#[inline]
#[allow(clippy::excessive_precision)]
pub fn to_oklab(c: [f32; 3]) -> [f32; 3] {
    let l = signed_cbrt(0.4122214708 * c[0] + 0.5363325363 * c[1] + 0.0514459929 * c[2]);
    let m = signed_cbrt(0.2119034982 * c[0] + 0.6806995451 * c[1] + 0.1073969566 * c[2]);
    let s = signed_cbrt(0.0883024619 * c[0] + 0.2817188376 * c[1] + 0.6299787005 * c[2]);
    [
        0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
        1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
        0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
    ]
}

#[inline]
pub fn ok_hue(lab: [f32; 3]) -> f32 {
    if lab[1].hypot(lab[2]) > 1e-6 { lab[2].atan2(lab[1]) } else { 0.0 }
}

#[inline]
#[allow(clippy::excessive_precision)]
pub fn from_oklab(lab: [f32; 3]) -> [f32; 3] {
    let l = lab[0] + 0.3963377774 * lab[1] + 0.2158037573 * lab[2];
    let m = lab[0] - 0.1055613458 * lab[1] - 0.0638541728 * lab[2];
    let s = lab[0] - 0.0894841775 * lab[1] - 1.2914855480 * lab[2];
    let l3 = l * l * l;
    let m3 = m * m * m;
    let s3 = s * s * s;
    [
        4.0767416621 * l3 - 3.3077115913 * m3 + 0.2309699292 * s3,
        -1.2684380046 * l3 + 2.6097574011 * m3 - 0.3413193965 * s3,
        -0.0041960863 * l3 - 0.7034186147 * m3 + 1.7076147010 * s3,
    ]
}

#[inline]
fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Photographic S-curve for `BaseToneCurve::Auto` (SDR `ceiling = 1.0`, HDR `ceiling = 4.0`).
///
/// - Shadows & midtones (`x <= 0.15`): gentle toe power curve (`0.24 * (x / 0.15)^1.35`)
///   mapping standard raw 18% grey (~`0.12` linear, ~3 stops below sensor clip) to ~`0.18`
///   display linear (`0.46` sRGB) with clean shadow depth.
/// - Highlights (`x > 0.15`): `C¹`-continuous rational shoulder `y0 + span * u / (1 + u^q)^(1/q)`
///   (`q = 1.8`) in overflow-safe form. Shadows and midtones match identically between SDR and HDR;
///   only highlights diverge smoothly toward `ceiling`.
#[inline]
fn filmic_curve(x: f32, ceiling: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    const X0: f32 = 0.15;
    const Y0: f32 = 0.24;
    const P: f32 = 1.35;
    const Q: f32 = 1.8;
    const S0: f32 = P * Y0 / X0; // 2.16
    if x <= X0 {
        return Y0 * (x / X0).powf(P);
    }
    let span = ceiling - Y0;
    let u = S0 * (x - X0) / span;
    let roll = if u <= 1.0 {
        u / (1.0 + u.powf(Q)).powf(1.0 / Q)
    } else {
        1.0 / (1.0 + (1.0 / u).powf(Q)).powf(1.0 / Q)
    };
    Y0 + span * roll
}

#[inline]
pub fn apply_base_curve(rgb: [f32; 3], mode: f32) -> [f32; 3] {
    if mode < 0.5 {
        return rgb;
    }
    let ceiling = if mode > 1.5 { 4.0 } else { 1.0 };
    [
        filmic_curve(rgb[0], ceiling),
        filmic_curve(rgb[1], ceiling),
        filmic_curve(rgb[2], ceiling),
    ]
}

// ---- 1024×1 ToneLUT (matching ToneLUT.swift) ------------------------------------

/// 1024-sample 4-channel `[R, G, B, Luma]` tone LUT with optional slope-1 beyond ends.
#[derive(Clone, Debug)]
pub struct ToneLut1024 {
    pub data: Vec<[f32; 4]>,
    pub rgb_active: bool,
    pub luma_active: bool,
}

impl Default for ToneLut1024 {
    fn default() -> Self {
        let mut data = Vec::with_capacity(TONE_LUT_1024_LEN);
        for i in 0..TONE_LUT_1024_LEN {
            let v = i as f32 / (TONE_LUT_1024_LEN - 1) as f32;
            data.push([v, v, v, v]);
        }
        Self { data, rgb_active: false, luma_active: false }
    }
}

impl ToneLut1024 {
    pub fn bake(
        levels: Option<&Levels>,
        curves: Option<&Curves>,
        beyond_black: bool,
        beyond_white: bool,
    ) -> Self {
        let lv = levels.copied().unwrap_or_default().normalized();
        let cv = curves.cloned().unwrap_or_default();

        let rgb_active = !lv.is_identity()
            || !curve_points_are_identity(&cv.rgb)
            || !curve_points_are_identity(&cv.red)
            || !curve_points_are_identity(&cv.green)
            || !curve_points_are_identity(&cv.blue);
        let luma_active = !curve_points_are_identity(&cv.luma);

        if !rgb_active && !luma_active {
            return Self::default();
        }

        let rgb_spline = MonotoneCurve::new(&cv.rgb);
        let ch_splines = [
            MonotoneCurve::new(&cv.red),
            MonotoneCurve::new(&cv.green),
            MonotoneCurve::new(&cv.blue),
        ];
        let ch_levels = [lv.red, lv.green, lv.blue];
        let luma_spline = MonotoneCurve::new(&cv.luma);

        let mut data = Vec::with_capacity(TONE_LUT_1024_LEN);
        for i in 0..TONE_LUT_1024_LEN {
            let x = i as f64 / (TONE_LUT_1024_LEN - 1) as f64;
            let mut slot = [x as f32; 4];
            if rgb_active {
                let shared = apply_level_beyond(&lv.rgb, x, beyond_black, beyond_white);
                for c in 0..3 {
                    let leveled = apply_level_beyond(&ch_levels[c], shared, beyond_black, beyond_white);
                    let after_rgb = rgb_spline.eval(leveled, beyond_black, beyond_white);
                    let after_ch = ch_splines[c].eval(after_rgb, beyond_black, beyond_white);
                    slot[c] = after_ch as f32;
                }
            }
            if luma_active {
                slot[3] = luma_spline.eval(x, beyond_black, beyond_white) as f32;
            }
            data.push(slot);
        }

        Self { data, rgb_active, luma_active }
    }

    #[inline]
    pub fn sample(&self, x: f32, ch: usize) -> f32 {
        let clamped = x.clamp(0.0, 1.0);
        let t = clamped * (TONE_LUT_1024_LEN - 1) as f32;
        let i0 = (t.floor() as usize).min(TONE_LUT_1024_LEN - 1);
        let i1 = (i0 + 1).min(TONE_LUT_1024_LEN - 1);
        let frac = t - t.floor();
        let v0 = self.data[i0][ch];
        let v1 = self.data[i1][ch];
        let y = v0 + (v1 - v0) * frac;
        y + (x - clamped)
    }
}

fn apply_level_beyond(ch: &LevelsChannel, x: f64, beyond_black: bool, beyond_white: bool) -> f64 {
    if ch.is_identity() {
        return x;
    }
    let span = (ch.input_white - ch.input_black).max(1e-6);
    let raw = (x - ch.input_black) / span;
    let t = raw.clamp(0.0, 1.0);
    let shaped = t.powf(1.0 / ch.midtone.max(1e-3));
    let inside = ch.output_black + shaped * (ch.output_white - ch.output_black);
    if beyond_black && raw < 0.0 {
        return inside + (x - ch.input_black);
    }
    if beyond_white && raw > 1.0 {
        return inside + (x - ch.input_white);
    }
    inside
}

struct MonotoneCurve {
    xs: Vec<f64>,
    ys: Vec<f64>,
    tangents: Vec<f64>,
}

impl MonotoneCurve {
    fn new(raw: &[crate::recipe::CurvePoint]) -> Self {
        let mut pts: Vec<(f64, f64)> = raw.iter().map(|p| (p.x.clamp(0.0, 1.0), p.y.clamp(0.0, 1.0))).collect();
        pts.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut dedup: Vec<(f64, f64)> = Vec::with_capacity(pts.len());
        for p in pts {
            if let Some(last) = dedup.last_mut()
                && (last.0 - p.0).abs() < 1e-9
            {
                *last = p;
            } else {
                dedup.push(p);
            }
        }
        if dedup.len() < 2 {
            dedup = vec![(0.0, 0.0), (1.0, 1.0)];
        }
        let n = dedup.len();
        let xs: Vec<f64> = dedup.iter().map(|p| p.0).collect();
        let ys: Vec<f64> = dedup.iter().map(|p| p.1).collect();
        let mut slopes = vec![0.0; n - 1];
        for i in 0..(n - 1) {
            slopes[i] = (ys[i + 1] - ys[i]) / (xs[i + 1] - xs[i]).max(1e-9);
        }
        let mut m = vec![0.0; n];
        m[0] = slopes[0];
        m[n - 1] = slopes[n - 2];
        for i in 1..(n - 1) {
            m[i] = if slopes[i - 1] * slopes[i] <= 0.0 { 0.0 } else { 0.5 * (slopes[i - 1] + slopes[i]) };
        }
        for i in 0..(n - 1) {
            if slopes[i].abs() < 1e-12 {
                m[i] = 0.0;
                m[i + 1] = 0.0;
            } else {
                let a = m[i] / slopes[i];
                let b = m[i + 1] / slopes[i];
                let h = a * a + b * b;
                if h > 9.0 {
                    let t = 3.0 / h.sqrt();
                    m[i] = t * a * slopes[i];
                    m[i + 1] = t * b * slopes[i];
                }
            }
        }
        Self { xs, ys, tangents: m }
    }

    fn eval(&self, x: f64, beyond_black: bool, beyond_white: bool) -> f64 {
        let first = self.xs[0];
        let last = self.xs[self.xs.len() - 1];
        if x <= first {
            return self.ys[0] + if beyond_black { x - first } else { 0.0 };
        }
        if x >= last {
            return self.ys[self.ys.len() - 1] + if beyond_white { x - last } else { 0.0 };
        }
        let seg = self.xs.partition_point(|&v| v <= x).saturating_sub(1).min(self.xs.len() - 2);
        let h = (self.xs[seg + 1] - self.xs[seg]).max(1e-9);
        let t = ((x - self.xs[seg]) / h).clamp(0.0, 1.0);
        let t2 = t * t;
        let t3 = t2 * t;
        (2.0 * t3 - 3.0 * t2 + 1.0) * self.ys[seg]
            + (t3 - 2.0 * t2 + t) * h * self.tangents[seg]
            + (-2.0 * t3 + 3.0 * t2) * self.ys[seg + 1]
            + (t3 - t2) * h * self.tangents[seg + 1]
    }
}

// ---- 361×2 OKLCh ColorLUT (matching ColorLUT.swift) ------------------------------

const BAND_HUES: [f64; 8] = [29.0, 62.0, 110.0, 142.0, 195.0, 264.0, 300.0, 340.0];
const MONO_CENTRES: [f64; 6] = [29.0, 110.0, 142.0, 195.0, 264.0, 328.0];

/// Signed angular distance `a - b` in `(-180, 180]`.
#[inline]
fn signed_angle(a: f64, b: f64) -> f64 {
    let mut d = (a - b) % 360.0;
    if d > 180.0 {
        d -= 360.0;
    }
    if d < -180.0 {
        d += 360.0;
    }
    d
}

fn circular_partition(hue: f64, centres: &[f64], index: usize) -> f64 {
    let n = centres.len();
    let c = centres[index];
    let prev = centres[(index + n - 1) % n];
    let next = centres[(index + 1) % n];
    let d = signed_angle(hue, c);
    let span = if d >= 0.0 { signed_angle(next, c).abs() } else { signed_angle(c, prev).abs() };
    if span <= 0.0 || d.abs() >= span {
        return 0.0;
    }
    let t = d.abs() / span;
    0.5 * (1.0 + (std::f64::consts::PI * t).cos())
}

fn range_weight(hue: f64, range: &ColorEditorRange) -> f64 {
    let d = signed_angle(hue, range.hue).abs();
    let half = range.width.max(1.0) * 0.5;
    if d <= half {
        return 1.0;
    }
    let feather = (range.width * range.smoothness / 100.0).max(0.5);
    if d >= half + feather {
        return 0.0;
    }
    0.5 * (1.0 + (std::f64::consts::PI * (d - half) / feather).cos())
}

fn mono_weight(hue: f64, bw: &BlackAndWhite) -> f64 {
    bw.red * circular_partition(hue, &MONO_CENTRES, 0)
        + bw.yellow * circular_partition(hue, &MONO_CENTRES, 1)
        + bw.green * circular_partition(hue, &MONO_CENTRES, 2)
        + bw.cyan * circular_partition(hue, &MONO_CENTRES, 3)
        + bw.blue * circular_partition(hue, &MONO_CENTRES, 4)
        + bw.magenta * circular_partition(hue, &MONO_CENTRES, 5)
}

/// 361×2 OKLCh hue lookup table (`row 0 = [hue/60, sat/100, light/100, 1]`,
/// `row 1 = [bw_sens/100, skin_weight, 0, 1]`). Stored directly in signed `[-1, 1]` floats.
#[derive(Clone, Debug)]
pub struct ColorLut361 {
    pub data: Vec<[f32; 4]>,
}

impl Default for ColorLut361 {
    fn default() -> Self {
        Self { data: vec![[0.0, 0.0, 0.0, 1.0]; COLOR_LUT_LEN] }
    }
}

impl ColorLut361 {
    pub fn bake(editor: Option<&ColorEditor>, bw: Option<&BlackAndWhite>) -> Self {
        let editor = editor.filter(|e| !e.is_identity());
        let bw = bw.filter(|b| b.enabled);
        if editor.is_none() && bw.is_none() {
            return Self::default();
        }
        let mut data = vec![[0.0, 0.0, 0.0, 1.0]; COLOR_LUT_LEN];
        for col in 0..COLOR_LUT_WIDTH {
            let hue = (col % 360) as f64;
            if let Some(ed) = editor {
                let mut shift = 0.0;
                let mut sat = 0.0;
                let mut light = 0.0;
                for (bi, &band) in ColorBand::ALL.iter().enumerate() {
                    let adj = ed.band(band);
                    if adj.is_identity() {
                        continue;
                    }
                    let w = circular_partition(hue, &BAND_HUES, bi);
                    shift += w * adj.hue;
                    sat += w * adj.saturation;
                    light += w * adj.lightness;
                }
                for range in ed.ranges.iter().filter(|r| r.is_enabled) {
                    let w = range_weight(hue, range);
                    shift += w * range.adjustment.hue;
                    sat += w * range.adjustment.saturation;
                    light += w * range.adjustment.lightness;
                }
                if let Some(skin) = &ed.skin_tone {
                    let w = range_weight(hue, &skin.range);
                    shift += w * skin.range.adjustment.hue;
                    sat += w * skin.range.adjustment.saturation;
                    light += w * skin.range.adjustment.lightness;
                    data[COLOR_LUT_WIDTH + col][1] = w.clamp(0.0, 1.0) as f32;
                }
                data[col] = [
                    (shift / 60.0).clamp(-1.0, 1.0) as f32,
                    (sat / 100.0).clamp(-1.0, 1.0) as f32,
                    (light / 100.0).clamp(-1.0, 1.0) as f32,
                    1.0,
                ];
            }
            if let Some(mono) = bw {
                data[COLOR_LUT_WIDTH + col][0] = (mono_weight(hue, mono) / 100.0).clamp(-1.0, 1.0) as f32;
            }
        }
        Self { data }
    }

    #[inline]
    pub fn sample_row(&self, hue_deg: f32, row: usize) -> [f32; 4] {
        let h = hue_deg.clamp(0.0, 360.0);
        let i0 = (h.floor() as usize).min(360);
        let i1 = (i0 + 1).min(360);
        let f = h - h.floor();
        let base = row * COLOR_LUT_WIDTH;
        let a = self.data[base + i0];
        let b = self.data[base + i1];
        [
            a[0] + (b[0] - a[0]) * f,
            a[1] + (b[1] - a[1]) * f,
            a[2] + (b[2] - a[2]) * f,
            a[3] + (b[3] - a[3]) * f,
        ]
    }
}

// ---- Stage 3 & Finish Uniform Block ---------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct PointwiseUniforms {
    pub dims: [f32; 4],
    pub flags0: [f32; 4],
    pub flags1: [f32; 4],
    pub cb_master: [f32; 4],
    pub cb_shadows: [f32; 4],
    pub cb_midtones: [f32; 4],
    pub cb_highlights: [f32; 4],
    pub skin0: [f32; 4],
    pub skin1: [f32; 4],
    pub bw_split: [f32; 4],
    pub bw_legacy: [f32; 4],
    pub protection: [f32; 4],
    pub toning0: [f32; 4],
    pub toning1: [f32; 4],
    pub lut_slots: [GpuLutSlot; MAX_GPU_LUT_SLOTS],
    pub fin_frame: [f32; 4],
    pub fin_vig: [f32; 4],
    pub fin_cg: [f32; 4],
    pub fin_grain: [f32; 4],
    pub burn_strength: [f32; 4],
    pub burn_low: [f32; 4],
    pub burn_high: [f32; 4],
}

fn pack_cb_zone(z: ColorBalanceZone) -> [f32; 4] {
    let rad = z.hue.to_radians();
    let push = (z.amount / 100.0) * COLOR_BALANCE_MAX_PUSH;
    [
        (push * rad.cos()) as f32,
        (push * rad.sin()) as f32,
        (z.saturation / 100.0) as f32,
        (z.lightness / 100.0) as f32,
    ]
}

fn pack_bw_split(bw: &BlackAndWhite) -> [f32; 4] {
    let h = bw.highlight_hue.to_radians();
    let s = bw.shadow_hue.to_radians();
    let hs = (bw.highlight_saturation / 100.0) * BW_SPLIT_MAX_PUSH;
    let ss = (bw.shadow_saturation / 100.0) * BW_SPLIT_MAX_PUSH;
    [(hs * h.cos()) as f32, (hs * h.sin()) as f32, (ss * s.cos()) as f32, (ss * s.sin()) as f32]
}

fn hue_to_legacy_tint(hue_deg: f32) -> [f32; 3] {
    let h = hue_deg.rem_euclid(360.0) / 60.0;
    let x = 1.0 - (h % 2.0 - 1.0).abs();
    let (r, g, b) = match h as u32 {
        0 => (1.0, x, 0.0),
        1 => (x, 1.0, 0.0),
        2 => (0.0, 1.0, x),
        3 => (0.0, x, 1.0),
        4 => (x, 0.0, 1.0),
        _ => (1.0, 0.0, x),
    };
    let rgb = [0.5 + 0.5 * r, 0.5 + 0.5 * g, 0.5 + 0.5 * b];
    let y = dot3(rgb, LUMA).max(1e-4);
    [rgb[0] / y, rgb[1] / y, rgb[2] / y]
}

fn pack_toning(t: &Toning) -> ([f32; 4], [f32; 4]) {
    let silver = (t.silver_strength.clamp(0.0, 100.0) / 100.0) * TONING_SILVER_CHROMA;
    let paper = (t.paper_strength.clamp(0.0, 100.0) / 100.0) * TONING_PAPER_CHROMA;
    let sh = t.silver_hue.to_radians();
    let ph = t.paper_hue.to_radians();
    let bal = t.balance.clamp(-100.0, 100.0) / 100.0;
    (
        [(silver * sh.cos()) as f32, (silver * sh.sin()) as f32, (paper * ph.cos()) as f32, (paper * ph.sin()) as f32],
        [(0.5 + 0.3 * bal) as f32, 0.3, 0.0, 0.0],
    )
}

fn burn_ramp(edge: BurnEdge) -> (f32, f32, f32) {
    let half = BURN_REACH * (edge.size.clamp(0.0, 100.0) / 100.0);
    let spread = half * (edge.transition.clamp(0.0, 100.0) / 100.0);
    let strength = if half > 0.0 { edge.strength.clamp(0.0, 100.0) / 100.0 } else { 0.0 };
    (strength as f32, (half - spread) as f32, (half + spread) as f32)
}

/// Complete baked Stage 3 + Finish plan shared by GPU (`PointwiseGpuPass`) and CPU.
#[derive(Clone, Debug)]
pub struct Stage3Plan {
    pub uniforms: PointwiseUniforms,
    pub tone_lut: ToneLut1024,
    pub color_lut: ColorLut361,
    pub lut_stack: LutStack,
    pub lut_gpu_data: Vec<[f32; 4]>,
    pub stage3_active: bool,
    pub finish_active: bool,
}

impl Stage3Plan {
    /// Builds Stage 3 + Finish parameters from `recipe`, optional `lut_resolver`,
    /// and `use_stage3_tone_lut` (true when Stage 3 handles `ToneLut1024` instead of `common.wgsl`).
    pub fn from_recipe(
        recipe: &EditRecipe,
        lut_resolver: Option<&dyn LutResolver>,
        use_stage3_tone_lut: bool,
        use_stage3_bw: bool,
        use_finish_pass: bool,
    ) -> Self {
        Self::from_recipe_with_source(
            recipe,
            lut_resolver,
            use_stage3_tone_lut,
            use_stage3_bw,
            use_finish_pass,
            false,
        )
    }

    /// Like [`Stage3Plan::from_recipe`], taking `is_raw` so normalized RAW recipes
    /// (`recipe.base == None`) default to `BaseToneCurve::Auto` while JPEGs default to `Linear`.
    pub fn from_recipe_with_source(
        recipe: &EditRecipe,
        lut_resolver: Option<&dyn LutResolver>,
        use_stage3_tone_lut: bool,
        use_stage3_bw: bool,
        use_finish_pass: bool,
        is_raw: bool,
    ) -> Self {
        let (tone_curve, _hl_recovery, high_dynamic_range, _vendor_lens) =
            effective_base_characteristics(recipe, is_raw);
        let norm = recipe.normalized();
        let mut u = PointwiseUniforms::default();

        // 1. BaseCharacteristics
        let base_mode = if tone_curve == BaseToneCurve::Auto {
            if high_dynamic_range { 2.0 } else { 1.0 }
        } else {
            0.0
        };
        u.dims[2] = base_mode;

        // 2. ToneLut1024 (with slope-1 beyond ends when TonalityProtection is active)
        let prot = norm.protection.filter(|p| !p.is_identity());
        let beyond_black = prot.is_some_and(|p| p.shadows > 0.0);
        let beyond_white = prot.is_some_and(|p| p.highlights > 0.0);
        let curves_all = norm.curves_all();
        let tone_lut = if use_stage3_tone_lut {
            ToneLut1024::bake(norm.levels.as_ref(), curves_all.as_ref(), beyond_black, beyond_white)
        } else {
            ToneLut1024::default()
        };
        u.dims[3] = if tone_lut.rgb_active { 1.0 } else { 0.0 };
        u.flags0[0] = if tone_lut.luma_active { 1.0 } else { 0.0 };

        // 3. ColorEditor + SkinTone + ColorBalance + BlackAndWhite
        let editor = norm.color_editor.as_ref().filter(|e| !e.is_identity());
        let balance = norm.color_balance.as_ref().filter(|b| !b.is_identity());
        let bw = if use_stage3_bw { norm.black_and_white.as_ref().filter(|b| b.enabled) } else { None };
        let skin = editor.and_then(|e| e.skin_tone.as_ref()).filter(|s| !s.is_identity());

        let color_lut = ColorLut361::bake(editor, bw);
        u.flags0[1] = if editor.is_some() { 1.0 } else { 0.0 };
        u.flags0[2] = if balance.is_some() { 1.0 } else { 0.0 };
        u.flags0[3] = if skin.is_some() { 1.0 } else { 0.0 };
        u.flags1[0] = if bw.is_some() { 1.0 } else { 0.0 };

        if let Some(cb) = balance {
            u.cb_master = pack_cb_zone(cb.master);
            u.cb_shadows = pack_cb_zone(cb.shadows);
            u.cb_midtones = pack_cb_zone(cb.midtones);
            u.cb_highlights = pack_cb_zone(cb.highlights);
        }
        if let Some(sk) = skin {
            u.skin0 = [
                sk.range.hue.to_radians() as f32,
                (sk.uniformity_hue / 100.0).clamp(0.0, 1.0) as f32,
                (sk.uniformity_saturation / 100.0).clamp(0.0, 1.0) as f32,
                (sk.uniformity_lightness / 100.0).clamp(0.0, 1.0) as f32,
            ];
            u.skin1 = [sk.target_chroma as f32, sk.target_lightness as f32, 0.0, 0.0];
        }
        if let Some(mono) = bw {
            u.bw_split = pack_bw_split(mono);
            if mono.highlight_saturation <= 1e-5 && mono.shadow_saturation <= 1e-5 && mono.tone_strength > 1e-5 {
                let tint = hue_to_legacy_tint(mono.tone_hue as f32);
                u.bw_legacy = [tint[0], tint[1], tint[2], (mono.tone_strength / 100.0).clamp(0.0, 1.0) as f32];
            }
        }

        // 4. TonalityProtection
        if let Some(p) = prot {
            u.flags1[1] = 1.0;
            u.protection = [
                (PROTECTION_REACH * (p.shadows.clamp(0.0, 100.0) / 100.0)) as f32,
                (1.0 - PROTECTION_REACH * (p.highlights.clamp(0.0, 100.0) / 100.0)) as f32,
                1.0,
                0.0,
            ];
        } else {
            u.protection = [0.0, 1.0, 1.0, 0.0];
        }

        // 5. 5-Slot 3D LUT Stack (up to 4 user .cube LUTs + optional LookMatch 33³ residual LUT)
        let mut lut_stack = norm
            .luts
            .as_deref()
            .map(|entries| LutStack::resolve(entries, lut_resolver))
            .unwrap_or_default();
        if let Some(ref lm) = norm.look_match
            && lm.is_effective()
        {
            lut_stack.push_look_match(std::sync::Arc::new(bake_look_match_cube_lut(lm)));
        }
        let (lut_slots, lut_gpu_data) = lut_stack.pack_gpu();
        u.lut_slots = lut_slots;
        u.flags1[2] = lut_stack.slots.len() as f32;

        // 6. Monochrome Darkroom Toning
        if let Some(mono) = norm.monochrome
            && !mono.toning.is_identity()
        {
            u.flags1[3] = 1.0;
            let (t0, t1) = pack_toning(&mono.toning);
            u.toning0 = t0;
            u.toning1 = t1;
        }

        let stage3_active = base_mode > 0.5
            || tone_lut.rgb_active
            || tone_lut.luma_active
            || editor.is_some()
            || balance.is_some()
            || skin.is_some()
            || bw.is_some()
            || prot.is_some()
            || !lut_stack.is_empty()
            || u.flags1[3] > 0.5;

        // 7. Finish Pass (VignetteFull, BurnEdges, 4-Style GrainFull)
        let mut finish_active = false;
        if use_finish_pass {
            if let Some(vf) = norm.vignette_full()
                && !vf.is_identity()
            {
                finish_active = true;
                u.fin_vig = [
                    (vf.amount / 100.0 * VIGNETTE_REACH) as f32,
                    (vf.midpoint.clamp(0.0, 100.0) / 100.0) as f32,
                    ((vf.roundness.clamp(-100.0, 100.0) + 100.0) / 200.0) as f32,
                    (vf.feather.clamp(0.0, 100.0) / 100.0) as f32,
                ];
                u.fin_cg[0] = (vf.center_x.clamp(-100.0, 100.0) / 100.0) as f32;
                u.fin_cg[1] = (vf.center_y.clamp(-100.0, 100.0) / 100.0) as f32;
            }
            if let Some(be) = norm.burn_edges
                && !be.is_identity()
            {
                finish_active = true;
                let (sl, ll, hl) = burn_ramp(be.left);
                let (sr, lr, hr) = burn_ramp(be.right);
                let (st, lt, ht) = burn_ramp(be.top);
                let (sb, lb, hb) = burn_ramp(be.bottom);
                u.burn_strength = [sl, sr, st, sb];
                u.burn_low = [ll, lr, lt, lb];
                u.burn_high = [hl, hr, ht, hb];
            }
            if let Some(gf) = norm.grain_full()
                && !gf.is_identity()
            {
                finish_active = true;
                let kind = match gf.kind {
                    GrainKind::Fine => 0.0,
                    GrainKind::Soft => 1.0,
                    GrainKind::Harsh => 2.0,
                    GrainKind::Film => 3.0,
                };
                let gran = gf.granularity.clamp(0.0, 100.0) / 100.0;
                let film_cell = FILM_GRAIN_CELL_MIN + gran * (FILM_GRAIN_CELL_MAX - FILM_GRAIN_CELL_MIN);
                u.fin_cg[2] = (gf.amount.clamp(0.0, 100.0) / 100.0) as f32;
                u.fin_cg[3] = kind;
                u.fin_grain = [
                    (1.0 + 3.0 * gran) as f32,
                    (gf.hardness.clamp(-100.0, 100.0) / 100.0) as f32,
                    film_cell as f32,
                    0.0,
                ];
                u.fin_frame[3] = (gf.seed % 65536) as f32;
            }
        }

        Self { uniforms: u, tone_lut, color_lut, lut_stack, lut_gpu_data, stage3_active, finish_active }
    }

    pub fn set_protection_extremes(&mut self, scene_high_disp: f32, scene_low_disp: f32) {
        self.uniforms.protection[2] = scene_high_disp.max(1.0);
        self.uniforms.protection[3] = scene_low_disp.min(0.0);
    }

    /// Minimal Stage 3 plan that evaluates only `BaseToneCurve::Auto` (used on RAW photos
    /// right before `AdaptiveTone` / `MonochromeStructure` so those display-referred passes
    /// see tone-mapped luminance, matching Swift's `CIRAWFilter` output).
    pub fn base_curve_only(base_mode: f32) -> Self {
        let mut u = PointwiseUniforms::default();
        u.dims[2] = base_mode;
        Self {
            uniforms: u,
            tone_lut: ToneLut1024::bake(None, None, false, false),
            color_lut: ColorLut361::bake(None, None),
            lut_stack: LutStack::default(),
            lut_gpu_data: vec![[0.0; 4]],
            stage3_active: base_mode > 0.5,
            finish_active: false,
        }
    }
}

/// Computes the smoothed `(scene_high_display, scene_low_display)` extremes for
/// `TonalityProtection` after tone/LUT/color/B&W mapping, matching `DevelopEngine+Monochrome.swift`.
pub fn compute_tonality_extremes_cpu(src: &[[f32; 4]], width: u32, height: u32, plan: &Stage3Plan) -> (f32, f32) {
    if src.is_empty() || width == 0 || height == 0 {
        return (1.0, 0.0);
    }
    // Sample on a small proxy grid (<= 192 px) with 3×3 smoothing so single hot pixels don't dominate.
    let step = width.max(height).div_ceil(192).max(1);
    let pw = (width / step).max(1) as usize;
    let ph = (height / step).max(1) as usize;
    let mut lumas = vec![0.0f32; pw * ph];
    for py in 0..ph {
        let sy = (py * step as usize).min(height as usize - 1);
        for px in 0..pw {
            let sx = (px * step as usize).min(width as usize - 1);
            let p = src[sy * width as usize + sx];
            let c = eval_stage3_pre_protection_pixel([p[0], p[1], p[2]], plan);
            lumas[py * pw + px] = dot3(c, LUMA);
        }
    }

    let mut hi_lin = 1.0f32;
    let mut lo_lin = 0.0f32;
    for py in 0..ph {
        for px in 0..pw {
            let mut sum = 0.0f32;
            let mut cnt = 0.0f32;
            for dy in -1i32..=1 {
                let ny = (py as i32 + dy).clamp(0, ph as i32 - 1) as usize;
                for dx in -1i32..=1 {
                    let nx = (px as i32 + dx).clamp(0, pw as i32 - 1) as usize;
                    sum += lumas[ny * pw + nx];
                    cnt += 1.0;
                }
            }
            let avg = sum / cnt;
            hi_lin = hi_lin.max(avg);
            lo_lin = lo_lin.min(avg);
        }
    }
    (encode_display_scalar(hi_lin).max(1.0), encode_display_scalar(lo_lin).min(0.0))
}

/// Evaluates the pre-protection Stage 3 steps (BaseCurve, ToneLUT, ColorEditor/Skin/Balance/B&W).
/// Shared between full `eval_stage3_pixel` and `compute_tonality_extremes_cpu`.
pub fn eval_stage3_pre_protection_pixel(rgb_in: [f32; 3], plan: &Stage3Plan) -> [f32; 3] {
    let u = &plan.uniforms;
    let mut c = apply_base_curve(rgb_in, u.dims[2]);

    // 2. 1024-sample ToneLUT
    if u.dims[3] > 0.5 || u.flags0[0] > 0.5 {
        let mut d = encode_display3(c);
        if u.dims[3] > 0.5 {
            d = [
                plan.tone_lut.sample(d[0], 0),
                plan.tone_lut.sample(d[1], 1),
                plan.tone_lut.sample(d[2], 2),
            ];
        }
        if u.flags0[0] > 0.5 {
            let y = dot3(d, LUMA);
            if y > 1e-5 {
                let s = plan.tone_lut.sample(y, 3) / y;
                d = [d[0] * s, d[1] * s, d[2] * s];
            }
        }
        c = decode_display3(d);
    }

    // 3. OKLab ColorEditor + SkinTone + ColorBalance + B&W
    let editor_on = u.flags0[1] > 0.5;
    let balance_on = u.flags0[2] > 0.5;
    let skin_on = u.flags0[3] > 0.5;
    let bw_on = u.flags1[0] > 0.5;
    if editor_on || balance_on || skin_on || bw_on {
        let lab = to_oklab(c);
        let mut l_ch = lab[0];
        let mut chroma = lab[1].hypot(lab[2]);
        let mut h_rad = ok_hue(lab);
        let hue_deg = (h_rad * 57.295_78).rem_euclid(360.0);
        let chroma_w = sstep(0.008, 0.05, chroma);

        if editor_on || skin_on {
            let edit = plan.color_lut.sample_row(hue_deg, 0);
            h_rad += edit[0] * std::f32::consts::FRAC_PI_3 * chroma_w;
            chroma *= (1.0 + edit[1] * chroma_w).max(0.0);
            l_ch *= 1.0 + 0.35 * edit[2] * chroma_w;
            if skin_on {
                let sw = plan.color_lut.sample_row(hue_deg, 1)[1] * chroma_w;
                let dh = (u.skin0[0] - h_rad).sin().atan2((u.skin0[0] - h_rad).cos());
                h_rad += dh * sw * u.skin0[1];
                chroma += (u.skin1[0] - chroma) * (sw * u.skin0[2]);
                l_ch += (u.skin1[1] - l_ch) * (sw * u.skin0[3] * 0.5);
            }
        }
        let mut ab = [chroma * h_rad.cos(), chroma * h_rad.sin()];

        if balance_on {
            let l = l_ch.clamp(0.0, 1.0);
            let ws = (1.0 - l) * (1.0 - l);
            let wh = l * l;
            let wm = 2.0 * l * (1.0 - l);
            let da = u.cb_master[0] + u.cb_shadows[0] * ws + u.cb_midtones[0] * wm + u.cb_highlights[0] * wh;
            let db = u.cb_master[1] + u.cb_shadows[1] * ws + u.cb_midtones[1] * wm + u.cb_highlights[1] * wh;
            let sat = (1.0 + u.cb_master[2])
                * (1.0 + u.cb_shadows[2] * ws)
                * (1.0 + u.cb_midtones[2] * wm)
                * (1.0 + u.cb_highlights[2] * wh);
            let sat = sat.max(0.0);
            ab = [ab[0] * sat + da, ab[1] * sat + db];
            let dl = u.cb_master[3] + u.cb_shadows[3] * ws + u.cb_midtones[3] * wm + u.cb_highlights[3] * wh;
            l_ch *= (0.6 * dl).exp2();
        }

        if bw_on {
            let sensitivity = plan.color_lut.sample_row(hue_deg, 1)[0];
            l_ch *= (sensitivity * (chroma / 0.12).min(1.0)).exp2();
            let l = l_ch.clamp(0.0, 1.0);
            let w_hi = sstep(0.45, 1.0, l);
            let w_sh = 1.0 - sstep(0.0, 0.55, l);
            ab = [
                u.bw_split[0] * w_hi + u.bw_split[2] * w_sh,
                u.bw_split[1] * w_hi + u.bw_split[3] * w_sh,
            ];
        }
        c = from_oklab([l_ch, ab[0], ab[1]]);

        if bw_on && u.bw_legacy[3] > 1e-5 {
            let y_bw = dot3(c, LUMA).max(0.0);
            let t = u.bw_legacy[3];
            c = [
                y_bw + (y_bw * u.bw_legacy[0] - y_bw) * t,
                y_bw + (y_bw * u.bw_legacy[1] - y_bw) * t,
                y_bw + (y_bw * u.bw_legacy[2] - y_bw) * t,
            ];
        }
    }
    c
}

/// Evaluates Stage 3 colour/tone/LUT/toning on a single scene-linear pixel.
/// Matches `stage3_color` in `shaders/pointwise.wgsl` instruction-for-instruction.
pub fn eval_stage3_pixel(rgb_in: [f32; 3], plan: &Stage3Plan) -> [f32; 3] {
    let u = &plan.uniforms;
    let mut c = eval_stage3_pre_protection_pixel(rgb_in, plan);

    // 4. TonalityProtection
    if u.flags1[1] > 0.5 {
        let l = dot3(c, LUMA);
        let y = encode_display_scalar(l);
        let knee_lo = u.protection[0];
        let knee_hi = u.protection[1];
        let top = u.protection[2].max(1.0);
        let bottom = u.protection[3].min(0.0);
        let mut ny = y;
        if knee_hi < 1.0 && y > knee_hi && top > 1.0 {
            let a = (top - knee_hi) / (1.0 - knee_hi);
            let t = ((y - knee_hi) / (top - knee_hi)).clamp(0.0, 1.0);
            ny = knee_hi + (1.0 - knee_hi) * (1.0 - (1.0 - t).powf(a));
        } else if knee_lo > 0.0 && y < knee_lo && bottom < 0.0 {
            let a = (knee_lo - bottom) / knee_lo;
            let t = ((knee_lo - y) / (knee_lo - bottom)).clamp(0.0, 1.0);
            ny = knee_lo * (1.0 - t).powf(a);
        }
        if ny != y {
            let nl = decode_display_scalar(ny);
            c = if l > 1e-5 {
                let s = nl / l;
                [c[0] * s, c[1] * s, c[2] * s]
            } else {
                [nl, nl, nl]
            };
        }
    }

    // 5. 4-Slot Tetrahedral 3D LUT Stack
    for slot in &plan.lut_stack.slots {
        c = LutAdapter::apply_lut(c, &slot.lut, slot.domain, slot.intensity);
    }

    // 6. Monochrome Darkroom Toning
    if u.flags1[3] > 0.5 {
        let lab = to_oklab(c);
        let l = lab[0].clamp(0.0, 1.0);
        let paper = sstep(u.toning1[0] - u.toning1[1], u.toning1[0] + u.toning1[1], l);
        let silver = (1.0 - paper) * sstep(0.0, 0.3, l);
        let ab = [
            u.toning0[0] * silver + u.toning0[2] * paper * l,
            u.toning0[1] * silver + u.toning0[3] * paper * l,
        ];
        let mut o = from_oklab([lab[0], ab[0], ab[1]]);
        let top = o[0].max(o[1]).max(o[2]);
        let was = c[0].max(c[1]).max(c[2]);
        if top > 1.0 && was <= 1.0 {
            o = [o[0] / top, o[1] / top, o[2] / top];
        }
        c = o;
    }

    c
}

/// Applies Stage 3 colour/tone/LUT/toning across a flat linear RGBA image on CPU.
pub fn apply_stage3_cpu(src: &[[f32; 4]], width: u32, height: u32, plan: &Stage3Plan) -> Vec<[f32; 4]> {
    if !plan.stage3_active {
        return src.to_vec();
    }
    let mut out = Vec::with_capacity(width as usize * height as usize);
    for px in src {
        let rgb = eval_stage3_pixel([px[0], px[1], px[2]], plan);
        out.push([rgb[0], rgb[1], rgb[2], px[3]]);
    }
    out
}

/// Renders an `sRGB` horizontal darkroom toning swatch (`width × height` RGBA8)
/// using the exact same OKLab silver/paper toning math as `eval_stage3_pixel` and
/// `pointwise.wgsl`. Used by the inspector's Darkroom Toning swatches so every
/// preview matches the engine 1:1.
pub fn render_toning_swatch_rgba8(toning: Toning, width: usize, height: usize) -> Vec<u8> {
    let w = width.max(2);
    let h = height.max(1);
    let active = !toning.is_identity();
    let (toning0, toning1) = pack_toning(&toning);

    let mut row = Vec::with_capacity(w * 4);
    for x in 0..w {
        let t = x as f32 / (w - 1) as f32;
        let display_gray = 0.06 + t * 0.88;
        let lin_g = decode_display_scalar(display_gray);
        let mut c = [lin_g, lin_g, lin_g];
        if active {
            let lab = to_oklab(c);
            let l = lab[0].clamp(0.0, 1.0);
            let paper = sstep(toning1[0] - toning1[1], toning1[0] + toning1[1], l);
            let silver = (1.0 - paper) * sstep(0.0, 0.3, l);
            let ab = [
                toning0[0] * silver + toning0[2] * paper * l,
                toning0[1] * silver + toning0[3] * paper * l,
            ];
            let mut o = from_oklab([lab[0], ab[0], ab[1]]);
            let top = o[0].max(o[1]).max(o[2]);
            let was = c[0].max(c[1]).max(c[2]);
            if top > 1.0 && was <= 1.0 {
                o = [o[0] / top, o[1] / top, o[2] / top];
            }
            c = o;
        }
        let srgb = encode_display3(c);
        row.push((srgb[0].clamp(0.0, 1.0) * 255.0).round() as u8);
        row.push((srgb[1].clamp(0.0, 1.0) * 255.0).round() as u8);
        row.push((srgb[2].clamp(0.0, 1.0) * 255.0).round() as u8);
        row.push(255);
    }

    let mut out = Vec::with_capacity(w * h * 4);
    for _ in 0..h {
        out.extend_from_slice(&row);
    }
    out
}

#[inline]
fn pw_hash_u32(ix: i32, iy: i32, seed: u32) -> f32 {
    let ux = ix as u32;
    let uy = iy as u32;
    let mut h = ux.wrapping_mul(374_761_393) ^ uy.wrapping_mul(668_265_263) ^ seed.wrapping_mul(2_246_822_519);
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    h ^= h >> 16;
    (h & 0x00ff_ffff) as f32 / 16_777_215.0
}

#[inline]
fn pw_value_noise(px: f32, py: f32, seed: u32) -> f32 {
    let ix = px.floor() as i32;
    let iy = py.floor() as i32;
    let fx = px - px.floor();
    let fy = py - py.floor();
    let ux = fx * fx * (3.0 - 2.0 * fx);
    let uy = fy * fy * (3.0 - 2.0 * fy);
    let a = pw_hash_u32(ix, iy, seed);
    let b = pw_hash_u32(ix + 1, iy, seed);
    let c = pw_hash_u32(ix, iy + 1, seed);
    let d = pw_hash_u32(ix + 1, iy + 1, seed);
    let top = a + (b - a) * ux;
    let bot = c + (d - c) * ux;
    (top + (bot - top) * uy) * 2.0 - 1.0
}

/// Evaluates Finish pass (`VignetteFull`, `BurnEdges`, 4-style `GrainFull`) on one pixel.
/// Matches `finish_pass` in `shaders/pointwise.wgsl` instruction-for-instruction.
pub fn eval_finish_pixel(px: [f32; 4], x: u32, y: u32, u: &PointwiseUniforms) -> [f32; 4] {
    if px[3] <= 0.0001 {
        return [0.0; 4];
    }
    let mut c = [px[0], px[1], px[2]];
    let fw = u.fin_frame[0];
    let fh = u.fin_frame[1];
    let pos_x = x as f32 + 0.5;
    let pos_y = y as f32 + 0.5;

    // 1. Full Vignette
    if u.fin_vig[0].abs() > 1e-6 {
        let mid_x = fw * 0.5;
        let mid_y = fh * 0.5;
        let half_diag = mid_x.hypot(mid_y);
        let round = u.fin_vig[2];
        let rx = (mid_x * std::f32::consts::SQRT_2 + (half_diag - mid_x * std::f32::consts::SQRT_2) * round).max(1.0);
        let ry = (mid_y * std::f32::consts::SQRT_2 + (half_diag - mid_y * std::f32::consts::SQRT_2) * round).max(1.0);
        let cx = mid_x * (1.0 + u.fin_cg[0]);
        let cy = mid_y * (1.0 + u.fin_cg[1]);
        let r = ((pos_x - cx) / rx).hypot((pos_y - cy) / ry);
        let width = 0.15 + 0.85 * u.fin_vig[3];
        let t = (0.5 + (r - u.fin_vig[1]) / width).clamp(0.0, 1.0);
        let v = t * t * (3.0 - 2.0 * t);
        let g = (u.fin_vig[0] * v).exp2();
        c = [c[0] * g, c[1] * g, c[2] * g];
    }

    // 2. BurnEdges
    let burn = u.burn_strength;
    if burn[0] + burn[1] + burn[2] + burn[3] > 0.0 {
        let ux = pos_x / fw.max(1.0);
        let uy = pos_y / fh.max(1.0);
        let dists = [ux, 1.0 - ux, uy, 1.0 - uy];
        let mut all = 1.0f32;
        for i in 0..4 {
            let open = sstep(u.burn_low[i], u.burn_high[i].max(u.burn_low[i] + 1e-4), dists[i]);
            all *= 1.0 - burn[i] * (1.0 - open);
        }
        if all < 0.9999 {
            let d = encode_display3([c[0].max(0.0), c[1].max(0.0), c[2].max(0.0)]);
            c = decode_display3([d[0] * all, d[1] * all, d[2] * all]);
        }
    }

    // 3. 4-Style Film Grain
    let g_amt = u.fin_cg[2];
    let g_kind = u.fin_cg[3];
    if g_amt > 1e-5 {
        let seed = (u.fin_frame[3] + 0.5) as u32;
        let scale = u.fin_frame[2].max(1e-3);
        if g_kind > 2.5 {
            let fc = u.fin_grain[2].max(0.05);
            let cells = [0.5 * fc, 1.0 * fc, 2.0 * fc];
            let out_c = [cells[0] * scale, cells[1] * scale, cells[2] * scale];
            let keep = [
                (out_c[0].min(1.0) / cells[0].min(1.0)).min(1.0),
                (out_c[1].min(1.0) / cells[1].min(1.0)).min(1.0),
                (out_c[2].min(1.0) / cells[2].min(1.0)).min(1.0),
            ];
            let hh = 0.5 + 0.5 * u.fin_grain[1];
            let wt = [0.1 + 0.45 * hh, 0.6, 0.8 - 0.45 * hh];
            let wlen = (wt[0] * wt[0] + wt[1] * wt[1] + wt[2] * wt[2]).sqrt();
            let mut n = wt[0] * keep[0] * pw_value_noise(pos_x / out_c[0], pos_y / out_c[0], seed)
                + wt[1] * keep[1] * pw_value_noise(pos_x / out_c[1] + 31.7, pos_y / out_c[1] + 31.7, seed ^ 0x1b87)
                + wt[2] * keep[2] * pw_value_noise(pos_x / out_c[2] + 71.3, pos_y / out_c[2] + 71.3, seed ^ 0x5a5a);
            n /= 0.41 * wlen;
            let mut d = encode_display3(c);
            let y_disp = dot3(d, LUMA).clamp(0.0, 1.0);
            let env = (4.0 * y_disp * (1.0 - y_disp)).max(0.0).powf(0.62);
            let delta = n * g_amt * 0.125 * env;
            d = [d[0] + delta, d[1] + delta, d[2] + delta];
            c = decode_display3(d);
        } else {
            let cell = u.fin_grain[0] * scale;
            let damp = cell.min(1.0).sqrt();
            let qx = pos_x / cell.max(1.0);
            let qy = pos_y / cell.max(1.0);
            let ix = qx.floor() as i32;
            let iy = qy.floor() as i32;
            let n = if g_kind < 0.5 {
                (pw_hash_u32(ix, iy, seed) + pw_hash_u32(ix + 17, iy + 31, seed ^ 0x5a5a) - 1.0) * 1.2
            } else if g_kind < 1.5 {
                pw_value_noise(qx * 0.7, qy * 0.7, seed) * 1.5
            } else {
                let u_val = pw_hash_u32(ix, iy, seed) * 2.0 - 1.0;
                (if u_val >= 0.0 { 1.0 } else { -1.0 }) * u_val.abs().sqrt() * 1.1
            };
            let mut d = encode_display3(c);
            let y_disp = dot3(d, LUMA).clamp(0.0, 1.0);
            let midtones = 4.0 * y_disp * (1.0 - y_disp);
            let delta = n * g_amt * 0.12 * damp * (0.25 + 0.75 * midtones);
            d = [d[0] + delta, d[1] + delta, d[2] + delta];
            c = decode_display3(d);
        }
    }

    [c[0], c[1], c[2], px[3]]
}

/// Applies the Finish pass (`VignetteFull`, `BurnEdges`, 4-style `GrainFull`) on CPU.
pub fn apply_finish_cpu(src: &[[f32; 4]], width: u32, height: u32, plan: &Stage3Plan, render_scale: f32) -> Vec<[f32; 4]> {
    if !plan.finish_active {
        return src.to_vec();
    }
    let mut u = plan.uniforms;
    u.fin_frame[0] = width as f32;
    u.fin_frame[1] = height as f32;
    u.fin_frame[2] = render_scale;
    let mut out = Vec::with_capacity(width as usize * height as usize);
    for y in 0..height {
        for x in 0..width {
            let px = src[y as usize * width as usize + x as usize];
            out.push(eval_finish_pixel(px, x, y, &u));
        }
    }
    out
}

/// Evaluates the bakeable pointwise colour chain (`Exposure` + `Stage3` including `ToneLut1024`,
/// `ColorEditor`, `SkinTone`, `ColorBalance`, `BlackAndWhite`, 4-slot `LutStack`, `Toning`)
/// for a single scene-linear Rec.709 RGB triple. Used by `ExportLUT`.
pub fn eval_recipe_pointwise_rgb(
    rgb: [f32; 3],
    recipe: &EditRecipe,
    plan: &Stage3Plan,
) -> [f32; 3] {
    let exp = recipe.exposure.unwrap_or_default();
    let mut c = [rgb[0], rgb[1], rgb[2]];
    // Global exposure, contrast, brightness, saturation (matching cpu::develop_pixel neutral base).
    let ev = exp.exposure.clamp(-4.0, 4.0) as f32;
    let con = (1.0 + exp.contrast / 100.0 * 0.75).clamp(0.25, 2.0) as f32;
    let bri = (exp.brightness / 100.0).clamp(-1.0, 1.0) as f32;
    let sat = (1.0 + exp.saturation / 100.0).clamp(0.0, 2.0) as f32;

    if ev.abs() > 1e-6 || (con - 1.0).abs() > 1e-6 || bri.abs() > 1e-6 {
        let i = dot3(c, LUMA).max(1e-6).log2();
        let exposed = i + ev;
        let contrasted = exposed + crate::cpu::contrast_delta(exposed - crate::params::PIVOT, con - 1.0);
        let o = contrasted + crate::cpu::brightness_delta(contrasted, bri);
        let g = (o - i).exp2();
        c = [c[0] * g, c[1] * g, c[2] * g];
    }
    if (sat - 1.0).abs() > 1e-6 {
        let y = dot3(c, LUMA);
        c = [
            (y + (c[0] - y) * sat).max(0.0),
            (y + (c[1] - y) * sat).max(0.0),
            (y + (c[2] - y) * sat).max(0.0),
        ];
    }
    eval_stage3_pixel(c, plan)
}

/// GPU runner for `stage3_color` and `finish_pass` (`shaders/pointwise.wgsl`).
pub struct PointwiseGpuPass {
    stage3_pipe: wgpu::ComputePipeline,
    finish_pipe: wgpu::ComputePipeline,
    tone_lut_buf: wgpu::Buffer,
    color_lut_buf: wgpu::Buffer,
}

impl PointwiseGpuPass {
    pub fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("develop pointwise"),
            source: wgpu::ShaderSource::Wgsl(POINTWISE_WGSL.into()),
        });
        let make_pipe = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let tone_lut_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pointwise tone_lut 1024"),
            size: (TONE_LUT_1024_LEN * 16) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let color_lut_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pointwise color_lut 361x2"),
            size: (COLOR_LUT_LEN * 16) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            stage3_pipe: make_pipe("stage3_color"),
            finish_pipe: make_pipe("finish_pass"),
            tone_lut_buf,
            color_lut_buf,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn dispatch_stage3(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        plan: &Stage3Plan,
    ) {
        let mut u = plan.uniforms;
        u.dims[0] = width as f32;
        u.dims[1] = height as f32;
        let ubuf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pointwise stage3 uniforms"),
            size: std::mem::size_of::<PointwiseUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&ubuf, 0, bytemuck::bytes_of(&u));
        queue.write_buffer(&self.tone_lut_buf, 0, bytemuck::cast_slice(&plan.tone_lut.data));
        queue.write_buffer(&self.color_lut_buf, 0, bytemuck::cast_slice(&plan.color_lut.data));

        let lut_bytes: &[u8] = bytemuck::cast_slice(&plan.lut_gpu_data);
        let lut_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pointwise 3d lut data"),
            size: lut_bytes.len().max(16) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&lut_buf, 0, lut_bytes);

        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pointwise stage3 bg"),
            layout: &self.stage3_pipe.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(src_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(dst_view) },
                wgpu::BindGroupEntry { binding: 3, resource: self.tone_lut_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 4, resource: self.color_lut_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 5, resource: lut_buf.as_entire_binding() },
            ],
        });
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("pointwise stage3"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.stage3_pipe);
        pass.set_bind_group(0, &bg, &[]);
        pass.dispatch_workgroups(width.div_ceil(16), height.div_ceil(16), 1);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn dispatch_finish(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        plan: &Stage3Plan,
        render_scale: f32,
    ) {
        let mut u = plan.uniforms;
        u.fin_frame[0] = width as f32;
        u.fin_frame[1] = height as f32;
        u.fin_frame[2] = render_scale;
        let ubuf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pointwise finish uniforms"),
            size: std::mem::size_of::<PointwiseUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&ubuf, 0, bytemuck::bytes_of(&u));

        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pointwise finish bg"),
            layout: &self.finish_pipe.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(src_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(dst_view) },
            ],
        });
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("pointwise finish"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.finish_pipe);
        pass.set_bind_group(0, &bg, &[]);
        pass.dispatch_workgroups(width.div_ceil(16), height.div_ceil(16), 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_curve_auto_is_smooth_monotone_and_photographic() {
        // Linear mode (0.0) is exact identity, including HDR values.
        assert_eq!(apply_base_curve([0.5, 1.5, 3.2], 0.0), [0.5, 1.5, 3.2]);

        // Non-positive values clamp cleanly to 0 without NaN.
        assert_eq!(apply_base_curve([0.0, -0.25, -1e6], 1.0), [0.0, 0.0, 0.0]);

        // Strict monotonicity and C¹ smoothness across pivot (x = 0.15) and u = 1.0 branch.
        for &mode in &[1.0f32, 2.0f32] {
            let ceiling = if mode > 1.5 { 4.0 } else { 1.0 };
            let mut prev = -1.0f32;
            for i in 0..=400 {
                let x = i as f32 * 0.01;
                let y = apply_base_curve([x, x, x], mode)[0];
                assert!(y.is_finite() && y >= 0.0 && y <= ceiling, "mode={mode} x={x} y={y}");
                assert!(y > prev, "not strictly increasing at x={x}: {prev} -> {y}");
                prev = y;
            }
            // C¹ continuity at pivot x0 = 0.15 (slope = 2.16 from both sides).
            let eps = 1e-4f32;
            let y_lo = apply_base_curve([0.15 - eps, 0.0, 0.0], mode)[0];
            let y_mid = apply_base_curve([0.15, 0.0, 0.0], mode)[0];
            let y_hi = apply_base_curve([0.15 + eps, 0.0, 0.0], mode)[0];
            let s_left = (y_mid - y_lo) / eps;
            let s_right = (y_hi - y_mid) / eps;
            assert!((s_left - s_right).abs() < 0.05, "slope discontinuity at pivot: {s_left} vs {s_right}");

            // Overflow-safe extreme HDR asymptote.
            let huge = apply_base_curve([1e6, 1e20, 1e30], mode);
            for v in huge {
                assert!(v.is_finite() && (v - ceiling).abs() < 1e-4, "huge input failed: {v}");
            }
        }

        // Shadow toe deepens blacks, raw 18% grey (~0.12) lifts to ~0.18, white rolls off smoothly.
        let toe = apply_base_curve([0.004, 0.0, 0.0], 1.0)[0];
        assert!(toe < 0.0025, "shadow toe should deepen dark shadows: {toe}");
        let mid = apply_base_curve([0.12, 0.0, 0.0], 1.0)[0];
        assert!((mid - 0.18).abs() < 0.015, "raw 18% grey (0.12) should land near 0.18: {mid}");
        let white = apply_base_curve([1.0, 0.0, 0.0], 1.0)[0];
        assert!(white > 0.90 && white < 0.96, "SDR white should roll off cleanly near 1.0: {white}");

        // SDR and HDR match identically in shadows/midtones (<= 0.15) and diverge in highlights.
        assert_eq!(apply_base_curve([0.05, 0.10, 0.15], 1.0), apply_base_curve([0.05, 0.10, 0.15], 2.0));
        let hdr_hi = apply_base_curve([3.2, 0.0, 0.0], 2.0)[0];
        assert!(hdr_hi > 3.0 && hdr_hi <= 4.0, "HDR highlight headroom: {hdr_hi}");
    }
}
