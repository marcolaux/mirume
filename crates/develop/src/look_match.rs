//! Pure-Rust 663k-param FP16 `LookMatch2Bv3.bin` (`LM2B` v3) neural Look Match
//! inference, all 3 Takes (`Subtle`, `Balanced`, `Bold`), closed-loop portrait
//! skin guardrails, `ReferenceLookStore` persistence, and `33³` OKLab residual 3D LUT baker.
//!
//! Mirrors Swift `LookMatchModel.swift`, `LookMatchFeatures.swift`,
//! `LookMatchColor.swift`, `LookMatchService.swift`, `ReferenceLookStore.swift`,
//! and `DevelopEngine+LookMatch.swift`.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use half::f16;
use mirume_fsio::write::WriteGate;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::lut::CubeLut;

use crate::recipe::{
    BlackAndWhite, Clarity, ColorAdjustment, ColorBalance, ColorBalanceZone, ColorBand, ColorEditor, CurvePoint,
    Curves, EditRecipe, Exposure, GrainFull, GrainKind, Levels, LookMatch, NormalizedRect, Vignette, new_swift_uuid,
};

/// Binary format & feature-extraction schema version matching `LookMatch2Bv3.bin`.
pub const LOOK_MATCH_MODEL_VERSION: u32 = 3;
/// Vision FeaturePrint dimensionality (rev 2).
pub const FEATURE_PRINT_DIM: usize = 768;
/// Reference visual feature vector dimensionality.
pub const VISUAL_DIM: usize = 156;
/// Target summary vector dimensionality.
pub const TARGET_DIM: usize = 68;
/// Cross-image overlap delta vector dimensionality.
pub const OVERLAP_DIM: usize = 28;
/// Raw MLP output head dimensionality (47 recipe params + 60 OKLab residual coeffs).
pub const HEAD_OUTPUT_DIM: usize = 107;
/// Default 3D LUT lattice edge length for smooth display-sRGB residual cubes.
pub const LOOK_MATCH_LUT_DIM: usize = 33;

const BAND_CENTRES: [f32; 8] = [29.0, 62.0, 110.0, 142.0, 195.0, 264.0, 300.0, 340.0];

// ---- Error Types -----------------------------------------------------------------

#[derive(Debug)]
pub enum LookMatchError {
    Io(std::io::Error),
    InvalidFormat(String),
    Json(serde_json::Error),
    NotFound(String),
}

impl std::fmt::Display for LookMatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "LookMatch I/O error: {e}"),
            Self::InvalidFormat(msg) => write!(f, "LookMatch invalid format: {msg}"),
            Self::Json(e) => write!(f, "LookMatch JSON error: {e}"),
            Self::NotFound(msg) => write!(f, "LookMatch not found: {msg}"),
        }
    }
}

impl std::error::Error for LookMatchError {}

impl From<std::io::Error> for LookMatchError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<serde_json::Error> for LookMatchError {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}

// ---- LookMatchTake ---------------------------------------------------------------

/// The three interpretations offered by Match a Look:
/// - `Subtle`: balanced editable native tools only (Swift `balancedEdit`)
/// - `Balanced`: balanced tools + 33³ OKLab smooth residual LUT (Swift `balancedLUT`)
/// - `Bold`: expressive mood & palette + 33³ OKLab smooth residual LUT (Swift `expressiveLUT`)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LookMatchTake {
    #[serde(rename = "balancedEdit", alias = "subtle")]
    Subtle,
    #[serde(rename = "balancedLUT", alias = "balanced")]
    Balanced,
    #[serde(rename = "expressiveLUT", alias = "bold", alias = "expressive")]
    Bold,
}

impl LookMatchTake {
    pub const ALL: [Self; 3] = [Self::Subtle, Self::Balanced, Self::Bold];

    /// Swift wire `LookMatchTakeKind.rawValue`.
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::Subtle => "balancedEdit",
            Self::Balanced => "balancedLUT",
            Self::Bold => "expressiveLUT",
        }
    }

    /// `(scale, mood_scale, lut_scale)` decoding multipliers matching `LookMatchModel.decode`.
    pub const fn scales(self) -> (f64, f64, f64) {
        match self {
            Self::Subtle => (1.00, 1.00, 0.00),
            Self::Balanced => (1.00, 1.00, 1.00),
            Self::Bold => (1.25, 1.35, 1.25),
        }
    }
}

// ---- OKLab & Colour Helpers (exact mirror of LookMatchColor.swift) ---------------

#[inline]
pub fn srgb_decode(c: f32) -> f32 {
    let x = c.clamp(0.0, 1.0);
    if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
}

#[inline]
pub fn srgb_encode(c: f32) -> f32 {
    let x = c.clamp(0.0, 1.0);
    if x <= 0.0031308 { 12.92 * x } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 }
}

#[inline]
pub fn srgb_to_oklab(srgb: [f32; 3]) -> [f32; 3] {
    let r = srgb_decode(srgb[0]);
    let g = srgb_decode(srgb[1]);
    let b = srgb_decode(srgb[2]);
    let l = (0.412_221_47 * r + 0.536_332_55 * g + 0.051_445_99 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_84 * g + 0.629_978_7 * b).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

#[inline]
pub fn oklab_to_srgb(lab: [f32; 3]) -> [f32; 3] {
    let l_ = lab[0] + 0.396_337_78 * lab[1] + 0.215_803_76 * lab[2];
    let m_ = lab[0] - 0.105_561_35 * lab[1] - 0.063_854_17 * lab[2];
    let s_ = lab[0] - 0.089_484_18 * lab[1] - 1.291_485_5 * lab[2];
    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;
    let r = 4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_93 * s;
    let g = -1.268_438 * l + 2.609_757_4 * m - 0.341_319_4 * s;
    let b = -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s;
    [srgb_encode(r), srgb_encode(g), srgb_encode(b)]
}

#[inline]
fn chroma(p: [f32; 3]) -> f32 {
    (p[1] * p[1] + p[2] * p[2]).sqrt()
}

#[inline]
fn hue_deg(p: [f32; 3]) -> f32 {
    let c = chroma(p);
    if c <= 1e-6 {
        return 0.0;
    }
    let d = p[2].atan2(p[1]) * (180.0 / std::f32::consts::PI);
    if d < 0.0 { d + 360.0 } else { d }
}

#[inline]
fn angular_diff_deg(a: f32, b: f32) -> f32 {
    let mut d = (a - b) % 360.0;
    if d > 180.0 {
        d -= 360.0;
    }
    if d < -180.0 {
        d += 360.0;
    }
    d.abs()
}

#[inline]
fn quantile(sorted: &[f32], q: f64) -> f32 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((q * (sorted.len() - 1) as f64).round() as isize).clamp(0, (sorted.len() - 1) as isize) as usize;
    sorted[idx]
}

#[inline]
fn smoothstep_f32(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

// ---- LookMatchPicture & Features (exact mirror of LookMatchFeatures.swift) -------

/// Downsampled OKLab picture used for deterministic Look Match feature extraction.
#[derive(Clone, Debug)]
pub struct LookMatchPicture {
    pub width: usize,
    pub height: usize,
    pub lab: Vec<[f32; 3]>,
}

impl LookMatchPicture {
    /// Builds a [`LookMatchPicture`] from scene-linear RGBA floats, downsampling so
    /// the long edge is at most `max_edge`.
    pub fn from_linear_rgba(width: u32, height: u32, pixels: &[[f32; 4]], max_edge: u32) -> Self {
        let ow = width.max(1) as usize;
        let oh = height.max(1) as usize;
        let scale = (f64::from(max_edge) / ow.max(oh) as f64).min(1.0);
        let w = ((ow as f64 * scale).round() as usize).max(1);
        let h = ((oh as f64 * scale).round() as usize).max(1);
        let mut lab = vec![[0.0f32; 3]; w * h];
        lab.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
            let sy = (((y as f64 + 0.5) * oh as f64 / h as f64).floor() as usize).min(oh - 1);
            let row_off = sy * ow;
            for (x, slot) in row.iter_mut().enumerate() {
                let sx = (((x as f64 + 0.5) * ow as f64 / w as f64).floor() as usize).min(ow - 1);
                let px = pixels[row_off + sx];
                let srgb = [srgb_encode(px[0]), srgb_encode(px[1]), srgb_encode(px[2])];
                *slot = srgb_to_oklab(srgb);
            }
        });
        Self { width: w, height: h, lab }
    }

    /// Builds a [`LookMatchPicture`] from 8-bit sRGB RGBA bytes.
    pub fn from_srgb_rgba8(width: u32, height: u32, rgba: &[u8], max_edge: u32) -> Self {
        let ow = width.max(1) as usize;
        let oh = height.max(1) as usize;
        let scale = (f64::from(max_edge) / ow.max(oh) as f64).min(1.0);
        let w = ((ow as f64 * scale).round() as usize).max(1);
        let h = ((oh as f64 * scale).round() as usize).max(1);
        let mut lab = vec![[0.0f32; 3]; w * h];
        lab.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
            let sy = (((y as f64 + 0.5) * oh as f64 / h as f64).floor() as usize).min(oh - 1);
            let row_off = sy * ow;
            for (x, slot) in row.iter_mut().enumerate() {
                let sx = (((x as f64 + 0.5) * ow as f64 / w as f64).floor() as usize).min(ow - 1);
                let i = (row_off + sx) * 4;
                let srgb = [
                    f32::from(rgba[i]) / 255.0,
                    f32::from(rgba[i + 1]) / 255.0,
                    f32::from(rgba[i + 2]) / 255.0,
                ];
                *slot = srgb_to_oklab(srgb);
            }
        });
        Self { width: w, height: h, lab }
    }
}

/// Measured forehead/cheek skin sample inside the largest face box.
#[derive(Clone, Debug, PartialEq)]
pub struct FaceSkinSample {
    pub area: f32,
    pub l: f32,
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub h_deg: f32,
    pub indices: Vec<usize>,
}

/// Serializable summary of reference portrait skin colour.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkinSummary {
    pub area: f32,
    pub l: f32,
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub h_deg: f32,
}

impl From<&FaceSkinSample> for SkinSummary {
    fn from(s: &FaceSkinSample) -> Self {
        Self { area: s.area, l: s.l, a: s.a, b: s.b, c: s.c, h_deg: s.h_deg }
    }
}

/// Precomputed reference features saved alongside a reference look preset.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LookMatchReferenceProfile {
    pub model_version: u32,
    pub feature_print: Vec<f32>,
    pub visual_vector: Vec<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skin_summary: Option<SkinSummary>,
    pub p95_l: f32,
}

/// Feature extractor namespace mirroring Swift `LookMatchFeatures`.
pub struct LookMatchFeatures;

impl LookMatchFeatures {
    /// Samples pure forehead + upper/mid-cheek skin pixels inside the largest
    /// face bounding box (origin top-left normalized `[0..1]`).
    pub fn sample_face_skin(pic: &LookMatchPicture, faces: &[NormalizedRect]) -> Option<FaceSkinSample> {
        let face = faces.iter().max_by(|a, b| (a.width * a.height).total_cmp(&(b.width * b.height)))?;
        let area = (face.width * face.height) as f32;
        if area < 0.015 {
            return None;
        }
        let x0 = ((face.x + face.width * 0.18) * pic.width as f64).floor().max(0.0) as usize;
        let x1 = (((face.x + face.width * 0.82) * pic.width as f64).floor() as usize).min(pic.width);
        let y0 = ((face.y + face.height * 0.10) * pic.height as f64).floor().max(0.0) as usize;
        let y1 = (((face.y + face.height * 0.60) * pic.height as f64).floor() as usize).min(pic.height);
        if x1 <= x0 + 2 || y1 <= y0 + 2 {
            return None;
        }
        let total_crop = (x1 - x0) * (y1 - y0);
        let mut indices = Vec::with_capacity(total_crop);
        for y in y0..y1 {
            for x in x0..x1 {
                let idx = y * pic.width + x;
                let p = pic.lab[idx];
                let c = chroma(p);
                if p[0] < 0.20 || p[0] > 0.92 || c < 0.016 || c > 0.18 {
                    continue;
                }
                let h = hue_deg(p);
                if !(14.0..=84.0).contains(&h) {
                    continue;
                }
                indices.push(idx);
            }
        }
        if indices.len() < 20 || (indices.len() as f32 / total_crop.max(1) as f32) < 0.18 {
            return None;
        }
        Self::measure_skin(pic, &indices, area)
    }

    /// Re-measures the exact same skin pixel indices after a look is applied.
    pub fn measure_skin(pic: &LookMatchPicture, indices: &[usize], area: f32) -> Option<FaceSkinSample> {
        if indices.is_empty() {
            return None;
        }
        let mut ls = Vec::with_capacity(indices.len());
        let mut a_vals = Vec::with_capacity(indices.len());
        let mut b_vals = Vec::with_capacity(indices.len());
        let mut cs = Vec::with_capacity(indices.len());
        let mut sum_sin = 0.0f32;
        let mut sum_cos = 0.0f32;
        for &idx in indices {
            if idx >= pic.lab.len() {
                continue;
            }
            let p = pic.lab[idx];
            let c = chroma(p);
            let h = hue_deg(p);
            ls.push(p[0]);
            a_vals.push(p[1]);
            b_vals.push(p[2]);
            cs.push(c);
            let rad = h * std::f32::consts::PI / 180.0;
            sum_sin += rad.sin() * c.max(0.005);
            sum_cos += rad.cos() * c.max(0.005);
        }
        if ls.len() < 16 {
            return None;
        }
        ls.sort_by(f32::total_cmp);
        a_vals.sort_by(f32::total_cmp);
        b_vals.sort_by(f32::total_cmp);
        cs.sort_by(f32::total_cmp);
        let mut mean_h = sum_sin.atan2(sum_cos) * 180.0 / std::f32::consts::PI;
        if mean_h < 0.0 {
            mean_h += 360.0;
        }
        Some(FaceSkinSample {
            area,
            l: quantile(&ls, 0.5),
            a: quantile(&a_vals, 0.5),
            b: quantile(&b_vals, 0.5),
            c: quantile(&cs, 0.5),
            h_deg: mean_h,
            indices: indices.to_vec(),
        })
    }

    /// Extracts the 156-dim reference visual descriptor (`LookMatchFeatures.visualVector`).
    pub fn visual_vector(
        pic: &LookMatchPicture,
        faces: &[NormalizedRect],
        bg_weight_opt: Option<&[f32]>,
    ) -> Vec<f32> {
        let n = pic.lab.len();
        let default_bg = vec![1.0f32; n];
        let bg_weight = bg_weight_opt.filter(|b| b.len() == n).unwrap_or(&default_bg);

        let mut skin_mask = vec![false; n];
        for f in faces {
            let x0 = ((f.x + f.width * 0.2) * pic.width as f64).floor().max(0.0) as usize;
            let x1 = (((f.x + f.width * 0.8) * pic.width as f64).floor() as usize).min(pic.width);
            let y0 = ((f.y + f.height * 0.2) * pic.height as f64).floor().max(0.0) as usize;
            let y1 = (((f.y + f.height * 0.8) * pic.height as f64).floor() as usize).min(pic.height);
            for y in y0..y1 {
                for x in x0..x1 {
                    skin_mask[y * pic.width + x] = true;
                }
            }
        }

        let mut sorted_l: Vec<f32> = pic.lab.iter().map(|p| p[0]).collect();
        sorted_l.sort_by(f32::total_cmp);
        let prof = analyze_reference(pic, bg_weight, &sorted_l);

        let mut v = Vec::with_capacity(VISUAL_DIM);

        // [0..14] 15 tone features
        for q in [0.01, 0.05, 0.10, 0.20, 0.30, 0.50, 0.70, 0.80, 0.90, 0.95, 0.99] {
            v.push(quantile(&sorted_l, q));
        }
        let disp01 = oklab_to_srgb([quantile(&sorted_l, 0.01), 0.0, 0.0])[0];
        let disp05 = oklab_to_srgb([quantile(&sorted_l, 0.05), 0.0, 0.0])[0];
        let disp99 = oklab_to_srgb([quantile(&sorted_l, 0.99), 0.0, 0.0])[0];
        let disp95 = oklab_to_srgb([quantile(&sorted_l, 0.95), 0.0, 0.0])[0];
        v.push(disp01);
        v.push(disp05 - disp01);
        v.push(1.0 - disp99);
        v.push(disp99 - disp95);

        // [15..44] 5 tonal zones × 6 features
        let zone_edges = [0.0f32, 0.22, 0.42, 0.62, 0.82, 1.01];
        for z in 0..5 {
            let lo = zone_edges[z];
            let hi = zone_edges[z + 1];
            let (mut sa, mut sb, mut sw) = (0.0f32, 0.0f32, 0.0f32);
            let mut pts: Vec<(f32, f32, f32)> = Vec::new();
            for i in 0..n {
                let p = pic.lab[i];
                if p[0] >= lo && p[0] < hi {
                    let wt = bg_weight[i];
                    sa += p[1] * wt;
                    sb += p[2] * wt;
                    sw += wt;
                    if wt > 0.35 {
                        pts.push((p[1], p[2], chroma(p)));
                    }
                }
            }
            let ma = if sw > 0.0 { sa / sw } else { 0.0 };
            let mb = if sw > 0.0 { sb / sw } else { 0.0 };
            let (mut core_a, mut core_b, mut std_ab) = (0.0f32, 0.0f32, 0.0f32);
            if pts.len() >= 16 {
                pts.sort_by(|a, b| a.2.total_cmp(&b.2));
                let k = (pts.len() / 3).max(8);
                for pt in pts.iter().take(k) {
                    core_a += pt.0;
                    core_b += pt.1;
                }
                core_a /= k as f32;
                core_b /= k as f32;
                let mut var_sum = 0.0f32;
                for pt in &pts {
                    let da = pt.0 - ma;
                    let db = pt.1 - mb;
                    var_sum += da * da + db * db;
                }
                std_ab = (var_sum / pts.len() as f32).sqrt();
            }
            v.push(ma * 10.0);
            v.push(mb * 10.0);
            v.push(core_a * 10.0);
            v.push(core_b * 10.0);
            v.push(std_ab * 10.0);
            v.push(pts.len() as f32 / n.max(1) as f32);
        }

        // [45..53] Spatial-agreement neutral casts & confidences (9 dims)
        v.push((prof.shadow_cast[0] * 20.0) as f32);
        v.push((prof.shadow_cast[1] * 20.0) as f32);
        v.push(prof.shadow_conf as f32);
        v.push((prof.mid_cast[0] * 20.0) as f32);
        v.push((prof.mid_cast[1] * 20.0) as f32);
        v.push(prof.mid_conf as f32);
        v.push((prof.high_cast[0] * 20.0) as f32);
        v.push((prof.high_cast[1] * 20.0) as f32);
        v.push(prof.high_conf as f32);

        // [54..65] Chroma quantiles + monochrome features (12 dims)
        let mut all_c: Vec<f32> = pic.lab.iter().map(|&p| chroma(p)).collect();
        all_c.sort_by(f32::total_cmp);
        for q in [0.10, 0.25, 0.50, 0.75, 0.90, 0.95] {
            v.push(quantile(&all_c, q) * 10.0);
        }
        v.push((prof.bg_median_c * 10.0) as f32);
        v.push((prof.bg_p75_c * 10.0) as f32);
        v.push((prof.bg_p95_c * 10.0) as f32);
        v.push(if prof.is_monochrome { 1.0 } else { 0.0 });
        v.push((prof.mono_shadow_sat / 100.0) as f32);
        v.push((prof.mono_highlight_sat / 100.0) as f32);

        // [66..105] 8 OKLCh hue bands × 5 features (40 dims)
        let mut b_count = [0.0f32; 8];
        let mut b_sin = [0.0f32; 8];
        let mut b_cos = [0.0f32; 8];
        let mut b_c = [0.0f32; 8];
        let mut b_l = [0.0f32; 8];
        let mut b_c_lists: [Vec<f32>; 8] = std::array::from_fn(|_| Vec::new());

        for i in 0..n {
            let p = pic.lab[i];
            let c = chroma(p);
            if c <= 0.025 {
                continue;
            }
            let wt = bg_weight[i];
            let hd = hue_deg(p);
            let mut best_idx = 0usize;
            let mut best_dist = 999.0f32;
            for (bi, &centre) in BAND_CENTRES.iter().enumerate() {
                let d = angular_diff_deg(hd, centre);
                if d < best_dist {
                    best_dist = d;
                    best_idx = bi;
                }
            }
            let mut signed_dh = (hd - BAND_CENTRES[best_idx]) % 360.0;
            if signed_dh > 180.0 {
                signed_dh -= 360.0;
            }
            if signed_dh < -180.0 {
                signed_dh += 360.0;
            }
            let rad = signed_dh * std::f32::consts::PI / 180.0;
            b_count[best_idx] += wt;
            b_sin[best_idx] += rad.sin() * c * wt;
            b_cos[best_idx] += rad.cos() * c * wt;
            b_c[best_idx] += c * wt;
            b_l[best_idx] += p[0] * wt;
            if wt > 0.4 {
                b_c_lists[best_idx].push(c);
            }
        }
        for bi in 0..8 {
            let cnt = b_count[bi];
            v.push(cnt / n.max(1) as f32);
            if cnt > 4.0 {
                let norm = (b_sin[bi] * b_sin[bi] + b_cos[bi] * b_cos[bi]).sqrt().max(1e-6);
                v.push(b_sin[bi] / norm);
                v.push(b_cos[bi] / norm);
                v.push((b_c[bi] / cnt) * 10.0);
                v.push(b_l[bi] / cnt);
            } else {
                v.push(0.0);
                v.push(1.0);
                v.push(0.0);
                v.push(0.5);
            }
        }

        // [106..117] Semantic sub-types: foliage, blueSky, overcastSky, skin (12 dims)
        let (mut fol_n, mut fol_h, mut fol_c, mut fol_l) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        let (mut ov_n, mut ov_a, mut ov_b) = (0.0f32, 0.0f32, 0.0f32);
        let (mut sk_n, mut sk_a, mut sk_b) = (0.0f32, 0.0f32, 0.0f32);
        let (mut sky_a, mut sky_b, mut sky_cnt) = (0.0f32, 0.0f32, 0.0f32);

        for y in 0..pic.height {
            let top = (y as f32) < (pic.height as f32 * 0.45);
            for x in 0..pic.width {
                let i = y * pic.width + x;
                let p = pic.lab[i];
                let c = chroma(p);
                let hd = hue_deg(p);
                if bg_weight[i] > 0.4 && p[0] > 0.18 && p[0] < 0.85 && c > 0.028 && (95.0..=150.0).contains(&hd) {
                    fol_n += 1.0;
                    fol_h += (hd - 130.0) / 30.0;
                    fol_c += c;
                    fol_l += p[0];
                }
                if top && bg_weight[i] > 0.4 && p[0] > 0.42 && c > 0.035 && (195.0..=275.0).contains(&hd) {
                    sky_a += p[1];
                    sky_b += p[2];
                    sky_cnt += 1.0;
                }
                if top && p[0] > 0.62 && c < 0.03 {
                    ov_n += 1.0;
                    ov_a += p[1];
                    ov_b += p[2];
                }
                if skin_mask[i] && p[0] > 0.30 && p[0] < 0.88 {
                    sk_n += 1.0;
                    sk_a += p[1];
                    sk_b += p[2];
                }
            }
        }
        v.push(fol_n / n.max(1) as f32);
        v.push(if fol_n > 10.0 { fol_h / fol_n } else { 0.0 });
        v.push(if fol_n > 10.0 { (fol_c / fol_n) * 10.0 } else { 0.0 });
        v.push(prof.blue_sky_share as f32);
        v.push(((prof.blue_sky_hue_deg - 242.0) / 40.0) as f32);
        v.push((prof.blue_sky_c * 10.0) as f32);
        v.push(ov_n / n.max(1) as f32);
        v.push(if ov_n > 10.0 { (ov_a / ov_n) * 20.0 } else { 0.0 });
        v.push(if ov_n > 10.0 { (ov_b / ov_n) * 20.0 } else { 0.0 });
        v.push(sk_n / n.max(1) as f32);
        v.push(if sk_n > 10.0 { (sk_a / sk_n) * 10.0 } else { 0.0 });
        v.push(if sk_n > 10.0 { (sk_b / sk_n) * 10.0 } else { 0.0 });

        // [118..127] Atmosphere + mono tint + fade/whiteDim (10 dims)
        v.push((prof.atmos_grain / 10.0) as f32);
        v.push(prof.jpeg_block_ratio as f32);
        v.push((prof.sym_vignette / 10.0) as f32);
        v.push((prof.atmos_vignette / 10.0) as f32);
        v.push((prof.clarity_ratio * 10.0) as f32);
        v.push((prof.atmos_clarity / 10.0) as f32);
        v.push((prof.fade_est * 10.0) as f32);
        v.push((prof.white_dim_est * 10.0) as f32);
        v.push(((prof.mono_shadow_hue * std::f64::consts::PI / 180.0).cos() * (prof.mono_shadow_sat / 100.0)) as f32);
        v.push(((prof.mono_shadow_hue * std::f64::consts::PI / 180.0).sin() * (prof.mono_shadow_sat / 100.0)) as f32);

        // [128..139] Top-45% vs Bottom-45% spatial tone/colour stats (12 dims)
        let half_stats = |y_start: usize, y_end: usize| -> [f32; 6] {
            let mut ls = Vec::new();
            let mut cs = Vec::new();
            let (mut sa, mut sb, mut cnt) = (0.0f32, 0.0f32, 0.0f32);
            for y in y_start..y_end {
                for x in 0..pic.width {
                    let p = pic.lab[y * pic.width + x];
                    ls.push(p[0]);
                    cs.push(chroma(p));
                    sa += p[1];
                    sb += p[2];
                    cnt += 1.0;
                }
            }
            ls.sort_by(f32::total_cmp);
            cs.sort_by(f32::total_cmp);
            let inv = 1.0 / cnt.max(1.0);
            [
                quantile(&ls, 0.50),
                quantile(&ls, 0.10),
                quantile(&ls, 0.90),
                (sa * inv) * 10.0,
                (sb * inv) * 10.0,
                quantile(&cs, 0.75) * 10.0,
            ]
        };
        let top_end = ((pic.height as f32 * 0.45) as usize).max(1).min(pic.height);
        let bot_start = ((pic.height as f32 * 0.55) as usize).min(pic.height.saturating_sub(1));
        v.extend_from_slice(&half_stats(0, top_end));
        v.extend_from_slice(&half_stats(bot_start, pic.height));

        // [140..147] 8-band chroma IQR (8 dims)
        for list in &mut b_c_lists {
            if list.len() >= 12 {
                list.sort_by(f32::total_cmp);
                v.push((quantile(list, 0.75) - quantile(list, 0.25)) * 10.0);
            } else {
                v.push(0.0);
            }
        }

        // [148..151] Exact blueSky (a, b, L) + foliage L (4 dims)
        v.push(if sky_cnt > 10.0 { (sky_a / sky_cnt) * 10.0 } else { 0.0 });
        v.push(if sky_cnt > 10.0 { (sky_b / sky_cnt) * 10.0 } else { 0.0 });
        v.push(prof.blue_sky_l as f32);
        v.push(if fol_n > 10.0 { fol_l / fol_n } else { 0.5 });

        // [152..155] Forehead/cheek portrait skin stats (4 dims)
        if let Some(sk) = Self::sample_face_skin(pic, faces) {
            v.push(1.0);
            v.push((sk.h_deg - 46.0) / 25.0);
            v.push(sk.c * 10.0);
            v.push(sk.l);
        } else {
            v.extend_from_slice(&[0.0, 0.0, 0.0, 0.55]);
        }

        debug_assert_eq!(v.len(), VISUAL_DIM);
        v
    }

    /// Extracts the 68-dim target image colour/sky/foliage/tone summary (`LookMatchFeatures.targetSummary`).
    pub fn target_summary(base: &LookMatchPicture, faces: &[NormalizedRect]) -> Vec<f32> {
        let n = base.lab.len().max(1) as f32;
        let mut s_l: Vec<f32> = base.lab.iter().map(|p| p[0]).collect();
        let mut s_c: Vec<f32> = base.lab.iter().map(|&p| chroma(p)).collect();
        s_l.sort_by(f32::total_cmp);
        s_c.sort_by(f32::total_cmp);

        let mut out = Vec::with_capacity(TARGET_DIM);
        for q in [0.05, 0.25, 0.50, 0.75, 0.95] {
            out.push(quantile(&s_l, q));
        }
        for q in [0.50, 0.75, 0.90] {
            out.push(quantile(&s_c, q) * 10.0);
        }

        let mut b_count = [0.0f32; 8];
        let mut b_sin = [0.0f32; 8];
        let mut b_cos = [0.0f32; 8];
        let mut b_c = [0.0f32; 8];
        let mut b_l = [0.0f32; 8];

        let (mut sky_n, mut sky_h, mut sky_c, mut sky_l) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        let (mut ov_n, mut ov_a, mut ov_b) = (0.0f32, 0.0f32, 0.0f32);
        let (mut fol_n, mut fol_h, mut fol_c, mut fol_l) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        let (mut wrm_n, mut wrm_h, mut wrm_c) = (0.0f32, 0.0f32, 0.0f32);
        let (mut top_l, mut top_a, mut top_cnt) = (0.0f32, 0.0f32, 0.0f32);

        for y in 0..base.height {
            let top = (y as f32) < (base.height as f32 * 0.45);
            for x in 0..base.width {
                let p = base.lab[y * base.width + x];
                let c = chroma(p);
                if top {
                    top_l += p[0];
                    top_a += p[1];
                    top_cnt += 1.0;
                }
                if c > 0.025 {
                    let hd = hue_deg(p);
                    let mut bi = 0usize;
                    let mut bd = 999.0f32;
                    for (k, &centre) in BAND_CENTRES.iter().enumerate() {
                        let d = angular_diff_deg(hd, centre);
                        if d < bd {
                            bd = d;
                            bi = k;
                        }
                    }
                    let mut dh = (hd - BAND_CENTRES[bi]) % 360.0;
                    if dh > 180.0 {
                        dh -= 360.0;
                    }
                    if dh < -180.0 {
                        dh += 360.0;
                    }
                    let rad = dh * std::f32::consts::PI / 180.0;
                    b_count[bi] += 1.0;
                    b_sin[bi] += rad.sin() * c;
                    b_cos[bi] += rad.cos() * c;
                    b_c[bi] += c;
                    b_l[bi] += p[0];

                    if top && p[0] > 0.42 && c > 0.035 && (195.0..=275.0).contains(&hd) {
                        sky_n += 1.0;
                        sky_h += (hd - 242.0) / 40.0;
                        sky_c += c;
                        sky_l += p[0];
                    }
                    if p[0] > 0.18 && p[0] < 0.85 && c > 0.028 && (95.0..=150.0).contains(&hd) {
                        fol_n += 1.0;
                        fol_h += (hd - 130.0) / 30.0;
                        fol_c += c;
                        fol_l += p[0];
                    }
                    if p[0] > 0.25 && p[0] < 0.88 && c > 0.030 && (25.0..=82.0).contains(&hd) {
                        wrm_n += 1.0;
                        wrm_h += (hd - 58.0) / 30.0;
                        wrm_c += c;
                    }
                } else if top && p[0] > 0.62 {
                    ov_n += 1.0;
                    ov_a += p[1];
                    ov_b += p[2];
                }
            }
        }

        for bi in 0..8 {
            let cnt = b_count[bi];
            out.push(cnt / n);
            if cnt > 4.0 {
                let norm = (b_sin[bi] * b_sin[bi] + b_cos[bi] * b_cos[bi]).sqrt().max(1e-6);
                out.push(b_sin[bi] / norm);
                out.push(b_cos[bi] / norm);
                out.push((b_c[bi] / cnt) * 10.0);
                out.push(b_l[bi] / cnt);
            } else {
                out.extend_from_slice(&[0.0, 1.0, 0.0, 0.5]);
            }
        }

        out.push(sky_n / n);
        out.push(if sky_n > 10.0 { sky_h / sky_n } else { 0.0 });
        out.push(if sky_n > 10.0 { (sky_c / sky_n) * 10.0 } else { 0.0 });
        out.push(if sky_n > 10.0 { sky_l / sky_n } else { 0.68 });
        out.push(ov_n / n);
        out.push(if ov_n > 10.0 { (ov_a / ov_n) * 20.0 } else { 0.0 });
        out.push(if ov_n > 10.0 { (ov_b / ov_n) * 20.0 } else { 0.0 });
        out.push(fol_n / n);
        out.push(if fol_n > 10.0 { fol_h / fol_n } else { 0.0 });
        out.push(if fol_n > 10.0 { (fol_c / fol_n) * 10.0 } else { 0.0 });
        out.push(if fol_n > 10.0 { fol_l / fol_n } else { 0.5 });
        out.push(wrm_n / n);
        out.push(if wrm_n > 10.0 { wrm_h / wrm_n } else { 0.0 });
        out.push(if wrm_n > 10.0 { (wrm_c / wrm_n) * 10.0 } else { 0.0 });
        out.push(if top_cnt > 0.0 { top_l / top_cnt } else { 0.5 });
        out.push(if top_cnt > 0.0 { (top_a / top_cnt) * 10.0 } else { 0.0 });

        if let Some(sk) = Self::sample_face_skin(base, faces) {
            out.push(1.0);
            out.push((sk.h_deg - 46.0) / 25.0);
            out.push(sk.c * 10.0);
            out.push(sk.l);
        } else {
            out.extend_from_slice(&[0.0, 0.0, 0.0, 0.55]);
        }

        debug_assert_eq!(out.len(), TARGET_DIM);
        out
    }

    /// Computes the 28-dim cross-image overlap delta vector (`LookMatchFeatures.overlapVector`).
    pub fn overlap_vector(ref_vis: &[f32], tgt_sum: &[f32]) -> Vec<f32> {
        let mut out = Vec::with_capacity(OVERLAP_DIM);
        for bi in 0..8 {
            let r_base = 66 + bi * 5;
            let t_base = 8 + bi * 5;
            let ovl = (ref_vis[r_base].max(0.0) * tgt_sum[t_base].max(0.0)).sqrt();
            let gate = (ovl * 5.0).min(1.0);
            out.push(gate * (ref_vis[r_base + 1] - tgt_sum[t_base + 1]));
            out.push(gate * (ref_vis[r_base + 3] - tgt_sum[t_base + 3]));
        }
        let sky_ovl = ((ref_vis[109].max(0.0) * tgt_sum[48].max(0.0)).sqrt() * 8.0).min(1.0);
        out.push(sky_ovl);
        out.push(sky_ovl * (ref_vis[110] - tgt_sum[49]));
        out.push(sky_ovl * (ref_vis[111] - tgt_sum[50]));
        out.push(sky_ovl * (ref_vis[150] - tgt_sum[51]));
        let fol_ovl = ((ref_vis[106].max(0.0) * tgt_sum[55].max(0.0)).sqrt() * 6.0).min(1.0);
        out.push(fol_ovl);
        out.push(fol_ovl * (ref_vis[107] - tgt_sum[56]));
        out.push(fol_ovl * (ref_vis[108] - tgt_sum[57]));
        out.push(fol_ovl * (ref_vis[151] - tgt_sum[58]));
        let skin_ovl = ref_vis[152] * tgt_sum[64];
        out.push(skin_ovl);
        out.push(skin_ovl * (ref_vis[153] - tgt_sum[65]));
        out.push(skin_ovl * (ref_vis[154] - tgt_sum[66]));
        out.push(skin_ovl * (ref_vis[155] - tgt_sum[67]));
        debug_assert_eq!(out.len(), OVERLAP_DIM);
        out
    }

    /// Builds a reusable [`LookMatchReferenceProfile`] from a reference picture.
    /// When `feature_print` is `None` (headless / non-Vision), gracefully uses a zero 768-d vector.
    pub fn extract_reference_profile(
        ref_pic: &LookMatchPicture,
        faces: &[NormalizedRect],
        feature_print: Option<[f32; FEATURE_PRINT_DIM]>,
    ) -> LookMatchReferenceProfile {
        let mut sorted_l: Vec<f32> = ref_pic.lab.iter().map(|p| p[0]).collect();
        sorted_l.sort_by(f32::total_cmp);
        let p95_l = quantile(&sorted_l, 0.95);
        let skin_summary = Self::sample_face_skin(ref_pic, faces).as_ref().map(SkinSummary::from);
        let visual_vector = Self::visual_vector(ref_pic, faces, None);
        let fp = feature_print
            .map(|arr| {
                let mut v = arr.to_vec();
                let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
                if norm > 1e-6 {
                    for x in &mut v {
                        *x /= norm;
                    }
                }
                v
            })
            .unwrap_or_else(|| vec![0.0f32; FEATURE_PRINT_DIM]);
        LookMatchReferenceProfile {
            model_version: LOOK_MATCH_MODEL_VERSION,
            feature_print: fp,
            visual_vector,
            skin_summary,
            p95_l,
        }
    }
}

struct RefProfileInternal {
    is_monochrome: bool,
    mono_shadow_hue: f64,
    mono_shadow_sat: f64,
    mono_highlight_sat: f64,
    fade_est: f64,
    white_dim_est: f64,
    shadow_cast: [f64; 2],
    shadow_conf: f64,
    mid_cast: [f64; 2],
    mid_conf: f64,
    high_cast: [f64; 2],
    high_conf: f64,
    bg_median_c: f64,
    bg_p75_c: f64,
    bg_p95_c: f64,
    blue_sky_share: f64,
    blue_sky_hue_deg: f64,
    blue_sky_c: f64,
    blue_sky_l: f64,
    jpeg_block_ratio: f64,
    sym_vignette: f64,
    clarity_ratio: f64,
    atmos_grain: f64,
    atmos_vignette: f64,
    atmos_clarity: f64,
}

fn analyze_reference(pic: &LookMatchPicture, bg_weight: &[f32], sorted_l: &[f32]) -> RefProfileInternal {
    let w = pic.width;
    let h = pic.height;
    let n = pic.lab.len();

    let mut band_d95s = Vec::new();
    for b in 0..4 {
        let lo = b as f32 * 0.25;
        let hi = (b + 1) as f32 * 0.25;
        let mut a_vals = Vec::new();
        let mut b_vals = Vec::new();
        for &p in &pic.lab {
            if p[0] >= lo && p[0] < hi {
                a_vals.push(p[1]);
                b_vals.push(p[2]);
            }
        }
        if a_vals.len() < 32 {
            continue;
        }
        let mut sa = a_vals.clone();
        let mut sb = b_vals.clone();
        sa.sort_by(f32::total_cmp);
        sb.sort_by(f32::total_cmp);
        let ma = quantile(&sa, 0.5);
        let mb = quantile(&sb, 0.5);
        let mut dists: Vec<f32> = a_vals
            .iter()
            .zip(&b_vals)
            .map(|(&a, &b)| ((a - ma) * (a - ma) + (b - mb) * (b - mb)).sqrt())
            .collect();
        dists.sort_by(f32::total_cmp);
        band_d95s.push(f64::from(quantile(&dists, 0.95)));
    }
    let is_mono = !band_d95s.is_empty() && (band_d95s.iter().sum::<f64>() / band_d95s.len() as f64) < 0.015;
    let (mut mono_sh_hue, mut mono_sh_sat, mut mono_hi_sat) = (230.0f64, 0.0f64, 0.0f64);
    if is_mono {
        let (mut sh_a, mut sh_b, mut sh_n) = (0.0f64, 0.0f64, 0.0f64);
        let (mut hi_a, mut hi_b, mut hi_n) = (0.0f64, 0.0f64, 0.0f64);
        for &p in &pic.lab {
            if p[0] >= 0.08 && p[0] < 0.38 {
                sh_a += f64::from(p[1]);
                sh_b += f64::from(p[2]);
                sh_n += 1.0;
            }
            if p[0] >= 0.60 && p[0] <= 0.94 {
                hi_a += f64::from(p[1]);
                hi_b += f64::from(p[2]);
                hi_n += 1.0;
            }
        }
        if sh_n > 20.0 {
            let a = sh_a / sh_n;
            let b = sh_b / sh_n;
            let c = a.hypot(b);
            let mut deg = b.atan2(a).to_degrees();
            if deg < 0.0 {
                deg += 360.0;
            }
            mono_sh_hue = deg;
            mono_sh_sat = ((c - 0.002) / 0.00034).clamp(0.0, 100.0);
        }
        if hi_n > 20.0 {
            let a = hi_a / hi_n;
            let b = hi_b / hi_n;
            let c = a.hypot(b);
            mono_hi_sat = ((c - 0.002) / 0.00025).clamp(0.0, 100.0);
        }
    }

    let p01_l = f64::from(quantile(sorted_l, 0.01));
    let p05_l = f64::from(quantile(sorted_l, 0.05));
    let p10_l = f64::from(quantile(sorted_l, 0.10));
    let p50_l = f64::from(quantile(sorted_l, 0.50));
    let p90_l = f64::from(quantile(sorted_l, 0.90));
    let p95_l = f64::from(quantile(sorted_l, 0.95));
    let p99_l = f64::from(quantile(sorted_l, 0.99));

    let black_disp = f64::from(oklab_to_srgb([p01_l as f32, 0.0, 0.0])[0]);
    let p05_disp = f64::from(oklab_to_srgb([p05_l as f32, 0.0, 0.0])[0]);
    let white_disp = f64::from(oklab_to_srgb([p99_l as f32, 0.0, 0.0])[0]);
    let p95_disp = f64::from(oklab_to_srgb([p95_l as f32, 0.0, 0.0])[0]);

    let low_tail_tight = ((0.14 - (p05_disp - black_disp)) / 0.10).clamp(0.0, 1.0);
    let not_high_key = ((0.72 - p50_l) / 0.25).clamp(0.2, 1.0);
    let fade_est = ((black_disp - 0.025).max(0.0) * low_tail_tight * not_high_key * 0.90).min(0.16);

    let high_tail_tight = ((0.16 - (white_disp - p95_disp)) / 0.12).clamp(0.0, 1.0);
    let not_dark = ((p50_l - 0.30) / 0.22).clamp(0.0, 1.0);
    let white_dim_est = ((0.975 - white_disp).max(0.0) * high_tail_tight * not_dark * 0.85).min(0.14);

    let (shadow_cast, shadow_conf) = spatial_neutral_cast(pic, bg_weight, 0.06, 0.38);
    let (mid_cast, mid_conf) = spatial_neutral_cast(pic, bg_weight, 0.38, 0.68);
    let (high_cast, high_conf) = spatial_neutral_cast(pic, bg_weight, 0.68, 0.96);

    let mut bg_chromas: Vec<f32> = (0..n)
        .filter(|&i| bg_weight[i] > 0.4)
        .map(|i| chroma(pic.lab[i]))
        .collect();
    if bg_chromas.len() < n / 6 {
        bg_chromas = pic.lab.iter().map(|&p| chroma(p)).collect();
    }
    bg_chromas.sort_by(f32::total_cmp);

    let (mut sky_cos, mut sky_sin, mut sky_c, mut sky_l, mut sky_n) = (0.0f64, 0.0, 0.0, 0.0, 0.0);
    for y in 0..h {
        let top_zone = (y as f64) < (h as f64 * 0.45);
        for x in 0..w {
            let i = y * w + x;
            let p = pic.lab[i];
            let c = f64::from(chroma(p));
            let hd = f64::from(hue_deg(p));
            if top_zone && bg_weight[i] > 0.4 && p[0] > 0.42 && c > 0.035 && (195.0..=275.0).contains(&hd) {
                let rad = hd.to_radians();
                sky_cos += rad.cos() * c;
                sky_sin += rad.sin() * c;
                sky_c += c;
                sky_l += f64::from(p[0]);
                sky_n += 1.0;
            }
        }
    }
    let mut sky_hue = 242.0f64;
    if sky_cos * sky_cos + sky_sin * sky_sin > 1e-12 {
        sky_hue = sky_sin.atan2(sky_cos).to_degrees();
        if sky_hue < 0.0 {
            sky_hue += 360.0;
        }
    }

    let (atmos_grain, atmos_vignette, atmos_clarity) = measure_atmos(pic);
    let jpeg_block_ratio = measure_jpeg_block_ratio(pic);
    let sym_vignette = measure_symmetric_vignette(pic);
    let spread = (p90_l - p10_l).max(0.20);
    let clarity_ratio = (atmos_clarity / 100.0) / spread;

    RefProfileInternal {
        is_monochrome: is_mono,
        mono_shadow_hue: mono_sh_hue,
        mono_shadow_sat: mono_sh_sat,
        mono_highlight_sat: mono_hi_sat,
        fade_est,
        white_dim_est,
        shadow_cast,
        shadow_conf,
        mid_cast,
        mid_conf,
        high_cast,
        high_conf,
        bg_median_c: f64::from(quantile(&bg_chromas, 0.50)),
        bg_p75_c: f64::from(quantile(&bg_chromas, 0.75)),
        bg_p95_c: f64::from(quantile(&bg_chromas, 0.95)),
        blue_sky_share: sky_n / n.max(1) as f64,
        blue_sky_hue_deg: sky_hue,
        blue_sky_c: if sky_n > 0.0 { sky_c / sky_n } else { 0.0 },
        blue_sky_l: if sky_n > 0.0 { sky_l / sky_n } else { 0.68 },
        jpeg_block_ratio,
        sym_vignette,
        clarity_ratio,
        atmos_grain,
        atmos_vignette,
        atmos_clarity,
    }
}

fn spatial_neutral_cast(pic: &LookMatchPicture, bg_weight: &[f32], l_min: f32, l_max: f32) -> ([f64; 2], f64) {
    let w = pic.width;
    let h = pic.height;
    let mut cell_casts: Vec<(f64, f64, f64)> = Vec::new();
    for gy in 0..3 {
        let y0 = gy * h / 3;
        let y1 = (gy + 1) * h / 3;
        for gx in 0..3 {
            let x0 = gx * w / 3;
            let x1 = (gx + 1) * w / 3;
            let mut pts: Vec<(f32, f32, f32, f32)> = Vec::new();
            for y in y0..y1 {
                for x in x0..x1 {
                    let i = y * w + x;
                    let p = pic.lab[i];
                    if p[0] >= l_min && p[0] < l_max && bg_weight[i] > 0.3 {
                        pts.push((p[1], p[2], chroma(p), bg_weight[i]));
                    }
                }
            }
            if pts.len() < 24 {
                continue;
            }
            pts.sort_by(|a, b| a.2.total_cmp(&b.2));
            let k = ((pts.len() as f64 * 0.45) as usize).max(12);
            let mut ca = f64::from(pts[k / 2].0);
            let mut cb = f64::from(pts[k / 2].1);
            let bw2 = 0.025 * 0.025;
            for _ in 0..4 {
                let (mut sa, mut sb, mut sw) = (0.0f64, 0.0f64, 0.0f64);
                for pt in &pts {
                    let da = f64::from(pt.0) - ca;
                    let db = f64::from(pt.1) - cb;
                    let d2 = da * da + db * db;
                    if d2 < bw2 * 4.0 {
                        let kw = (-d2 / (2.0 * bw2)).exp() * f64::from(pt.3);
                        sa += f64::from(pt.0) * kw;
                        sb += f64::from(pt.1) * kw;
                        sw += kw;
                    }
                }
                if sw > 1e-6 {
                    ca = sa / sw;
                    cb = sb / sw;
                }
            }
            if ca.hypot(cb) < 0.065 {
                cell_casts.push((ca, cb, pts.len() as f64));
            }
        }
    }
    if cell_casts.len() < 3 {
        return ([0.0, 0.0], 0.0);
    }
    let mut sorted_a: Vec<f64> = cell_casts.iter().map(|c| c.0).collect();
    let mut sorted_b: Vec<f64> = cell_casts.iter().map(|c| c.1).collect();
    sorted_a.sort_by(f64::total_cmp);
    sorted_b.sort_by(f64::total_cmp);
    let med_a = sorted_a[sorted_a.len() / 2];
    let med_b = sorted_b[sorted_b.len() / 2];
    let mut dists: Vec<f64> = cell_casts.iter().map(|c| (c.0 - med_a).hypot(c.1 - med_b)).collect();
    dists.sort_by(f64::total_cmp);
    let mad = dists[dists.len() / 2];
    let (mut fa, mut fb, mut fw, mut agree) = (0.0f64, 0.0f64, 0.0f64, 0usize);
    for c in &cell_casts {
        let d = (c.0 - med_a).hypot(c.1 - med_b);
        if d <= (mad * 1.8).max(0.022) {
            fa += c.0 * c.2;
            fb += c.1 * c.2;
            fw += c.2;
            agree += 1;
        }
    }
    if agree < 3 || fw <= 0.0 {
        return ([0.0, 0.0], 0.0);
    }
    let sig2 = 0.014 * 0.014;
    let noise2 = (mad * 1.48) * (mad * 1.48) + 0.005 * 0.005;
    let conf = (sig2 / (sig2 + noise2)) * (agree as f64 / 6.0).min(1.0);
    ([fa / fw, fb / fw], conf)
}

fn measure_jpeg_block_ratio(pic: &LookMatchPicture) -> f64 {
    let (w, h) = (pic.width, pic.height);
    if w <= 32 || h <= 32 {
        return 1.0;
    }
    let (mut b_sum, mut b_n, mut i_sum, mut i_n) = (0.0f64, 0.0, 0.0, 0.0);
    for y in 2..(h - 2) {
        for x in 2..(w - 2) {
            let d = f64::from((pic.lab[y * w + x][0] - pic.lab[y * w + x - 1][0]).abs());
            if x % 8 == 0 {
                b_sum += d;
                b_n += 1.0;
            } else {
                i_sum += d;
                i_n += 1.0;
            }
        }
    }
    if b_n <= 0.0 || i_n <= 0.0 {
        return 1.0;
    }
    (b_sum / b_n) / (i_sum / i_n).max(1e-5)
}

fn measure_symmetric_vignette(pic: &LookMatchPicture) -> f64 {
    let (w, h) = (pic.width, pic.height);
    if w <= 16 || h <= 16 {
        return 0.0;
    }
    let (mut centre_sum, mut centre_n) = (0.0f64, 0.0f64);
    let mut corner_sums = [0.0f64; 4];
    let mut corner_ns = [0.0f64; 4];
    let cx = (w - 1) as f32 * 0.5;
    let cy = (h - 1) as f32 * 0.5;
    let inv_rx = 1.0 / cx.max(1.0);
    let inv_ry = 1.0 / cy.max(1.0);
    for y in 0..h {
        let dy = (y as f32 - cy) * inv_ry;
        for x in 0..w {
            let dx = (x as f32 - cx) * inv_rx;
            let r = (dx * dx + dy * dy).sqrt();
            let l = f64::from(pic.lab[y * w + x][0]);
            if r < 0.42 {
                centre_sum += l;
                centre_n += 1.0;
            } else if r > 0.98 {
                let q = (if dy >= 0.0 { 2 } else { 0 }) + (if dx >= 0.0 { 1 } else { 0 });
                corner_sums[q] += l;
                corner_ns[q] += 1.0;
            }
        }
    }
    if centre_n <= 0.0 {
        return 0.0;
    }
    let centre_mean = centre_sum / centre_n;
    let mut diffs = Vec::with_capacity(4);
    for q in 0..4 {
        if corner_ns[q] > 0.0 {
            diffs.push((corner_sums[q] / corner_ns[q] - centre_mean) * 100.0);
        }
    }
    if diffs.len() != 4 {
        return 0.0;
    }
    diffs.sort_by(f64::total_cmp);
    let sym = 0.5 * (diffs[1] + diffs[2]);
    let consistency = ((22.0 - (diffs[3] - diffs[0])) / 14.0).clamp(0.0, 1.0);
    sym * consistency
}

fn measure_atmos(pic: &LookMatchPicture) -> (f64, f64, f64) {
    let (w, h) = (pic.width, pic.height);
    if w <= 8 || h <= 8 {
        return (0.0, 0.0, 0.0);
    }
    let lum: Vec<f32> = pic.lab.iter().map(|p| p[0]).collect();

    let mut grad_and_lap: Vec<(f32, f32)> = Vec::with_capacity((w - 2) * (h - 2) / 2);
    for y in 2..(h - 2) {
        for x in 2..(w - 2) {
            let i = y * w + x;
            let c = lum[i];
            if c > 0.12 && c < 0.88 {
                let g = (lum[i + 1] - lum[i - 1]).abs() + (lum[i + w] - lum[i - w]).abs();
                let avg4 = 0.25 * (lum[i - 1] + lum[i + 1] + lum[i - w] + lum[i + w]);
                grad_and_lap.push((g, (c - avg4).abs()));
            }
        }
    }
    let grain_val = if !grad_and_lap.is_empty() {
        grad_and_lap.sort_by(|a, b| a.0.total_cmp(&b.0));
        let k = ((grad_and_lap.len() as f64 * 0.35) as usize).max(1);
        let mut laps: Vec<f32> = grad_and_lap[..k].iter().map(|p| p.1).collect();
        laps.sort_by(f32::total_cmp);
        f64::from(quantile(&laps, 0.5)) * 1000.0
    } else {
        0.0
    };

    let (mut corner_sum, mut corner_n, mut centre_sum, mut centre_n) = (0.0f64, 0.0, 0.0, 0.0);
    let cx = (w - 1) as f32 * 0.5;
    let cy = (h - 1) as f32 * 0.5;
    let inv_rx = 1.0 / cx.max(1.0);
    let inv_ry = 1.0 / cy.max(1.0);
    for y in 0..h {
        let dy = (y as f32 - cy) * inv_ry;
        for x in 0..w {
            let dx = (x as f32 - cx) * inv_rx;
            let r = (dx * dx + dy * dy).sqrt();
            let v = f64::from(lum[y * w + x]);
            if r < 0.45 {
                centre_sum += v;
                centre_n += 1.0;
            } else if r > 0.95 {
                corner_sum += v;
                corner_n += 1.0;
            }
        }
    }
    let vig_val = if corner_n > 0.0 && centre_n > 0.0 {
        (corner_sum / corner_n - centre_sum / centre_n) * 100.0
    } else {
        0.0
    };

    let rad = (w.min(h) / 36).max(3) as isize;
    let inv = 1.0 / (2 * rad + 1) as f32;
    let mut tmp = vec![0.0f32; w * h];
    for y in 0..h {
        let row = y * w;
        let mut acc = 0.0f32;
        for dx in -rad..=rad {
            acc += lum[row + dx.clamp(0, w as isize - 1) as usize];
        }
        for x in 0..w {
            tmp[row + x] = acc * inv;
            let add_x = (x as isize + rad + 1).min(w as isize - 1) as usize;
            let sub_x = (x as isize - rad).max(0) as usize;
            acc += lum[row + add_x] - lum[row + sub_x];
        }
    }
    let mut blur = vec![0.0f32; w * h];
    for x in 0..w {
        let mut acc = 0.0f32;
        for dy in -rad..=rad {
            acc += tmp[dy.clamp(0, h as isize - 1) as usize * w + x];
        }
        for y in 0..h {
            blur[y * w + x] = acc * inv;
            let add_y = (y as isize + rad + 1).min(h as isize - 1) as usize;
            let sub_y = (y as isize - rad).max(0) as usize;
            acc += tmp[add_y * w + x] - tmp[sub_y * w + x];
        }
    }
    let (mut cl_sum, mut cl_n) = (0.0f64, 0.0f64);
    for i in 0..(w * h) {
        if lum[i] > 0.10 && lum[i] < 0.90 {
            cl_sum += f64::from((lum[i] - blur[i]).abs());
            cl_n += 1.0;
        }
    }
    let clarity_val = if cl_n > 0.0 { (cl_sum / cl_n) * 100.0 } else { 0.0 };
    (grain_val, vig_val, clarity_val)
}

// ---- LookMatchModel (663k-param FP16 `LM2B` v3 binary weights) -------------------

#[derive(Deserialize)]
struct TensorMeta {
    name: String,
    #[allow(dead_code)]
    shape: Vec<usize>,
    dtype: String,
    offset: usize,
    count: usize,
}

#[derive(Deserialize)]
struct ModelHeader {
    fp_dim: usize,
    vis_dim: usize,
    tgt_dim: usize,
    ovl_dim: usize,
    tensors: Vec<TensorMeta>,
}

/// Pure-Rust Candidate 2B v3 neural style predictor loaded from `LookMatch2Bv3.bin`.
#[derive(Clone, Debug)]
pub struct LookMatchModel {
    pub feature_print_dim: usize,
    pub visual_dim: usize,
    pub target_dim: usize,
    pub overlap_dim: usize,
    pub parameter_count: usize,
    tensors: HashMap<String, Vec<f32>>,
}

impl LookMatchModel {
    /// Locates and loads `LookMatch2Bv3.bin` from `MIRUME_LOOKMATCH_MODEL`,
    /// `MIRUME_RESOURCES_DIR/LookMatch2Bv3.bin`, sibling `resources/` (Windows /
    /// Linux tar.gz / Flatpak), macOS bundle `Contents/Resources/`, Linux
    /// AppImage `../share/mirume/`, or the worktree's
    /// `Sources/MirumeDevelop/Resources/LookMatch2Bv3.bin`.
    pub fn load_default() -> Result<Self, LookMatchError> {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Ok(env_path) = std::env::var("MIRUME_LOOKMATCH_MODEL")
            && !env_path.is_empty()
        {
            candidates.push(PathBuf::from(env_path));
        }
        if let Ok(res_dir) = std::env::var("MIRUME_RESOURCES_DIR")
            && !res_dir.is_empty()
        {
            candidates.push(PathBuf::from(res_dir).join("LookMatch2Bv3.bin"));
        }
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
        {
            candidates.push(dir.join("resources").join("LookMatch2Bv3.bin"));
            candidates.push(dir.join("Resources").join("LookMatch2Bv3.bin"));
            if let Some(parent) = dir.parent() {
                candidates.push(parent.join("Resources").join("LookMatch2Bv3.bin"));
                candidates.push(parent.join("share").join("mirume").join("LookMatch2Bv3.bin"));
            }
        }
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        candidates.push(manifest.join("../../Sources/MirumeDevelop/Resources/LookMatch2Bv3.bin"));

        for path in &candidates {
            if path.is_file() {
                return Self::load_from_file(path);
            }
        }
        Err(LookMatchError::NotFound(format!(
            "LookMatch2Bv3.bin not found in {:?}",
            candidates
        )))
    }

    pub fn load_from_file(path: &Path) -> Result<Self, LookMatchError> {
        let bytes = fs::read(path)?;
        Self::load_from_bytes(&bytes)
    }

    pub fn load_from_bytes(data: &[u8]) -> Result<Self, LookMatchError> {
        if data.len() < 16 {
            return Err(LookMatchError::InvalidFormat("file too small".into()));
        }
        if &data[0..4] != b"LM2B" {
            return Err(LookMatchError::InvalidFormat("invalid magic (expected LM2B)".into()));
        }
        let version = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
        if version != LOOK_MATCH_MODEL_VERSION {
            return Err(LookMatchError::InvalidFormat(format!(
                "unsupported model version {version} (expected {LOOK_MATCH_MODEL_VERSION})"
            )));
        }
        let header_len = u32::from_le_bytes([data[8], data[9], data[10], data[11]]) as usize;
        if 12 + header_len > data.len() {
            return Err(LookMatchError::InvalidFormat("header exceeds file length".into()));
        }
        let header: ModelHeader = serde_json::from_slice(&data[12..12 + header_len])?;
        if header.fp_dim != FEATURE_PRINT_DIM
            || header.vis_dim != VISUAL_DIM
            || header.tgt_dim != TARGET_DIM
            || header.ovl_dim != OVERLAP_DIM
        {
            return Err(LookMatchError::InvalidFormat(format!(
                "dimension mismatch: fp={} vis={} tgt={} ovl={}",
                header.fp_dim, header.vis_dim, header.tgt_dim, header.ovl_dim
            )));
        }
        let pad = (4 - (header_len % 4)) % 4;
        let payload_start = 12 + header_len + pad;
        if payload_start > data.len() {
            return Err(LookMatchError::InvalidFormat("payload offset out of bounds".into()));
        }

        let mut tensors = HashMap::with_capacity(header.tensors.len());
        let mut param_count = 0usize;
        for meta in &header.tensors {
            let start = payload_start + meta.offset;
            if meta.dtype == "f16" {
                let end = start + meta.count * 2;
                if end > data.len() {
                    return Err(LookMatchError::InvalidFormat(format!("tensor {} truncated", meta.name)));
                }
                let mut vals = Vec::with_capacity(meta.count);
                for &[b0, b1] in data[start..end].as_chunks::<2>().0 {
                    vals.push(f16::from_le_bytes([b0, b1]).to_f32());
                }
                param_count += meta.count;
                tensors.insert(meta.name.clone(), vals);
            } else if meta.dtype == "f32" {
                let end = start + meta.count * 4;
                if end > data.len() {
                    return Err(LookMatchError::InvalidFormat(format!("tensor {} truncated", meta.name)));
                }
                let mut vals = Vec::with_capacity(meta.count);
                for &[b0, b1, b2, b3] in data[start..end].as_chunks::<4>().0 {
                    vals.push(f32::from_le_bytes([b0, b1, b2, b3]));
                }
                param_count += meta.count;
                tensors.insert(meta.name.clone(), vals);
            } else {
                return Err(LookMatchError::InvalidFormat(format!(
                    "unsupported dtype {} for {}",
                    meta.dtype, meta.name
                )));
            }
        }

        for req in [
            "vis_mean",
            "vis_std",
            "tgt_mean",
            "tgt_std",
            "sem1.weight",
            "sem1.bias",
            "sem_ln.weight",
            "sem_ln.bias",
            "sem2.weight",
            "sem2.bias",
            "vis1.weight",
            "vis1.bias",
            "vis_ln.weight",
            "vis_ln.bias",
            "vis2.weight",
            "vis2.bias",
            "vis_gate.weight",
            "vis_gate.bias",
            "tgt1.weight",
            "tgt1.bias",
            "tgt_ln.weight",
            "tgt_ln.bias",
            "f1.weight",
            "f1.bias",
            "f1_ln.weight",
            "f1_ln.bias",
            "f2.weight",
            "f2.bias",
            "f2_ln.weight",
            "f2_ln.bias",
            "f3.weight",
            "f3.bias",
            "f3_ln.weight",
            "f3_ln.bias",
            "f4.weight",
            "f4.bias",
            "f4_ln.weight",
            "f4_ln.bias",
            "head.weight",
            "head.bias",
        ] {
            if !tensors.contains_key(req) {
                return Err(LookMatchError::InvalidFormat(format!("missing tensor `{req}`")));
            }
        }

        Ok(Self {
            feature_print_dim: header.fp_dim,
            visual_dim: header.vis_dim,
            target_dim: header.tgt_dim,
            overlap_dim: header.ovl_dim,
            parameter_count: param_count,
            tensors,
        })
    }

    fn tensor(&self, name: &str) -> &[f32] {
        self.tensors.get(name).map(Vec::as_slice).unwrap_or(&[])
    }

    fn linear(&self, x: &[f32], name: &str) -> Vec<f32> {
        let w = self.tensor(&format!("{name}.weight"));
        let b = self.tensor(&format!("{name}.bias"));
        let out_dim = b.len();
        let in_dim = x.len();
        let mut y = Vec::with_capacity(out_dim);
        for o in 0..out_dim {
            let row = &w[o * in_dim..(o + 1) * in_dim];
            let mut acc = b[o];
            for i in 0..in_dim {
                acc += row[i] * x[i];
            }
            y.push(acc);
        }
        y
    }

    fn layer_norm(&self, x: &[f32], name: &str) -> Vec<f32> {
        let w = self.tensor(&format!("{name}.weight"));
        let b = self.tensor(&format!("{name}.bias"));
        let n = x.len().max(1);
        let mean = x.iter().sum::<f32>() / n as f32;
        let var = x.iter().map(|&v| (v - mean) * (v - mean)).sum::<f32>() / n as f32;
        let inv_std = 1.0 / (var + 1e-5).sqrt();
        x.iter()
            .enumerate()
            .map(|(i, &v)| (v - mean) * inv_std * w[i] + b[i])
            .collect()
    }

    fn silu(mut x: Vec<f32>) -> Vec<f32> {
        for v in &mut x {
            *v = *v / (1.0 + (-*v).exp());
        }
        x
    }

    /// Runs the deterministic 107-output MLP forward pass (`LookMatchModel.forward`).
    pub fn forward(&self, fp: &[f32], vis: &[f32], tgt: &[f32]) -> Vec<f32> {
        assert_eq!(fp.len(), self.feature_print_dim, "featurePrint dim mismatch");
        assert_eq!(vis.len(), self.visual_dim, "visual dim mismatch");
        assert_eq!(tgt.len(), self.target_dim, "target dim mismatch");

        let ovl = LookMatchFeatures::overlap_vector(vis, tgt);
        let v_mean = self.tensor("vis_mean");
        let v_std = self.tensor("vis_std");
        let t_mean = self.tensor("tgt_mean");
        let t_std = self.tensor("tgt_std");

        let vis_norm: Vec<f32> = vis
            .iter()
            .enumerate()
            .map(|(i, &x)| ((x - v_mean[i]) / v_std[i]).clamp(-6.0, 6.0))
            .collect();
        let tgt_norm: Vec<f32> = tgt
            .iter()
            .enumerate()
            .map(|(i, &x)| ((x - t_mean[i]) / t_std[i]).clamp(-6.0, 6.0))
            .collect();

        let s = Self::silu(self.layer_norm(&self.linear(fp, "sem1"), "sem_ln"));
        let s = Self::silu(self.linear(&s, "sem2"));

        let v = Self::silu(self.layer_norm(&self.linear(&vis_norm, "vis1"), "vis_ln"));
        let v = Self::silu(self.linear(&v, "vis2"));

        let gate: Vec<f32> = self
            .linear(&s, "vis_gate")
            .into_iter()
            .map(|x| 1.0 / (1.0 + (-x).exp()))
            .collect();
        let gated: Vec<f32> = v.iter().zip(&gate).map(|(&a, &b)| a * b).collect();

        let mut t_in = Vec::with_capacity(tgt_norm.len() + ovl.len());
        t_in.extend_from_slice(&tgt_norm);
        t_in.extend_from_slice(&ovl);
        let t_emb = Self::silu(self.layer_norm(&self.linear(&t_in, "tgt1"), "tgt_ln"));

        let mut x = Vec::with_capacity(s.len() + v.len() + gated.len() + t_emb.len());
        x.extend_from_slice(&s);
        x.extend_from_slice(&v);
        x.extend_from_slice(&gated);
        x.extend_from_slice(&t_emb);

        let h1 = Self::silu(self.layer_norm(&self.linear(&x, "f1"), "f1_ln"));
        let mut h2 = Self::silu(self.layer_norm(&self.linear(&h1, "f2"), "f2_ln"));
        for (a, &b) in h2.iter_mut().zip(&h1) {
            *a += b;
        }
        let mut h3 = Self::silu(self.layer_norm(&self.linear(&h2, "f3"), "f3_ln"));
        for (a, &b) in h3.iter_mut().zip(&h2) {
            *a += b;
        }
        let h4 = Self::silu(self.layer_norm(&self.linear(&h3, "f4"), "f4_ln"));
        self.linear(&h4, "head")
    }

    /// Decodes the 107 raw MLP outputs into an editable [`EditRecipe`] delta for `take`.
    pub fn decode(&self, raw: &[f32], take: LookMatchTake, reference_name: &str) -> EditRecipe {
        let (scale, mood_scale, lut_scale) = take.scales();
        let th = |i: usize| -> f64 { f64::from(raw[i].tanh()) };
        let sig = |x: f32| -> f64 { f64::from(1.0 / (1.0 + (-x).exp())) };

        let mut r = EditRecipe::default();
        let mut exp = Exposure::default();
        let mut lv = Levels::default();
        let mut crv = Curves::default();

        // 1. Tone
        let ev = (0.42 * th(0) * mood_scale).clamp(-0.45, 0.45);
        let con = (48.0 * th(1) * scale).clamp(-55.0, 55.0);
        let sat = (70.0 * th(2) * scale).clamp(-80.0, 45.0);
        if ev.abs() >= 0.03 {
            exp.exposure = (ev * 20.0).round() / 20.0;
        }
        if con.abs() >= 2.0 {
            exp.contrast = con.round();
        }
        if sat.abs() >= 3.0 {
            exp.saturation = sat.round();
        }

        let fade = (0.16 * sig(raw[3] - 2.2) * scale).min(0.18);
        let w_dim = (0.14 * sig(raw[4] - 2.2) * scale).min(0.16);
        let mut rgb_lv = lv.effective_rgb();
        if fade >= 0.01 {
            rgb_lv.output_black = (fade * 200.0).round() / 200.0;
        }
        if w_dim >= 0.01 {
            rgb_lv.output_white = 1.0 - (w_dim * 200.0).round() / 200.0;
        }
        lv.set_rgb(rgb_lv);

        let q1 = (0.11 * th(5) * scale).clamp(-0.12, 0.12);
        let q3 = (0.11 * th(6) * scale).clamp(-0.12, 0.12);
        if q1.abs() >= 0.01 || q3.abs() >= 0.01 {
            crv.luma = vec![
                CurvePoint::new(0.0, 0.0),
                CurvePoint::new(0.25, (0.25 + q1).clamp(0.05, 0.45)),
                CurvePoint::new(0.75, (0.75 + q3).clamp(0.55, 0.95)),
                CurvePoint::new(1.0, 1.0),
            ];
        }

        // 2. Monochrome vs Colour
        let is_bw = sig(raw[39] - 2.5) > 0.5;
        if is_bw {
            let mut bw = BlackAndWhite { enabled: true, ..Default::default() };
            let hi_a = 0.042 * th(40) * scale;
            let hi_b = 0.042 * th(41) * scale;
            let sh_a = 0.042 * th(42) * scale;
            let sh_b = 0.042 * th(43) * scale;
            let hi_c = hi_a.hypot(hi_b);
            let sh_c = sh_a.hypot(sh_b);
            if hi_c > 0.002 {
                let mut d = hi_b.atan2(hi_a).to_degrees();
                if d < 0.0 {
                    d += 360.0;
                }
                bw.highlight_hue = d.round();
                bw.highlight_saturation = (hi_c / 0.0005).min(85.0).round();
            }
            if sh_c > 0.002 {
                let mut d = sh_b.atan2(sh_a).to_degrees();
                if d < 0.0 {
                    d += 360.0;
                }
                bw.shadow_hue = d.round();
                bw.shadow_saturation = (sh_c / 0.0005).min(85.0).round();
            }
            r.black_and_white = Some(bw);
        } else {
            let to_zone = |ia: usize, ib: usize, max_push: f64| -> ColorBalanceZone {
                let da = max_push * th(ia) * scale;
                let db = max_push * th(ib) * scale;
                let c = da.hypot(db);
                let amt = (c / 0.06 * 100.0).min(68.0);
                if amt < 3.0 {
                    return ColorBalanceZone::default();
                }
                let mut deg = db.atan2(da).to_degrees();
                if deg < 0.0 {
                    deg += 360.0;
                }
                ColorBalanceZone::new(deg.round(), amt.round(), 0.0, 0.0)
            };
            let cb = ColorBalance {
                master: to_zone(7, 8, 0.045),
                shadows: to_zone(9, 10, 0.050),
                midtones: to_zone(11, 12, 0.042),
                highlights: to_zone(13, 14, 0.050),
            };
            if !cb.is_identity() {
                r.color_balance = Some(cb);
            }

            let mut ce = ColorEditor::default();
            for (bi, &band) in ColorBand::ALL.iter().enumerate() {
                let dh = (0.50 * th(15 + bi) * 60.0 * scale).clamp(-30.0, 30.0).round();
                let ds = (0.68 * th(23 + bi) * 100.0 * scale).clamp(-72.0, 55.0).round();
                let dl = (0.30 * th(31 + bi) * 100.0 * scale).clamp(-30.0, 30.0).round();
                if dh.abs() >= 2.0 || ds.abs() >= 4.0 || dl.abs() >= 3.0 {
                    ce.set_band(band, ColorAdjustment::new(dh, ds, dl));
                }
            }
            if !ce.is_identity() {
                r.color_editor = Some(ce);
            }
        }

        // 3. Atmosphere (Grain, Vignette, Clarity)
        let grn = (50.0 * sig(raw[44] - 1.5) * scale).min(50.0).round();
        if grn >= 8.0 {
            r.set_grain_full(Some(GrainFull {
                kind: GrainKind::Film,
                amount: grn,
                granularity: 45.0,
                hardness: 0.0,
                seed: 0,
            }));
        }
        let raw_vig = -34.0 * sig(raw[45] - 2.0) * scale;
        let vig = if raw_vig <= -9.0 { (raw_vig + 4.0).max(-26.0).round() } else { 0.0 };
        if vig <= -5.0 {
            r.vignette = Some(Vignette { amount: vig, midpoint: 74.0, feather: 78.0 });
        }
        let clr = (40.0 * th(46) * scale).clamp(-40.0, 40.0).round();
        if clr.abs() >= 5.0 {
            r.clarity = Some(Clarity { amount: clr, ..Default::default() });
        }

        if !exp.is_identity() {
            r.exposure = Some(exp);
        }
        if !lv.is_identity() {
            r.levels = Some(lv);
        }
        if !crv.is_identity() {
            r.set_curves(Some(crv));
        }

        // 4. Compact 60-float smooth 33³ OKLab residual (Balanced & Bold only)
        if lut_scale > 0.01 && !is_bw && raw.len() >= HEAD_OUTPUT_DIM {
            let mut coeffs = Vec::with_capacity(LookMatch::COEFFICIENT_COUNT);
            let mut max_abs = 0.0f32;
            for k in 0..LookMatch::COEFFICIENT_COUNT {
                let c = (0.08 * th(47 + k) * lut_scale) as f32;
                max_abs = max_abs.max(c.abs());
                coeffs.push(c);
            }
            if max_abs > 0.0015 {
                r.look_match = Some(LookMatch {
                    name: reference_name.to_owned(),
                    take: take.wire_name().to_owned(),
                    strength: 100.0,
                    is_enabled: true,
                    coefficients: coeffs,
                });
            }
        }

        r.normalized()
    }

    /// Generates all 3 Takes (`Subtle`, `Balanced`, `Bold`) for `target_pic` matched
    /// against `profile`, applying closed-loop Portrait Skin Guardrails when face skin is present.
    pub fn predict_all_takes(
        &self,
        profile: &LookMatchReferenceProfile,
        reference_name: &str,
        target_pic: &LookMatchPicture,
        target_faces: &[NormalizedRect],
        base_recipe: &EditRecipe,
    ) -> [(LookMatchTake, EditRecipe); 3] {
        let tgt_sum = LookMatchFeatures::target_summary(target_pic, target_faces);
        let tgt_skin = LookMatchFeatures::sample_face_skin(target_pic, target_faces);
        let raw = self.forward(&profile.feature_print, &profile.visual_vector, &tgt_sum);

        let mut anchor = base_recipe.normalized();
        anchor.look_match = None;
        anchor.color_balance = None;
        anchor.color_editor = None;
        anchor.black_and_white = None;
        anchor.luts = None;

        LookMatchTake::ALL.map(|take| {
            let delta = self.decode(&raw, take, reference_name);
            let mut composed = compose_look_onto_anchor(&delta, &anchor, base_recipe);
            if let Some(ref skin) = tgt_skin
                && !composed.black_and_white.is_some_and(|bw| bw.enabled)
            {
                if let Some(ref_skin) = profile.skin_summary
                    && ref_skin.area >= 0.02
                {
                    composed = harmonize_portrait_skin(&composed, take, target_pic, skin, ref_skin, profile.p95_l);
                } else {
                    composed = guard_portrait_skin_against_non_portrait_ref(&composed, target_pic, skin);
                }
            }
            (take, composed)
        })
    }
}

/// Composes a predicted look delta onto `anchor` while preserving non-look tools
/// (`geometry`, `lens`, `white_balance`, `layers`, etc.) from `original`.
pub fn compose_look_onto_anchor(look: &EditRecipe, anchor: &EditRecipe, original: &EditRecipe) -> EditRecipe {
    let mut out = original.normalized();
    out.levels = None;
    out.curves = None;
    out.curves_extra = None;
    out.color_balance = None;
    out.color_editor = None;
    out.black_and_white = None;
    out.clarity = None;
    out.vignette = None;
    out.vignette_geometry = None;
    out.grain = None;
    out.grain_style = None;
    out.look_match = None;

    let mut exp = anchor.exposure.unwrap_or_default();
    if let Some(le) = look.exposure {
        exp.exposure = (exp.exposure + le.exposure).clamp(-5.0, 5.0);
        exp.contrast = (exp.contrast + le.contrast).clamp(-100.0, 100.0);
        exp.saturation = le.saturation.clamp(-100.0, 100.0);
    }
    out.exposure = if exp.is_identity() { None } else { Some(exp) };
    out.high_dynamic_range = anchor.high_dynamic_range;
    out.levels = look.levels;
    out.curves = look.curves.clone();
    out.curves_extra = look.curves_extra.clone();
    out.color_balance = look.color_balance;
    out.color_editor = look.color_editor.clone();
    out.black_and_white = look.black_and_white;
    out.clarity = look.clarity;
    out.vignette = look.vignette;
    out.vignette_geometry = look.vignette_geometry;
    out.grain = look.grain;
    out.grain_style = look.grain_style;
    out.look_match = look.look_match.clone();
    out.normalized()
}

// ---- Closed-Loop Portrait Skin Guardrails (LookMatchService.swift) ---------------

/// Lightweight pointwise evaluator on an OKLab [`LookMatchPicture`] for the closed-loop
/// portrait skin guardrails (evaluates exposure, levels, color editor, color balance,
/// and 60-coeff LookMatch OKLab residual directly on skin pixel indices in < 0.2 ms).
fn eval_recipe_on_skin_pixels(pic: &LookMatchPicture, indices: &[usize], recipe: &EditRecipe) -> LookMatchPicture {
    let exp = recipe.exposure.unwrap_or_default();
    let ev_gain = 2.0f32.powf(exp.exposure as f32);
    let sat_scale = (1.0 + exp.saturation / 100.0) as f32;
    let con_k = (0.5 * exp.contrast / 100.0) as f32;
    let rgb_lv = recipe.levels.map(|l| l.effective_rgb()).unwrap_or_default();

    let cb = recipe.color_balance;
    let ce = recipe.color_editor.as_ref();
    let lm = recipe.look_match.as_ref().filter(|l| l.is_effective());

    let mut out_lab = pic.lab.clone();
    for &idx in indices {
        if idx >= pic.lab.len() {
            continue;
        }
        let srgb0 = oklab_to_srgb(pic.lab[idx]);
        let mut lin = [srgb_decode(srgb0[0]), srgb_decode(srgb0[1]), srgb_decode(srgb0[2])];

        // Exposure + saturation + contrast
        for ch in &mut lin {
            *ch *= ev_gain;
        }
        let luma = (0.2126 * lin[0] + 0.7152 * lin[1] + 0.0722 * lin[2]).max(0.0);
        for ch in &mut lin {
            *ch = (luma + (*ch - luma) * sat_scale).max(0.0);
        }
        if con_k.abs() > 1e-6 && luma > 1e-6 {
            let y = srgb_encode(luma);
            let ny = (y + con_k * (y - 0.5) * 4.0 * y * (1.0 - y)).clamp(0.0, 1.0);
            let scale = srgb_decode(ny) / luma;
            for ch in &mut lin {
                *ch *= scale;
            }
        }

        // Levels output black/white
        let mut disp = [srgb_encode(lin[0]), srgb_encode(lin[1]), srgb_encode(lin[2])];
        if !rgb_lv.is_identity() {
            let span = (rgb_lv.input_white - rgb_lv.input_black).max(1e-4) as f32;
            let gamma = (1.0 / rgb_lv.midtone.max(0.1)) as f32;
            let ob = rgb_lv.output_black as f32;
            let ow = rgb_lv.output_white as f32;
            for ch in &mut disp {
                let t = ((*ch - rgb_lv.input_black as f32) / span).clamp(0.0, 1.0).powf(gamma);
                *ch = ob + t * (ow - ob);
            }
        }

        let mut lab = srgb_to_oklab(disp);

        // Color Editor (8 bands)
        if let Some(editor) = ce {
            let mut l = lab[0];
            let mut c = chroma(lab);
            let mut h_rad = if c > 1e-6 { lab[2].atan2(lab[1]) } else { 0.0 };
            let mut h_deg = h_rad.to_degrees();
            if h_deg < 0.0 {
                h_deg += 360.0;
            }
            let cw = smoothstep_f32(0.008, 0.05, c);
            let (mut dh_sum, mut ds_sum, mut dl_sum) = (0.0f32, 0.0f32, 0.0f32);
            for band in ColorBand::ALL {
                let adj = editor.band(band);
                if adj.is_identity() {
                    continue;
                }
                let d = angular_diff_deg(h_deg, band.hue() as f32);
                let w = if d < 45.0 {
                    0.5 * (1.0 + (std::f32::consts::PI * d / 45.0).cos())
                } else {
                    0.0
                };
                dh_sum += w * (adj.hue as f32);
                ds_sum += w * (adj.saturation as f32 / 100.0);
                dl_sum += w * (adj.lightness as f32 / 100.0);
            }
            h_rad += dh_sum.to_radians() * cw;
            c *= (1.0 + ds_sum * cw).max(0.0);
            l *= 1.0 + 0.35 * dl_sum * cw;
            lab = [l, c * h_rad.cos(), c * h_rad.sin()];
        }

        // Color Balance (4 zones)
        if let Some(bal) = cb {
            let l = lab[0].clamp(0.0, 1.0);
            let ws = (1.0 - l) * (1.0 - l);
            let wh = l * l;
            let wm = 2.0 * l * (1.0 - l);
            let zone_ab = |z: ColorBalanceZone| -> (f32, f32) {
                let r = (z.amount as f32 / 100.0) * 0.06;
                let rad = (z.hue as f32).to_radians();
                (r * rad.cos(), r * rad.sin())
            };
            let (ma, mb) = zone_ab(bal.master);
            let (sa, sb) = zone_ab(bal.shadows);
            let (mda, mdb) = zone_ab(bal.midtones);
            let (ha, hb) = zone_ab(bal.highlights);
            lab[1] += ma + sa * ws + mda * wm + ha * wh;
            lab[2] += mb + sb * ws + mdb * wm + hb * wh;
        }

        // LookMatch 60-coeff residual
        if let Some(look) = lm {
            let srgb_in = oklab_to_srgb(lab);
            let graded = eval_look_match_oklab_residual(srgb_in, &look.coefficients);
            let t = (look.strength / 100.0).clamp(0.0, 1.0) as f32;
            let blended = [
                srgb_in[0] + (graded[0] - srgb_in[0]) * t,
                srgb_in[1] + (graded[1] - srgb_in[1]) * t,
                srgb_in[2] + (graded[2] - srgb_in[2]) * t,
            ];
            lab = srgb_to_oklab(blended);
        }

        out_lab[idx] = lab;
    }

    LookMatchPicture { width: pic.width, height: pic.height, lab: out_lab }
}

/// Closed-loop 2-step portrait-to-portrait skin harmonization (`LookMatchService.harmonizePortraitSkin`).
pub fn harmonize_portrait_skin(
    recipe: &EditRecipe,
    take: LookMatchTake,
    target_pic: &LookMatchPicture,
    tgt_base_skin: &FaceSkinSample,
    ref_skin: SkinSummary,
    ref_p95_l: f32,
) -> EditRecipe {
    let mut adjusted = recipe.clone();

    // 1. High-key studio portrait guard
    if ref_skin.area >= 0.08 && ref_p95_l > 0.92 {
        if let Some(ref mut cl) = adjusted.clarity
            && cl.amount < -6.0
        {
            cl.amount = -6.0;
        }
        if let Some(ref mut lv) = adjusted.levels {
            let mut rgb = lv.effective_rgb();
            if rgb.output_white < 0.985 {
                rgb.output_white = 1.0;
                lv.set_rgb(rgb);
                if lv.is_identity() {
                    adjusted.levels = None;
                }
            }
        }
        if ref_skin.l > 0.72 && tgt_base_skin.l < 0.65 {
            let mut exp = adjusted.exposure.unwrap_or_default();
            let lift = if take == LookMatchTake::Bold { 0.25 } else { 0.15 };
            if exp.exposure < lift {
                exp.exposure = (lift * 20.0).round() / 20.0;
                adjusted.exposure = Some(exp);
            }
        }
    }

    // 2. Dampen opposing or olive-green ColorBalance wheels
    let want_da = f64::from(ref_skin.a - tgt_base_skin.a);
    let want_db = f64::from(ref_skin.b - tgt_base_skin.b);
    let want_norm = want_da.hypot(want_db);
    if let Some(mut cb) = adjusted.color_balance {
        let sanitize = |zone: &mut ColorBalanceZone, keep: f64| {
            if zone.amount <= 6.0 {
                return;
            }
            let hue_norm = zone.hue.rem_euclid(360.0);
            let is_olive_green = (75.0..=168.0).contains(&hue_norm) && ref_skin.h_deg < 66.0;
            let mut is_opposing = false;
            if want_norm > 0.004 {
                let rad = hue_norm.to_radians();
                let cos_sim = (rad.cos() * want_da + rad.sin() * want_db) / want_norm;
                is_opposing = cos_sim < -0.15;
            }
            if is_opposing || is_olive_green {
                zone.amount = (zone.amount * keep).round();
                if zone.amount < 3.0 {
                    *zone = ColorBalanceZone::default();
                }
            }
        };
        sanitize(&mut cb.master, 0.25);
        sanitize(&mut cb.midtones, 0.20);
        sanitize(&mut cb.highlights, 0.25);
        sanitize(&mut cb.shadows, 0.35);
        adjusted.color_balance = if cb.is_identity() { None } else { Some(cb) };
    }

    if ref_skin.h_deg >= 46.0
        && let Some(ref mut ce) = adjusted.color_editor
    {
        let mut yel = ce.band(ColorBand::Yellow);
        if yel.saturation < -18.0 {
            yel.saturation = -18.0;
            ce.set_band(ColorBand::Yellow, yel);
        }
    }

    // 3. Two-iteration closed-loop alignment on exact forehead/cheek pixel indices
    let is_bold = take == LookMatchTake::Bold;
    let hue_pull = if is_bold { 0.82f32 } else { 0.72 };
    let chroma_pull = if is_bold { 0.68f32 } else { 0.58 };
    let luma_pull = if is_bold { 0.38f32 } else { 0.30 };

    let mut base_to_ref_h = ref_skin.h_deg - tgt_base_skin.h_deg;
    if base_to_ref_h > 180.0 {
        base_to_ref_h -= 360.0;
    }
    if base_to_ref_h < -180.0 {
        base_to_ref_h += 360.0;
    }
    let desired_h = (tgt_base_skin.h_deg + (base_to_ref_h * hue_pull).clamp(-20.0, 20.0)).clamp(28.0, 60.0);

    let dl_ref = ref_skin.l - tgt_base_skin.l;
    let max_l_shift = if tgt_base_skin.l < 0.45 { 0.05f32 } else { 0.09 };
    let desired_l = (tgt_base_skin.l + (dl_ref * luma_pull).clamp(-max_l_shift, max_l_shift)).clamp(0.25, 0.88);

    let ref_env = (4.0 * ref_skin.l * (1.0 - ref_skin.l)).max(0.30);
    let des_env = (4.0 * desired_l * (1.0 - desired_l)).max(0.30);
    let rel_target_c = ref_skin.c * (des_env / ref_env);
    let goal_ref_c = 0.55 * ref_skin.c + 0.45 * rel_target_c;
    let log_ratio = (goal_ref_c.max(0.015) / tgt_base_skin.c.max(0.015)).ln();
    let desired_c = (tgt_base_skin.c * (log_ratio * chroma_pull).exp())
        .clamp(tgt_base_skin.c * 0.70, tgt_base_skin.c * 1.30);

    for _ in 0..2 {
        let out_pic = eval_recipe_on_skin_pixels(target_pic, &tgt_base_skin.indices, &adjusted);
        let Some(out_skin) = LookMatchFeatures::measure_skin(&out_pic, &tgt_base_skin.indices, tgt_base_skin.area) else {
            break;
        };
        let mut d_hue = desired_h - out_skin.h_deg;
        if d_hue > 180.0 {
            d_hue -= 360.0;
        }
        if d_hue < -180.0 {
            d_hue += 360.0;
        }
        let step_h = f64::from(d_hue).clamp(-24.0, 24.0);
        let step_s = f64::from((desired_c / out_skin.c.max(0.015) - 1.0) * 80.0).clamp(-32.0, 32.0);
        let step_l = f64::from((desired_l - out_skin.l) * 180.0).clamp(-18.0, 18.0);
        if step_h.abs() < 1.5 && step_s.abs() < 3.0 && step_l.abs() < 2.5 {
            break;
        }
        let rescuing_magenta = out_skin.h_deg < 30.0 && step_h > 0.0;
        let red_hw = if rescuing_magenta { 0.90 } else { 0.40 };
        let red_sw = if step_s < 0.0 { 0.25 } else { 0.75 };
        let red_lw = 0.75;

        let mut ce = adjusted.color_editor.clone().unwrap_or_default();
        for (band, hw, sw, lw) in [
            (ColorBand::Orange, 1.0, 1.0, 1.0),
            (ColorBand::Red, red_hw, red_sw, red_lw),
        ] {
            let mut adj = ce.band(band);
            if step_h.abs() >= 1.5 {
                adj.hue = (adj.hue + step_h * hw).round().clamp(-30.0, 30.0);
            }
            if step_s.abs() >= 3.0 {
                adj.saturation = (adj.saturation + step_s * sw).round().clamp(-42.0, 55.0);
            }
            if step_l.abs() >= 2.5 {
                adj.lightness = (adj.lightness + step_l * lw).round().clamp(-22.0, 25.0);
            }
            ce.set_band(band, adj);
        }
        adjusted.color_editor = if ce.is_identity() { None } else { Some(ce) };
    }

    adjusted.normalized()
}

/// Universal skin-hue safety guardrail when matching a portrait target to a
/// non-portrait reference (`LookMatchService.guardPortraitSkinAgainstNonPortraitRef`).
pub fn guard_portrait_skin_against_non_portrait_ref(
    recipe: &EditRecipe,
    target_pic: &LookMatchPicture,
    tgt_base_skin: &FaceSkinSample,
) -> EditRecipe {
    let mut adjusted = recipe.clone();
    let safe_lo = 25.0f32.min(tgt_base_skin.h_deg - 4.0);
    let safe_hi = 65.0f32.max(tgt_base_skin.h_deg + 4.0);

    for pass in 0..2 {
        let out_pic = eval_recipe_on_skin_pixels(target_pic, &tgt_base_skin.indices, &adjusted);
        let Some(out_skin) = LookMatchFeatures::measure_skin(&out_pic, &tgt_base_skin.indices, tgt_base_skin.area) else {
            return adjusted.normalized();
        };

        let mut drift = out_skin.h_deg - tgt_base_skin.h_deg;
        if drift > 180.0 {
            drift -= 360.0;
        }
        if drift < -180.0 {
            drift += 360.0;
        }
        let clamped_drift = drift.clamp(-14.0, 14.0);
        let safe_h = (tgt_base_skin.h_deg + clamped_drift).clamp(safe_lo, safe_hi);

        let mut correction = safe_h - out_skin.h_deg;
        if correction > 180.0 {
            correction -= 360.0;
        }
        if correction < -180.0 {
            correction += 360.0;
        }
        if correction.abs() < 2.5 {
            break;
        }

        if pass == 0
            && out_skin.h_deg < 22.0
            && correction > 0.0
            && let Some(mut cb) = adjusted.color_balance
        {
            let tame_purple = |z: &mut ColorBalanceZone, keep: f64| {
                if z.amount <= 8.0 {
                    return;
                }
                let h = z.hue.rem_euclid(360.0);
                if h >= 250.0 || h <= 15.0 {
                    z.amount = (z.amount * keep).round();
                    if z.amount < 3.0 {
                        *z = ColorBalanceZone::default();
                    }
                }
            };
            tame_purple(&mut cb.master, 0.30);
            tame_purple(&mut cb.midtones, 0.25);
            tame_purple(&mut cb.shadows, 0.40);
            adjusted.color_balance = if cb.is_identity() { None } else { Some(cb) };
            continue;
        }

        let mut ce = adjusted.color_editor.clone().unwrap_or_default();
        let nudge = (f64::from(correction) * 0.90).clamp(-24.0, 24.0);
        for band in [ColorBand::Red, ColorBand::Orange] {
            let mut adj = ce.band(band);
            adj.hue = (adj.hue + nudge).round().clamp(-30.0, 30.0);
            ce.set_band(band, adj);
        }
        adjusted.color_editor = if ce.is_identity() { None } else { Some(ce) };
    }

    adjusted.normalized()
}

// ---- 60-Coeff OKLab Basis Evaluation & 33³ Display-sRGB LUT Baker ----------------

/// Evaluates the 20-term × 3 (`[dL, dA, dB]` = 60 floats) smooth OKLab basis
/// residual on one display-sRGB `[r, g, b]` pixel, matching `LookMatchResidualBaker`.
#[inline]
pub fn eval_look_match_oklab_residual(srgb: [f32; 3], coefficients: &[f32]) -> [f32; 3] {
    if coefficients.len() != LookMatch::COEFFICIENT_COUNT {
        return srgb;
    }
    let lab = srgb_to_oklab(srgb);
    let lc = lab[0] - 0.5;
    let a = lab[1];
    let b = lab[2];
    let c2 = a * a + b * b;
    let c = (c2 + 1e-6).sqrt();
    let cw = smoothstep_f32(0.01, 0.05, c);
    let c2h = cw * (a * a - b * b) / c;
    let s2h = cw * (2.0 * a * b) / c;
    let c3h = cw * (a * (a * a - 3.0 * b * b)) / (c2 + 1e-6);
    let s3h = cw * (b * (3.0 * a * a - b * b)) / (c2 + 1e-6);
    let lc2 = lc * lc;

    let basis: [f32; 20] = [
        1.0,
        lc,
        a,
        b,
        lc2,
        a * a,
        b * b,
        lc * a,
        lc * b,
        a * b,
        lc2 * lc,
        lc2 * a,
        lc2 * b,
        lc * c2,
        c2h,
        s2h,
        c3h,
        s3h,
        lc * c2h,
        lc * s2h,
    ];

    let mut dl = 0.0f32;
    let mut da = 0.0f32;
    let mut db = 0.0f32;
    for (k, &bk) in basis.iter().enumerate() {
        dl += bk * coefficients[3 * k];
        da += bk * coefficients[3 * k + 1];
        db += bk * coefficients[3 * k + 2];
    }

    dl = 0.08 * (dl / 0.08).tanh();
    da = 0.085 * (da / 0.085).tanh();
    db = 0.085 * (db / 0.085).tanh();

    oklab_to_srgb([(lab[0] + dl).clamp(0.0, 1.0), lab[1] + da, lab[2] + db])
}

/// 33³ display-sRGB 3D LUT indexed `[b][g][r] -> [r_out, g_out, b_out]` (heap-allocated).
pub type LookMatchLut33 = Box<[[[[f32; 3]; LOOK_MATCH_LUT_DIM]; LOOK_MATCH_LUT_DIM]; LOOK_MATCH_LUT_DIM]>;

/// Deterministically bakes a `33³` display-sRGB 3D LUT from [`LookMatch`]'s
/// 60 smooth OKLab basis coefficients (applying `strength` and `is_enabled`).
pub fn bake_look_match_lut_33(look: &LookMatch) -> LookMatchLut33 {
    let mut lut: LookMatchLut33 = vec![[[[0.0f32; 3]; LOOK_MATCH_LUT_DIM]; LOOK_MATCH_LUT_DIM]; LOOK_MATCH_LUT_DIM]
        .into_boxed_slice()
        .try_into()
        .expect("exact 33 slices");
    let step = 1.0f32 / (LOOK_MATCH_LUT_DIM - 1) as f32;
    let effective = look.is_effective();
    let t = (look.strength / 100.0).clamp(0.0, 1.0) as f32;

    lut.par_iter_mut().enumerate().for_each(|(bi, plane)| {
        let bf = bi as f32 * step;
        for (gi, row) in plane.iter_mut().enumerate() {
            let gf = gi as f32 * step;
            for (ri, slot) in row.iter_mut().enumerate() {
                let rf = ri as f32 * step;
                if effective {
                    let graded = eval_look_match_oklab_residual([rf, gf, bf], &look.coefficients);
                    *slot = [
                        rf + (graded[0] - rf) * t,
                        gf + (graded[1] - gf) * t,
                        bf + (graded[2] - bf) * t,
                    ];
                } else {
                    *slot = [rf, gf, bf];
                }
            }
        }
    });
    lut
}

/// Trilinearly samples a baked `33³` display-sRGB [`LookMatchLut33`] at `srgb`.
pub fn sample_look_match_lut_33(lut: &LookMatchLut33, srgb: [f32; 3]) -> [f32; 3] {
    let scale = (LOOK_MATCH_LUT_DIM - 1) as f32;
    let r = srgb[0].clamp(0.0, 1.0) * scale;
    let g = srgb[1].clamp(0.0, 1.0) * scale;
    let b = srgb[2].clamp(0.0, 1.0) * scale;

    let r0 = (r.floor() as usize).min(LOOK_MATCH_LUT_DIM - 1);
    let g0 = (g.floor() as usize).min(LOOK_MATCH_LUT_DIM - 1);
    let b0 = (b.floor() as usize).min(LOOK_MATCH_LUT_DIM - 1);
    let r1 = (r0 + 1).min(LOOK_MATCH_LUT_DIM - 1);
    let g1 = (g0 + 1).min(LOOK_MATCH_LUT_DIM - 1);
    let b1 = (b0 + 1).min(LOOK_MATCH_LUT_DIM - 1);
    let fr = r - r0 as f32;
    let fg = g - g0 as f32;
    let fb = b - b0 as f32;

    let c000 = lut[b0][g0][r0];
    let c100 = lut[b0][g0][r1];
    let c010 = lut[b0][g1][r0];
    let c110 = lut[b0][g1][r1];
    let c001 = lut[b1][g0][r0];
    let c101 = lut[b1][g0][r1];
    let c011 = lut[b1][g1][r0];
    let c111 = lut[b1][g1][r1];

    let mut out = [0.0f32; 3];
    for ch in 0..3 {
        let c00 = c000[ch] + (c100[ch] - c000[ch]) * fr;
        let c10 = c010[ch] + (c110[ch] - c010[ch]) * fr;
        let c01 = c001[ch] + (c101[ch] - c001[ch]) * fr;
        let c11 = c011[ch] + (c111[ch] - c011[ch]) * fr;
        let c0 = c00 + (c10 - c00) * fg;
        let c1 = c01 + (c11 - c01) * fg;
        out[ch] = c0 + (c1 - c0) * fb;
    }
    out
}

/// Converts a [`LookMatch`] 60-coefficient residual directly into a `33³`
/// display-sRGB [`CubeLut`] ready for tetrahedral GPU/CPU `LutStack` evaluation.
pub fn bake_look_match_cube_lut(look: &LookMatch) -> CubeLut {
    let lut33 = bake_look_match_lut_33(look);
    let mut data = Vec::with_capacity(LOOK_MATCH_LUT_DIM * LOOK_MATCH_LUT_DIM * LOOK_MATCH_LUT_DIM);
    for plane in lut33.iter() {
        for row in plane.iter() {
            for px in row.iter() {
                data.push([px[0], px[1], px[2], 1.0]);
            }
        }
    }
    let mut hasher = Sha256::new();
    hasher.update(b"look_match_v3:");
    hasher.update([u8::from(look.is_enabled)]);
    hasher.update(look.strength.to_bits().to_le_bytes());
    for &c in &look.coefficients {
        hasher.update(c.to_bits().to_le_bytes());
    }
    let digest = mirume_core::team::hex_lower(&hasher.finalize());
    CubeLut {
        dimension: LOOK_MATCH_LUT_DIM,
        data,
        domain_min: [0.0, 0.0, 0.0],
        domain_max: [1.0, 1.0, 1.0],
        digest,
        title: "LookMatch Residual 33".to_owned(),
        comments: Vec::new(),
    }
}

// ---- ReferenceLookStore JSON Persistence (ReferenceLookStore.swift) --------------

/// One saved Match a Look reference preset in the user's library.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedReferenceLook {
    pub id: String,
    pub name: String,
    pub take: LookMatchTake,
    pub created_at: f64,
    pub model_version: u32,
}

/// Stateless, `WriteGate`-backed atomic-JSON store for saved Match a Look reference presets.
#[derive(Clone, Debug)]
pub struct ReferenceLookStore {
    pub directory: PathBuf,
    gate: Option<Arc<WriteGate>>,
}

impl ReferenceLookStore {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self { directory: directory.into(), gate: None }
    }

    pub fn with_gate(directory: impl Into<PathBuf>, gate: Arc<WriteGate>) -> Self {
        Self { directory: directory.into(), gate: Some(gate) }
    }

    fn effective_gate(&self) -> Result<Arc<WriteGate>, LookMatchError> {
        if let Some(ref g) = self.gate {
            return Ok(Arc::clone(g));
        }
        fs::create_dir_all(&self.directory)?;
        let g = WriteGate::new();
        g.allow(&self.directory)?;
        Ok(Arc::new(g))
    }

    fn write_gated(&self, path: &Path, bytes: &[u8]) -> Result<(), LookMatchError> {
        let gate = self.effective_gate()?;
        if let Some(parent) = path.parent()
            && !parent.exists()
        {
            let _ = gate.create_allowed_root(parent);
        }
        gate.replace_own(path, bytes)
            .map_err(|e| LookMatchError::Io(std::io::Error::other(e.to_string())))
    }

    fn index_path(&self) -> PathBuf {
        self.directory.join("index.json")
    }

    fn profile_path(&self, id: &str) -> PathBuf {
        self.directory.join(format!("{id}.profile.json"))
    }

    /// Lists all saved reference looks sorted newest-first, then by name.
    pub fn list(&self) -> Vec<SavedReferenceLook> {
        let mut entries = self.read_index();
        entries.sort_by(|a, b| {
            b.created_at
                .total_cmp(&a.created_at)
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.id.cmp(&b.id))
        });
        entries
    }

    /// Saves a new reference look preset + its precomputed profile atomically through [`WriteGate`].
    pub fn save(
        &self,
        name: impl Into<String>,
        take: LookMatchTake,
        profile: &LookMatchReferenceProfile,
        created_at: f64,
    ) -> Result<SavedReferenceLook, LookMatchError> {
        let id = new_swift_uuid();
        let entry = SavedReferenceLook {
            id: id.clone(),
            name: name.into(),
            take,
            created_at,
            model_version: profile.model_version,
        };
        let profile_json = serde_json::to_vec_pretty(profile)?;
        self.write_gated(&self.profile_path(&id), &profile_json)?;

        let mut index = self.read_index();
        index.push(entry.clone());
        self.write_index(&index)?;
        Ok(entry)
    }

    pub fn load_profile(&self, id: &str) -> Option<LookMatchReferenceProfile> {
        if !self.list().iter().any(|e| e.id == id) {
            return None;
        }
        let data = fs::read(self.profile_path(id)).ok()?;
        serde_json::from_slice(&data).ok()
    }

    pub fn rename(&self, id: &str, new_name: impl Into<String>) -> Result<(), LookMatchError> {
        let mut index = self.read_index();
        let entry = index
            .iter_mut()
            .find(|e| e.id == id)
            .ok_or_else(|| LookMatchError::NotFound(id.to_owned()))?;
        entry.name = new_name.into();
        self.write_index(&index)
    }

    pub fn set_take(&self, id: &str, take: LookMatchTake) -> Result<(), LookMatchError> {
        let mut index = self.read_index();
        let entry = index
            .iter_mut()
            .find(|e| e.id == id)
            .ok_or_else(|| LookMatchError::NotFound(id.to_owned()))?;
        entry.take = take;
        self.write_index(&index)
    }

    pub fn delete(&self, id: &str) -> Result<(), LookMatchError> {
        let mut index = self.read_index();
        let pos = index
            .iter()
            .position(|e| e.id == id)
            .ok_or_else(|| LookMatchError::NotFound(id.to_owned()))?;
        index.remove(pos);
        self.write_index(&index)?;
        let _ = self.write_gated(&self.profile_path(id), b"{}");
        Ok(())
    }

    fn read_index(&self) -> Vec<SavedReferenceLook> {
        let Ok(data) = fs::read(self.index_path()) else {
            return Vec::new();
        };
        let Ok(serde_json::Value::Array(arr)) = serde_json::from_slice(&data) else {
            return Vec::new();
        };
        arr.into_iter()
            .filter_map(|v| serde_json::from_value::<SavedReferenceLook>(v).ok())
            .collect()
    }

    fn write_index(&self, entries: &[SavedReferenceLook]) -> Result<(), LookMatchError> {
        let bytes = serde_json::to_vec_pretty(entries)?;
        self.write_gated(&self.index_path(), &bytes)
    }
}
