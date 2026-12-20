//! Sharpening, Structure, Moiré, Purple Fringe, Clarity, and shared CPU
//! Gaussian/box/erosion/à-trous filter helpers.

use mirume_gpu::wgpu;

use crate::params::LUMA;
use crate::pointwise::{decode_display_scalar, encode_display_scalar, from_oklab, ok_hue, sstep, to_oklab};
use crate::recipe::{Clarity, ClarityMethod, Moire, PurpleFringe, Sharpening};

use super::gpu_pass::{SpatialGpuPass, make_storage_tex, view};
use super::{SpatialUniforms, dot3, downsample_rgba_cpu, mirror_idx, proxy_dims, sample_bilin_rgba};

// ---- Shared CPU Blur, Morphology & À-Trous Helpers ------------------------------

pub(super) fn gaussian_blur_aniso_cpu(
    src: &[[f32; 4]],
    w: u32,
    h: u32,
    sigma_x: f32,
    sigma_y: f32,
    mirror: bool,
) -> Vec<[f32; 4]> {
    let sx_sig = sigma_x.max(0.1);
    let sy_sig = sigma_y.max(0.1);
    let rx = (sx_sig * 3.0).ceil().clamp(1.0, 64.0) as i32;
    let ry = (sy_sig * 3.0).ceil().clamp(1.0, 64.0) as i32;
    let inv_2sx2 = 0.5 / (sx_sig * sx_sig);
    let inv_2sy2 = 0.5 / (sy_sig * sy_sig);
    let wi = w as i32;
    let hi = h as i32;

    let mut wx = Vec::with_capacity((2 * rx + 1) as usize);
    for k in -rx..=rx {
        wx.push((-((k * k) as f32) * inv_2sx2).exp());
    }
    let mut wy = Vec::with_capacity((2 * ry + 1) as usize);
    for k in -ry..=ry {
        wy.push((-((k * k) as f32) * inv_2sy2).exp());
    }

    let mut tmp = vec![[0.0f32; 4]; w as usize * h as usize];
    for y in 0..hi {
        let row = y as usize * w as usize;
        for x in 0..wi {
            let mut acc = [0.0f32; 4];
            let mut wsum = 0.0f32;
            for (idx, &wt) in wx.iter().enumerate() {
                let k = idx as i32 - rx;
                let sx = if mirror { mirror_idx(x + k, wi) } else { (x + k).clamp(0, wi - 1) } as usize;
                let p = src[row + sx];
                acc[0] += p[0] * wt;
                acc[1] += p[1] * wt;
                acc[2] += p[2] * wt;
                acc[3] += p[3] * wt;
                wsum += wt;
            }
            let inv = 1.0 / wsum.max(1e-6);
            tmp[row + x as usize] = [acc[0] * inv, acc[1] * inv, acc[2] * inv, acc[3] * inv];
        }
    }

    let mut out = vec![[0.0f32; 4]; w as usize * h as usize];
    for y in 0..hi {
        for x in 0..wi {
            let mut acc = [0.0f32; 4];
            let mut wsum = 0.0f32;
            for (idx, &wt) in wy.iter().enumerate() {
                let k = idx as i32 - ry;
                let sy = if mirror { mirror_idx(y + k, hi) } else { (y + k).clamp(0, hi - 1) } as usize;
                let p = tmp[sy * w as usize + x as usize];
                acc[0] += p[0] * wt;
                acc[1] += p[1] * wt;
                acc[2] += p[2] * wt;
                acc[3] += p[3] * wt;
                wsum += wt;
            }
            let inv = 1.0 / wsum.max(1e-6);
            out[y as usize * w as usize + x as usize] = [acc[0] * inv, acc[1] * inv, acc[2] * inv, acc[3] * inv];
        }
    }
    out
}

pub(super) fn gaussian_blur_cpu(src: &[[f32; 4]], w: u32, h: u32, sigma: f32, mirror: bool) -> Vec<[f32; 4]> {
    if sigma <= 20.0 || w.min(h) < 32 {
        return gaussian_blur_aniso_cpu(src, w, h, sigma, sigma, mirror);
    }
    let (blurred, bw, bh) = gaussian_blur_pyramid_cpu(src, w, h, sigma, mirror);
    if bw == w && bh == h {
        blurred
    } else {
        downsample_rgba_cpu(&blurred, bw, bh, w, h)
    }
}

/// Exact full-`3σ` Gaussian blur for arbitrary `sigma` (including `ADAPTIVE_WIDE` ~140 px):
/// iteratively halves `(w, h)` while `sigma_scaled > 20.0` so the 64-tap separable kernel
/// never truncates the Gaussian tail. Returns `(buffer, bw, bh)` ready for bilinear sampling.
pub(super) fn gaussian_blur_pyramid_cpu(
    src: &[[f32; 4]],
    w: u32,
    h: u32,
    sigma: f32,
    mirror: bool,
) -> (Vec<[f32; 4]>, u32, u32) {
    if sigma <= 20.0 || w.min(h) < 32 {
        return (gaussian_blur_aniso_cpu(src, w, h, sigma, sigma, mirror), w, h);
    }
    let mut cur = src.to_vec();
    let mut cw = w;
    let mut ch = h;
    while sigma * (cw.max(ch) as f32 / w.max(h).max(1) as f32) > 20.0 && cw.min(ch) >= 32 {
        let nw = cw.div_ceil(2).max(1);
        let nh = ch.div_ceil(2).max(1);
        cur = downsample_rgba_cpu(&cur, cw, ch, nw, nh);
        cw = nw;
        ch = nh;
    }
    let sx = sigma * (cw as f32 / w.max(1) as f32);
    let sy = sigma * (ch as f32 / h.max(1) as f32);
    let blurred = gaussian_blur_aniso_cpu(&cur, cw, ch, sx, sy, mirror);
    (blurred, cw, ch)
}

pub(super) fn box_blur_cpu(src: &[[f32; 4]], w: u32, h: u32, radius: i32) -> Vec<[f32; 4]> {
    let r = radius.clamp(1, 64);
    let wi = w as i32;
    let hi = h as i32;
    let mut tmp = vec![[0.0f32; 4]; w as usize * h as usize];
    for y in 0..hi {
        let row = y as usize * w as usize;
        for x in 0..wi {
            let lo = (x - r).max(0);
            let hi_x = (x + r).min(wi - 1);
            let mut acc = [0.0f32; 4];
            for q in lo..=hi_x {
                let p = src[row + q as usize];
                for c in 0..4 {
                    acc[c] += p[c];
                }
            }
            let inv = 1.0 / (hi_x - lo + 1) as f32;
            tmp[row + x as usize] = [acc[0] * inv, acc[1] * inv, acc[2] * inv, acc[3] * inv];
        }
    }
    let mut out = vec![[0.0f32; 4]; w as usize * h as usize];
    for y in 0..hi {
        let lo = (y - r).max(0);
        let hi_y = (y + r).min(hi - 1);
        let inv = 1.0 / (hi_y - lo + 1) as f32;
        for x in 0..wi {
            let mut acc = [0.0f32; 4];
            for q in lo..=hi_y {
                let p = tmp[q as usize * w as usize + x as usize];
                for c in 0..4 {
                    acc[c] += p[c];
                }
            }
            out[y as usize * w as usize + x as usize] = [acc[0] * inv, acc[1] * inv, acc[2] * inv, acc[3] * inv];
        }
    }
    out
}

/// The smallest (`grow = false`) or largest (`grow = true`) first channel within `radius`, across then down.
pub(super) fn erode_x_cpu(src: &[[f32; 4]], w: u32, h: u32, radius: i32, grow: bool) -> Vec<[f32; 4]> {
    let pick = |a: f32, b: f32| if grow { a.max(b) } else { a.min(b) };
    let r = radius.clamp(1, 32);
    let wi = w as i32;
    let hi = h as i32;
    let mut tmp = vec![[0.0f32; 4]; w as usize * h as usize];
    for y in 0..hi {
        let row = y as usize * w as usize;
        for x in 0..wi {
            let center = src[row + x as usize];
            let mut m = center[0];
            for k in -r..=r {
                let sx = (x + k).clamp(0, wi - 1) as usize;
                m = pick(m, src[row + sx][0]);
            }
            tmp[row + x as usize] = [m, center[1], center[2], center[3]];
        }
    }
    let mut out = vec![[0.0f32; 4]; w as usize * h as usize];
    for y in 0..hi {
        for x in 0..wi {
            let center = tmp[y as usize * w as usize + x as usize];
            let mut m = center[0];
            for k in -r..=r {
                let sy = (y + k).clamp(0, hi - 1) as usize;
                m = pick(m, tmp[sy * w as usize + x as usize][0]);
            }
            out[y as usize * w as usize + x as usize] = [m, center[1], center[2], center[3]];
        }
    }
    out
}

#[inline]
fn edge_aware_eval(y: f32, a: f32, b: f32, d: f32, e: f32, t0: f32, t1: f32) -> f32 {
    let outer = 0.0625 * (1.0 - sstep(t0, t1, (a - y).abs().max((e - y).abs())));
    let inner = 0.25 * (1.0 - sstep(t0, t1, (b - y).abs().max((d - y).abs())));
    (0.375 * y + outer * (a + e) + inner * (b + d)) / (0.375 + 2.0 * (outer + inner))
}

pub(super) fn edge_aware_step_cpu(src: &[[f32; 4]], w: u32, h: u32, step: i32, t0: f32, t1: f32) -> Vec<[f32; 4]> {
    let wi = w as i32;
    let hi = h as i32;
    let mut tmp = vec![[0.0f32; 4]; w as usize * h as usize];
    for y in 0..hi {
        let row = y as usize * w as usize;
        for x in 0..wi {
            let c = src[row + x as usize][0];
            let a = src[row + (x - 2 * step).clamp(0, wi - 1) as usize][0];
            let b = src[row + (x - step).clamp(0, wi - 1) as usize][0];
            let d = src[row + (x + step).clamp(0, wi - 1) as usize][0];
            let e = src[row + (x + 2 * step).clamp(0, wi - 1) as usize][0];
            let v = edge_aware_eval(c, a, b, d, e, t0, t1);
            tmp[row + x as usize] = [v, v, v, 1.0];
        }
    }
    let mut out = vec![[0.0f32; 4]; w as usize * h as usize];
    for y in 0..hi {
        for x in 0..wi {
            let c = tmp[y as usize * w as usize + x as usize][0];
            let a = tmp[(y - 2 * step).clamp(0, hi - 1) as usize * w as usize + x as usize][0];
            let b = tmp[(y - step).clamp(0, hi - 1) as usize * w as usize + x as usize][0];
            let d = tmp[(y + step).clamp(0, hi - 1) as usize * w as usize + x as usize][0];
            let e = tmp[(y + 2 * step).clamp(0, hi - 1) as usize * w as usize + x as usize][0];
            let v = edge_aware_eval(c, a, b, d, e, t0, t1);
            out[y as usize * w as usize + x as usize] = [v, v, v, 1.0];
        }
    }
    out
}

/// One level of the plain B3 spline à-trous smoothing, on the first three
/// channels alike (the luminance denoiser uses one, the colour one all three).
pub(super) fn atrous_plain_step_cpu(src: &[[f32; 4]], w: u32, h: u32, step: i32) -> Vec<[f32; 4]> {
    let wi = w as i32;
    let hi = h as i32;
    let tap5 = |a: [f32; 4], b: [f32; 4], c: [f32; 4], d: [f32; 4], e: [f32; 4]| -> [f32; 4] {
        let f = |k: usize| (a[k] + 4.0 * b[k] + 6.0 * c[k] + 4.0 * d[k] + e[k]) * 0.0625;
        [f(0), f(1), f(2), 1.0]
    };
    let mut tmp = vec![[0.0f32; 4]; w as usize * h as usize];
    for y in 0..hi {
        let row = y as usize * w as usize;
        for x in 0..wi {
            let at = |dx: i32| src[row + (x + dx).clamp(0, wi - 1) as usize];
            tmp[row + x as usize] = tap5(at(-2 * step), at(-step), at(0), at(step), at(2 * step));
        }
    }
    let mut out = vec![[0.0f32; 4]; w as usize * h as usize];
    for y in 0..hi {
        for x in 0..wi {
            let at = |dy: i32| tmp[(y + dy).clamp(0, hi - 1) as usize * w as usize + x as usize];
            out[y as usize * w as usize + x as usize] = tap5(at(-2 * step), at(-step), at(0), at(step), at(2 * step));
        }
    }
    out
}

// ---- Detail Passes (CPU): Moire, Sharpening, Structure, PurpleFringe, Clarity ---

pub fn apply_moire_cpu(src: &[[f32; 4]], width: u32, height: u32, moire: &Moire) -> Vec<[f32; 4]> {
    let amt = (moire.amount.unwrap_or(0.0).clamp(0.0, 100.0) / 100.0) as f32;
    if amt <= 1e-5 {
        return src.to_vec();
    }
    let lab: Vec<[f32; 4]> = src
        .iter()
        .map(|p| {
            let l = to_oklab([p[0], p[1], p[2]]);
            [l[0], l[1], l[2], p[3]]
        })
        .collect();
    let b1 = gaussian_blur_cpu(&lab, width, height, 2.0, false);
    let b2 = gaussian_blur_cpu(&lab, width, height, 5.0, false);
    let mut out = Vec::with_capacity(src.len());
    for i in 0..src.len() {
        let o = lab[i];
        let s1 = b1[i];
        let s2 = b2[i];
        let edge_l = (o[0] - s1[0]).abs();
        let conf = sstep(0.008, 0.06, edge_l);
        let atten_hi = (amt * (0.35 + 0.65 * conf)).clamp(0.0, 1.0);
        let atten_mid = (amt * 0.55 * conf).clamp(0.0, 1.0);
        let hf_a = o[1] - s1[1];
        let hf_b = o[2] - s1[2];
        let mf_a = s1[1] - s2[1];
        let mf_b = s1[2] - s2[2];
        let a = s2[1] + mf_a * (1.0 - atten_mid) + hf_a * (1.0 - atten_hi);
        let b = s2[2] + mf_b * (1.0 - atten_mid) + hf_b * (1.0 - atten_hi);
        let rgb = from_oklab([o[0], a, b]);
        out.push([rgb[0], rgb[1], rgb[2], o[3]]);
    }
    out
}

pub fn apply_sharpening_cpu(src: &[[f32; 4]], width: u32, height: u32, sharp: &Sharpening) -> Vec<[f32; 4]> {
    if sharp.amount <= 0.0 {
        return src.to_vec();
    }
    let sigma = sharp.radius.clamp(0.2, 3.0) as f32;
    let gain = (sharp.amount / 100.0 * 0.6) as f32;
    let threshold = (sharp.threshold.max(0.0) / 255.0) as f32;
    let halo = (sharp.halo_suppression.clamp(0.0, 100.0) / 100.0) as f32;
    let soft_limit = if halo > 0.0 { 0.25 - 0.22 * halo } else { 0.0 };

    let blur = gaussian_blur_cpu(src, width, height, sigma, false);
    let mut out = Vec::with_capacity(src.len());
    for (px, b) in src.iter().zip(&blur) {
        let l = dot3([px[0], px[1], px[2]], LUMA);
        if l < 1e-5 {
            out.push(*px);
            continue;
        }
        let y = encode_display_scalar(l);
        let yb = encode_display_scalar(dot3([b[0], b[1], b[2]], LUMA).max(0.0));
        let d = y - yb;
        let gate = if threshold > 0.0 { sstep(threshold * 0.5, threshold * 1.5, d.abs()) } else { 1.0 };
        let mut delta = gain * d * gate;
        if soft_limit > 0.0 {
            delta = soft_limit * (delta / soft_limit).tanh();
        }
        let nl = decode_display_scalar(y + delta);
        // An edge's bright side may be raised up to white and no further: a
        // halo past it only clips, and in a saturated colour it clips one
        // channel first and shifts the hue.
        let peak = px[0].max(px[1]).max(px[2]);
        let ceiling = (1.0 / peak.max(1e-5)).clamp(1.0, 8.0);
        let s = (nl / l).clamp(0.0, ceiling);
        out.push([px[0] * s, px[1] * s, px[2] * s, px[3]]);
    }
    out
}

/// Structure: raises (or, negative, lowers) fine detail, taken as the
/// luminance in stops against a `sigma`-pixel blur of itself. A plain blur on
/// purpose: an edge-preserving one keeps texture, which is exactly what this
/// is for. Strongest in the midtones (the weight halves 3 stops from
/// mid-grey), so shadow noise and highlights are left alone. `amount` is
/// −1…1; 0.9 stops of gain per stop of detail at the ends, as the v0.1.4
/// engine had it. Mirrors `sharpen_apply`'s structure branch in `spatial.wgsl`.
pub fn apply_structure_cpu(src: &[[f32; 4]], width: u32, height: u32, amount: f32, sigma: f32) -> Vec<[f32; 4]> {
    apply_detail_band_cpu(src, width, height, amount, sigma, 0.0)
}

/// The band both Structure and Clarity's fine part are made of: luminance
/// detail against a `sigma`-pixel blur, scaled by `0.9 · amount`, weighted
/// to the midtones and stopped at white. `range_sigma` (stops, 0 = off)
/// limits how much of a large difference counts as detail,
/// `d·exp(−d²/2σ²)`: a step far larger than it is an edge and is left as it
/// is, which is what keeps a wide band from drawing halos.
pub fn apply_detail_band_cpu(
    src: &[[f32; 4]],
    width: u32,
    height: u32,
    amount: f32,
    sigma: f32,
    range_sigma: f32,
) -> Vec<[f32; 4]> {
    if amount.abs() <= 1e-5 {
        return src.to_vec();
    }
    let gain = amount * 0.9;
    let inv_2r2 = if range_sigma > 0.0 { 0.5 / (range_sigma * range_sigma) } else { 0.0 };
    let blur = gaussian_blur_cpu(src, width, height, sigma, false);
    let mut out = Vec::with_capacity(src.len());
    for (px, b) in src.iter().zip(&blur) {
        let l = dot3([px[0], px[1], px[2]], LUMA);
        if l < 1e-5 {
            out.push(*px);
            continue;
        }
        let ll = l.log2();
        let lb = dot3([b[0], b[1], b[2]], LUMA).max(1e-5).log2();
        let mid = ll - crate::params::PIVOT;
        let weight = (-(mid * mid) / 12.5).exp();
        let d = ll - lb;
        let stops = (gain * d * (-d * d * inv_2r2).exp() * weight).clamp(-2.0, 2.0);
        // Up to white and no further, as sharpening.
        let peak = px[0].max(px[1]).max(px[2]);
        let ceiling = (1.0 / peak.max(1e-5)).clamp(1.0, 8.0);
        let s = stops.exp2().min(ceiling);
        out.push([px[0] * s, px[1] * s, px[2] * s, px[3]]);
    }
    out
}

pub fn apply_purple_fringe_cpu(src: &[[f32; 4]], width: u32, height: u32, fringe: &PurpleFringe) -> Vec<[f32; 4]> {
    let amt = (fringe.amount.clamp(0.0, 100.0) / 100.0) as f32;
    if amt <= 1e-5 {
        return src.to_vec();
    }
    let blur = gaussian_blur_cpu(src, width, height, 4.0, false);
    let mut out = Vec::with_capacity(src.len());
    for (px, b) in src.iter().zip(&blur) {
        let mut lab = to_oklab([px[0], px[1], px[2]]);
        let lb = to_oklab([b[0], b[1], b[2]])[0];
        let hue_deg = (ok_hue(lab) * 57.295_78).rem_euclid(360.0);
        let hue_w = sstep(265.0, 280.0, hue_deg) * (1.0 - sstep(345.0, 360.0, hue_deg));
        let edge_w = sstep(0.015, 0.09, (lab[0] - lb).abs());
        let k = (amt * hue_w * edge_w).clamp(0.0, 1.0);
        lab[1] *= 1.0 - k;
        lab[2] *= 1.0 - k;
        let rgb = from_oklab(lab);
        out.push([rgb[0], rgb[1], rgb[2], px[3]]);
    }
    out
}

/// Standalone spatial clarity (`ClarityMethod::{Natural, Punch, Neutral}` + `structure`).
pub fn apply_clarity_cpu(src: &[[f32; 4]], width: u32, height: u32, clarity: &Clarity) -> Vec<[f32; 4]> {
    let amt = (clarity.amount.clamp(-100.0, 100.0) / 100.0) as f32;
    let fine = (clarity.structure.clamp(-100.0, 100.0) / 100.0) as f32;
    if amt.abs() < 1e-5 && fine.abs() < 1e-5 {
        return src.to_vec();
    }
    let (pw, ph) = proxy_dims(width, height, 512);
    let proxy = downsample_rgba_cpu(src, width, height, pw, ph);
    let large_sigma = (f64::from(pw.max(ph)) * 0.02).max(1.0) as f32;
    let large = gaussian_blur_cpu(&proxy, pw, ph, large_sigma, false);
    let small = gaussian_blur_cpu(src, width, height, 3.0, false);

    let mut out = Vec::with_capacity(src.len());
    for y in 0..height {
        for x in 0..width {
            let idx = y as usize * width as usize + x as usize;
            let px = src[idx];
            let lg = sample_bilin_rgba(&large, pw, ph, [x as f32 + 0.5, y as f32 + 0.5], [width as f32, height as f32]);
            let sm = small[idx];
            let c = [px[0], px[1], px[2]];
            let l = dot3(c, LUMA).max(1e-5);
            let ll = l.log2();
            let d_large = ll - dot3([lg[0], lg[1], lg[2]], LUMA).max(1e-5).log2();
            let d_small = ll - dot3([sm[0], sm[1], sm[2]], LUMA).max(1e-5).log2();
            let mid = (l / 0.18).log2();
            let mid_w = (-(mid * mid) / 12.5).exp();
            let mut stops = (amt * d_large + fine * d_small) * 0.9 * mid_w;
            let rgb = match clarity.method {
                ClarityMethod::Neutral => {
                    let edge = d_large.abs().max(d_small.abs());
                    stops = (stops / (1.0 + (edge * edge) / 2.25)).clamp(-2.0, 2.0);
                    let nl = l * stops.exp2();
                    let mut lab = to_oklab(c);
                    lab[0] = to_oklab([nl, nl, nl])[0];
                    let o = from_oklab(lab);
                    [o[0].max(0.0), o[1].max(0.0), o[2].max(0.0)]
                }
                ClarityMethod::Punch => {
                    stops = (stops * 1.3).clamp(-2.0, 2.0);
                    let f = stops.exp2();
                    let lo = l * f;
                    let sat_k = 1.0 + 0.5 * stops.clamp(-1.0, 1.0);
                    [
                        (lo + (c[0] * f - lo) * sat_k).max(0.0),
                        (lo + (c[1] * f - lo) * sat_k).max(0.0),
                        (lo + (c[2] * f - lo) * sat_k).max(0.0),
                    ]
                }
                ClarityMethod::Natural => {
                    stops = stops.clamp(-2.0, 2.0);
                    let f = stops.exp2();
                    [c[0] * f, c[1] * f, c[2] * f]
                }
            };
            out.push([rgb[0], rgb[1], rgb[2], px[3]]);
        }
    }
    out
}

// ---- GPU Detail Encoders --------------------------------------------------------

impl SpatialGpuPass {
    /// GPU Multi-scale OKLab Moire suppression.
    #[allow(clippy::too_many_arguments)]
    pub fn encode_moire(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        w: u32,
        h: u32,
        moire: &Moire,
    ) -> wgpu::Texture {
        let amt = (moire.amount.unwrap_or(0.0).clamp(0.0, 100.0) / 100.0) as f32;
        let u_dim = SpatialUniforms { dims: [w as f32, h as f32, w as f32, h as f32], ..Default::default() };
        let lab = make_storage_tex(device, "moire lab", w, h, wgpu::TextureUsages::empty());
        let lab_v = view(&lab);
        Self::dispatch(device, queue, enc, &self.oklab_encode, &u_dim, &[(1, src_view)], &lab_v, w, h);
        let b1 = self.run_gauss(device, queue, enc, &lab_v, w, h, 2.0, false);
        let b2 = self.run_gauss(device, queue, enc, &lab_v, w, h, 5.0, false);
        let b1_v = view(&b1);
        let b2_v = view(&b2);
        let out = make_storage_tex(device, "moire out", w, h, wgpu::TextureUsages::COPY_SRC);
        let out_v = view(&out);
        let u_m = SpatialUniforms {
            dims: [w as f32, h as f32, w as f32, h as f32],
            p0: [amt, 0.0, 0.0, 0.0],
            ..Default::default()
        };
        Self::dispatch(device, queue, enc, &self.moire_apply, &u_m, &[(1, &lab_v), (2, &b1_v), (3, &b2_v)], &out_v, w, h);
        out
    }

    /// GPU USM Sharpening with `tanh` soft-knee halo suppression.
    #[allow(clippy::too_many_arguments)]
    pub fn encode_sharpening(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        w: u32,
        h: u32,
        sharp: &Sharpening,
    ) -> wgpu::Texture {
        let sigma = sharp.radius.clamp(0.2, 3.0) as f32;
        let gain = (sharp.amount / 100.0 * 0.6) as f32;
        let threshold = (sharp.threshold.max(0.0) / 255.0) as f32;
        let halo = (sharp.halo_suppression.clamp(0.0, 100.0) / 100.0) as f32;
        let soft_limit = if halo > 0.0 { 0.25 - 0.22 * halo } else { 0.0 };

        let blur = self.run_gauss(device, queue, enc, src_view, w, h, sigma, false);
        let blur_v = view(&blur);
        let out = make_storage_tex(device, "sharp out", w, h, wgpu::TextureUsages::COPY_SRC);
        let out_v = view(&out);
        let u = SpatialUniforms {
            dims: [w as f32, h as f32, w as f32, h as f32],
            p0: [gain, threshold, soft_limit, 0.0],
            ..Default::default()
        };
        Self::dispatch(device, queue, enc, &self.sharpen_apply, &u, &[(1, src_view), (2, &blur_v)], &out_v, w, h);
        out
    }

    /// GPU detail band (see [`apply_detail_band_cpu`]), for Structure and
    /// Clarity's fine part: the sharpening kernel's structure branch over a
    /// `sigma`-pixel blur.
    #[allow(clippy::too_many_arguments)]
    pub fn encode_structure(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        w: u32,
        h: u32,
        amount: f32,
        sigma: f32,
        range_sigma: f32,
    ) -> wgpu::Texture {
        let inv_2r2 = if range_sigma > 0.0 { 0.5 / (range_sigma * range_sigma) } else { 0.0 };
        let blur = self.run_gauss(device, queue, enc, src_view, w, h, sigma, false);
        let blur_v = view(&blur);
        let out = make_storage_tex(device, "structure out", w, h, wgpu::TextureUsages::COPY_SRC);
        let out_v = view(&out);
        let u = SpatialUniforms {
            dims: [w as f32, h as f32, w as f32, h as f32],
            p0: [amount * 0.9, inv_2r2, 0.0, 1.0],
            ..Default::default()
        };
        Self::dispatch(device, queue, enc, &self.sharpen_apply, &u, &[(1, src_view), (2, &blur_v)], &out_v, w, h);
        out
    }

    /// GPU OKLab PurpleFringe removal.
    #[allow(clippy::too_many_arguments)]
    pub fn encode_purple_fringe(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        w: u32,
        h: u32,
        fringe: &PurpleFringe,
    ) -> wgpu::Texture {
        let amt = (fringe.amount.clamp(0.0, 100.0) / 100.0) as f32;
        let blur = self.run_gauss(device, queue, enc, src_view, w, h, 4.0, false);
        let blur_v = view(&blur);
        let out = make_storage_tex(device, "fringe out", w, h, wgpu::TextureUsages::COPY_SRC);
        let out_v = view(&out);
        let u = SpatialUniforms {
            dims: [w as f32, h as f32, w as f32, h as f32],
            p0: [amt, 0.0, 0.0, 0.0],
            ..Default::default()
        };
        Self::dispatch(device, queue, enc, &self.purple_fringe_apply, &u, &[(1, src_view), (2, &blur_v)], &out_v, w, h);
        out
    }

    /// GPU standalone `ClarityMethod::{Natural, Punch, Neutral}` + `structure`.
    #[allow(clippy::too_many_arguments)]
    pub fn encode_clarity(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        w: u32,
        h: u32,
        clarity: &Clarity,
    ) -> wgpu::Texture {
        let amt = (clarity.amount.clamp(-100.0, 100.0) / 100.0) as f32;
        let fine = (clarity.structure.clamp(-100.0, 100.0) / 100.0) as f32;
        let method = match clarity.method {
            ClarityMethod::Natural => 0.0,
            ClarityMethod::Punch => 1.0,
            ClarityMethod::Neutral => 2.0,
        };
        let (pw, ph) = proxy_dims(w, h, 512);
        let proxy = self.run_downsample(device, queue, enc, src_view, w, h, pw, ph);
        let proxy_v = view(&proxy);
        let large_sigma = (f64::from(pw.max(ph)) * 0.02).max(1.0) as f32;
        let large = self.run_gauss(device, queue, enc, &proxy_v, pw, ph, large_sigma, false);
        let small = self.run_gauss(device, queue, enc, src_view, w, h, 3.0, false);
        let lv = view(&large);
        let sv = view(&small);
        let out = make_storage_tex(device, "clarity out", w, h, wgpu::TextureUsages::COPY_SRC);
        let out_v = view(&out);
        let u = SpatialUniforms {
            dims: [w as f32, h as f32, w as f32, h as f32],
            p0: [amt, fine, method, 0.0],
            ..Default::default()
        };
        Self::dispatch(device, queue, enc, &self.clarity_apply, &u, &[(1, src_view), (2, &lv), (3, &sv)], &out_v, w, h);
        out
    }
}
