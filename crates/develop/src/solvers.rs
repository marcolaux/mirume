//! Deterministic CPU solvers: `AutoLight` (4×4 damped Levenberg-Marquardt exposure/HDR solver)
//! and `WhiteBalancePicker` (2×2 Newton-Raphson solver for neutral Kelvin & Tint).

use crate::params::{LUMA, PIVOT, wb_multipliers, wb_multipliers_relative};
use crate::pointwise::{sstep, to_oklab};
use crate::recipe::{EditRecipe, Exposure, HighDynamicRange, WhiteBalance};

// ---- AutoLight (4×4 Levenberg-Marquardt) ----------------------------------------

/// The four tone sliders solved by [`AutoLight`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AutoLightResult {
    pub exposure: f64,
    pub contrast: f64,
    pub highlights: f64,
    pub shadows: f64,
}

impl AutoLightResult {
    pub fn to_groups(self) -> (Exposure, HighDynamicRange) {
        (
            Exposure { exposure: self.exposure, contrast: self.contrast, ..Default::default() },
            HighDynamicRange { highlights: self.highlights, shadows: self.shadows, ..Default::default() },
        )
    }

    pub fn applied(self, recipe: &EditRecipe) -> EditRecipe {
        let mut out = recipe.clone();
        let mut exp = out.exposure.unwrap_or_default();
        exp.exposure = self.exposure;
        exp.contrast = self.contrast;
        out.exposure = Some(exp);
        let mut hdr = out.high_dynamic_range.unwrap_or_default();
        hdr.highlights = self.highlights;
        hdr.shadows = self.shadows;
        out.high_dynamic_range = Some(hdr);
        out
    }
}

/// Target tone distribution for [`solve_auto_light_with_target`].
#[derive(Clone, Debug, PartialEq)]
pub enum AutoLightTarget {
    /// Match evenly spaced OKLab lightness quantiles (e.g., from a camera's embedded preview).
    Tones(Vec<f64>),
    /// Photographic mid-key balance (median OKLab L ~ 0.52, shadow/highlight clipping guards).
    Balanced,
    /// Clipping guards only (`p99.5 <= 0.97`, `p05 >= 0.09`).
    Guards,
}

const AUTO_LIGHT_LONG_EDGE: u32 = 192;
const AUTO_LIGHT_REG: f64 = 0.15;

/// Deterministic 4×4 damped Levenberg-Marquardt solver optimizing `(exposure, contrast, highlights, shadows)`
/// against photographic log-luminance / OKLab lightness percentiles and clipping penalties.
pub fn solve_auto_light(linear_rgba: &[[f32; 4]], width: u32, height: u32) -> (Exposure, HighDynamicRange) {
    solve_auto_light_with_target(linear_rgba, width, height, &AutoLightTarget::Balanced).to_groups()
}

/// Runs the 4×4 damped Levenberg-Marquardt solver against an explicit [`AutoLightTarget`].
pub fn solve_auto_light_with_target(
    linear_rgba: &[[f32; 4]],
    width: u32,
    height: u32,
    target: &AutoLightTarget,
) -> AutoLightResult {
    if linear_rgba.is_empty() || width == 0 || height == 0 {
        return AutoLightResult::default();
    }
    let proxy = downsample_proxy_rgb(linear_rgba, width, height, AUTO_LIGHT_LONG_EDGE);
    if proxy.is_empty() {
        return AutoLightResult::default();
    }

    let eval_residuals = |u: &[f64; 4]| -> Vec<f64> {
        let res = params_from_u(u);
        let lightness = evaluate_tone_oklab_l(&proxy, res);
        let mut r = compute_features(&lightness, target);
        for &ui in u {
            r.push(ui * AUTO_LIGHT_REG);
        }
        r
    };

    let u = levenberg_marquardt_4(12, 0.04, eval_residuals);
    params_from_u(&u)
}

/// Computes `count` evenly spaced quantiles of OKLab lightness from a linear RGBA buffer
/// (useful for constructing [`AutoLightTarget::Tones`] from a reference/preview image).
pub fn measure_oklab_quantiles(linear_rgba: &[[f32; 4]], width: u32, height: u32, count: usize) -> Vec<f64> {
    let proxy = downsample_proxy_rgb(linear_rgba, width, height, AUTO_LIGHT_LONG_EDGE);
    let mut vals: Vec<f32> = proxy.iter().map(|&c| ok_lightness_clamped(c)).collect();
    quantiles(&mut vals, count.max(1))
}

fn params_from_u(u: &[f64; 4]) -> AutoLightResult {
    AutoLightResult {
        exposure: ((u[0] * 1.5).clamp(-4.0, 4.0) * 100.0).round() / 100.0,
        contrast: (u[1] * 50.0).clamp(-100.0, 100.0).round(),
        highlights: (u[2] * 60.0).clamp(-100.0, 100.0).round(),
        shadows: (u[3] * 60.0).clamp(-100.0, 100.0).round(),
    }
}

fn downsample_proxy_rgb(src: &[[f32; 4]], width: u32, height: u32, max_edge: u32) -> Vec<[f32; 3]> {
    let step = width.max(height).div_ceil(max_edge).max(1) as usize;
    let pw = (width as usize / step).max(1);
    let ph = (height as usize / step).max(1);
    let mut out = Vec::with_capacity(pw * ph);
    for py in 0..ph {
        let sy = (py * step).min(height as usize - 1);
        for px in 0..pw {
            let sx = (px * step).min(width as usize - 1);
            let p = src[sy * width as usize + sx];
            out.push([p[0].max(0.0), p[1].max(0.0), p[2].max(0.0)]);
        }
    }
    out
}

#[inline]
fn ok_lightness_clamped(rgb: [f32; 3]) -> f32 {
    let c = [rgb[0].clamp(0.0, 1.0), rgb[1].clamp(0.0, 1.0), rgb[2].clamp(0.0, 1.0)];
    to_oklab(c)[0].clamp(0.0, 1.0)
}

fn evaluate_tone_oklab_l(proxy: &[[f32; 3]], p: AutoLightResult) -> Vec<f32> {
    let ev = p.exposure as f32;
    let con = (1.0 + p.contrast / 100.0 * 0.75).clamp(0.25, 2.0) as f32;
    let hl = (p.highlights / 100.0).clamp(-1.0, 1.0) as f32;
    let sh = (p.shadows / 100.0).clamp(-1.0, 1.0) as f32;

    let mut out = Vec::with_capacity(proxy.len());
    for &rgb in proxy {
        let y = (rgb[0] * LUMA[0] + rgb[1] * LUMA[1] + rgb[2] * LUMA[2]).max(1e-6);
        let i = y.log2();
        let rel = i - PIVOT;
        // The engine's zones (`develop_pixel`), on the picture as exposed.
        let lb = rel + ev;
        let w_sh = 1.0 - sstep(-4.25, -0.25, lb);
        let w_hl = sstep(0.25, 3.75, lb);
        let tone_delta = sh * 2.5 * w_sh - hl * 2.0 * w_hl;
        // Exposure, then contrast with its ends held, as the engine applies them.
        let exposed = i + tone_delta + ev;
        let o = exposed + crate::cpu::contrast_delta(exposed - PIVOT, con - 1.0);
        let g = (o - i).exp2();
        let c = [rgb[0] * g, rgb[1] * g, rgb[2] * g];
        out.push(ok_lightness_clamped(c));
    }
    out
}

fn quantiles(values: &mut [f32], count: usize) -> Vec<f64> {
    if values.is_empty() {
        return vec![0.0; count];
    }
    values.sort_by(f32::total_cmp);
    let n = values.len();
    (0..count)
        .map(|i| {
            let q = (i as f64 + 0.5) / count as f64;
            let idx = ((q * n as f64) as usize).min(n - 1);
            f64::from(values[idx])
        })
        .collect()
}

fn compute_features(lightness: &[f32], target: &AutoLightTarget) -> Vec<f64> {
    let mut sorted = lightness.to_vec();
    sorted.sort_by(f32::total_cmp);
    let n = sorted.len();
    let pct = |f: f64| -> f64 {
        let idx = ((f * n as f64) as usize).min(n - 1);
        f64::from(sorted[idx])
    };

    match target {
        AutoLightTarget::Tones(wanted) => {
            let have = quantiles(&mut sorted, wanted.len().max(1));
            have.iter().zip(wanted).map(|(h, w)| (h - w) * 2.0).collect()
        }
        AutoLightTarget::Guards => {
            vec![(pct(0.995) - 0.97).max(0.0) * 4.0, (0.09 - pct(0.05)).max(0.0) * 4.0]
        }
        AutoLightTarget::Balanced => {
            // Target photographic mid-key distribution:
            // median OKLab L ~ 0.52 (≈ 18% mid-grey), shadow floor >= 0.14,
            // highlight ceiling <= 0.95, healthy tonal spread p85 - p15 ~ 0.42.
            let p05 = pct(0.05);
            let p15 = pct(0.15);
            let p50 = pct(0.50);
            let p85 = pct(0.85);
            let p995 = pct(0.995);
            let clip_hi = (p995 - 0.95).max(0.0) * 5.0;
            let clip_lo = (0.12 - p05).max(0.0) * 4.0;
            let key_err = (p50 - 0.52) * 3.0;
            let hi_err = (p85 - 0.78) * 1.2;
            let lo_err = (p15 - 0.28) * 1.2;
            vec![key_err, hi_err, lo_err, clip_hi, clip_lo]
        }
    }
}

fn levenberg_marquardt_4(iterations: usize, h: f64, residuals: impl Fn(&[f64; 4]) -> Vec<f64>) -> [f64; 4] {
    let mut u = [0.0f64; 4];
    let mut r = residuals(&u);
    let mut cost: f64 = r.iter().map(|x| x * x).sum();
    let mut lambda = 1e-2_f64;

    for _ in 0..iterations {
        let m = r.len();
        let mut jac = [[0.0f64; 4]; 32];
        let cols = m.min(32);
        for j in 0..4 {
            let mut probe = u;
            probe[j] += h;
            let rj = residuals(&probe);
            for i in 0..cols {
                jac[i][j] = (rj[i] - r[i]) / h;
            }
        }

        let mut a = [[0.0f64; 4]; 4];
        let mut g = [0.0f64; 4];
        for i in 0..4 {
            for j in i..4 {
                let mut s = 0.0;
                for row in jac.iter().take(cols) {
                    s += row[i] * row[j];
                }
                a[i][j] = s;
                a[j][i] = s;
            }
            let mut gs = 0.0;
            for (k, row) in jac.iter().take(cols).enumerate() {
                gs += row[i] * r[k];
            }
            g[i] = gs;
        }

        let mut improved = false;
        for _ in 0..6 {
            let mut mat = a;
            for i in 0..4 {
                mat[i][i] += lambda * (a[i][i] + 1e-6);
            }
            let rhs = [-g[0], -g[1], -g[2], -g[3]];
            let Some(delta) = solve_linear_4(mat, rhs) else {
                lambda *= 4.0;
                continue;
            };
            let mut next = [0.0f64; 4];
            for i in 0..4 {
                next[i] = (u[i] + delta[i]).clamp(-3.0, 3.0);
            }
            let rn = residuals(&next);
            let cn: f64 = rn.iter().map(|x| x * x).sum();
            if cn < cost {
                let gain = (cost - cn) / cost.max(1e-12);
                u = next;
                r = rn;
                cost = cn;
                lambda = (lambda / 3.0).max(1e-6);
                improved = true;
                if gain < 1e-3 {
                    return u;
                }
                break;
            }
            lambda *= 4.0;
        }
        if !improved {
            break;
        }
    }
    u
}

fn solve_linear_4(mut m: [[f64; 4]; 4], mut x: [f64; 4]) -> Option<[f64; 4]> {
    for col in 0..4 {
        let mut pivot = col;
        let mut best = m[col][col].abs();
        for (row, r_vals) in m.iter().enumerate().skip(col + 1) {
            if r_vals[col].abs() > best {
                best = r_vals[col].abs();
                pivot = row;
            }
        }
        if best <= 1e-14 {
            return None;
        }
        m.swap(col, pivot);
        x.swap(col, pivot);
        for row in (col + 1)..4 {
            let f = m[row][col] / m[col][col];
            if f == 0.0 {
                continue;
            }
            for k in col..4 {
                m[row][k] -= f * m[col][k];
            }
            x[row] -= f * x[col];
        }
    }
    for row in (0..4).rev() {
        let mut s = x[row];
        for k in (row + 1)..4 {
            s -= m[row][k] * x[k];
        }
        x[row] = s / m[row][row];
    }
    Some(x)
}

// ---- WhiteBalancePicker (2×2 Newton-Raphson in Mired/Tint) ----------------------

/// 2×2 damped Newton-Raphson white-balance eyedropper solver.
/// Finds `(temperature: 2000..=50000, tint: -150..=150)` such that
/// `wb_multipliers(Some(temp), Some(tint)) * linear_rgb_patch` is neutral achromatic (`R ≈ G ≈ B`).
pub fn pick_white_balance(linear_rgb_patch: [f32; 3], current_wb: Option<WhiteBalance>) -> WhiteBalance {
    pick_white_balance_checked(linear_rgb_patch, current_wb).unwrap_or_else(|| {
        current_wb.unwrap_or(WhiteBalance {
            temperature: Some(WhiteBalance::NEUTRAL_TEMP),
            tint: Some(0.0),
        })
    })
}

/// Checked variant returning `None` when `linear_rgb_patch` is black or degenerate (`<= 1e-5`).
pub fn pick_white_balance_checked(
    linear_rgb_patch: [f32; 3],
    current_wb: Option<WhiteBalance>,
) -> Option<WhiteBalance> {
    let pr = f64::from(linear_rgb_patch[0]);
    let pg = f64::from(linear_rgb_patch[1]);
    let pb = f64::from(linear_rgb_patch[2]);
    if pr <= 1e-5 || pg <= 1e-5 || pb <= 1e-5 || !pr.is_finite() || !pg.is_finite() || !pb.is_finite() {
        return None;
    }

    let min_mired = 1_000_000.0 / WhiteBalance::TEMP_MAX;
    let max_mired = 1_000_000.0 / WhiteBalance::TEMP_MIN;

    let mut temp = current_wb
        .and_then(|w| w.temperature)
        .unwrap_or(WhiteBalance::NEUTRAL_TEMP)
        .clamp(WhiteBalance::TEMP_MIN, WhiteBalance::TEMP_MAX);
    let mut tint = current_wb
        .and_then(|w| w.tint)
        .unwrap_or(0.0)
        .clamp(WhiteBalance::TINT_MIN, WhiteBalance::TINT_MAX);

    let err = |t_k: f64, tn: f64| -> (f64, f64) {
        let wb = wb_multipliers(Some(t_k), Some(tn));
        let r = pr * f64::from(wb[0]);
        let g = pg * f64::from(wb[1]);
        let b = pb * f64::from(wb[2]);
        ((r / g).ln(), (b / g).ln())
    };

    for _ in 0..16 {
        let (ex, ey) = err(temp, tint);
        if ex.abs() < 1e-5 && ey.abs() < 1e-5 {
            break;
        }
        let mired = 1_000_000.0 / temp;
        let dm = if mired + 4.0 <= max_mired { 4.0 } else { -4.0 };
        let dt = if tint + 2.0 <= WhiteBalance::TINT_MAX { 2.0 } else { -2.0 };
        let (emx, emy) = err(1_000_000.0 / (mired + dm), tint);
        let (etx, ety) = err(temp, tint + dt);

        let j11 = (emx - ex) / dm;
        let j21 = (emy - ey) / dm;
        let j12 = (etx - ex) / dt;
        let j22 = (ety - ey) / dt;
        let det = j11 * j22 - j12 * j21;
        if det.abs() < 1e-12 {
            break;
        }

        let step_m = (-(j22 * ex - j12 * ey) / det).clamp(-120.0, 120.0);
        let step_t = (-(-j21 * ex + j11 * ey) / det).clamp(-60.0, 60.0);

        let next_mired = (mired + step_m).clamp(min_mired, max_mired);
        temp = (1_000_000.0 / next_mired).clamp(WhiteBalance::TEMP_MIN, WhiteBalance::TEMP_MAX);
        tint = (tint + step_t).clamp(WhiteBalance::TINT_MIN, WhiteBalance::TINT_MAX);
    }

    Some(WhiteBalance {
        temperature: Some(temp.round()),
        tint: Some((tint * 10.0).round() / 10.0),
    })
}

/// Abstracts over linear pixel buffers passed to [`estimate_auto_wb_relative`] and
/// session-level relative eyedropper helpers, accepting RGBA pixel slices (`&[[f32; 4]]`),
/// RGB pixel slices (`&[[f32; 3]]`), flat interleaved float slices (`&[f32]`, 3-channel RGB
/// or 4-channel RGBA), and owned `Vec` / fixed-size array references.
pub trait LinearPixelSlice {
    fn pixel_rgb(&self, index: usize, total_pixels: usize) -> Option<[f32; 3]>;
}

impl LinearPixelSlice for [[f32; 4]] {
    #[inline]
    fn pixel_rgb(&self, index: usize, _total_pixels: usize) -> Option<[f32; 3]> {
        let p = *self.get(index)?;
        Some([p[0], p[1], p[2]])
    }
}

impl LinearPixelSlice for Vec<[f32; 4]> {
    #[inline]
    fn pixel_rgb(&self, index: usize, total_pixels: usize) -> Option<[f32; 3]> {
        self.as_slice().pixel_rgb(index, total_pixels)
    }
}

impl<const N: usize> LinearPixelSlice for [[f32; 4]; N] {
    #[inline]
    fn pixel_rgb(&self, index: usize, total_pixels: usize) -> Option<[f32; 3]> {
        self.as_slice().pixel_rgb(index, total_pixels)
    }
}

impl LinearPixelSlice for [[f32; 3]] {
    #[inline]
    fn pixel_rgb(&self, index: usize, _total_pixels: usize) -> Option<[f32; 3]> {
        self.get(index).copied()
    }
}

impl LinearPixelSlice for Vec<[f32; 3]> {
    #[inline]
    fn pixel_rgb(&self, index: usize, total_pixels: usize) -> Option<[f32; 3]> {
        self.as_slice().pixel_rgb(index, total_pixels)
    }
}

impl<const N: usize> LinearPixelSlice for [[f32; 3]; N] {
    #[inline]
    fn pixel_rgb(&self, index: usize, total_pixels: usize) -> Option<[f32; 3]> {
        self.as_slice().pixel_rgb(index, total_pixels)
    }
}

impl LinearPixelSlice for [f32] {
    #[inline]
    fn pixel_rgb(&self, index: usize, total_pixels: usize) -> Option<[f32; 3]> {
        if total_pixels == 0 {
            return None;
        }
        let stride = if self.len() >= total_pixels.saturating_mul(4) {
            4
        } else if self.len() >= total_pixels.saturating_mul(3) {
            3
        } else {
            return None;
        };
        let base = index.checked_mul(stride)?;
        Some([*self.get(base)?, *self.get(base + 1)?, *self.get(base + 2)?])
    }
}

impl LinearPixelSlice for Vec<f32> {
    #[inline]
    fn pixel_rgb(&self, index: usize, total_pixels: usize) -> Option<[f32; 3]> {
        self.as_slice().pixel_rgb(index, total_pixels)
    }
}

impl<const N: usize> LinearPixelSlice for [f32; N] {
    #[inline]
    fn pixel_rgb(&self, index: usize, total_pixels: usize) -> Option<[f32; 3]> {
        self.as_slice().pixel_rgb(index, total_pixels)
    }
}

fn fallback_relative_wb(current: Option<WhiteBalance>, as_shot_wb: Option<(f64, f64)>) -> WhiteBalance {
    let (ref_temp, ref_tint) = match as_shot_wb {
        Some((sk, st)) => (
            sk.clamp(WhiteBalance::TEMP_MIN, WhiteBalance::TEMP_MAX),
            st.clamp(WhiteBalance::TINT_MIN, WhiteBalance::TINT_MAX),
        ),
        None => (WhiteBalance::NEUTRAL_TEMP, 0.0),
    };
    WhiteBalance {
        temperature: Some(current.and_then(|w| w.temperature).unwrap_or(ref_temp)),
        tint: Some(current.and_then(|w| w.tint).unwrap_or(ref_tint)),
    }
}

/// As-shot-relative 2×2 damped Newton-Raphson white-balance eyedropper solver.
/// Finds `(temperature: 2000..=50000, tint: -150..=150)` such that
/// `wb_multipliers_relative(Some(temp), Some(tint), as_shot_wb) * sampled_linear_rgb`
/// is neutral achromatic (`R ≈ G ≈ B`).
///
/// When `sampled_linear_rgb` is already neutral `[v, v, v]` on a camera-WB'd RAW preview
/// (`as_shot_wb = Some((shot_k, shot_tint))`), returns `~(shot_k, shot_tint)` so
/// `wb_multipliers_relative` evaluates to `[1.0, 1.0, 1.0]` with zero orange/blue jump.
pub fn pick_white_balance_relative(
    sampled_linear_rgb: [f32; 3],
    current: Option<WhiteBalance>,
    as_shot_wb: Option<(f64, f64)>,
) -> WhiteBalance {
    pick_white_balance_checked_relative(sampled_linear_rgb, current, as_shot_wb)
        .unwrap_or_else(|| fallback_relative_wb(current, as_shot_wb))
}

/// Checked variant of [`pick_white_balance_relative`], returning `None` when
/// `sampled_linear_rgb` is black or degenerate (`<= 1e-5`).
pub fn pick_white_balance_checked_relative(
    sampled_linear_rgb: [f32; 3],
    current: Option<WhiteBalance>,
    as_shot_wb: Option<(f64, f64)>,
) -> Option<WhiteBalance> {
    let pr = f64::from(sampled_linear_rgb[0]);
    let pg = f64::from(sampled_linear_rgb[1]);
    let pb = f64::from(sampled_linear_rgb[2]);
    if pr <= 1e-5 || pg <= 1e-5 || pb <= 1e-5 || !pr.is_finite() || !pg.is_finite() || !pb.is_finite() {
        return None;
    }

    let (ref_temp, ref_tint) = match as_shot_wb {
        Some((sk, st)) => (
            sk.clamp(WhiteBalance::TEMP_MIN, WhiteBalance::TEMP_MAX),
            st.clamp(WhiteBalance::TINT_MIN, WhiteBalance::TINT_MAX),
        ),
        None => (WhiteBalance::NEUTRAL_TEMP, 0.0),
    };

    let min_mired = 1_000_000.0 / WhiteBalance::TEMP_MAX;
    let max_mired = 1_000_000.0 / WhiteBalance::TEMP_MIN;

    let mut temp = current
        .and_then(|w| w.temperature)
        .unwrap_or(ref_temp)
        .clamp(WhiteBalance::TEMP_MIN, WhiteBalance::TEMP_MAX);
    let mut tint = current
        .and_then(|w| w.tint)
        .unwrap_or(ref_tint)
        .clamp(WhiteBalance::TINT_MIN, WhiteBalance::TINT_MAX);

    let err = |t_k: f64, tn: f64| -> (f64, f64) {
        let wb = wb_multipliers_relative(Some(t_k), Some(tn), as_shot_wb);
        let r = pr * f64::from(wb[0]);
        let g = pg * f64::from(wb[1]);
        let b = pb * f64::from(wb[2]);
        ((r / g).ln(), (b / g).ln())
    };

    for _ in 0..16 {
        let (ex, ey) = err(temp, tint);
        if ex.abs() < 1e-5 && ey.abs() < 1e-5 {
            break;
        }
        let mired = 1_000_000.0 / temp;
        let dm = if mired + 4.0 <= max_mired { 4.0 } else { -4.0 };
        let dt = if tint + 2.0 <= WhiteBalance::TINT_MAX { 2.0 } else { -2.0 };
        let (emx, emy) = err(1_000_000.0 / (mired + dm), tint);
        let (etx, ety) = err(temp, tint + dt);

        let j11 = (emx - ex) / dm;
        let j21 = (emy - ey) / dm;
        let j12 = (etx - ex) / dt;
        let j22 = (ety - ey) / dt;
        let det = j11 * j22 - j12 * j21;
        if det.abs() < 1e-12 {
            break;
        }

        let step_m = (-(j22 * ex - j12 * ey) / det).clamp(-120.0, 120.0);
        let step_t = (-(-j21 * ex + j11 * ey) / det).clamp(-60.0, 60.0);

        let next_mired = (mired + step_m).clamp(min_mired, max_mired);
        temp = (1_000_000.0 / next_mired).clamp(WhiteBalance::TEMP_MIN, WhiteBalance::TEMP_MAX);
        tint = (tint + step_t).clamp(WhiteBalance::TINT_MIN, WhiteBalance::TINT_MAX);
    }

    Some(WhiteBalance {
        temperature: Some(temp.round()),
        tint: Some((tint * 10.0).round() / 10.0),
    })
}

/// Computes an as-shot-relative automatic white balance estimate from a linear RGB/RGBA
/// frame (`&[f32]`, `&[[f32; 4]]`, `&[[f32; 3]]`, etc.) using saturation-weighted neutral
/// highlight/midtone Gray-World averaging fed into [`pick_white_balance_relative`].
pub fn estimate_auto_wb_relative<P: LinearPixelSlice + ?Sized>(
    linear_rgb: &P,
    width: u32,
    height: u32,
    current: Option<WhiteBalance>,
    as_shot_wb: Option<(f64, f64)>,
) -> WhiteBalance {
    let total_pixels = (width as usize).saturating_mul(height as usize);
    if width == 0 || height == 0 || linear_rgb.pixel_rgb(0, total_pixels).is_none() {
        return fallback_relative_wb(current, as_shot_wb);
    }
    let step = width.max(height).div_ceil(128).max(1) as usize;
    let mut sum = [0.0f64; 3];
    let mut weight_sum = 0.0f64;
    for y in (0..height as usize).step_by(step) {
        for x in (0..width as usize).step_by(step) {
            let Some(p) = linear_rgb.pixel_rgb(y * width as usize + x, total_pixels) else {
                continue;
            };
            let r = f64::from(p[0].max(0.0));
            let g = f64::from(p[1].max(0.0));
            let b = f64::from(p[2].max(0.0));
            let max_c = r.max(g).max(b);
            let min_c = r.min(g).min(b);
            if max_c < 0.02 || max_c > 0.96 {
                continue;
            }
            let sat = (max_c - min_c) / max_c.max(1e-6);
            let w = (1.0 - sat * 0.85).max(0.05);
            sum[0] += r * w;
            sum[1] += g * w;
            sum[2] += b * w;
            weight_sum += w;
        }
    }
    if weight_sum <= 1e-6 {
        return fallback_relative_wb(current, as_shot_wb);
    }
    let avg = [
        (sum[0] / weight_sum) as f32,
        (sum[1] / weight_sum) as f32,
        (sum[2] / weight_sum) as f32,
    ];
    pick_white_balance_relative(avg, current, as_shot_wb)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pick_white_balance_relative_recovers_as_shot_neutral_without_cast() {
        let as_shot = Some((3200.0, 12.0));

        // 1. Neutral pixel on a 3200 K / +12 camera-WB'd RAW preview recovers ~(3200 K, +12.0),
        //    both from `current = None` and from a far initial `current = (6500 K, 0.0)`.
        for current in [
            None,
            Some(WhiteBalance { temperature: Some(6500.0), tint: Some(0.0) }),
        ] {
            let solved = pick_white_balance_relative([0.2, 0.2, 0.2], current, as_shot);
            let t = solved.temperature.expect("temperature");
            let tn = solved.tint.expect("tint");
            assert!((t - 3200.0).abs() <= 15.0, "expected ~3200 K, got {t}");
            assert!((tn - 12.0).abs() <= 1.0, "expected ~12.0 tint, got {tn}");
            let mult = wb_multipliers_relative(solved.temperature, solved.tint, as_shot);
            for (ch, m) in mult.into_iter().enumerate() {
                assert!((m - 1.0).abs() < 5e-3, "channel {ch} multiplier drifted from 1.0: {mult:?}");
            }
        }

        // 2. Non-neutral cast pixel relative to `as_shot` solves for the exact neutralising adaptation.
        let target_mult = wb_multipliers_relative(Some(4200.0), Some(-15.0), as_shot);
        let cast_patch = [0.22 / target_mult[0], 0.22 / target_mult[1], 0.22 / target_mult[2]];
        let solved_cast = pick_white_balance_relative(cast_patch, None, as_shot);
        assert!((solved_cast.temperature.unwrap() - 4200.0).abs() <= 15.0);
        assert!((solved_cast.tint.unwrap() - (-15.0)).abs() <= 1.0);
        let applied = wb_multipliers_relative(solved_cast.temperature, solved_cast.tint, as_shot);
        let neutral = [
            cast_patch[0] * applied[0],
            cast_patch[1] * applied[1],
            cast_patch[2] * applied[2],
        ];
        assert!((neutral[0] - neutral[1]).abs() < 2e-3 && (neutral[2] - neutral[1]).abs() < 2e-3);

        // 3. `estimate_auto_wb_relative` accepts both `&[f32]` and `&[[f32; 4]]` and preserves `as_shot`.
        let flat_rgb = vec![0.25f32; 4 * 4 * 3];
        let auto_flat = estimate_auto_wb_relative(flat_rgb.as_slice(), 4, 4, None, as_shot);
        assert!((auto_flat.temperature.unwrap() - 3200.0).abs() <= 15.0);
        assert!((auto_flat.tint.unwrap() - 12.0).abs() <= 1.0);

        let rgba_px = vec![[0.25f32, 0.25, 0.25, 1.0]; 4 * 4];
        let auto_rgba = estimate_auto_wb_relative(&rgba_px, 4, 4, None, as_shot);
        assert_eq!(auto_flat, auto_rgba);
    }
}
