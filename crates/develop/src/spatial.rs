//! Stage 2A/2B Spatial Passes: `AdaptiveTone` (4-blur Silver-Efex 9-knot curves),
//! `Monochrome` (1400px 7-step paired-tap à-trous + `smoothedBase` + 3200px `FineStructure`),
//! wavelet luminance + opponent-colour `NoiseReduction` (both against the noise
//! measured in the picture), multi-scale OKLab `Moire`,
//! USM `Sharpening` (`tanh` halo suppression), OKLab `PurpleFringe`, dark-channel
//! `Dehaze` (top-0.1% atmospheric airlight + self-guided transmission), and
//! `ClarityMethod::{Natural, Punch, Neutral}`.

use bytemuck::{Pod, Zeroable};
use mirume_gpu::wgpu;

use crate::params::LUMA;
use crate::pointwise::{decode_display_scalar, decode_display3, encode_display_scalar, encode_display3, from_oklab, ok_hue, sstep, to_oklab};
use crate::recipe::{AdaptiveTone, Clarity, ClarityMethod, Dehaze, Moire, Monochrome, NoiseReduction, PurpleFringe, Sharpening};

pub(crate) const SPATIAL_WGSL: &str = include_str!("shaders/spatial.wgsl");

// ---- Shared Spatial Uniforms ----------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct SpatialUniforms {
    pub dims: [f32; 4],
    pub p0: [f32; 4],
    pub p1: [f32; 4],
    pub s0: [f32; 4],
    pub s1: [f32; 4],
    pub w0: [f32; 4],
    pub w1: [f32; 4],
    pub c0: [f32; 4],
    pub c1: [f32; 4],
    pub n0: [f32; 4],
    pub n1: [f32; 4],
}

// ---- Silver-Efex AdaptiveTone 9-Knot Constants ----------------------------------

const ADAPTIVE_WIDE: f64 = 0.183;
const ADAPTIVE_NARROW: f64 = 0.046;
const ADAPTIVE_NEAR: f64 = 0.003;
const ADAPTIVE_TEXTURE_LIMIT: f32 = 0.02;

const DYNAMIC_UP_SHIFT: [f64; 9] = [0.000, 0.226, 0.213, 0.176, 0.138, 0.092, 0.006, -0.007, 0.000];
const DYNAMIC_UP_LOCAL: [f64; 9] = [0.000, 0.223, 0.337, 0.416, 0.245, 0.314, 0.348, 0.068, 0.000];
const DYNAMIC_DOWN_SHIFT: [f64; 9] = [0.000, -0.054, -0.086, -0.121, -0.155, -0.159, -0.253, -0.253, 0.000];
const DYNAMIC_DOWN_LOCAL: [f64; 9] = [0.000, 0.047, 0.138, 0.388, 0.269, 0.295, 0.664, 0.338, 0.000];
const WHITES_SHIFT: [f64; 9] = [0.000, 0.399, 0.365, 0.285, 0.199, 0.070, -0.086, -0.030, 0.000];
const WHITES_LOCAL: [f64; 9] = [0.000, 0.774, 1.069, 1.074, 0.828, 1.302, 1.012, 0.172, 0.000];
const BLACKS_SHIFT: [f64; 9] = [0.000, 0.042, -0.021, -0.046, -0.177, -0.239, -0.512, -0.544, 0.000];
const BLACKS_LOCAL: [f64; 9] = [0.000, 0.296, 0.447, 1.128, 1.087, 1.227, 1.864, 1.088, 0.000];
const SOFT_UP_SHIFT: [f64; 9] = [0.000, -0.152, -0.229, -0.187, 0.002, 0.153, 0.221, 0.150, 0.000];
const SOFT_UP_LOCAL: [f64; 9] = [0.000, -0.223, -0.644, -1.058, -1.261, -0.727, -0.617, -0.235, 0.000];
const SOFT_DOWN_SHIFT: [f64; 9] = [0.000, 0.207, 0.253, 0.186, -0.004, -0.168, -0.296, -0.248, 0.000];
const SOFT_DOWN_LOCAL: [f64; 9] = [0.000, 0.351, 0.757, 1.087, 1.239, 0.852, 0.984, 0.494, 0.000];

// ---- Monochrome Structure Constants (matching DevelopEngine+Monochrome.swift) ---

const STRUCTURE_FRAME: f64 = 1400.0;
const STRUCTURE_STEPS: [f64; 7] = [1.0, 2.0, 4.0, 8.0, 16.0, 32.0, 48.0];
const STRUCTURE_EDGE_TEX: f32 = 13.0 / 255.0;
const STRUCTURE_EDGE_MAX: f32 = 42.0 / 255.0;
const STRUCTURE_SMOOTH_WINDOW: f64 = 6.0;
const STRUCTURE_SMOOTH_CENTRE: f64 = 32.0;
const STRUCTURE_SMOOTH_FLAT: f32 = 4.0 / 255.0;

const FINE_STEPS: [f64; 4] = [1.0, 2.0, 4.0, 8.0];
const FINE_EDGE_TEX: f32 = 14.0 / 255.0;
const FINE_EDGE_MAX: f32 = 28.0 / 255.0;
const FINE_LONG_EDGE: f64 = 3200.0;

#[inline]
fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn mirror_idx(i: i32, n: i32) -> i32 {
    if n <= 1 {
        return 0;
    }
    let mut x = i;
    if x < 0 {
        x = -1 - x;
    }
    if x >= n {
        x = 2 * n - 1 - x;
    }
    x.clamp(0, n - 1)
}

pub(crate) fn proxy_dims(w: u32, h: u32, max_long: u32) -> (u32, u32) {
    let long = w.max(h);
    if long <= max_long {
        return (w, h);
    }
    let scale = f64::from(max_long) / f64::from(long);
    let pw = ((f64::from(w) * scale).round() as u32).max(1);
    let ph = ((f64::from(h) * scale).round() as u32).max(1);
    (pw, ph)
}

fn sample_bilin_rgba(src: &[[f32; 4]], sw: u32, sh: u32, dst_px: [f32; 2], dst_size: [f32; 2]) -> [f32; 4] {
    let fx = dst_px[0] * sw as f32 / dst_size[0].max(1.0) - 0.5;
    let fy = dst_px[1] * sh as f32 / dst_size[1].max(1.0) - 0.5;
    let ix = fx.floor() as i32;
    let iy = fy.floor() as i32;
    let tx = fx - fx.floor();
    let ty = fy - fy.floor();
    let mx = sw as i32 - 1;
    let my = sh as i32 - 1;
    let at = |x: i32, y: i32| -> [f32; 4] { src[y.clamp(0, my) as usize * sw as usize + x.clamp(0, mx) as usize] };
    let c00 = at(ix, iy);
    let c10 = at(ix + 1, iy);
    let c01 = at(ix, iy + 1);
    let c11 = at(ix + 1, iy + 1);
    let mut out = [0.0f32; 4];
    for c in 0..4 {
        let top = c00[c] + (c10[c] - c00[c]) * tx;
        let bot = c01[c] + (c11[c] - c01[c]) * tx;
        out[c] = top + (bot - top) * ty;
    }
    out
}

pub(crate) fn downsample_rgba_cpu(src: &[[f32; 4]], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<[f32; 4]> {
    if sw == dw && sh == dh {
        return src.to_vec();
    }
    let mut out = vec![[0.0f32; 4]; dw as usize * dh as usize];
    for y in 0..dh {
        for x in 0..dw {
            out[y as usize * dw as usize + x as usize] =
                sample_bilin_rgba(src, sw, sh, [x as f32 + 0.5, y as f32 + 0.5], [dw as f32, dh as f32]);
        }
    }
    out
}

fn gaussian_blur_aniso_cpu(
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

fn gaussian_blur_cpu(src: &[[f32; 4]], w: u32, h: u32, sigma: f32, mirror: bool) -> Vec<[f32; 4]> {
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
fn gaussian_blur_pyramid_cpu(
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

fn box_blur_cpu(src: &[[f32; 4]], w: u32, h: u32, radius: i32) -> Vec<[f32; 4]> {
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
fn erode_x_cpu(src: &[[f32; 4]], w: u32, h: u32, radius: i32, grow: bool) -> Vec<[f32; 4]> {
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

fn edge_aware_step_cpu(src: &[[f32; 4]], w: u32, h: u32, step: i32, t0: f32, t1: f32) -> Vec<[f32; 4]> {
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
fn atrous_plain_step_cpu(src: &[[f32; 4]], w: u32, h: u32, step: i32) -> Vec<[f32; 4]> {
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

/// Resolves the top-0.1% atmospheric airlight `[Ar, Ag, Ab]` (display-encoded, clamped to `[0.35, 1.2]`)
/// from the 256-bin fixed-point accumulator `[sum_r, sum_g, sum_b, count] * 256`.
pub fn resolve_airlight_from_bins(bins: &[u32; 1024], total_pixels: u32) -> [f32; 3] {
    let target = ((f64::from(total_pixels) * 0.001).ceil() as u64).max(1);
    let mut acc_r = 0u64;
    let mut acc_g = 0u64;
    let mut acc_b = 0u64;
    let mut acc_n = 0u64;
    for b in (0..256).rev() {
        let base = b * 4;
        let cnt = u64::from(bins[base + 3]);
        if cnt == 0 {
            continue;
        }
        acc_r += u64::from(bins[base]);
        acc_g += u64::from(bins[base + 1]);
        acc_b += u64::from(bins[base + 2]);
        acc_n += cnt;
        if acc_n >= target {
            break;
        }
    }
    if acc_n == 0 {
        return [0.75, 0.75, 0.75];
    }
    let inv = 1.0 / (acc_n as f64 * 1024.0);
    let lin = [(acc_r as f64 * inv) as f32, (acc_g as f64 * inv) as f32, (acc_b as f64 * inv) as f32];
    let disp = encode_display3([lin[0].max(0.0), lin[1].max(0.0), lin[2].max(0.0)]);
    [disp[0].clamp(0.35, 1.2), disp[1].clamp(0.35, 1.2), disp[2].clamp(0.35, 1.2)]
}

// ---- Dehaze (CPU) ---------------------------------------------------------------

/// `gain` is `params::dehaze_scene_gain`: the picture is taken that much
/// brighter throughout and handed back at its own level.
pub fn apply_dehaze_cpu(src: &[[f32; 4]], width: u32, height: u32, dehaze: &Dehaze, gain: f32) -> Vec<[f32; 4]> {
    if dehaze.is_identity() || width == 0 || height == 0 {
        return src.to_vec();
    }
    let amount = (dehaze.amount / 100.0).clamp(-1.0, 1.0) as f32;
    let (pw, ph) = proxy_dims(width, height, 512);
    let mut proxy = downsample_rgba_cpu(src, width, height, pw, ph);
    for p in &mut proxy {
        *p = [p[0] * gain, p[1] * gain, p[2] * gain, p[3]];
    }
    let long = pw.max(ph) as f32;

    // 1. Dark channel + display luma on proxy.
    let dark: Vec<[f32; 4]> = proxy
        .iter()
        .map(|p| {
            let rgb = [p[0].max(0.0), p[1].max(0.0), p[2].max(0.0)];
            let e = encode_display3(rgb);
            let d = e[0].min(e[1]).min(e[2]);
            let y = encode_display_scalar(dot3(rgb, LUMA));
            [d, y, 0.0, 1.0]
        })
        .collect();
    let erode_r = (long * 0.007).round().max(1.0) as i32;
    // The smallest value over a patch, then the largest over the same patch
    // of that: what is dark for less than a patch's width (a bright speck in
    // foliage) is gone, and a dark object keeps its own outline instead of
    // growing a band of "clear" sky around it, which showed as a bright fringe.
    let dark_eroded = erode_x_cpu(&erode_x_cpu(&dark, pw, ph, erode_r, false), pw, ph, erode_r, true);

    // 2. Top-0.1% atmospheric airlight via exact same 256-bin fixed-point accumulator as GPU.
    let mut bins = [0u32; 1024];
    for (p, de) in proxy.iter().zip(&dark_eroded) {
        let d = de[0].clamp(0.0, 1.0);
        let bin = ((d * 255.0 + 0.5) as usize).min(255);
        let base = bin * 4;
        bins[base] = bins[base].wrapping_add((p[0].clamp(0.0, 4.0) * 1024.0 + 0.5) as u32);
        bins[base + 1] = bins[base + 1].wrapping_add((p[1].clamp(0.0, 4.0) * 1024.0 + 0.5) as u32);
        bins[base + 2] = bins[base + 2].wrapping_add((p[2].clamp(0.0, 4.0) * 1024.0 + 0.5) as u32);
        bins[base + 3] = bins[base + 3].wrapping_add(1);
    }
    let a_disp = resolve_airlight_from_bins(&bins, pw * ph);
    let a_mean = ((a_disp[0] + a_disp[1] + a_disp[2]) / 3.0).max(0.3);

    // 3. Self-guided transmission refinement on proxy (positive amount only).
    let guided_ab = if amount >= 0.0 {
        let moments: Vec<[f32; 4]> = dark_eroded
            .iter()
            .map(|dy| {
                let d_norm = dy[0] / a_mean;
                let t_raw = (1.0 - 0.85 * amount * d_norm).clamp(0.25, 1.0);
                let i_g = dy[1];
                [i_g, t_raw, i_g * i_g, i_g * t_raw]
            })
            .collect();
        let gr = (long * 0.015).round().max(2.0) as i32;
        let mean_m = box_blur_cpu(&moments, pw, ph, gr);
        let coef: Vec<[f32; 4]> = mean_m
            .iter()
            .map(|m| {
                let var_i = (m[2] - m[0] * m[0]).max(0.0);
                let cov_it = m[3] - m[0] * m[1];
                let a = cov_it / (var_i + 0.01);
                let b = m[1] - a * m[0];
                [a, b, 0.0, 1.0]
            })
            .collect();
        box_blur_cpu(&coef, pw, ph, gr)
    } else {
        vec![[0.0, 1.0, 0.0, 1.0]; pw as usize * ph as usize]
    };

    // 4. Full-res dehaze apply.
    let mut out = Vec::with_capacity(src.len());
    for y in 0..height {
        for x in 0..width {
            let px = src[y as usize * width as usize + x as usize];
            let rgb = [px[0].max(0.0) * gain, px[1].max(0.0) * gain, px[2].max(0.0) * gain];
            let i_disp = encode_display3(rgb);
            let j = if amount >= 0.0 {
                let ab = sample_bilin_rgba(&guided_ab, pw, ph, [x as f32 + 0.5, y as f32 + 0.5], [width as f32, height as f32]);
                let i_g = encode_display_scalar(dot3(rgb, LUMA));
                let t = (ab[0] * i_g + ab[1]).clamp(0.25, 1.0);
                [
                    (i_disp[0] - a_disp[0]) / t + a_disp[0],
                    (i_disp[1] - a_disp[1]) / t + a_disp[1],
                    (i_disp[2] - a_disp[2]) / t + a_disp[2],
                ]
            } else {
                let t = 1.0 + 0.6 * amount;
                [
                    i_disp[0] * t + a_disp[0] * (1.0 - t),
                    i_disp[1] * t + a_disp[1] * (1.0 - t),
                    i_disp[2] * t + a_disp[2] * (1.0 - t),
                ]
            };
            let o = decode_display3([j[0].max(0.0), j[1].max(0.0), j[2].max(0.0)]);
            out.push([o[0] / gain, o[1] / gain, o[2] / gain, px[3]]);
        }
    }
    out
}

// ---- AdaptiveTone (CPU) ---------------------------------------------------------

pub fn bake_adaptive_curves(tone: &AdaptiveTone) -> ([f32; 9], [f32; 9], [f32; 9], [f32; 9]) {
    let dynamic = tone.dynamic_brightness.clamp(-100.0, 100.0) / 100.0;
    let whites = tone.amplify_whites.clamp(0.0, 100.0) / 100.0;
    let blacks = tone.amplify_blacks.clamp(0.0, 100.0) / 100.0;
    let soft = tone.soft_contrast.clamp(-100.0, 100.0) / 100.0;

    let mut shift = [0.0f64; 9];
    let mut wide = [0.0f64; 9];
    let mut soft_shift = [0.0f64; 9];
    let mut narrow = [0.0f64; 9];

    let add = |dst: &mut [f64; 9], src: &[f64; 9], amt: f64| {
        for i in 0..9 {
            dst[i] += src[i] * amt;
        }
    };
    add(&mut shift, if dynamic >= 0.0 { &DYNAMIC_UP_SHIFT } else { &DYNAMIC_DOWN_SHIFT }, dynamic.abs());
    add(&mut wide, if dynamic >= 0.0 { &DYNAMIC_UP_LOCAL } else { &DYNAMIC_DOWN_LOCAL }, dynamic.abs());
    add(&mut shift, &WHITES_SHIFT, whites);
    add(&mut wide, &WHITES_LOCAL, whites);
    add(&mut shift, &BLACKS_SHIFT, blacks);
    add(&mut wide, &BLACKS_LOCAL, blacks);
    add(&mut soft_shift, if soft >= 0.0 { &SOFT_UP_SHIFT } else { &SOFT_DOWN_SHIFT }, soft.abs());
    add(&mut narrow, if soft >= 0.0 { &SOFT_UP_LOCAL } else { &SOFT_DOWN_LOCAL }, soft.abs());

    (
        shift.map(|v| v as f32),
        wide.map(|v| v as f32),
        soft_shift.map(|v| v as f32),
        narrow.map(|v| v as f32),
    )
}

#[inline]
fn eval_knots9_cpu(k: &[f32; 9], t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0) * 8.0;
    let i = (x.floor() as usize).min(7);
    let f = x - i as f32;
    k[i] + (k[i + 1] - k[i]) * f
}

pub fn apply_adaptive_tone_cpu(src: &[[f32; 4]], width: u32, height: u32, tone: &AdaptiveTone) -> Vec<[f32; 4]> {
    apply_adaptive_tone_with_origin_cpu(src, None, width, height, tone)
}

pub fn apply_adaptive_tone_with_origin_cpu(
    src: &[[f32; 4]],
    origin: Option<&[[f32; 4]]>,
    width: u32,
    height: u32,
    tone: &AdaptiveTone,
) -> Vec<[f32; 4]> {
    if tone.is_identity() || width == 0 || height == 0 {
        return src.to_vec();
    }
    let basis = origin.unwrap_or(src);
    let (pw, ph) = proxy_dims(width, height, 768);
    let proxy = downsample_rgba_cpu(basis, width, height, pw, ph);
    let luma: Vec<[f32; 4]> = proxy
        .iter()
        .map(|p| {
            let y = encode_display_scalar(dot3([p[0], p[1], p[2]], LUMA).max(0.0));
            [y, y, y, 1.0]
        })
        .collect();
    let long = f64::from(pw.max(ph));
    let (wide, wide_w, wide_h) =
        gaussian_blur_pyramid_cpu(&luma, pw, ph, (ADAPTIVE_WIDE * long).max(0.5) as f32, true);
    let (narrow, narrow_w, narrow_h) =
        gaussian_blur_pyramid_cpu(&luma, pw, ph, (ADAPTIVE_NARROW * long).max(0.5) as f32, true);
    let near = gaussian_blur_cpu(&luma, pw, ph, (ADAPTIVE_NEAR * long).max(0.5) as f32, true);
    let sq: Vec<[f32; 4]> = luma
        .iter()
        .zip(&near)
        .map(|(a, b)| {
            let d = a[0] - b[0];
            [d * d, 0.0, 0.0, 1.0]
        })
        .collect();
    let spread = gaussian_blur_cpu(&sq, pw, ph, (2.0 * ADAPTIVE_NEAR * long).max(1.0) as f32, true);

    let (c_shift, c_wide, c_soft, c_narrow) = bake_adaptive_curves(tone);
    let lim2 = ADAPTIVE_TEXTURE_LIMIT * ADAPTIVE_TEXTURE_LIMIT;
    let mut out = Vec::with_capacity(src.len());
    for y in 0..height {
        for x in 0..width {
            let px = src[y as usize * width as usize + x as usize];
            let l = dot3([px[0], px[1], px[2]], LUMA);
            if l < 1e-5 {
                out.push(px);
                continue;
            }
            let pos = [x as f32 + 0.5, y as f32 + 0.5];
            let dst_sz = [width as f32, height as f32];
            let wv = sample_bilin_rgba(&wide, wide_w, wide_h, pos, dst_sz)[0];
            let nv = sample_bilin_rgba(&narrow, narrow_w, narrow_h, pos, dst_sz)[0];
            let near_v = sample_bilin_rgba(&near, pw, ph, pos, dst_sz)[0];
            let sv = sample_bilin_rgba(&spread, pw, ph, pos, dst_sz)[0];

            let yd = encode_display_scalar(l);
            let t = yd + (near_v - yd) * (1.0 - sstep(lim2, 6.25 * lim2, sv));
            let ny = yd
                + eval_knots9_cpu(&c_shift, t)
                + eval_knots9_cpu(&c_wide, t) * (yd - wv)
                + eval_knots9_cpu(&c_soft, yd)
                + eval_knots9_cpu(&c_narrow, yd) * (yd - nv);
            let nl = decode_display_scalar(ny.max(0.0));
            let scale = nl / l;
            out.push([px[0] * scale, px[1] * scale, px[2] * scale, px[3]]);
        }
    }
    out
}

// ---- Monochrome 7-step Paired-Tap À-Trous Structure Engine (CPU) ----------------

fn edge_aware_step_list(steps: &[f64], unit_pixels: f64, w: u32, h: u32) -> Vec<i32> {
    let min_dim = f64::from(w.min(h));
    let mut out = Vec::new();
    for &step in steps {
        let p = (step * unit_pixels).round() as i32;
        if p >= 1 && out.last().copied() != Some(p) && f64::from(p) * 4.0 < min_dim {
            out.push(p);
        }
    }
    out
}

/// Computes the 7-step paired-tap edge-aware à-trous wavelet pyramid (returning intermediate
/// bases for `micro`/`fine`/`medium`/`coarse`/`macro` inspection or structure extraction).
pub fn monochrome_atrous_bases_cpu(
    luma: &[[f32; 4]],
    w: u32,
    h: u32,
    steps: &[f64],
    unit_pixels: f64,
    edge_tex: f32,
    edge_max: f32,
) -> Vec<Vec<[f32; 4]>> {
    let px_steps = edge_aware_step_list(steps, unit_pixels, w, h);
    let mut bases = Vec::with_capacity(px_steps.len());
    let mut current = luma.to_vec();
    for step in px_steps {
        current = edge_aware_step_cpu(&current, w, h, step, edge_tex, edge_max);
        bases.push(current.clone());
    }
    bases
}

fn smoothed_base_cpu(base: &[[f32; 4]], luma: &[[f32; 4]], w: u32, h: u32, unit_pixels: f64) -> Vec<[f32; 4]> {
    let window = (STRUCTURE_SMOOTH_WINDOW * unit_pixels).max(0.5) as f32;
    let centre = (STRUCTURE_SMOOTH_CENTRE * unit_pixels).max(1.0) as f32;
    let noise = STRUCTURE_SMOOTH_FLAT * STRUCTURE_SMOOTH_FLAT;
    let wide = gaussian_blur_cpu(luma, w, h, centre, false);
    let moments: Vec<[f32; 4]> = luma
        .iter()
        .zip(base)
        .zip(&wide)
        .map(|((y, t), wd)| {
            let i = y[0] - wd[0];
            let p = t[0] - wd[0];
            [i, p, i * p, i * i]
        })
        .collect();
    let bm = gaussian_blur_cpu(&moments, w, h, window, false);
    let coef: Vec<[f32; 4]> = bm
        .iter()
        .map(|m| {
            let a = (m[2] - m[0] * m[1]) / ((m[3] - m[0] * m[0]).max(0.0) + noise);
            let b = m[1] - a * m[0];
            [a, b, 0.0, 1.0]
        })
        .collect();
    let ab = gaussian_blur_cpu(&coef, w, h, window, false);
    luma.iter()
        .zip(&wide)
        .zip(&ab)
        .map(|((y, wd), abv)| {
            let v = wd[0] + abv[0] * (y[0] - wd[0]) + abv[1];
            [v, v, v, 1.0]
        })
        .collect()
}

pub fn apply_monochrome_structure_cpu(
    src: &[[f32; 4]],
    width: u32,
    height: u32,
    mono: &Monochrome,
) -> Vec<[f32; 4]> {
    apply_monochrome_structure_with_origin_cpu(src, None, width, height, mono)
}

pub fn apply_monochrome_structure_with_origin_cpu(
    src: &[[f32; 4]],
    origin: Option<&[[f32; 4]]>,
    width: u32,
    height: u32,
    mono: &Monochrome,
) -> Vec<[f32; 4]> {
    if !mono.has_structure() || width.max(height) < 16 {
        return src.to_vec();
    }
    let before = origin.unwrap_or(src);
    let sh_u = (mono.structure_shadows.clamp(-100.0, 100.0) / 100.0) as f32;
    let mid_u = (mono.structure_midtones.clamp(-100.0, 100.0) / 100.0) as f32;
    let hi_u = (mono.structure_highlights.clamp(-100.0, 100.0) / 100.0) as f32;
    let master_u = (mono.structure.clamp(-100.0, 100.0) / 100.0) as f32;
    let fine_u = (mono.fine_structure.clamp(-100.0, 100.0) / 100.0) as f32;
    let has_broad = sh_u != 0.0 || mid_u != 0.0 || hi_u != 0.0 || master_u != 0.0;
    let has_fine = fine_u != 0.0;

    let (bw, bh, broad_luma, broad_top) = if has_broad {
        let (pw, ph) = proxy_dims(width, height, STRUCTURE_FRAME as u32);
        let small = downsample_rgba_cpu(before, width, height, pw, ph);
        let luma: Vec<[f32; 4]> = small
            .iter()
            .map(|p| {
                let y = encode_display_scalar(dot3([p[0], p[1], p[2]], LUMA).max(0.0));
                [y, y, y, 1.0]
            })
            .collect();
        let unit_px = f64::from(pw.max(ph)) / STRUCTURE_FRAME;
        let bases = monochrome_atrous_bases_cpu(
            &luma,
            pw,
            ph,
            &STRUCTURE_STEPS,
            unit_px,
            STRUCTURE_EDGE_TEX,
            STRUCTURE_EDGE_MAX,
        );
        let raw_top = bases.last().cloned().unwrap_or_else(|| luma.clone());
        let smooth_top = smoothed_base_cpu(&raw_top, &luma, pw, ph, unit_px);
        (pw, ph, luma, smooth_top)
    } else {
        (1, 1, vec![[0.0; 4]], vec![[0.0; 4]])
    };

    let (fw, fh, fine_f0, fine_f1, fine_active) = if has_fine {
        let (pw, ph) = proxy_dims(width, height, FINE_LONG_EDGE as u32);
        let small = downsample_rgba_cpu(before, width, height, pw, ph);
        let luma: Vec<[f32; 4]> = small
            .iter()
            .map(|p| {
                let y = encode_display_scalar(dot3([p[0], p[1], p[2]], LUMA).max(0.0));
                [y, y, y, 1.0]
            })
            .collect();
        let unit_px = f64::from(pw) / f64::from(width.max(1));
        let bases =
            monochrome_atrous_bases_cpu(&luma, pw, ph, &FINE_STEPS, unit_px, FINE_EDGE_TEX, FINE_EDGE_MAX);
        if bases.len() >= 2 {
            let f0 = bases[0].clone();
            let f1 = bases[bases.len() - 1].clone();
            (pw, ph, f0, f1, true)
        } else if bases.len() == 1 {
            (pw, ph, luma, bases[0].clone(), true)
        } else {
            (1, 1, vec![[0.0; 4]], vec![[0.0; 4]], false)
        }
    } else {
        (1, 1, vec![[0.0; 4]], vec![[0.0; 4]], false)
    };

    let mut out = Vec::with_capacity(src.len());
    let dst_sz = [width as f32, height as f32];
    for y in 0..height {
        for x in 0..width {
            let idx = y as usize * width as usize + x as usize;
            let px = src[idx];
            let l = dot3([px[0], px[1], px[2]], LUMA);
            if l < 1e-5 {
                out.push(px);
                continue;
            }
            let pos = [x as f32 + 0.5, y as f32 + 0.5];
            let yd = encode_display_scalar(l);
            let mut delta = 0.0f32;
            if has_broad {
                let bpx = before[idx];
                let y_before = encode_display_scalar(dot3([bpx[0], bpx[1], bpx[2]], LUMA).max(0.0));
                let w_luma = sample_bilin_rgba(&broad_luma, bw, bh, pos, dst_sz)[0];
                let top = sample_bilin_rgba(&broad_top, bw, bh, pos, dst_sz)[0];
                let sub = y_before - w_luma;
                let e = sub / 0.08;
                let detail = sub / (1.0 + e * e) + (w_luma - top);
                let zone = top.clamp(0.0, 1.0);
                let sh = (-(zone / 0.30).powf(1.6)).exp();
                let hi = (-((1.0 - zone) / 0.28).powf(1.6)).exp();
                let m = (zone - 0.5) / 0.27;
                let mid = (-(m * m)).exp();
                let amount = master_u + sh_u * sh + mid_u * mid + hi_u * hi;
                let gain = if amount > 0.0 { (1.5 * amount).min(4.5) } else { (0.5 * amount).max(-1.0) };
                delta += gain * detail;
            }
            if fine_active {
                let f0 = sample_bilin_rgba(&fine_f0, fw, fh, pos, dst_sz)[0];
                let f1 = sample_bilin_rgba(&fine_f1, fw, fh, pos, dst_sz)[0];
                let fine_gain = if fine_u > 0.0 { 1.3 * fine_u } else { 0.3 * fine_u };
                delta += fine_gain * (f0 - f1);
            }
            let nl = decode_display_scalar((yd + delta).max(0.0));
            let s = nl / l;
            out.push([px[0] * s, px[1] * s, px[2] * s, px[3]]);
        }
    }
    out
}

// ---- Detail Passes (CPU): NoiseReduction, Moire, Sharpening, PurpleFringe, Clarity ---

/// Offset of the square-root domain the luminance denoiser works in,
/// `s = sqrt(y + NR_FLOOR)`: photon noise has about the same strength at
/// every brightness there, and the offset keeps the deepest shadows, where
/// the sensor's own noise takes over, from being stretched without limit.
pub const NR_FLOOR: f32 = 0.375 / 255.0;
/// Side of the square cells the noise is measured in, in pixels.
pub const NOISE_CELL: u32 = 32;
/// Levels of the luminance denoiser's pyramid: bands at 1, 2, 4, 8 and 16 px,
/// as the colour denoiser's. The coarse two are where a high ISO's shadow
/// mottle lives.
pub const NR_LEVELS: usize = 5;
/// Luminance 100 as a multiple of the measured noise. A band is kept where its
/// energy around a pixel, in units of the noise, passes the square of the
/// setting's multiple ([`nr_band_gain_cpu`]).
pub const NR_SIGMAS_AT_100: f32 = 2.5;
/// The setting's multiple per band. Coarse luminance carries tonal shading as
/// well as mottle, so the coarse bands are judged more gently.
const NR_BAND_WEIGHT: [f32; NR_LEVELS] = [1.0, 1.0, 0.9, 0.75, 0.6];
/// Noise alone averages an energy of one around a pixel. Above this, the
/// neighbourhood holds structure, and Detail may protect it.
const NR_COHERENT_ENERGY: f32 = 1.6;
/// How far Detail 100 lowers a band's threshold where the neighbourhood is all
/// structure.
const NR_DETAIL_REACH: f32 = 0.65;
/// Where luminance is rebuilt by keeping each pixel's colour (its RGB scaled
/// by the denoised luminance over its own) rather than by adding the change in
/// luminance to all three channels alike: from this many, then this many,
/// standard deviations of the pixel's luminance noise. Near black a pixel's
/// own luminance is mostly noise, and dividing by it lifts the pixels short of
/// green (magenta ones) and lowers the green ones: a violet cast.
const NR_RATIO_FROM: f32 = 3.0;
const NR_RATIO_FULL: f32 = 12.0;
/// The most a pixel's own RGB is scaled up by; the rest of the change in
/// luminance is added without colour.
const NR_RATIO_MAX: f32 = 4.0;
/// Smallest variance a band is weighed against.
const NR_VAR_FLOOR: f32 = 1e-12;
/// Weight of the next coarser band's energy in a band's decision
/// ([`nr_band_gain_cpu`]), the band's own being one.
const NR_PARENT_WEIGHT: f32 = 0.5;
/// Cells brighter than this are left out of the measurement: near sensor
/// white the noise is clipped away and would read as none.
const NOISE_MAX_LUMA: f32 = 0.7;
/// A brightness step needs this many cells before it counts.
const NOISE_MIN_CELLS: usize = 16;
/// The quietest cells of a brightness step are taken for flat ones. Their
/// median variance reads low by these factors, per band (measured on white
/// noise by `noise_model_tests`; a coarser band has fewer independent
/// samples in a cell, so its quiet cells read lower).
const NOISE_QUIET_SHARE: f32 = 0.3;
const NOISE_QUIET_BIAS: [f32; NR_LEVELS] = [0.95, 0.90, 0.80, 0.80, 0.80];
/// A band no brightness step could be read for is taken from the next finer
/// one at this share of its variance.
const NR_BAND_FALLOFF: f32 = 0.25;

/// How strong a picture's noise is in each of the luminance denoiser's
/// bands, by brightness. In the square-root domain the variance of band `k`
/// at luminance `y` is `(bands[k][0] · y + bands[k][1]) / (y + NR_FLOOR)`:
/// the first term is photon noise (constant there), the second what the
/// sensor adds in the dark.
///
/// Measured from the picture itself ([`noise_stats_cpu`], [`fit_noise_model`])
/// at the place in the pipeline where the denoiser runs, so demosaic, white
/// balance, the colour matrix and a preview's reduced size are all in it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoiseModel {
    pub bands: [[f32; 2]; NR_LEVELS],
}

impl NoiseModel {
    /// What the denoiser took the noise to be before it measured: one fixed
    /// strength, that of a high ISO, at every brightness. Kept for pictures
    /// too small or too uniform to measure.
    pub const ASSUMED: NoiseModel = {
        // The old fixed thresholds were 1.8 · (1, 0.7, 0.45) at 3 standard
        // deviations, where `s` was scaled by 2·sqrt(255); the two coarse
        // bands carry on the fall.
        const S: f32 = 1.8 / (3.0 * 31.937_439);
        const SHARE: [f32; NR_LEVELS] = [1.0, 0.7, 0.45, 0.3, 0.2];
        let mut bands = [[0.0f32; 2]; NR_LEVELS];
        let mut k = 0;
        while k < NR_LEVELS {
            let v = S * S * SHARE[k] * SHARE[k];
            bands[k] = [v, v * NR_FLOOR];
            k += 1;
        }
        NoiseModel { bands }
    };

    /// Variance of `band`'s noise at luminance `y`, in the square-root domain.
    #[inline]
    pub fn variance(&self, band: usize, y: f32) -> f32 {
        let [a, b] = self.bands[band];
        ((a * y + b) / (y + NR_FLOOR)).max(0.0)
    }

    /// Standard deviation of `band`'s noise at luminance `y`.
    #[inline]
    pub fn sigma(&self, band: usize, y: f32) -> f32 {
        self.variance(band, y).sqrt()
    }

    /// Standard deviation of a pixel's luminance noise at luminance `y`,
    /// scene-linear: all bands together, taken out of the square-root domain.
    #[inline]
    pub fn luma_sigma(&self, y: f32) -> f32 {
        nr_luma_sigma(&self.bands, y)
    }
}

/// [`NoiseModel::luma_sigma`], as the GPU has it: `ds = dy / (2 · sqrt(y + floor))`.
#[inline]
fn nr_luma_sigma(bands: &[[f32; 2]; NR_LEVELS], y: f32) -> f32 {
    let y = y.max(0.0);
    let mut v = 0.0f32;
    for ab in bands {
        v += ((ab[0] * y + ab[1]) / (y + NR_FLOOR)).max(0.0);
    }
    (2.0 * (y + NR_FLOOR).sqrt() * v.sqrt()).max(1e-4)
}

/// Per [`NOISE_CELL`] cell of one band of the luminance pyramid (`fine` a
/// level in the square-root domain, `coarse` the next): the cell's mean of the
/// coarser level and the mean square of the band. Returns the cells row by
/// row and their count across and down; a picture smaller than a cell has
/// none.
pub fn noise_stats_cpu(fine: &[[f32; 4]], coarse: &[[f32; 4]], width: u32, height: u32) -> (Vec<[f32; 4]>, u32, u32) {
    let (cw, ch) = (width / NOISE_CELL, height / NOISE_CELL);
    let n = (NOISE_CELL * NOISE_CELL) as f32;
    let mut out = Vec::with_capacity((cw * ch) as usize);
    for cy in 0..ch {
        for cx in 0..cw {
            let mut acc = [0.0f32; 2];
            for y in 0..NOISE_CELL {
                let row = ((cy * NOISE_CELL + y) * width + cx * NOISE_CELL) as usize;
                for x in 0..NOISE_CELL as usize {
                    let (f, c) = (fine[row + x][0], coarse[row + x][0]);
                    acc[0] += c;
                    acc[1] += (f - c) * (f - c);
                }
            }
            out.push([acc[0] / n, acc[1] / n, 0.0, 0.0]);
        }
    }
    (out, cw, ch)
}

/// The line `t = a · y + b` through brightness steps `(y, t, cells)`, neither
/// term negative. Weighted by cells and relative to the size of the value; a
/// step far above the line (a brightness that is all texture) is then weighted
/// down and the line laid again. `pts` is not empty.
fn fit_noise_line(pts: &[(f64, f64, f64)]) -> (f64, f64) {
    let floor = f64::from(NR_FLOOR);
    if pts.len() == 1 {
        // One step cannot tell the two terms apart: the same strength everywhere.
        let a = pts[0].1 / (pts[0].0 + floor);
        return (a.max(0.0), (a * floor).max(0.0));
    }
    let (mut a, mut b) = (0.0f64, 0.0f64);
    for pass in 0..3 {
        let (mut sw, mut sx, mut st, mut sxx, mut sxt) = (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64);
        for &(y, t, n) in pts {
            let t_w = t.max(1e-14);
            let fit = a * y + b;
            let trust = if pass == 0 || fit <= 0.0 { 1.0 } else { (fit / t_w).min(1.0).powi(2) };
            let w = n * trust / (t_w * t_w);
            sw += w;
            sx += w * y;
            st += w * t;
            sxx += w * y * y;
            sxt += w * y * t;
        }
        let det = sw * sxx - sx * sx;
        a = if det > 1e-12 * sw * sxx { (sw * sxt - sx * st) / det } else { -1.0 };
        b = (st - a * sx) / sw;
        if a < 0.0 {
            a = 0.0;
            b = st / sw;
        } else if b < 0.0 {
            b = 0.0;
            a = if sxx > 0.0 { sxt / sxx } else { 0.0 };
        }
    }
    (a.max(0.0), b.max(0.0))
}

/// Half stop of brightness a cell falls in: steps of `y + NR_FLOOR` from the
/// floor (2^-9.4) up.
const NOISE_BINS: usize = 18;
fn noise_bin(y: f32) -> usize {
    ((2.0 * (y + NR_FLOOR).log2()).floor() as i32 + 19).clamp(0, NOISE_BINS as i32 - 1) as usize
}

/// The coarse bands change too slowly for a [`NOISE_CELL`] cell to hold a fair
/// sample, so their cells are taken together, this many a side (luminance and
/// colour alike).
const NOISE_POOL: [u32; NR_LEVELS] = [1, 1, 1, 2, 4];

/// One band's cell statistics (`cw` × `ch` cells of `[brightness, v0, v1, _]`),
/// `pool` cells a side taken together and sorted into half stops of
/// brightness. `luminance` turns a pooled cell's first value into luminance.
fn pooled_noise_bins(stats: &[[f32; 4]], cw: u32, ch: u32, pool: u32, luminance: impl Fn(f32) -> f32) -> Vec<Vec<(f32, [f32; 2])>> {
    let (pw, ph) = (cw / pool, ch / pool);
    let mut bins: Vec<Vec<(f32, [f32; 2])>> = vec![Vec::new(); NOISE_BINS];
    if stats.len() != (cw * ch) as usize {
        return bins;
    }
    for py in 0..ph {
        for px in 0..pw {
            let mut acc = [0.0f32; 3];
            for y in 0..pool {
                for x in 0..pool {
                    let st = stats[((py * pool + y) * cw + px * pool + x) as usize];
                    acc = [acc[0] + st[0], acc[1] + st[1], acc[2] + st[2]];
                }
            }
            let n = (pool * pool) as f32;
            let (y, v) = (luminance(acc[0] / n), [acc[1] / n, acc[2] / n]);
            if y.is_finite() && v[0].is_finite() && v[1].is_finite() && (0.0..=NOISE_MAX_LUMA).contains(&y) {
                bins[noise_bin(y)].push((y, v));
            }
        }
    }
    bins
}

/// Per brightness step with enough cells: the median brightness and median
/// variance of channel `c` in its quietest cells, the variance corrected by
/// `bias`, and the number of cells.
fn quiet_noise_points(bins: &mut [Vec<(f32, [f32; 2])>], c: usize, min_cells: usize, bias: f32) -> Vec<(f32, f32, f64)> {
    let median = |v: &mut [f32]| -> f32 {
        v.sort_by(f32::total_cmp);
        v[v.len() / 2]
    };
    let mut pts = Vec::new();
    for cells in bins.iter_mut().filter(|b| b.len() >= min_cells) {
        cells.sort_by(|a, b| a.1[c].total_cmp(&b.1[c]));
        let quiet = &cells[..((cells.len() as f32 * NOISE_QUIET_SHARE).ceil() as usize).max(5)];
        let mut ys: Vec<f32> = quiet.iter().map(|q| q.0).collect();
        let mut vs: Vec<f32> = quiet.iter().map(|q| q.1[c]).collect();
        pts.push((median(&mut ys), median(&mut vs) / bias, cells.len() as f64));
    }
    pts
}

/// The noise model of a picture from the cell statistics of each band
/// ([`noise_stats_cpu`], `cw` × `ch` cells each), or `None` when the finest
/// band cannot be read. Texture reads as noise, so per half stop of
/// brightness only the quietest cells count; a line through those steps, in
/// the form photon noise plus dark noise takes, is the model. A coarse band
/// that cannot be read follows the finer one.
pub fn fit_noise_model(stats: &[Vec<[f32; 4]>; NR_LEVELS], cw: u32, ch: u32) -> Option<NoiseModel> {
    let mut bands = [[0.0f32; 2]; NR_LEVELS];
    for k in 0..NR_LEVELS {
        let pool = NOISE_POOL[k];
        let mut bins = pooled_noise_bins(&stats[k], cw, ch, pool, |s| s * s - NR_FLOOR);
        let min_cells = (NOISE_MIN_CELLS / pool as usize).max(8);
        // One point per brightness step: (luminance, variance · (y + floor), cells).
        let pts: Vec<(f64, f64, f64)> = quiet_noise_points(&mut bins, 0, min_cells, NOISE_QUIET_BIAS[k])
            .into_iter()
            .map(|(y, v, n)| (f64::from(y), f64::from(v) * f64::from(y + NR_FLOOR), n))
            .collect();
        bands[k] = match (pts.is_empty(), k) {
            (true, 0) => return None,
            (true, _) => bands[k - 1].map(|v| v * NR_BAND_FALLOFF),
            (false, _) => {
                let (a, b) = fit_noise_line(&pts);
                [a.max(0.0) as f32, b.max(0.0) as f32]
            }
        };
    }
    Some(NoiseModel { bands })
}

/// How much of a luminance band the denoiser keeps at a pixel. The band's
/// energy over the pixel and its eight neighbours at the band's spacing, in
/// units of the noise (each tap against the noise at its own brightness),
/// is about one where there is only noise; then nothing is kept once the
/// threshold `k_band` passes one. A strong edge or texture carries many times
/// that and is kept whole, without the loss a soft threshold takes from it; a
/// lone noise spike shares its energy with eight quiet neighbours and goes.
///
/// The next coarser band (`parent`: the level below `coarse` and that band's
/// noise) is weighed in at the same taps, [`NR_PARENT_WEIGHT`] to one: a
/// feature reaches into the bands either side of the one holding most of it,
/// and this keeps what it leaves in the finer one.
///
/// Detail (`reach`) lowers the threshold only as far as the neighbourhood
/// holds more than noise, so flat areas come out equally clean at any Detail.
#[allow(clippy::too_many_arguments)]
fn nr_band_gain_cpu(
    fine: &[[f32; 4]],
    coarse: &[[f32; 4]],
    parent: Option<(&[[f32; 4]], [f32; 2])>,
    (w, h): (u32, u32),
    step: i32,
    [a, b]: [f32; 2],
    k_band: f32,
    reach: f32,
    (x, y): (i32, i32),
) -> f32 {
    let (wi, hi) = (w as i32, h as i32);
    let var = |[a, b]: [f32; 2], c: f32| {
        let yq = (c * c - NR_FLOOR).max(0.0);
        ((a * yq + b) / (yq + NR_FLOOR)).max(NR_VAR_FLOOR)
    };
    let (mut e, mut ep) = (0.0f32, 0.0f32);
    for dy in -1..=1 {
        for dx in -1..=1 {
            let j = ((y + dy * step).clamp(0, hi - 1) * wi + (x + dx * step).clamp(0, wi - 1)) as usize;
            let (f, c) = (fine[j][0], coarse[j][0]);
            e += (f - c) * (f - c) / var([a, b], c);
            if let Some((pc, pab)) = parent {
                let q = pc[j][0];
                ep += (c - q) * (c - q) / var(pab, q);
            }
        }
    }
    let e = if parent.is_some() { (e + NR_PARENT_WEIGHT * ep) * (1.0 / (9.0 * (1.0 + NR_PARENT_WEIGHT))) } else { e * (1.0 / 9.0) };
    let coh = ((e - NR_COHERENT_ENERGY) / (e + NR_COHERENT_ENERGY)).clamp(0.0, 1.0);
    let k = k_band * (1.0 - reach * coh);
    (1.0 - k * k / e.max(1e-12)).max(0.0)
}

/// A pixel `px` rebuilt at the denoised luminance: `s_out` the denoised value
/// in the square-root domain, `s_base` the pyramid's coarsest level there.
/// Luminance comes out exactly `y_out` for every pixel, black ones included.
/// Well above the noise the pixel keeps its colour (its RGB scaled by
/// `y_out / y0`); near black, where `y0` is mostly noise, the change is added
/// to all three channels alike, which leaves the pixel's colour noise to the
/// colour denoiser instead of turning it into a cast.
#[inline]
fn nr_luma_reconstruct_px(px: [f32; 3], s_out: f32, s_base: f32, bands: &[[f32; 2]; NR_LEVELS]) -> [f32; 3] {
    let y0 = dot3(px, LUMA);
    let y_out = (s_out * s_out - NR_FLOOR).max(0.0);
    let y_loc = (s_base * s_base - NR_FLOOR).max(0.0);
    let sig = nr_luma_sigma(bands, y_loc);
    let w = sstep(NR_RATIO_FROM * sig, NR_RATIO_FULL * sig, y_out);
    let t = 1.0 + w * ((y_out / y0.max(sig)).min(NR_RATIO_MAX) - 1.0);
    let add = y_out - t * y0;
    [px[0] * t + add, px[1] * t + add, px[2] * t + add]
}

/// `rgb` of luminance `y` with no channel below zero: what reaches past black
/// is taken from its colour, not its luminance. A channel clipped on its own
/// would lift that channel's mean, and the noisiest channels (red and blue)
/// most: a violet cast in the shadows. Left alone where `y` itself is negative.
#[inline]
fn nr_nonneg(rgb: [f32; 3], y: f32) -> [f32; 3] {
    let lo = rgb[0].min(rgb[1]).min(rgb[2]);
    if lo >= 0.0 || y < 0.0 {
        return rgb;
    }
    let k = y / (y - lo);
    [y + (rgb[0] - y) * k, y + (rgb[1] - y) * k, y + (rgb[2] - y) * k]
}

// ---- Colour noise ------------------------------------------------------------------

/// Levels of the colour denoiser's pyramid: bands at 1, 2, 4, 8 and 16 px.
/// Colour noise is coarse, far more than luminance noise: the blotches that
/// spoil a high ISO picture are the last two.
pub const CNR_LEVELS: usize = 5;
/// Colour 100 as a multiple of the measured noise. A band is kept where its
/// energy around a pixel passes the square of the setting's multiple.
pub const CNR_SIGMAS_AT_100: f32 = 2.5;
/// Cells taken together per band, as for luminance.
const CNR_POOL: [u32; CNR_LEVELS] = NOISE_POOL;
/// As [`NOISE_QUIET_BIAS`], with the cells pooled as above (white noise,
/// measured by `colour_noise_tests`).
const CNR_QUIET_BIAS: [f32; CNR_LEVELS] = [0.95, 0.90, 0.80, 0.80, 0.80];
/// A band no brightness step could be read for is taken from the next finer
/// one at this share: real colour noise falls by about half per octave.
const CNR_BAND_FALLOFF: f32 = 0.5;
/// Smallest variance a band is weighed against: a picture with no noise at all
/// then keeps every band.
const CNR_VAR_FLOOR: f32 = 1e-12;
/// The smoothed colour fades to grey below this many, and is whole above this
/// many, standard deviations of a pixel's colour noise ([`cnr_reconstruct`]).
const CNR_SHADOW_FROM: f32 = 0.25;
/// Weight of the next coarser band's energy in a colour band's decision
/// ([`cnr_band_gain_cpu`]), the band's own being one.
const CNR_PARENT_WEIGHT: f32 = 1.0;
const CNR_SHADOW_FULL: f32 = 1.0;

/// One band of [`ChromaNoiseModel`]: `[a, b]` of `R − G` and of `B − G`.
pub type ChromaBandNoise = [[f32; 2]; 2];

/// How strong a picture's colour noise is: per band of the colour denoiser
/// and per opponent channel (`R − G`, `B − G`, scene-linear), the variance at
/// luminance `y` is `a · y + b`, photon noise and what the sensor adds in the
/// dark. Measured from the picture like [`NoiseModel`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChromaNoiseModel {
    /// `[band][channel] = [a, b]`.
    pub bands: [ChromaBandNoise; CNR_LEVELS],
}

impl ChromaNoiseModel {
    /// For a picture too small or too uniform to measure: the colour noise of
    /// a high ISO.
    pub const ASSUMED: ChromaNoiseModel = {
        const A: f32 = 6e-4;
        const SHARE: [f32; CNR_LEVELS] = [1.0, 0.9, 0.45, 0.2, 0.09];
        let mut bands = [[[0.0f32; 2]; 2]; CNR_LEVELS];
        let mut k = 0;
        while k < CNR_LEVELS {
            let a = A * SHARE[k];
            bands[k] = [[a, a * NR_FLOOR], [a, a * NR_FLOOR]];
            k += 1;
        }
        ChromaNoiseModel { bands }
    };

    /// A pixel's colour noise, `R − G` and `B − G` and all bands together, as
    /// the line `[a, b]` of its variance `a · y + b` in luminance `y`.
    pub fn pixel_noise_line(&self) -> [f32; 2] {
        let mut ab = [0.0f32; 2];
        for band in &self.bands {
            for [a, b] in band {
                ab = [ab[0] + a, ab[1] + b];
            }
        }
        ab
    }

    /// Variance of `channel`'s noise in `band` at luminance `y`.
    #[inline]
    pub fn variance(&self, band: usize, channel: usize, y: f32) -> f32 {
        let [a, b] = self.bands[band][channel];
        (a * y.max(0.0) + b).max(CNR_VAR_FLOOR)
    }
}

/// The picture as the colour denoiser sees it: `[R − G, B − G, luminance]`,
/// scene-linear. Linear, so that smoothing it keeps an area's mean colour.
#[inline]
fn cnr_opponent(p: [f32; 4]) -> [f32; 4] {
    [p[0] - p[1], p[2] - p[1], dot3([p[0], p[1], p[2]], LUMA), 1.0]
}

/// Per [`NOISE_CELL`] cell of one band of the colour pyramid (`fine` a level,
/// `coarse` the next): the mean luminance of the coarser level and the mean
/// square of each opponent channel's band.
pub fn chroma_noise_stats_cpu(fine: &[[f32; 4]], coarse: &[[f32; 4]], width: u32, height: u32) -> (Vec<[f32; 4]>, u32, u32) {
    let (cw, ch) = (width / NOISE_CELL, height / NOISE_CELL);
    let n = (NOISE_CELL * NOISE_CELL) as f32;
    let mut out = Vec::with_capacity((cw * ch) as usize);
    for cy in 0..ch {
        for cx in 0..cw {
            let mut acc = [0.0f32; 3];
            for y in 0..NOISE_CELL {
                let row = ((cy * NOISE_CELL + y) * width + cx * NOISE_CELL) as usize;
                for x in 0..NOISE_CELL as usize {
                    let (f, c) = (fine[row + x], coarse[row + x]);
                    acc[0] += c[2];
                    acc[1] += (f[0] - c[0]) * (f[0] - c[0]);
                    acc[2] += (f[1] - c[1]) * (f[1] - c[1]);
                }
            }
            out.push([acc[0] / n, acc[1] / n, acc[2] / n, 0.0]);
        }
    }
    (out, cw, ch)
}

/// The colour noise model from the cell statistics of each band
/// ([`chroma_noise_stats_cpu`], `cw` × `ch` cells each). Always answers: a
/// band that cannot be read follows the finer one, a picture that cannot be
/// read at all gets [`ChromaNoiseModel::ASSUMED`].
pub fn fit_chroma_noise_model(stats: &[Vec<[f32; 4]>; CNR_LEVELS], cw: u32, ch: u32) -> ChromaNoiseModel {
    let mut model = ChromaNoiseModel::ASSUMED;
    for k in 0..CNR_LEVELS {
        // The band's cells, pooled, sorted into half stops of brightness.
        let pool = CNR_POOL[k];
        let mut bins = pooled_noise_bins(&stats[k], cw, ch, pool, |y| y);
        let min_cells = (NOISE_MIN_CELLS / pool as usize).max(8);
        let mut read = [None; 2];
        for (c, slot) in read.iter_mut().enumerate() {
            let pts: Vec<(f64, f64, f64)> = quiet_noise_points(&mut bins, c, min_cells, CNR_QUIET_BIAS[k])
                .into_iter()
                .map(|(y, v, n)| (f64::from(y), f64::from(v), n))
                .collect();
            if !pts.is_empty() {
                let (a, b) = fit_noise_line(&pts);
                *slot = Some([a as f32, b as f32]);
            }
        }
        for c in 0..2 {
            model.bands[k][c] = match (read[c], k) {
                (Some(ab), _) => ab,
                // Nothing to read in the finest band: nothing to go by at all.
                (None, 0) => return ChromaNoiseModel::ASSUMED,
                (None, _) => model.bands[k - 1][c].map(|v| v * CNR_BAND_FALLOFF),
            };
        }
    }
    model
}

/// How much of a band the colour denoiser keeps at each pixel: the band's
/// energy in both opponent channels over the pixel and its eight neighbours at
/// the band's spacing, in units of the noise, against the setting. Where there
/// is only noise the energy is about one and nothing is kept; colour that
/// really changes carries many times that and is kept whole.
///
/// The next coarser band (`parent`: the level below `coarse` and that band's
/// noise) counts too, [`CNR_PARENT_WEIGHT`] to one, as for luminance. Next to a
/// strong colour edge the coarse levels hold the edge's colour spread out over
/// 16 px and more, and the finer bands are what takes it back: dropped as
/// noise there, they would let a red patch bleed into the grey beside it.
#[allow(clippy::too_many_arguments)]
fn cnr_band_gain_cpu(
    fine: &[[f32; 4]],
    coarse: &[[f32; 4]],
    parent: Option<(&[[f32; 4]], &ChromaBandNoise)>,
    (w, h): (u32, u32),
    step: i32,
    noise: &ChromaBandNoise,
    sig: f32,
    (x, y): (i32, i32),
) -> f32 {
    let (wi, hi) = (w as i32, h as i32);
    let var = |[a, b]: [f32; 2], yl: f32| (a * yl.max(0.0) + b).max(CNR_VAR_FLOOR);
    let (mut e, mut ep) = (0.0f32, 0.0f32);
    for dy in -1..=1 {
        for dx in -1..=1 {
            let j = ((y + dy * step).clamp(0, hi - 1) * wi + (x + dx * step).clamp(0, wi - 1)) as usize;
            let (f, c) = (fine[j], coarse[j]);
            let (d1, d2) = (f[0] - c[0], f[1] - c[1]);
            e += d1 * d1 / var(noise[0], c[2]) + d2 * d2 / var(noise[1], c[2]);
            if let Some((pc, pn)) = parent {
                let q = pc[j];
                let (p1, p2) = (c[0] - q[0], c[1] - q[1]);
                ep += p1 * p1 / var(pn[0], q[2]) + p2 * p2 / var(pn[1], q[2]);
            }
        }
    }
    let e = if parent.is_some() { (e + CNR_PARENT_WEIGHT * ep) / (18.0 * (1.0 + CNR_PARENT_WEIGHT)) } else { e / 18.0 };
    (1.0 - sig * sig / e.max(1e-12)).max(0.0)
}

/// Colour noise reduction. The picture's opponent channels and luminance are
/// split into [`CNR_LEVELS`] bands; each band is kept or dropped per pixel by
/// [`cnr_band_gain_cpu`], luminance by the same measure as colour, which gives
/// a smoothed picture whose colour is right for its own brightness. The result
/// is that colour at the pixel's own, untouched luminance.
fn apply_chroma_noise_reduction_cpu(src: &[[f32; 4]], width: u32, height: u32, col_amt: f32) -> Vec<[f32; 4]> {
    let sig = (col_amt / 100.0) * CNR_SIGMAS_AT_100;
    let mut levels: Vec<Vec<[f32; 4]>> = Vec::with_capacity(CNR_LEVELS + 1);
    levels.push(src.iter().map(|p| cnr_opponent(*p)).collect());
    for k in 0..CNR_LEVELS {
        let next = atrous_plain_step_cpu(&levels[k], width, height, 1 << k);
        levels.push(next);
    }
    let mut cells = (0, 0);
    let stats: [Vec<[f32; 4]>; CNR_LEVELS] = std::array::from_fn(|k| {
        let (st, cw, ch) = chroma_noise_stats_cpu(&levels[k], &levels[k + 1], width, height);
        cells = (cw, ch);
        st
    });
    let model = fit_chroma_noise_model(&stats, cells.0, cells.1);
    let shadow = model.pixel_noise_line();

    let mut acc = vec![[0.0f32; 3]; src.len()];
    for k in 0..CNR_LEVELS {
        let (fine, coarse) = (&levels[k], &levels[k + 1]);
        let parent = (k + 1 < CNR_LEVELS).then(|| (levels[k + 2].as_slice(), &model.bands[k + 1]));
        for y in 0..height as i32 {
            for x in 0..width as i32 {
                let i = (y * width as i32 + x) as usize;
                let g = cnr_band_gain_cpu(fine, coarse, parent, (width, height), 1 << k, &model.bands[k], sig, (x, y));
                for c in 0..3 {
                    acc[i][c] += (fine[i][c] - coarse[i][c]) * g;
                }
            }
        }
    }
    let base = &levels[CNR_LEVELS];
    src.iter()
        .enumerate()
        .map(|(i, px)| {
            let rgb = cnr_reconstruct([px[0], px[1], px[2]], [base[i][0] + acc[i][0], base[i][1] + acc[i][1], base[i][2] + acc[i][2]], shadow);
            [rgb[0], rgb[1], rgb[2], px[3]]
        })
        .collect()
}

/// A pixel from its own colour `px` and the smoothed `[R − G, B − G, luminance]`
/// at it. The smoothed colour is scaled to the pixel's luminance, so a flat
/// area keeps one saturation however its brightness flickers; past twice the
/// smoothed brightness (a star, a glint) the rest is added without colour
/// rather than taking the dark surround's hue with it. No channel comes out
/// below black unless the luminance does ([`nr_nonneg`]).
///
/// Where the smoothed luminance is within [`CNR_SHADOW_FULL`] standard
/// deviations of a pixel's colour noise (`noise`: [`ChromaNoiseModel::pixel_noise_line`])
/// the smoothed colour fades to grey. A picture's channels are cut off at
/// black, and there the noisier red and blue lose more of their noise below it
/// than green: their means rise, and the area's mean colour is violet that the
/// scene does not have.
#[inline]
fn cnr_reconstruct(px: [f32; 3], smooth: [f32; 3], [na, nb]: [f32; 2]) -> [f32; 3] {
    let yd = smooth[2];
    let q = sstep(CNR_SHADOW_FROM, CNR_SHADOW_FULL, yd / (na * yd.max(0.0) + nb).max(CNR_VAR_FLOOR).sqrt());
    let smooth = [smooth[0] * q, smooth[1] * q, yd];
    let g = yd - LUMA[0] * smooth[0] - LUMA[2] * smooth[1];
    let y0 = dot3(px, LUMA);
    let sc = if yd > 1e-5 { (y0 / yd).clamp(0.0, 2.0) } else { 1.0 };
    let rest = y0 - yd * sc;
    nr_nonneg([(g + smooth[0]) * sc + rest, g * sc + rest, (g + smooth[1]) * sc + rest], y0)
}

/// Luminance noise reduction at threshold `sig` (standard deviations of the
/// measured noise) and Detail `reach`. `colour_follows`: the colour denoiser
/// runs next and wants the colour below black as it is.
fn apply_luma_noise_reduction_cpu(cur: &mut [[f32; 4]], width: u32, height: u32, sig: f32, reach: f32, colour_follows: bool) {
    let mut levels: Vec<Vec<[f32; 4]>> = Vec::with_capacity(NR_LEVELS + 1);
    levels.push(
        cur.iter()
            .map(|p| {
                let y = dot3([p[0], p[1], p[2]], LUMA).max(0.0);
                [(y + NR_FLOOR).sqrt(), 0.0, 0.0, 1.0]
            })
            .collect(),
    );
    for k in 0..NR_LEVELS {
        let next = atrous_plain_step_cpu(&levels[k], width, height, 1 << k);
        levels.push(next);
    }
    let mut cells = (0, 0);
    let stats: [Vec<[f32; 4]>; NR_LEVELS] = std::array::from_fn(|k| {
        let (st, cw, ch) = noise_stats_cpu(&levels[k], &levels[k + 1], width, height);
        cells = (cw, ch);
        st
    });
    let model = fit_noise_model(&stats, cells.0, cells.1).unwrap_or(NoiseModel::ASSUMED);
    let mut kept = vec![0.0f32; cur.len()];
    for k in 0..NR_LEVELS {
        let (fine, coarse) = (&levels[k], &levels[k + 1]);
        let parent = (k + 1 < NR_LEVELS).then(|| (levels[k + 2].as_slice(), model.bands[k + 1]));
        for y in 0..height as i32 {
            for x in 0..width as i32 {
                let i = (y * width as i32 + x) as usize;
                let g = nr_band_gain_cpu(fine, coarse, parent, (width, height), 1 << k, model.bands[k], sig * NR_BAND_WEIGHT[k], reach, (x, y));
                kept[i] += (fine[i][0] - coarse[i][0]) * g;
            }
        }
    }
    let base = &levels[NR_LEVELS];
    for (i, px) in cur.iter_mut().enumerate() {
        let rgb = nr_luma_reconstruct_px([px[0], px[1], px[2]], base[i][0] + kept[i], base[i][0], &model.bands);
        // The colour denoiser wants the colour as it is, below black too: it
        // measures `R − G` and `B − G`, which adding to all three keeps.
        let rgb = if colour_follows { rgb } else { nr_nonneg(rgb, dot3(rgb, LUMA)) };
        *px = [rgb[0], rgb[1], rgb[2], px[3]];
    }
}

pub fn apply_noise_reduction_cpu(
    src: &[[f32; 4]],
    width: u32,
    height: u32,
    nr: &NoiseReduction,
) -> Vec<[f32; 4]> {
    let lum_amt = nr.luminance.unwrap_or(0.0).clamp(0.0, 100.0) as f32;
    let col_amt = nr.color.unwrap_or(0.0).clamp(0.0, 100.0) as f32;
    let detail_keep = (nr.detail.unwrap_or(50.0).clamp(0.0, 100.0) / 100.0) as f32;
    if lum_amt <= 0.0 && col_amt <= 0.0 {
        return src.to_vec();
    }

    let mut cur = src.to_vec();

    // 1. Luminance: a five-band à-trous pyramid in the square-root domain,
    //    each band kept by its noise-normalised energy around the pixel.
    if lum_amt > 0.0 {
        let sig = (lum_amt / 100.0) * NR_SIGMAS_AT_100;
        apply_luma_noise_reduction_cpu(&mut cur, width, height, sig, NR_DETAIL_REACH * detail_keep, col_amt > 0.0);
    }

    // 2. Colour noise, against the noise measured in the picture's colour.
    if col_amt > 0.0 {
        cur = apply_chroma_noise_reduction_cpu(&cur, width, height, col_amt);
    }
    cur
}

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

// ---- GPU Spatial Pipelines (`SpatialGpuPass`) -----------------------------------

fn make_storage_tex_fmt(
    device: &wgpu::Device,
    label: &str,
    w: u32,
    h: u32,
    format: wgpu::TextureFormat,
    extra: wgpu::TextureUsages,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING | extra,
        view_formats: &[],
    })
}

fn make_storage_tex(device: &wgpu::Device, label: &str, w: u32, h: u32, extra: wgpu::TextureUsages) -> wgpu::Texture {
    make_storage_tex_fmt(device, label, w, h, wgpu::TextureFormat::Rgba32Float, extra)
}

/// Telemetry for cached spatial measurements (NR noise models and Dehaze airlight).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpatialCacheStats {
    pub nr_luma_model_hits: u64,
    pub nr_luma_model_misses: u64,
    pub nr_chroma_model_hits: u64,
    pub nr_chroma_model_misses: u64,
    pub dehaze_airlight_hits: u64,
    pub dehaze_airlight_misses: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct NrModelCacheKey {
    input_key: [u8; 32],
    width: u32,
    height: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CnrModelCacheKey {
    input_key: [u8; 32],
    width: u32,
    height: u32,
    lum_bits: u32,
    detail_bits: u32,
}

#[derive(Clone, Copy, Debug, Default)]
struct NrModelCache {
    luma: Option<(NrModelCacheKey, NoiseModel)>,
    chroma: Option<(CnrModelCacheKey, ChromaNoiseModel)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DehazeAirlightKey {
    input_key: [u8; 32],
    width: u32,
    height: u32,
    gain_bits: u32,
}

struct DehazeAirlightEntry {
    key: DehazeAirlightKey,
    a_disp: [f32; 3],
    dark_eroded: wgpu::Texture,
}

/// Copies a batch of equal-sized `Rgba32Float` stats textures into a single staging
/// buffer inside `enc`, submits once, and performs a single `device.poll(Wait)`.
fn read_rgba32f_batch<const N: usize>(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    mut enc: wgpu::CommandEncoder,
    textures: &[wgpu::Texture; N],
    w: u32,
    h: u32,
) -> [Vec<[f32; 4]>; N] {
    let row_bytes = (w * 16).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let slice_bytes = u64::from(row_bytes) * u64::from(h);
    let total_bytes = slice_bytes * (N as u64);
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("spatial batch readback"),
        size: total_bytes.max(16),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    for (i, tex) in textures.iter().enumerate() {
        enc.copy_texture_to_buffer(
            tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: slice_bytes * (i as u64),
                    bytes_per_row: Some(row_bytes),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
    }
    queue.submit([enc.finish()]);
    let slice = buf.slice(..);
    slice.map_async(wgpu::MapMode::Read, |r| r.expect("map spatial batch readback"));
    let _ = device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None });
    let out = {
        let mapped = slice.get_mapped_range().expect("mapped spatial batch readback");
        std::array::from_fn(|i| {
            let start = (slice_bytes * (i as u64)) as usize;
            let end = start + slice_bytes as usize;
            let mut v = Vec::with_capacity((w * h) as usize);
            for row in mapped[start..end].chunks(row_bytes as usize).take(h as usize) {
                v.extend_from_slice(bytemuck::cast_slice::<u8, [f32; 4]>(&row[..(w * 16) as usize]));
            }
            v
        })
    };
    buf.unmap();
    out
}

fn make_uniform_buf(device: &wgpu::Device, queue: &wgpu::Queue, u: &SpatialUniforms) -> wgpu::Buffer {
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("spatial uniform"),
        size: std::mem::size_of::<SpatialUniforms>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&buf, 0, bytemuck::bytes_of(u));
    buf
}

fn view(tex: &wgpu::Texture) -> wgpu::TextureView {
    tex.create_view(&wgpu::TextureViewDescriptor::default())
}

pub(crate) fn spatial_wgsl_with_storage(storage_fmt: &str) -> String {
    SPATIAL_WGSL.replace(
        "texture_storage_2d<rgba32float, write>",
        &format!("texture_storage_2d<{storage_fmt}, write>"),
    )
}

type ScratchPoolKey = (u32, u32, wgpu::TextureFormat, wgpu::TextureUsages);
type ScratchPoolMap = std::collections::HashMap<ScratchPoolKey, Vec<wgpu::Texture>>;

/// GPU Stage 2A/2B spatial pipelines mirroring every CPU pass in `spatial.rs`.
pub struct SpatialGpuPass {
    downsample: wgpu::ComputePipeline,
    gauss_h: wgpu::ComputePipeline,
    gauss_v: wgpu::ComputePipeline,
    box_h: wgpu::ComputePipeline,
    box_v: wgpu::ComputePipeline,
    erode_h: wgpu::ComputePipeline,
    erode_v: wgpu::ComputePipeline,
    display_luma: wgpu::ComputePipeline,
    oklab_encode: wgpu::ComputePipeline,
    edge_aware_h: wgpu::ComputePipeline,
    edge_aware_v: wgpu::ComputePipeline,
    atrous_plain_h_r32: wgpu::ComputePipeline,
    atrous_plain_v_r32: wgpu::ComputePipeline,
    atrous_plain_h_f32: wgpu::ComputePipeline,
    atrous_plain_v_f32: wgpu::ComputePipeline,
    dark_channel: wgpu::ComputePipeline,
    dehaze_airlight_bins: wgpu::ComputePipeline,
    dehaze_guide_moments: wgpu::ComputePipeline,
    dehaze_guide_coef: wgpu::ComputePipeline,
    dehaze_apply_f16: wgpu::ComputePipeline,
    adaptive_spread: wgpu::ComputePipeline,
    adaptive_tone_apply: wgpu::ComputePipeline,
    structure_moments: wgpu::ComputePipeline,
    structure_coef: wgpu::ComputePipeline,
    structure_smooth: wgpu::ComputePipeline,
    monochrome_structure_apply: wgpu::ComputePipeline,
    anscombe_fwd_r32: wgpu::ComputePipeline,
    nr_band_stats: wgpu::ComputePipeline,
    nr_band_shrink_r32: wgpu::ComputePipeline,
    nr_luma_reconstruct_f32: wgpu::ComputePipeline,
    nr_luma_reconstruct_f16: wgpu::ComputePipeline,
    cnr_opponent_f32: wgpu::ComputePipeline,
    cnr_stats: wgpu::ComputePipeline,
    cnr_shrink_f32: wgpu::ComputePipeline,
    cnr_reconstruct_f16: wgpu::ComputePipeline,
    moire_apply: wgpu::ComputePipeline,
    sharpen_apply: wgpu::ComputePipeline,
    purple_fringe_apply: wgpu::ComputePipeline,
    clarity_apply: wgpu::ComputePipeline,
    /// Bounded pool of reusable scratch textures keyed by `(w, h, format, extra_usage)`
    /// so heavy spatial passes (NR, Moiré, Clarity, Structure) avoid allocating gigabytes
    /// of transient textures every drag frame.
    scratch_pool: std::sync::Mutex<ScratchPoolMap>,
    /// Cached host-readable `(NoiseModel, ChromaNoiseModel)` keyed independently so
    /// `NoiseModel` is keyed by `(input_key, w, h)` while `ChromaNoiseModel` (measured
    /// on the luma-denoised result) is keyed by `(input_key, w, h, lum_bits, detail_bits)`.
    nr_model_cache: std::sync::Mutex<NrModelCache>,
    /// Cached Dehaze atmospheric airlight + eroded proxy dark channel keyed by pre-dehaze input + gain.
    dehaze_cache: std::sync::Mutex<Option<DehazeAirlightEntry>>,
    cache_stats: std::sync::Mutex<SpatialCacheStats>,
}

impl SpatialGpuPass {
    pub fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("develop spatial"),
            source: wgpu::ShaderSource::Wgsl(SPATIAL_WGSL.into()),
        });
        let r32_src = spatial_wgsl_with_storage("r32float");
        let module_r32 = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("develop spatial r32f"),
            source: wgpu::ShaderSource::Wgsl(r32_src.into()),
        });
        let f16_src = spatial_wgsl_with_storage("rgba16float");
        let module_f16 = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("develop spatial f16"),
            source: wgpu::ShaderSource::Wgsl(f16_src.into()),
        });
        let mk = |m: &wgpu::ShaderModule, entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module: m,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let p = |entry: &str| mk(&module, entry);
        let p_r32 = |entry: &str| mk(&module_r32, entry);
        let p_f16 = |entry: &str| mk(&module_f16, entry);
        Self {
            downsample: p("downsample_rgba"),
            gauss_h: p("gauss_h"),
            gauss_v: p("gauss_v"),
            box_h: p("box_h"),
            box_v: p("box_v"),
            erode_h: p("erode_h"),
            erode_v: p("erode_v"),
            display_luma: p("display_luma"),
            oklab_encode: p("oklab_encode"),
            edge_aware_h: p("edge_aware_h"),
            edge_aware_v: p("edge_aware_v"),
            atrous_plain_h_r32: p_r32("atrous_plain_h"),
            atrous_plain_v_r32: p_r32("atrous_plain_v"),
            atrous_plain_h_f32: p("atrous_plain_h"),
            atrous_plain_v_f32: p("atrous_plain_v"),
            dark_channel: p("dark_channel"),
            dehaze_airlight_bins: p("dehaze_airlight_bins"),
            dehaze_guide_moments: p("dehaze_guide_moments"),
            dehaze_guide_coef: p("dehaze_guide_coef"),
            dehaze_apply_f16: p_f16("dehaze_apply"),
            adaptive_spread: p("adaptive_spread"),
            adaptive_tone_apply: p("adaptive_tone_apply"),
            structure_moments: p("structure_moments"),
            structure_coef: p("structure_coef"),
            structure_smooth: p("structure_smooth"),
            monochrome_structure_apply: p("monochrome_structure_apply"),
            anscombe_fwd_r32: p_r32("anscombe_fwd"),
            nr_band_stats: p("nr_band_stats"),
            nr_band_shrink_r32: p_r32("nr_band_shrink"),
            nr_luma_reconstruct_f32: p("nr_luma_reconstruct"),
            nr_luma_reconstruct_f16: p_f16("nr_luma_reconstruct"),
            cnr_opponent_f32: p("cnr_opponent"),
            cnr_stats: p("cnr_stats"),
            cnr_shrink_f32: p("cnr_shrink"),
            cnr_reconstruct_f16: p_f16("cnr_reconstruct"),
            moire_apply: p("moire_apply"),
            sharpen_apply: p("sharpen_apply"),
            purple_fringe_apply: p("purple_fringe_apply"),
            clarity_apply: p("clarity_apply"),
            scratch_pool: std::sync::Mutex::new(std::collections::HashMap::new()),
            nr_model_cache: std::sync::Mutex::new(NrModelCache::default()),
            dehaze_cache: std::sync::Mutex::new(None),
            cache_stats: std::sync::Mutex::new(SpatialCacheStats::default()),
        }
    }

    pub fn cache_stats(&self) -> SpatialCacheStats {
        self.cache_stats.lock().map(|s| *s).unwrap_or_default()
    }

    /// Returns the most recently cached host-readable `(NoiseModel, ChromaNoiseModel)`.
    pub fn cached_nr_models(&self) -> (Option<NoiseModel>, Option<ChromaNoiseModel>) {
        self.nr_model_cache
            .lock()
            .ok()
            .map(|g| (g.luma.map(|(_, m)| m), g.chroma.map(|(_, m)| m)))
            .unwrap_or((None, None))
    }

    /// Drops cached NR models, Dehaze airlight proxies, and pooled scratch textures
    /// (called when unloading or switching images).
    pub fn clear_caches(&self) {
        if let Ok(mut g) = self.nr_model_cache.lock() {
            *g = NrModelCache::default();
        }
        if let Ok(mut g) = self.dehaze_cache.lock() {
            *g = None;
        }
        if let Ok(mut pool) = self.scratch_pool.lock() {
            pool.clear();
        }
    }

    fn acquire_scratch_fmt(
        &self,
        device: &wgpu::Device,
        label: &str,
        w: u32,
        h: u32,
        format: wgpu::TextureFormat,
        extra: wgpu::TextureUsages,
    ) -> wgpu::Texture {
        if let Ok(mut pool) = self.scratch_pool.lock()
            && let Some(vec) = pool.get_mut(&(w, h, format, extra))
            && let Some(tex) = vec.pop()
        {
            return tex;
        }
        make_storage_tex_fmt(device, label, w, h, format, extra)
    }

    fn recycle_scratch_fmt(
        &self,
        tex: wgpu::Texture,
        w: u32,
        h: u32,
        format: wgpu::TextureFormat,
        extra: wgpu::TextureUsages,
    ) {
        if let Ok(mut pool) = self.scratch_pool.lock() {
            // Keep pool bounded and evict stale dimensions so switching photos never retains old VRAM.
            let total: usize = pool.values().map(Vec::len).sum();
            if total >= 8 && !pool.contains_key(&(w, h, format, extra)) {
                pool.retain(|&(pw, ph, _, _), _| pw == w && ph == h);
            }
            let bucket = pool.entry((w, h, format, extra)).or_default();
            if bucket.len() < 4 {
                bucket.push(tex);
            }
        }
    }

    fn acquire_scratch(&self, device: &wgpu::Device, label: &str, w: u32, h: u32, extra: wgpu::TextureUsages) -> wgpu::Texture {
        self.acquire_scratch_fmt(device, label, w, h, wgpu::TextureFormat::Rgba32Float, extra)
    }

    fn recycle_scratch(&self, tex: wgpu::Texture, w: u32, h: u32, extra: wgpu::TextureUsages) {
        self.recycle_scratch_fmt(tex, w, h, wgpu::TextureFormat::Rgba32Float, extra)
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        pipe: &wgpu::ComputePipeline,
        u: &SpatialUniforms,
        inputs: &[(u32, &wgpu::TextureView)],
        dst: &wgpu::TextureView,
        w: u32,
        h: u32,
    ) {
        let ubuf = make_uniform_buf(device, queue, u);
        let mut entries = Vec::with_capacity(inputs.len() + 2);
        entries.push(wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() });
        for &(slot, v) in inputs {
            entries.push(wgpu::BindGroupEntry { binding: slot, resource: wgpu::BindingResource::TextureView(v) });
        }
        entries.push(wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(dst) });
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipe.get_bind_group_layout(0),
            entries: &entries,
        });
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
        pass.set_pipeline(pipe);
        pass.set_bind_group(0, &bg, &[]);
        pass.dispatch_workgroups(w.div_ceil(16), h.div_ceil(16), 1);
    }

    #[allow(clippy::too_many_arguments)]
    fn run_gauss_aniso(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        src: &wgpu::TextureView,
        w: u32,
        h: u32,
        sigma_x: f32,
        sigma_y: f32,
        mirror: bool,
    ) -> wgpu::Texture {
        let tmp = self.acquire_scratch(device, "sp gauss tmp", w, h, wgpu::TextureUsages::empty());
        let dst = make_storage_tex(device, "sp gauss dst", w, h, wgpu::TextureUsages::empty());
        let m_flag = if mirror { 1.0 } else { 0.0 };
        let u_h = SpatialUniforms {
            dims: [w as f32, h as f32, w as f32, h as f32],
            p0: [sigma_x.max(0.1), m_flag, 0.0, 0.0],
            ..Default::default()
        };
        let u_v = SpatialUniforms {
            dims: [w as f32, h as f32, w as f32, h as f32],
            p0: [sigma_y.max(0.1), m_flag, 0.0, 0.0],
            ..Default::default()
        };
        let tv = view(&tmp);
        let dv = view(&dst);
        Self::dispatch(device, queue, enc, &self.gauss_h, &u_h, &[(1, src)], &tv, w, h);
        Self::dispatch(device, queue, enc, &self.gauss_v, &u_v, &[(1, &tv)], &dv, w, h);
        drop(tv);
        self.recycle_scratch(tmp, w, h, wgpu::TextureUsages::empty());
        dst
    }

    #[allow(clippy::too_many_arguments)]
    fn run_gauss_pyramid(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        src: &wgpu::TextureView,
        w: u32,
        h: u32,
        sigma: f32,
        mirror: bool,
    ) -> (wgpu::Texture, u32, u32) {
        if sigma <= 20.0 || w.min(h) < 32 {
            return (self.run_gauss_aniso(device, queue, enc, src, w, h, sigma, sigma, mirror), w, h);
        }
        let mut cw = w;
        let mut ch = h;
        let mut cur_tex: Option<wgpu::Texture> = None;
        while sigma * (cw.max(ch) as f32 / w.max(h).max(1) as f32) > 20.0 && cw.min(ch) >= 32 {
            let nw = cw.div_ceil(2).max(1);
            let nh = ch.div_ceil(2).max(1);
            let next = match &cur_tex {
                None => self.run_downsample(device, queue, enc, src, cw, ch, nw, nh),
                Some(t) => {
                    let tv = view(t);
                    self.run_downsample(device, queue, enc, &tv, cw, ch, nw, nh)
                }
            };
            cur_tex = Some(next);
            cw = nw;
            ch = nh;
        }
        let sx = sigma * (cw as f32 / w.max(1) as f32);
        let sy = sigma * (ch as f32 / h.max(1) as f32);
        let blurred = match &cur_tex {
            None => self.run_gauss_aniso(device, queue, enc, src, cw, ch, sx, sy, mirror),
            Some(t) => {
                let tv = view(t);
                self.run_gauss_aniso(device, queue, enc, &tv, cw, ch, sx, sy, mirror)
            }
        };
        (blurred, cw, ch)
    }

    #[allow(clippy::too_many_arguments)]
    fn run_gauss(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        src: &wgpu::TextureView,
        w: u32,
        h: u32,
        sigma: f32,
        mirror: bool,
    ) -> wgpu::Texture {
        if sigma <= 20.0 || w.min(h) < 32 {
            return self.run_gauss_aniso(device, queue, enc, src, w, h, sigma, sigma, mirror);
        }
        let (blurred, bw, bh) = self.run_gauss_pyramid(device, queue, enc, src, w, h, sigma, mirror);
        if bw == w && bh == h {
            blurred
        } else {
            let bv = view(&blurred);
            self.run_downsample(device, queue, enc, &bv, bw, bh, w, h)
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn run_box(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        src: &wgpu::TextureView,
        w: u32,
        h: u32,
        radius: i32,
    ) -> wgpu::Texture {
        let tmp = make_storage_tex(device, "sp box tmp", w, h, wgpu::TextureUsages::empty());
        let dst = make_storage_tex(device, "sp box dst", w, h, wgpu::TextureUsages::empty());
        let u = SpatialUniforms {
            dims: [w as f32, h as f32, w as f32, h as f32],
            p0: [radius.clamp(1, 64) as f32, 0.0, 0.0, 0.0],
            ..Default::default()
        };
        let tv = view(&tmp);
        let dv = view(&dst);
        Self::dispatch(device, queue, enc, &self.box_h, &u, &[(1, src)], &tv, w, h);
        Self::dispatch(device, queue, enc, &self.box_v, &u, &[(1, &tv)], &dv, w, h);
        dst
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn run_downsample(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        src: &wgpu::TextureView,
        sw: u32,
        sh: u32,
        dw: u32,
        dh: u32,
    ) -> wgpu::Texture {
        let dst = make_storage_tex(device, "sp proxy", dw, dh, wgpu::TextureUsages::COPY_SRC);
        let u = SpatialUniforms { dims: [sw as f32, sh as f32, dw as f32, dh as f32], ..Default::default() };
        let dv = view(&dst);
        Self::dispatch(device, queue, enc, &self.downsample, &u, &[(1, src)], &dv, dw, dh);
        dst
    }

    #[allow(clippy::too_many_arguments)]
    fn run_edge_aware_step(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        src: &wgpu::TextureView,
        w: u32,
        h: u32,
        step: i32,
        t0: f32,
        t1: f32,
    ) -> wgpu::Texture {
        let tmp = make_storage_tex(device, "sp ea tmp", w, h, wgpu::TextureUsages::empty());
        let dst = make_storage_tex(device, "sp ea dst", w, h, wgpu::TextureUsages::empty());
        let u = SpatialUniforms {
            dims: [w as f32, h as f32, w as f32, h as f32],
            p0: [step as f32, t0, t1, 0.0],
            ..Default::default()
        };
        let tv = view(&tmp);
        let dv = view(&dst);
        Self::dispatch(device, queue, enc, &self.edge_aware_h, &u, &[(1, src)], &tv, w, h);
        Self::dispatch(device, queue, enc, &self.edge_aware_v, &u, &[(1, &tv)], &dv, w, h);
        dst
    }

    /// GPU dark-channel Dehaze with top-0.1% atmospheric airlight and self-guided transmission.
    #[allow(clippy::too_many_arguments)]
    pub fn run_dehaze(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        src_view: &wgpu::TextureView,
        w: u32,
        h: u32,
        dehaze: &Dehaze,
        gain: f32,
    ) -> wgpu::Texture {
        self.run_dehaze_cached(device, queue, src_view, w, h, dehaze, gain, None)
    }

    /// GPU dark-channel Dehaze with optional airlight & eroded dark-channel caching keyed by
    /// `(input_key, w, h, gain.to_bits())` so dragging the Dehaze slider performs 0 readbacks.
    #[allow(clippy::too_many_arguments)]
    pub fn run_dehaze_cached(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        src_view: &wgpu::TextureView,
        w: u32,
        h: u32,
        dehaze: &Dehaze,
        gain: f32,
        cache_key: Option<[u8; 32]>,
    ) -> wgpu::Texture {
        let amount = (dehaze.amount / 100.0).clamp(-1.0, 1.0) as f32;
        let (pw, ph) = proxy_dims(w, h, 512);
        let long = pw.max(ph) as f32;

        let want_key = cache_key.map(|input_key| DehazeAirlightKey {
            input_key,
            width: w,
            height: h,
            gain_bits: gain.to_bits(),
        });

        let cached_stage_a: Option<([f32; 3], wgpu::TextureView)> = want_key.and_then(|k| {
            let guard = self.dehaze_cache.lock().ok()?;
            let entry = guard.as_ref().filter(|e| e.key == k)?;
            Some((entry.a_disp, view(&entry.dark_eroded)))
        });

        let (a_disp, owned_dark_eroded, cached_er_dv) = if let Some((a_disp, er_dv)) = cached_stage_a {
            if let Ok(mut st) = self.cache_stats.lock() {
                st.dehaze_airlight_hits += 1;
            }
            (a_disp, None, Some(er_dv))
        } else {
            if want_key.is_some()
                && let Ok(mut st) = self.cache_stats.lock()
            {
                st.dehaze_airlight_misses += 1;
            }
            // Stage A: compute proxy, dark channel, erode, and 256-bin airlight histogram.
            let bins_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("dehaze airlight bins"),
                size: 1024 * 4,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let bins_read = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("dehaze airlight readback"),
                size: 1024 * 4,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });

            let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("dehaze stage A") });
            enc.clear_buffer(&bins_buf, 0, None);
            let proxy = self.run_downsample(device, queue, &mut enc, src_view, w, h, pw, ph);
            let proxy_v = view(&proxy);
            let dark = make_storage_tex(device, "dehaze dark", pw, ph, wgpu::TextureUsages::empty());
            let dark_v = view(&dark);
            let u_p = SpatialUniforms {
                dims: [pw as f32, ph as f32, pw as f32, ph as f32],
                p0: [gain, 0.0, 0.0, 0.0],
                ..Default::default()
            };
            Self::dispatch(device, queue, &mut enc, &self.dark_channel, &u_p, &[(1, &proxy_v)], &dark_v, pw, ph);

            let erode_r = (long * 0.007).round().max(1.0) as i32;
            let er_tmp = make_storage_tex(device, "dehaze er tmp", pw, ph, wgpu::TextureUsages::empty());
            let dark_eroded = make_storage_tex(device, "dehaze er dst", pw, ph, wgpu::TextureUsages::empty());
            let er_tv = view(&er_tmp);
            let er_dv = view(&dark_eroded);
            let u_er = SpatialUniforms {
                dims: [pw as f32, ph as f32, pw as f32, ph as f32],
                p0: [erode_r as f32, 0.0, 0.0, 0.0],
                ..Default::default()
            };
            // Smallest over the patch, then largest over the same patch (see `apply_dehaze_cpu`).
            let er_mid = make_storage_tex(device, "dehaze er mid", pw, ph, wgpu::TextureUsages::empty());
            let er_mv = view(&er_mid);
            let u_grow = SpatialUniforms { p0: [erode_r as f32, 1.0, 0.0, 0.0], ..u_er };
            Self::dispatch(device, queue, &mut enc, &self.erode_h, &u_er, &[(1, &dark_v)], &er_tv, pw, ph);
            Self::dispatch(device, queue, &mut enc, &self.erode_v, &u_er, &[(1, &er_tv)], &er_mv, pw, ph);
            Self::dispatch(device, queue, &mut enc, &self.erode_h, &u_grow, &[(1, &er_mv)], &er_tv, pw, ph);
            Self::dispatch(device, queue, &mut enc, &self.erode_v, &u_grow, &[(1, &er_tv)], &er_dv, pw, ph);

            // Airlight bins pass
            let ubuf = make_uniform_buf(device, queue, &u_p);
            let bg_bins = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("dehaze bins bg"),
                layout: &self.dehaze_airlight_bins.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&proxy_v) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&er_dv) },
                    wgpu::BindGroupEntry { binding: 7, resource: bins_buf.as_entire_binding() },
                ],
            });
            {
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
                pass.set_pipeline(&self.dehaze_airlight_bins);
                pass.set_bind_group(0, &bg_bins, &[]);
                pass.dispatch_workgroups(pw.div_ceil(16), ph.div_ceil(16), 1);
            }
            enc.copy_buffer_to_buffer(&bins_buf, 0, &bins_read, 0, 1024 * 4);
            queue.submit([enc.finish()]);

            let slice = bins_read.slice(..);
            slice.map_async(wgpu::MapMode::Read, |r| r.expect("map dehaze bins"));
            let _ = device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None });
            let mut bins = [0u32; 1024];
            {
                let mapped = slice.get_mapped_range().expect("mapped dehaze bins");
                bins.copy_from_slice(bytemuck::cast_slice(&mapped));
            }
            bins_read.unmap();

            let a_disp = resolve_airlight_from_bins(&bins, pw * ph);
            if let Some(k) = want_key
                && let Ok(mut guard) = self.dehaze_cache.lock()
            {
                *guard = Some(DehazeAirlightEntry { key: k, a_disp, dark_eroded });
                (a_disp, None, Some(er_dv))
            } else {
                drop(er_dv);
                (a_disp, Some(dark_eroded), None)
            }
        };

        let a_mean = ((a_disp[0] + a_disp[1] + a_disp[2]) / 3.0).max(0.3);
        let owned_er_dv = owned_dark_eroded.as_ref().map(view);
        let er_dv_ref = cached_er_dv.as_ref().or(owned_er_dv.as_ref()).expect("dark_eroded view");

        // Stage B: self-guided transmission refinement + full-res apply (0 readbacks!).
        let mut enc2 = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("dehaze stage B") });
        let guided_ab = if amount >= 0.0 {
            let mom = make_storage_tex(device, "dehaze mom", pw, ph, wgpu::TextureUsages::empty());
            let mom_v = view(&mom);
            let u_mom = SpatialUniforms {
                dims: [pw as f32, ph as f32, pw as f32, ph as f32],
                p0: [amount, a_mean, 0.0, 0.0],
                ..Default::default()
            };
            Self::dispatch(device, queue, &mut enc2, &self.dehaze_guide_moments, &u_mom, &[(1, er_dv_ref)], &mom_v, pw, ph);
            let gr = (long * 0.015).round().max(2.0) as i32;
            let mean_m = self.run_box(device, queue, &mut enc2, &mom_v, pw, ph, gr);
            let mean_mv = view(&mean_m);
            let coef = make_storage_tex(device, "dehaze coef", pw, ph, wgpu::TextureUsages::empty());
            let coef_v = view(&coef);
            let u_c = SpatialUniforms {
                dims: [pw as f32, ph as f32, pw as f32, ph as f32],
                p0: [0.01, 0.0, 0.0, 0.0],
                ..Default::default()
            };
            Self::dispatch(device, queue, &mut enc2, &self.dehaze_guide_coef, &u_c, &[(1, &mean_mv)], &coef_v, pw, ph);
            self.run_box(device, queue, &mut enc2, &coef_v, pw, ph, gr)
        } else {
            make_storage_tex(device, "dehaze dummy ab", 1, 1, wgpu::TextureUsages::empty())
        };
        let ab_v = view(&guided_ab);
        let out = make_storage_tex_fmt(
            device,
            "dehaze out",
            w,
            h,
            wgpu::TextureFormat::Rgba16Float,
            wgpu::TextureUsages::COPY_SRC,
        );
        let out_v = view(&out);
        let u_app = SpatialUniforms {
            dims: [w as f32, h as f32, w as f32, h as f32],
            p0: [amount, a_disp[0], a_disp[1], a_disp[2]],
            p1: [gain, 0.0, 0.0, 0.0],
            ..Default::default()
        };
        Self::dispatch(device, queue, &mut enc2, &self.dehaze_apply_f16, &u_app, &[(1, src_view), (2, &ab_v)], &out_v, w, h);
        queue.submit([enc2.finish()]);
        out
    }

    /// GPU Silver-Efex 4-blur 9-knot `AdaptiveTone`.
    #[allow(clippy::too_many_arguments)]
    pub fn encode_adaptive_tone(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        origin_view: Option<&wgpu::TextureView>,
        w: u32,
        h: u32,
        tone: &AdaptiveTone,
    ) -> wgpu::Texture {
        let basis_view = origin_view.unwrap_or(src_view);
        let (pw, ph) = proxy_dims(w, h, 768);
        let proxy = self.run_downsample(device, queue, enc, basis_view, w, h, pw, ph);
        let proxy_v = view(&proxy);
        let luma = make_storage_tex(device, "ad luma", pw, ph, wgpu::TextureUsages::empty());
        let luma_v = view(&luma);
        let u_p = SpatialUniforms { dims: [pw as f32, ph as f32, pw as f32, ph as f32], ..Default::default() };
        Self::dispatch(device, queue, enc, &self.display_luma, &u_p, &[(1, &proxy_v)], &luma_v, pw, ph);

        let long = f64::from(pw.max(ph));
        let (wide, _, _) = self.run_gauss_pyramid(device, queue, enc, &luma_v, pw, ph, (ADAPTIVE_WIDE * long).max(0.5) as f32, true);
        let (narrow, _, _) = self.run_gauss_pyramid(device, queue, enc, &luma_v, pw, ph, (ADAPTIVE_NARROW * long).max(0.5) as f32, true);
        let near = self.run_gauss(device, queue, enc, &luma_v, pw, ph, (ADAPTIVE_NEAR * long).max(0.5) as f32, true);
        let near_v = view(&near);

        let sq = make_storage_tex(device, "ad sq", pw, ph, wgpu::TextureUsages::empty());
        let sq_v = view(&sq);
        Self::dispatch(device, queue, enc, &self.adaptive_spread, &u_p, &[(1, &luma_v), (2, &near_v)], &sq_v, pw, ph);
        let spread = self.run_gauss(device, queue, enc, &sq_v, pw, ph, (2.0 * ADAPTIVE_NEAR * long).max(1.0) as f32, true);

        let (cs, cw, cc, cn) = bake_adaptive_curves(tone);
        let u_app = SpatialUniforms {
            dims: [w as f32, h as f32, w as f32, h as f32],
            p0: [ADAPTIVE_TEXTURE_LIMIT, 0.0, 0.0, 0.0],
            s0: [cs[1], cs[2], cs[3], cs[4]],
            s1: [cs[5], cs[6], cs[7], 0.0],
            w0: [cw[1], cw[2], cw[3], cw[4]],
            w1: [cw[5], cw[6], cw[7], 0.0],
            c0: [cc[1], cc[2], cc[3], cc[4]],
            c1: [cc[5], cc[6], cc[7], 0.0],
            n0: [cn[1], cn[2], cn[3], cn[4]],
            n1: [cn[5], cn[6], cn[7], 0.0],
            ..Default::default()
        };
        let out = make_storage_tex(device, "ad out", w, h, wgpu::TextureUsages::COPY_SRC);
        let out_v = view(&out);
        let wv = view(&wide);
        let nv = view(&narrow);
        let sv = view(&spread);
        Self::dispatch(
            device,
            queue,
            enc,
            &self.adaptive_tone_apply,
            &u_app,
            &[(1, src_view), (2, &wv), (3, &nv), (4, &near_v), (5, &sv)],
            &out_v,
            w,
            h,
        );
        out
    }

    /// GPU Monochrome 7-step paired-tap à-trous + `smoothedBase` + `FineStructure`.
    #[allow(clippy::too_many_arguments)]
    pub fn encode_monochrome_structure(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        origin_view: Option<&wgpu::TextureView>,
        w: u32,
        h: u32,
        mono: &Monochrome,
    ) -> wgpu::Texture {
        let before_view = origin_view.unwrap_or(src_view);
        let sh_u = (mono.structure_shadows.clamp(-100.0, 100.0) / 100.0) as f32;
        let mid_u = (mono.structure_midtones.clamp(-100.0, 100.0) / 100.0) as f32;
        let hi_u = (mono.structure_highlights.clamp(-100.0, 100.0) / 100.0) as f32;
        let master_u = (mono.structure.clamp(-100.0, 100.0) / 100.0) as f32;
        let fine_u = (mono.fine_structure.clamp(-100.0, 100.0) / 100.0) as f32;
        let has_broad = sh_u != 0.0 || mid_u != 0.0 || hi_u != 0.0 || master_u != 0.0;
        let has_fine = fine_u != 0.0;

        let dummy = make_storage_tex(device, "mono dummy", 1, 1, wgpu::TextureUsages::empty());
        let broad_packed = if has_broad {
            let (pw, ph) = proxy_dims(w, h, STRUCTURE_FRAME as u32);
            let proxy = self.run_downsample(device, queue, enc, before_view, w, h, pw, ph);
            let proxy_v = view(&proxy);
            let luma = make_storage_tex(device, "mono luma", pw, ph, wgpu::TextureUsages::empty());
            let luma_v = view(&luma);
            let u_p = SpatialUniforms { dims: [pw as f32, ph as f32, pw as f32, ph as f32], ..Default::default() };
            Self::dispatch(device, queue, enc, &self.display_luma, &u_p, &[(1, &proxy_v)], &luma_v, pw, ph);

            let unit_px = f64::from(pw.max(ph)) / STRUCTURE_FRAME;
            let px_steps = edge_aware_step_list(&STRUCTURE_STEPS, unit_px, pw, ph);
            let mut cur_tex: Option<wgpu::Texture> = None;
            for step in px_steps {
                let next = match &cur_tex {
                    None => self.run_edge_aware_step(device, queue, enc, &luma_v, pw, ph, step, STRUCTURE_EDGE_TEX, STRUCTURE_EDGE_MAX),
                    Some(t) => {
                        let tv = view(t);
                        self.run_edge_aware_step(device, queue, enc, &tv, pw, ph, step, STRUCTURE_EDGE_TEX, STRUCTURE_EDGE_MAX)
                    }
                };
                cur_tex = Some(next);
            }
            let top_v = cur_tex.as_ref().map(view);
            let top_ref = top_v.as_ref().unwrap_or(&luma_v);

            // smoothedBase guided pass (stores .x = smooth_top, .y = luma)
            let window = (STRUCTURE_SMOOTH_WINDOW * unit_px).max(0.5) as f32;
            let centre = (STRUCTURE_SMOOTH_CENTRE * unit_px).max(1.0) as f32;
            let wide = self.run_gauss(device, queue, enc, &luma_v, pw, ph, centre, false);
            let wide_v = view(&wide);
            let mom = make_storage_tex(device, "mono mom", pw, ph, wgpu::TextureUsages::empty());
            let mom_v = view(&mom);
            Self::dispatch(device, queue, enc, &self.structure_moments, &u_p, &[(1, &luma_v), (2, top_ref), (3, &wide_v)], &mom_v, pw, ph);
            let bm = self.run_gauss(device, queue, enc, &mom_v, pw, ph, window, false);
            let bm_v = view(&bm);
            let coef = make_storage_tex(device, "mono coef", pw, ph, wgpu::TextureUsages::empty());
            let coef_v = view(&coef);
            let u_c = SpatialUniforms {
                dims: [pw as f32, ph as f32, pw as f32, ph as f32],
                p0: [STRUCTURE_SMOOTH_FLAT * STRUCTURE_SMOOTH_FLAT, 0.0, 0.0, 0.0],
                ..Default::default()
            };
            Self::dispatch(device, queue, enc, &self.structure_coef, &u_c, &[(1, &bm_v)], &coef_v, pw, ph);
            let ab = self.run_gauss(device, queue, enc, &coef_v, pw, ph, window, false);
            let ab_v = view(&ab);
            let smooth = make_storage_tex(device, "mono smooth", pw, ph, wgpu::TextureUsages::empty());
            let smooth_v = view(&smooth);
            Self::dispatch(device, queue, enc, &self.structure_smooth, &u_p, &[(1, &luma_v), (2, &wide_v), (3, &ab_v)], &smooth_v, pw, ph);
            Some(smooth)
        } else {
            None
        };

        let (fine_f0, fine_f1, fine_active) = if has_fine {
            let (pw, ph) = proxy_dims(w, h, FINE_LONG_EDGE as u32);
            let proxy = self.run_downsample(device, queue, enc, before_view, w, h, pw, ph);
            let proxy_v = view(&proxy);
            let luma = make_storage_tex(device, "mono fine luma", pw, ph, wgpu::TextureUsages::empty());
            let luma_v = view(&luma);
            let u_p = SpatialUniforms { dims: [pw as f32, ph as f32, pw as f32, ph as f32], ..Default::default() };
            Self::dispatch(device, queue, enc, &self.display_luma, &u_p, &[(1, &proxy_v)], &luma_v, pw, ph);

            let unit_px = f64::from(pw) / f64::from(w.max(1));
            let px_steps = edge_aware_step_list(&FINE_STEPS, unit_px, pw, ph);
            let mut bases: Vec<wgpu::Texture> = Vec::with_capacity(px_steps.len());
            for step in px_steps {
                let next = match bases.last() {
                    None => self.run_edge_aware_step(device, queue, enc, &luma_v, pw, ph, step, FINE_EDGE_TEX, FINE_EDGE_MAX),
                    Some(prev) => {
                        let pv = view(prev);
                        self.run_edge_aware_step(device, queue, enc, &pv, pw, ph, step, FINE_EDGE_TEX, FINE_EDGE_MAX)
                    }
                };
                bases.push(next);
            }
            if bases.len() >= 2 {
                let f1 = bases.pop().expect("fine_structure bases has at least 2 entries");
                let f0 = bases.remove(0);
                (Some(f0), Some(f1), true)
            } else if let Some(f1) = bases.pop() {
                (Some(luma), Some(f1), true)
            } else {
                (None, None, false)
            }
        } else {
            (None, None, false)
        };

        let dv = view(&dummy);
        let bt_v = broad_packed.as_ref().map(view);
        let f0_v = fine_f0.as_ref().map(view);
        let f1_v = fine_f1.as_ref().map(view);

        let u_app = SpatialUniforms {
            dims: [w as f32, h as f32, w as f32, h as f32],
            p0: [sh_u, mid_u, hi_u, master_u],
            p1: [fine_u, if has_broad { 1.0 } else { 0.0 }, if fine_active { 1.0 } else { 0.0 }, 0.0],
            ..Default::default()
        };
        let out = make_storage_tex(device, "mono out", w, h, wgpu::TextureUsages::COPY_SRC);
        let out_v = view(&out);
        Self::dispatch(
            device,
            queue,
            enc,
            &self.monochrome_structure_apply,
            &u_app,
            &[
                (1, src_view),
                (2, before_view),
                (3, bt_v.as_ref().unwrap_or(&dv)),
                (4, f0_v.as_ref().unwrap_or(&dv)),
                (5, f1_v.as_ref().unwrap_or(&dv)),
            ],
            &out_v,
            w,
            h,
        );
        out
    }

    /// GPU noise reduction: wavelet luminance, then opponent-colour, each against the noise measured in the picture.
    #[allow(clippy::too_many_arguments)]
    pub fn encode_noise_reduction(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        w: u32,
        h: u32,
        nr: &NoiseReduction,
    ) -> Option<wgpu::Texture> {
        self.encode_noise_reduction_cached(device, queue, enc, src_view, w, h, nr, None)
    }

    /// GPU noise reduction with optional host caching:
    /// - `NoiseModel` (luma) is keyed by `(input_key, w, h)`.
    /// - `ChromaNoiseModel` (measured on the luma-denoised result) is keyed by
    ///   `(input_key, w, h, lum_bits, detail_bits)` (using `(0, 0)` when `lum_amt <= 0.0`).
    ///
    /// - Uses `R32Float` for the 5-band luminance pyramid (4× less VRAM/bandwidth, exact f32 precision)
    ///   and `Rgba16Float` for the 5-band chroma pyramid & outputs (2× less VRAM/bandwidth), while
    ///   keeping the tiny `cw × ch` stats textures in `Rgba32Float`.
    /// - Batches all 5 stats copies per pass into a single staging buffer + single `device.poll(Wait)`
    ///   on cache miss, and performs 0 stats passes and 0 readbacks on cache hit.
    #[allow(clippy::too_many_arguments)]
    pub fn encode_noise_reduction_cached(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        w: u32,
        h: u32,
        nr: &NoiseReduction,
        cache_key: Option<[u8; 32]>,
    ) -> Option<wgpu::Texture> {
        let lum_amt = nr.luminance.unwrap_or(0.0).clamp(0.0, 100.0) as f32;
        let col_amt = nr.color.unwrap_or(0.0).clamp(0.0, 100.0) as f32;
        let detail_keep = (nr.detail.unwrap_or(50.0).clamp(0.0, 100.0) / 100.0) as f32;
        if lum_amt <= 0.0 && col_amt <= 0.0 {
            return None;
        }
        let u_dim = SpatialUniforms { dims: [w as f32, h as f32, w as f32, h as f32], ..Default::default() };
        let (cw, ch) = (w / NOISE_CELL, h / NOISE_CELL);

        let want_luma_key = cache_key.map(|input_key| NrModelCacheKey { input_key, width: w, height: h });
        let (lum_bits, detail_bits) = if lum_amt > 0.0 {
            (lum_amt.to_bits(), detail_keep.to_bits())
        } else {
            (0, 0)
        };
        let want_chroma_key = cache_key.map(|input_key| CnrModelCacheKey {
            input_key,
            width: w,
            height: h,
            lum_bits,
            detail_bits,
        });
        let (cached_luma, cached_chroma) = self
            .nr_model_cache
            .lock()
            .ok()
            .map(|g| {
                let l = want_luma_key.and_then(|k| g.luma.filter(|(ck, _)| *ck == k).map(|(_, m)| m));
                let c = want_chroma_key.and_then(|k| g.chroma.filter(|(ck, _)| *ck == k).map(|(_, m)| m));
                (l, c)
            })
            .unwrap_or((None, None));

        let mut cur_tex: Option<wgpu::Texture> = None;
        let mut pre_chroma_enc: Option<wgpu::CommandEncoder> = None;

        if lum_amt > 0.0 {
            let none = wgpu::TextureUsages::empty();
            let r32 = wgpu::TextureFormat::R32Float;
            let at_tmp = self.acquire_scratch_fmt(device, "nr at tmp r32", w, h, r32, none);
            let at_tmp_v = view(&at_tmp);
            // One level of the luminance pyramid from the one before (`R32Float`: 4 bytes/px).
            let coarser = |fine: &wgpu::TextureView, k: usize, enc: &mut wgpu::CommandEncoder| -> wgpu::Texture {
                let dst = self.acquire_scratch_fmt(device, "nr level r32", w, h, r32, none);
                let u = SpatialUniforms {
                    dims: [w as f32, h as f32, w as f32, h as f32],
                    p0: [(1u32 << k) as f32, 0.0, 0.0, 0.0],
                    ..Default::default()
                };
                Self::dispatch(device, queue, enc, &self.atrous_plain_h_r32, &u, &[(1, fine)], &at_tmp_v, w, h);
                Self::dispatch(device, queue, enc, &self.atrous_plain_v_r32, &u, &[(1, &at_tmp_v)], &view(&dst), w, h);
                dst
            };
            let sqrt_domain = |enc: &mut wgpu::CommandEncoder| -> wgpu::Texture {
                let dst = self.acquire_scratch_fmt(device, "nr level r32", w, h, r32, none);
                Self::dispatch(device, queue, enc, &self.anscombe_fwd_r32, &u_dim, &[(1, src_view)], &view(&dst), w, h);
                dst
            };

            let model = if let Some(m) = cached_luma {
                if let Ok(mut st) = self.cache_stats.lock() {
                    st.nr_luma_model_hits += 1;
                }
                m
            } else if cw > 0 && ch > 0 {
                if want_luma_key.is_some()
                    && let Ok(mut st) = self.cache_stats.lock()
                {
                    st.nr_luma_model_misses += 1;
                }
                let mut pre = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("nr noise") });
                let u_cells = SpatialUniforms { dims: [w as f32, h as f32, cw as f32, ch as f32], ..Default::default() };
                let mut fine = sqrt_domain(&mut pre);
                let stats_tex: [wgpu::Texture; NR_LEVELS] = std::array::from_fn(|k| {
                    let next = coarser(&view(&fine), k, &mut pre);
                    let tex = make_storage_tex(device, "nr noise stats", cw, ch, wgpu::TextureUsages::COPY_SRC);
                    Self::dispatch(
                        device,
                        queue,
                        &mut pre,
                        &self.nr_band_stats,
                        &u_cells,
                        &[(1, &view(&fine)), (2, &view(&next))],
                        &view(&tex),
                        cw,
                        ch,
                    );
                    self.recycle_scratch_fmt(std::mem::replace(&mut fine, next), w, h, r32, none);
                    tex
                });
                self.recycle_scratch_fmt(fine, w, h, r32, none);
                // Single batched submission + single `device.poll(Wait)` for all 5 luminance bands.
                let stats = read_rgba32f_batch(device, queue, pre, &stats_tex, cw, ch);
                let fitted = fit_noise_model(&stats, cw, ch).unwrap_or(NoiseModel::ASSUMED);
                if let Some(k) = want_luma_key
                    && let Ok(mut guard) = self.nr_model_cache.lock()
                {
                    guard.luma = Some((k, fitted));
                }
                fitted
            } else {
                NoiseModel::ASSUMED
            };

            // Only split into a separate encoder when chroma needs to measure its noise model
            // from the luma-denoised output; when chroma's model is already cached (or chroma
            // is inactive), everything encodes directly into the caller's single encoder!
            let need_chroma_measure = col_amt > 0.0 && cached_chroma.is_none() && cw > 0 && ch > 0;
            if need_chroma_measure {
                pre_chroma_enc =
                    Some(device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("nr luma + cnr noise") }));
            }
            let target: &mut wgpu::CommandEncoder = match pre_chroma_enc.as_mut() {
                Some(e) => e,
                None => &mut *enc,
            };
            let sig = (lum_amt / 100.0) * NR_SIGMAS_AT_100;
            let reach = NR_DETAIL_REACH * detail_keep;
            // Three levels alive: a band and the next coarser one, its parent.
            let mut fine = sqrt_domain(target);
            let mut next = coarser(&view(&fine), 0, target);
            let mut sum: Option<wgpu::Texture> = None;
            for k in 0..NR_LEVELS {
                let next2 = (k + 1 < NR_LEVELS).then(|| coarser(&view(&next), k + 1, target));
                let kept = self.acquire_scratch_fmt(device, "nr kept r32", w, h, r32, none);
                let (band, parent) = (model.bands[k], if next2.is_some() { model.bands[k + 1] } else { [0.0; 2] });
                let u = SpatialUniforms {
                    dims: [w as f32, h as f32, w as f32, h as f32],
                    p0: [(1u32 << k) as f32, if sum.is_some() { 1.0 } else { 0.0 }, sig * NR_BAND_WEIGHT[k], reach],
                    p1: [band[0], band[1], parent[0], parent[1]],
                    s0: [if next2.is_some() { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0],
                    ..Default::default()
                };
                let (fine_v, next_v) = (view(&fine), view(&next));
                // Slots with nothing to hold still want a texture.
                let sum_v = sum.as_ref().map_or_else(|| view(&fine), view);
                let par_v = next2.as_ref().map_or_else(|| view(&fine), view);
                Self::dispatch(
                    device,
                    queue,
                    target,
                    &self.nr_band_shrink_r32,
                    &u,
                    &[(1, &fine_v), (2, &next_v), (3, &sum_v), (4, &par_v)],
                    &view(&kept),
                    w,
                    h,
                );
                if let Some(old) = sum.replace(kept) {
                    self.recycle_scratch_fmt(old, w, h, r32, none);
                }
                match next2 {
                    Some(n2) => {
                        let old = std::mem::replace(&mut fine, std::mem::replace(&mut next, n2));
                        self.recycle_scratch_fmt(old, w, h, r32, none);
                    }
                    None => {
                        // The coarsest level, for the rebuild.
                        let old = std::mem::replace(&mut fine, next);
                        self.recycle_scratch_fmt(old, w, h, r32, none);
                        break;
                    }
                }
            }
            let (out_fmt, out_pipe) = if col_amt > 0.0 {
                (wgpu::TextureFormat::Rgba32Float, &self.nr_luma_reconstruct_f32)
            } else {
                (wgpu::TextureFormat::Rgba16Float, &self.nr_luma_reconstruct_f16)
            };
            let out = make_storage_tex_fmt(device, "nr luma out", w, h, out_fmt, wgpu::TextureUsages::COPY_SRC);
            let m = &model.bands;
            let u_rec = SpatialUniforms {
                dims: [w as f32, h as f32, w as f32, h as f32],
                p0: [if col_amt > 0.0 { 0.0 } else { 1.0 }, 0.0, 0.0, 0.0],
                p1: [m[0][0], m[0][1], m[1][0], m[1][1]],
                s0: [m[2][0], m[2][1], m[3][0], m[3][1]],
                s1: [m[4][0], m[4][1], 0.0, 0.0],
                ..Default::default()
            };
            if let Some(sum) = sum {
                Self::dispatch(
                    device,
                    queue,
                    target,
                    out_pipe,
                    &u_rec,
                    &[(1, src_view), (2, &view(&sum)), (3, &view(&fine))],
                    &view(&out),
                    w,
                    h,
                );
                self.recycle_scratch_fmt(sum, w, h, r32, none);
            }
            self.recycle_scratch_fmt(fine, w, h, r32, none);
            drop(at_tmp_v);
            self.recycle_scratch_fmt(at_tmp, w, h, r32, none);
            cur_tex = Some(out);
        }

        if col_amt > 0.0 {
            let cur_v_owned = cur_tex.as_ref().map(view);
            let inp_v = cur_v_owned.as_ref().unwrap_or(src_view);
            let none = wgpu::TextureUsages::empty();
            let f32_fmt = wgpu::TextureFormat::Rgba32Float;
            let f16 = wgpu::TextureFormat::Rgba16Float;
            let at_tmp = self.acquire_scratch_fmt(device, "cnr at tmp", w, h, f32_fmt, none);
            let at_tmp_v = view(&at_tmp);
            // One level of the chroma pyramid from the one before (`Rgba32Float` preserves exact
            // opponent differences `f - c` against tiny shadow noise variances `a*y + b`).
            let coarser = |fine: &wgpu::TextureView, k: usize, enc: &mut wgpu::CommandEncoder| -> wgpu::Texture {
                let dst = self.acquire_scratch_fmt(device, "cnr level", w, h, f32_fmt, none);
                let u = SpatialUniforms {
                    dims: [w as f32, h as f32, w as f32, h as f32],
                    p0: [(1u32 << k) as f32, 0.0, 0.0, 0.0],
                    ..Default::default()
                };
                Self::dispatch(device, queue, enc, &self.atrous_plain_h_f32, &u, &[(1, fine)], &at_tmp_v, w, h);
                Self::dispatch(device, queue, enc, &self.atrous_plain_v_f32, &u, &[(1, &at_tmp_v)], &view(&dst), w, h);
                dst
            };
            let opponent = |enc: &mut wgpu::CommandEncoder| -> wgpu::Texture {
                let dst = self.acquire_scratch_fmt(device, "cnr level", w, h, f32_fmt, none);
                Self::dispatch(device, queue, enc, &self.cnr_opponent_f32, &u_dim, &[(1, inp_v)], &view(&dst), w, h);
                dst
            };

            let model = if let Some(m) = cached_chroma {
                if let Ok(mut st) = self.cache_stats.lock() {
                    st.nr_chroma_model_hits += 1;
                }
                m
            } else if cw > 0 && ch > 0 {
                if want_chroma_key.is_some()
                    && let Ok(mut st) = self.cache_stats.lock()
                {
                    st.nr_chroma_model_misses += 1;
                }
                let mut pre = pre_chroma_enc.take().unwrap_or_else(|| {
                    device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("cnr noise") })
                });
                let u_cells = SpatialUniforms { dims: [w as f32, h as f32, cw as f32, ch as f32], ..Default::default() };
                let mut fine = opponent(&mut pre);
                let stats_tex: [wgpu::Texture; CNR_LEVELS] = std::array::from_fn(|k| {
                    let next = coarser(&view(&fine), k, &mut pre);
                    let tex = make_storage_tex(device, "cnr noise stats", cw, ch, wgpu::TextureUsages::COPY_SRC);
                    Self::dispatch(
                        device,
                        queue,
                        &mut pre,
                        &self.cnr_stats,
                        &u_cells,
                        &[(1, &view(&fine)), (2, &view(&next))],
                        &view(&tex),
                        cw,
                        ch,
                    );
                    self.recycle_scratch_fmt(std::mem::replace(&mut fine, next), w, h, f32_fmt, none);
                    tex
                });
                self.recycle_scratch_fmt(fine, w, h, f32_fmt, none);
                // Single batched submission + single `device.poll(Wait)` for all 5 chroma bands
                // (also flushes the preceding luma reconstruct in the same command buffer!).
                let stats = read_rgba32f_batch(device, queue, pre, &stats_tex, cw, ch);
                let fitted = fit_chroma_noise_model(&stats, cw, ch);
                if let Some(k) = want_chroma_key
                    && let Ok(mut guard) = self.nr_model_cache.lock()
                {
                    guard.chroma = Some((k, fitted));
                }
                fitted
            } else {
                ChromaNoiseModel::ASSUMED
            };

            let sig = (col_amt / 100.0) * CNR_SIGMAS_AT_100;
            // Three levels alive: a band and the next coarser one, its parent.
            let mut fine = opponent(enc);
            let mut next = coarser(&view(&fine), 0, enc);
            let mut sum: Option<wgpu::Texture> = None;
            for k in 0..CNR_LEVELS {
                let next2 = (k + 1 < CNR_LEVELS).then(|| coarser(&view(&next), k + 1, enc));
                let kept = self.acquire_scratch_fmt(device, "cnr kept", w, h, f32_fmt, none);
                let band = model.bands[k];
                let parent = if next2.is_some() { model.bands[k + 1] } else { [[0.0; 2]; 2] };
                let u = SpatialUniforms {
                    dims: [w as f32, h as f32, w as f32, h as f32],
                    p0: [(1u32 << k) as f32, if sum.is_some() { 1.0 } else { 0.0 }, sig, if next2.is_some() { 1.0 } else { 0.0 }],
                    p1: [band[0][0], band[0][1], band[1][0], band[1][1]],
                    s0: [parent[0][0], parent[0][1], parent[1][0], parent[1][1]],
                    ..Default::default()
                };
                let (fine_v, next_v) = (view(&fine), view(&next));
                // Slots with nothing to hold still want a texture.
                let sum_v = sum.as_ref().map_or_else(|| view(&fine), view);
                let par_v = next2.as_ref().map_or_else(|| view(&fine), view);
                Self::dispatch(
                    device,
                    queue,
                    enc,
                    &self.cnr_shrink_f32,
                    &u,
                    &[(1, &fine_v), (2, &next_v), (3, &sum_v), (4, &par_v)],
                    &view(&kept),
                    w,
                    h,
                );
                if let Some(old) = sum.replace(kept) {
                    self.recycle_scratch_fmt(old, w, h, f32_fmt, none);
                }
                match next2 {
                    Some(n2) => {
                        let old = std::mem::replace(&mut fine, std::mem::replace(&mut next, n2));
                        self.recycle_scratch_fmt(old, w, h, f32_fmt, none);
                    }
                    None => {
                        // The coarsest level, for the rebuild.
                        let old = std::mem::replace(&mut fine, next);
                        self.recycle_scratch_fmt(old, w, h, f32_fmt, none);
                        break;
                    }
                }
            }
            let out = make_storage_tex_fmt(device, "nr chroma out", w, h, f16, wgpu::TextureUsages::COPY_SRC);
            if let Some(sum) = sum {
                let shadow = model.pixel_noise_line();
                let u_rec = SpatialUniforms {
                    dims: [w as f32, h as f32, w as f32, h as f32],
                    p0: [shadow[0], shadow[1], 0.0, 0.0],
                    ..Default::default()
                };
                Self::dispatch(
                    device,
                    queue,
                    enc,
                    &self.cnr_reconstruct_f16,
                    &u_rec,
                    &[(1, inp_v), (2, &view(&sum)), (3, &view(&fine))],
                    &view(&out),
                    w,
                    h,
                );
                self.recycle_scratch_fmt(sum, w, h, f32_fmt, none);
            }
            self.recycle_scratch_fmt(fine, w, h, f32_fmt, none);
            drop(at_tmp_v);
            self.recycle_scratch_fmt(at_tmp, w, h, f32_fmt, none);
            cur_tex = Some(out);
        }

        cur_tex
    }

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

#[cfg(test)]
mod structure_tests {
    use super::*;

    /// A mid-grey field with a fine checker of `swing` stops either way, and a flat half beside it.
    fn checker(level: f32, swing: f32) -> (Vec<[f32; 4]>, u32, u32) {
        let (w, h) = (64u32, 32u32);
        let px = (0..h)
            .flat_map(|y| {
                (0..w).map(move |x| {
                    let sign = if (x / 2 + y / 2) % 2 == 0 { 1.0 } else { -1.0 };
                    let v = if x < 32 { level * (sign * swing).exp2() } else { level };
                    [v, v, v, 1.0]
                })
            })
            .collect();
        (px, w, h)
    }

    /// Spread of the textured half's luminance in stops, away from the borders.
    fn texture_stops(px: &[[f32; 4]], w: u32) -> f32 {
        let vals: Vec<f32> =
            (8..24u32).flat_map(|y| (8..24u32).map(move |x| (y, x))).map(|(y, x)| px[(y * w + x) as usize][1].log2()).collect();
        let mean = vals.iter().sum::<f32>() / vals.len() as f32;
        (vals.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / vals.len() as f32).sqrt()
    }

    #[test]
    fn structure_raises_and_lowers_fine_texture_and_leaves_flat_areas_alone() {
        let (src, w, h) = checker(0.18, 0.1);
        let before = texture_stops(&src, w);
        let up = apply_structure_cpu(&src, w, h, 1.0, 3.0);
        let down = apply_structure_cpu(&src, w, h, -1.0, 3.0);
        // Texture is what it is for: close to 1.9 times the swing at +100, a tenth of it at −100.
        let (gain_up, gain_down) = (texture_stops(&up, w) / before, texture_stops(&down, w) / before);
        assert!(gain_up > 1.7 && gain_up < 1.95, "gain at +100: {gain_up}");
        assert!(gain_down > 0.05 && gain_down < 0.3, "gain at -100: {gain_down}");
        // A flat area has no detail to raise.
        let flat = (16 * w + 56) as usize;
        assert!((up[flat][1] - src[flat][1]).abs() < 1e-5);
        // At rest it changes nothing at all.
        assert_eq!(apply_structure_cpu(&src, w, h, 0.0, 3.0), src);
    }

    #[test]
    fn a_range_limited_band_raises_texture_and_leaves_a_large_step_alone() {
        // Texture well inside the range sigma gets nearly the full gain.
        let (src, w, h) = checker(0.18, 0.1);
        let gain = texture_stops(&apply_detail_band_cpu(&src, w, h, 1.0, 6.0, 1.2), w) / texture_stops(&src, w);
        assert!(gain > 1.7, "texture gain {gain}");

        // A 3-stop step is an edge, not detail: without the limit a 6 px band
        // overshoots by more than a stop beside it. With it the most any
        // difference can add is 0.9 · sigma · e^-½ (0.27 stops at 0.5), and
        // that only where the blur is half a stop off, a few pixels out.
        let (w, h) = (96u32, 8u32);
        let step: Vec<[f32; 4]> = (0..h)
            .flat_map(|_| (0..w).map(|x| if x < 48 { [0.06f32, 0.06, 0.06, 1.0] } else { [0.48, 0.48, 0.48, 1.0] }))
            .collect();
        let overshoot = |out: &[[f32; 4]]| {
            (0..w as usize).map(|x| (out[4 * w as usize + x][1] / step[4 * w as usize + x][1]).log2().abs()).fold(0.0f32, f32::max)
        };
        let plain = overshoot(&apply_detail_band_cpu(&step, w, h, 1.0, 6.0, 0.0));
        let limited = overshoot(&apply_detail_band_cpu(&step, w, h, 1.0, 6.0, 0.5));
        assert!(plain > 0.5, "an unlimited band halos: {plain}");
        assert!(limited < 0.28 && limited < plain * 0.25, "limited {limited} against {plain}");
    }

    #[test]
    fn structure_is_weakest_in_deep_shadows_and_never_passes_white() {
        // Six stops under mid-grey the weight is exp(-36 / 12.5): almost nothing, so noise stays down.
        let (dark, w, h) = checker(0.18 / 64.0, 0.1);
        let gain = texture_stops(&apply_structure_cpu(&dark, w, h, 1.0, 3.0), w) / texture_stops(&dark, w);
        assert!(gain < 1.08, "shadow gain {gain}");
        // Texture just under white is raised up to white and no further.
        let (bright, w, h) = checker(0.93, 0.1);
        let peak = apply_structure_cpu(&bright, w, h, 1.0, 3.0).iter().map(|p| p[1]).fold(0.0f32, f32::max);
        assert!(peak <= 1.0 + 1e-5, "peak {peak}");
    }
}

#[cfg(test)]
mod noise_model_tests {
    use super::*;

    /// Deterministic standard-normal samples.
    pub(super) struct Gauss(pub(super) u64);
    impl Gauss {
        pub(super) fn uniform(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            ((self.0 >> 40) as f32 + 0.5) / (1u64 << 24) as f32
        }
        pub(super) fn next(&mut self) -> f32 {
            let (u, v) = (self.uniform(), self.uniform());
            (-2.0 * u.ln()).sqrt() * (std::f32::consts::TAU * v).cos()
        }
    }

    /// A grey picture of luminance `y(x, y)` with noise of the photon-plus-dark
    /// kind: variance `a · y + b`, white.
    fn noisy(w: u32, h: u32, a: f32, b: f32, seed: u64, level: impl Fn(u32, u32) -> f32) -> Vec<[f32; 4]> {
        let mut g = Gauss(seed);
        let mut out = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            for x in 0..w {
                let l = level(x, y);
                let v = (l + (a * l + b).sqrt() * g.next()).max(0.0);
                out.push([v, v, v, 1.0]);
            }
        }
        out
    }

    pub(super) fn pyramid(src: &[[f32; 4]], w: u32, h: u32) -> Vec<Vec<[f32; 4]>> {
        let mut p = vec![src.iter().map(|p| [(p[0].max(0.0) + NR_FLOOR).sqrt(), 0.0, 0.0, 1.0]).collect::<Vec<_>>()];
        for k in 0..NR_LEVELS {
            let next = atrous_plain_step_cpu(&p[k], w, h, 1 << k);
            p.push(next);
        }
        p
    }

    fn band_rms(p: &[Vec<[f32; 4]>], k: usize) -> f32 {
        let n = p[0].len() as f32;
        (p[k].iter().zip(&p[k + 1]).map(|(a, b)| (a[0] - b[0]) * (a[0] - b[0])).sum::<f32>() / n).sqrt()
    }

    pub(super) fn model_of(src: &[[f32; 4]], w: u32, h: u32) -> Option<NoiseModel> {
        let p = pyramid(src, w, h);
        let mut cells = (0, 0);
        let stats: [Vec<[f32; 4]>; NR_LEVELS] = std::array::from_fn(|k| {
            let (st, cw, ch) = noise_stats_cpu(&p[k], &p[k + 1], w, h);
            cells = (cw, ch);
            st
        });
        fit_noise_model(&stats, cells.0, cells.1)
    }

    #[test]
    fn white_noise_is_measured_in_every_band() {
        // `NOISE_QUIET_BIAS` comes from this: with it at 1 the five bands
        // read 0.95, 0.90 and three times 0.80 of their true variance.
        let (w, h) = (768u32, 768u32);
        for (seed, level) in [(1u64, 0.2f32), (2, 0.05), (3, 0.4)] {
            let src = noisy(w, h, 2e-4, 0.0, seed, |_, _| level);
            let p = pyramid(&src, w, h);
            let m = model_of(&src, w, h).expect("a flat noisy picture can be measured");
            for k in 0..NR_LEVELS {
                let (truth, got) = (band_rms(&p, k), m.sigma(k, level));
                // The coarse bands have few cells to go by: a wider margin.
                let margin = if k < 3 { 0.05 } else { 0.12 };
                assert!((got / truth - 1.0).abs() < margin, "level {level} band {k}: true {truth} measured {got}");
            }
        }
    }

    #[test]
    fn photon_noise_and_dark_noise_are_told_apart() {
        // Twelve brightness steps from 0.002 to 0.5, photon noise plus a dark
        // term that dominates below about 0.005.
        let (w, h, a, b) = (1536u32, 512u32, 2e-4f32, 1e-6f32);
        let level = |x: u32, _: u32| 0.002 * 2f32.powf((x / 128) as f32 * 8.0 / 11.0);
        let m = model_of(&noisy(w, h, a, b, 7, level), w, h).expect("model");
        // White noise of variance `v` in `y` is `v / (4 (y + floor))` in the
        // square-root domain, and the finest band holds 0.8908² of it.
        for y in [0.002f32, 0.02, 0.4] {
            let truth = 0.8908 * ((a * y + b) / (4.0 * (y + NR_FLOOR))).sqrt();
            let got = m.sigma(0, y);
            assert!((got / truth - 1.0).abs() < 0.12, "y {y}: true {truth} measured {got}");
        }
        // The dark term is what makes the shadows noisier than photon noise alone would.
        assert!(m.bands[0][1] > 0.0, "{m:?}");
    }

    #[test]
    fn texture_is_not_taken_for_noise() {
        let (w, h) = (768u32, 768u32);
        let plain = noisy(w, h, 2e-4, 0.0, 11, |_, _| 0.2);
        // Two cells in three carry a strong fine pattern on top.
        let mut textured = plain.clone();
        for y in 0..h {
            for x in 0..w {
                if !(x / NOISE_CELL + y / NOISE_CELL).is_multiple_of(3) {
                    let d = if (x + y) % 2 == 0 { 0.03 } else { -0.03 };
                    let p = &mut textured[(y * w + x) as usize];
                    *p = [p[0] + d, p[1] + d, p[2] + d, 1.0];
                }
            }
        }
        let (clean, busy) = (model_of(&plain, w, h).expect("model"), model_of(&textured, w, h).expect("model"));
        for k in 0..NR_LEVELS {
            let (c, t) = (clean.sigma(k, 0.2), busy.sigma(k, 0.2));
            // The pattern switching on and off from cell to cell is itself
            // structure at the coarse bands' scale (it moves the mean of `s`
            // by about nine times the 16 px band's noise), and their pooled
            // cells all hold some of it. The 16 px band reads it at about
            // twice the noise's standard deviation: structure at nine still
            // stands well clear of that.
            let margin = [0.15, 0.15, 0.15, 0.3, 1.1][k];
            assert!((t / c - 1.0).abs() < margin, "band {k}: {c} without texture, {t} with");
        }
    }

    #[test]
    fn a_picture_too_small_to_measure_keeps_the_old_assumption() {
        let src = noisy(96, 72, 2e-4, 0.0, 5, |_, _| 0.2);
        assert_eq!(model_of(&src, 96, 72), None);
        // Which is the noise behind the fixed threshold the denoiser used to
        // have: 1.8 at 100 for the finest band, three standard deviations,
        // where `s` was scaled by 2·sqrt(255). The coarse bands carry on the fall.
        let old = 1.8 / (2.0 * 255f32.sqrt());
        for (k, r) in [1.0f32, 0.7, 0.45, 0.3, 0.2].into_iter().enumerate() {
            for y in [0.0f32, 0.01, 0.5] {
                let thr = 3.0 * NoiseModel::ASSUMED.sigma(k, y);
                assert!((thr / (old * r) - 1.0).abs() < 1e-3, "band {k} y {y}: {thr} vs {}", old * r);
            }
        }
    }

    fn fine_rms(img: &[[f32; 4]], w: u32, h: u32) -> f32 {
        let blur = gaussian_blur_cpu(img, w, h, 1.5, false);
        let n = img.len() as f32;
        (img.iter().zip(&blur).map(|(a, b)| (a[0] - b[0]) * (a[0] - b[0])).sum::<f32>() / n).sqrt()
    }

    #[test]
    fn the_same_setting_cleans_a_noisy_picture_and_spares_a_clean_one() {
        let (w, h) = (512u32, 512u32);
        let nr = NoiseReduction { luminance: Some(50.0), ..Default::default() };
        // A high-ISO grey: half the fine noise or more is gone.
        let noisy_src = noisy(w, h, 2e-3, 1e-6, 21, |_, _| 0.1);
        let cleaned = apply_noise_reduction_cpu(&noisy_src, w, h, &nr);
        let (before, after) = (fine_rms(&noisy_src, w, h), fine_rms(&cleaned, w, h));
        assert!(after < before * 0.6, "noise {before} -> {after}");
        // A base-ISO picture of fine texture a hundred times stronger than its
        // noise: the texture stays. (At the one strength the denoiser used to
        // assume, this setting took most of it away.)
        let mut fine = noisy(w, h, 2e-5, 0.0, 22, |_, _| 0.1);
        let mut g = Gauss(23);
        for (i, p) in fine.iter_mut().enumerate() {
            // Texture in the left half only, so the right half shows what the noise is.
            if (i as u32 % w) < w / 2 {
                let d = 0.012 * g.next();
                *p = [(p[0] + d).max(0.0), (p[1] + d).max(0.0), (p[2] + d).max(0.0), 1.0];
            }
        }
        let kept = apply_noise_reduction_cpu(&fine, w, h, &nr);
        let left = |img: &[[f32; 4]]| -> Vec<[f32; 4]> {
            img.chunks(w as usize).flat_map(|row| row[..(w / 2) as usize].to_vec()).collect()
        };
        let (before, after) = (fine_rms(&left(&fine), w / 2, h), fine_rms(&left(&kept), w / 2, h));
        assert!(after > before * 0.9, "texture {before} -> {after}");
    }
}

#[cfg(test)]
mod colour_noise_tests {
    use super::noise_model_tests::Gauss;
    use super::*;

    /// A picture of colour `rgb(x, y)` with white noise of variance
    /// `a · value + b` in each channel on its own.
    fn noisy(w: u32, h: u32, a: f32, b: f32, seed: u64, rgb: impl Fn(u32, u32) -> [f32; 3]) -> Vec<[f32; 4]> {
        let mut g = Gauss(seed);
        let mut out = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            for x in 0..w {
                let c = rgb(x, y);
                let n = |v: f32, g: &mut Gauss| v + (a * v + b).sqrt() * g.next();
                out.push([n(c[0], &mut g), n(c[1], &mut g), n(c[2], &mut g), 1.0]);
            }
        }
        out
    }

    fn levels(src: &[[f32; 4]], w: u32, h: u32) -> Vec<Vec<[f32; 4]>> {
        let mut l = vec![src.iter().map(|p| cnr_opponent(*p)).collect::<Vec<_>>()];
        for k in 0..CNR_LEVELS {
            let next = atrous_plain_step_cpu(&l[k], w, h, 1 << k);
            l.push(next);
        }
        l
    }

    fn model_of(src: &[[f32; 4]], w: u32, h: u32) -> ChromaNoiseModel {
        let l = levels(src, w, h);
        let mut cells = (0, 0);
        let stats: [Vec<[f32; 4]>; CNR_LEVELS] = std::array::from_fn(|k| {
            let (st, cw, ch) = chroma_noise_stats_cpu(&l[k], &l[k + 1], w, h);
            cells = (cw, ch);
            st
        });
        fit_chroma_noise_model(&stats, cells.0, cells.1)
    }

    /// Standard deviation of the colour (`R − G` and `B − G`, both) left after
    /// taking away everything coarser than about `sigma` px.
    fn colour_rms(img: &[[f32; 4]], w: u32, h: u32, sigma: f32) -> f32 {
        let opp: Vec<[f32; 4]> = img.iter().map(|p| cnr_opponent(*p)).collect();
        let blur = gaussian_blur_cpu(&opp, w, h, sigma, false);
        let n = img.len() as f32;
        (opp.iter().zip(&blur).map(|(a, b)| (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sum::<f32>() / n).sqrt()
    }

    fn mean_rgb(img: &[[f32; 4]]) -> [f32; 3] {
        let n = img.len() as f64;
        let s = img.iter().fold([0.0f64; 3], |s, p| [s[0] + f64::from(p[0]), s[1] + f64::from(p[1]), s[2] + f64::from(p[2])]);
        [(s[0] / n) as f32, (s[1] / n) as f32, (s[2] / n) as f32]
    }

    fn colour(amount: f64) -> NoiseReduction {
        NoiseReduction { luminance: Some(0.0), color: Some(amount), ..Default::default() }
    }

    #[test]
    fn white_colour_noise_is_measured_in_every_band() {
        // `CNR_QUIET_BIAS` comes from this: with it at 1 the five bands read
        // 0.95, 0.90 and three times 0.80 of their true variance.
        let (w, h) = (1024u32, 1024u32);
        for (seed, level) in [(1u64, 0.2f32), (2, 0.05)] {
            let src = noisy(w, h, 3e-4, 0.0, seed, |_, _| [level; 3]);
            let l = levels(&src, w, h);
            let m = model_of(&src, w, h);
            assert_ne!(m, ChromaNoiseModel::ASSUMED);
            for k in 0..CNR_LEVELS {
                for c in 0..2 {
                    let truth = l[k].iter().zip(&l[k + 1]).map(|(a, b)| (a[c] - b[c]).powi(2)).sum::<f32>() / l[k].len() as f32;
                    let got = m.variance(k, c, level);
                    // The coarse bands have few cells to go by: a wider margin.
                    let margin = if k < 3 { 0.08 } else { 0.25 };
                    assert!((got / truth - 1.0).abs() < margin, "level {level} band {k} channel {c}: true {truth} measured {got}");
                }
            }
        }
    }

    #[test]
    fn colour_noise_goes_and_the_mean_colour_and_every_luminance_stay() {
        let (w, h) = (512u32, 512u32);
        // A dim, coloured wall at a high ISO, blotches and all.
        let wall = [0.030f32, 0.022, 0.016];
        let src = noisy(w, h, 2e-3, 2e-6, 31, |_, _| wall);
        let out = apply_noise_reduction_cpu(&src, w, h, &colour(50.0));
        for sigma in [1.5f32, 12.0] {
            let (before, after) = (colour_rms(&src, w, h, sigma), colour_rms(&out, w, h, sigma));
            assert!(after < before * 0.2, "colour noise finer than {sigma} px: {before} -> {after}");
        }
        // No cast: the area's colour is what it was, to within the noise of its mean.
        let (m0, m1) = (mean_rgb(&src), mean_rgb(&out));
        for c in 0..3 {
            assert!((m1[c] - m0[c]).abs() < 0.01 * wall[c], "channel {c}: mean {} -> {}", m0[c], m1[c]);
        }
        // Luminance is not this tool's business.
        for (a, b) in src.iter().zip(&out) {
            let (ya, yb) = (dot3([a[0], a[1], a[2]], LUMA), dot3([b[0], b[1], b[2]], LUMA));
            assert!((ya - yb).abs() < 1e-5, "luminance {ya} -> {yb}");
        }
    }

    #[test]
    fn a_colour_edge_stays_sharp_and_a_clean_picture_is_left_alone() {
        let (w, h) = (512u32, 512u32);
        // Red against green at equal luminance, a little noise.
        let (red, green) = ([0.30f32, 0.0667, 0.12], [0.04f32, 0.1440, 0.12]);
        let two = |x: u32, _: u32| if x < w / 2 { red } else { green };
        let src = noisy(w, h, 1e-4, 0.0, 41, two);
        let out = apply_noise_reduction_cpu(&src, w, h, &colour(100.0));
        // Two pixels either side of the edge are still their own colour.
        for y in (8..h - 8).step_by(16) {
            let (l, r) = (out[(y * w + w / 2 - 2) as usize], out[(y * w + w / 2 + 1) as usize]);
            assert!(l[0] - l[1] > 0.18 && r[1] - r[0] > 0.07, "row {y}: {l:?} | {r:?}");
        }
        // Fine colour detail far above the noise: all of it is kept.
        let mut g = Gauss(43);
        let fine: Vec<[f32; 4]> = noisy(w, h, 1e-6, 0.0, 42, |_, _| [0.1; 3])
            .into_iter()
            .enumerate()
            .map(|(i, p)| {
                // In the left half only, so the right half shows what the noise is.
                let d = if (i as u32 % w) < w / 2 { 0.01 * g.next() } else { 0.0 };
                [p[0] + d, p[1], p[2] - d, 1.0]
            })
            .collect();
        let kept = apply_noise_reduction_cpu(&fine, w, h, &colour(50.0));
        let left = |img: &[[f32; 4]]| -> Vec<[f32; 4]> { img.chunks(w as usize).flat_map(|row| row[..(w / 2) as usize].to_vec()).collect() };
        let (before, after) = (colour_rms(&left(&fine), w / 2, h, 1.5), colour_rms(&left(&kept), w / 2, h, 1.5));
        assert!(after > before * 0.95, "colour detail {before} -> {after}");
    }

    #[test]
    fn a_glint_on_a_dark_coloured_ground_stays_white() {
        let (w, h) = (256u32, 256u32);
        // Deep blue with noise, and white points a hundred times brighter.
        let star = |x: u32, y: u32| x % 64 == 32 && y % 64 == 32;
        let mut src = noisy(w, h, 1e-3, 1e-6, 51, |_, _| [0.002, 0.004, 0.012]);
        for y in 0..h {
            for x in 0..w {
                if star(x, y) {
                    src[(y * w + x) as usize] = [0.6, 0.6, 0.6, 1.0];
                }
            }
        }
        let out = apply_noise_reduction_cpu(&src, w, h, &colour(50.0));
        for y in 0..h {
            for x in 0..w {
                if star(x, y) {
                    let p = out[(y * w + x) as usize];
                    let (hi, lo) = (p[0].max(p[1]).max(p[2]), p[0].min(p[1]).min(p[2]));
                    assert!(hi - lo < 0.03, "the glint took colour: {p:?}");
                }
            }
        }
    }

    #[test]
    fn a_picture_too_small_to_measure_gets_the_assumed_noise() {
        let src = noisy(96, 72, 3e-4, 0.0, 5, |_, _| [0.2; 3]);
        assert_eq!(model_of(&src, 96, 72), ChromaNoiseModel::ASSUMED);
        // And is still denoised.
        let out = apply_noise_reduction_cpu(&src, 96, 72, &colour(50.0));
        assert!(colour_rms(&out, 96, 72, 1.5) < colour_rms(&src, 96, 72, 1.5) * 0.5);
    }
}

#[cfg(test)]
mod luma_noise_tests {
    use super::noise_model_tests::Gauss;
    use super::*;

    fn nr(l: f64, c: f64, d: f64) -> NoiseReduction {
        NoiseReduction { luminance: Some(l), color: Some(c), detail: Some(d) }
    }

    /// Unit white noise, or the same blurred by `blur` px and scaled back to unit strength.
    fn unit_noise(w: u32, h: u32, seed: u64, blur: f32) -> Vec<f32> {
        let mut g = Gauss(seed);
        let n: Vec<[f32; 4]> = (0..w * h).map(|_| [g.next(), 0.0, 0.0, 1.0]).collect();
        let n: Vec<f32> = if blur > 0.0 { gaussian_blur_cpu(&n, w, h, blur, false).iter().map(|p| p[0]).collect() } else { n.iter().map(|p| p[0]).collect() };
        let sd = (n.iter().map(|v| v * v).sum::<f32>() / n.len() as f32).sqrt();
        n.iter().map(|v| v / sd).collect()
    }

    fn grey(v: &[f32]) -> Vec<[f32; 4]> {
        v.iter().map(|&y| [y, y, y, 1.0]).collect()
    }

    fn rms_about(img: &[[f32; 4]], level: f32) -> f32 {
        (img.iter().map(|p| (p[1] - level).powi(2)).sum::<f32>() / img.len() as f32).sqrt()
    }

    /// Standard deviation of the part of `img`'s green between `lo` and `hi` px.
    fn band_rms(img: &[[f32; 4]], w: u32, h: u32, lo: f32, hi: f32) -> f32 {
        let (a, b) = (gaussian_blur_cpu(img, w, h, lo, false), gaussian_blur_cpu(img, w, h, hi, false));
        (a.iter().zip(&b).map(|(p, q)| (p[1] - q[1]).powi(2)).sum::<f32>() / img.len() as f32).sqrt()
    }

    fn oklab_chroma_of_mean(img: &[[f32; 4]]) -> f32 {
        let n = img.len() as f32;
        let m = img.iter().fold([0.0f32; 3], |s, p| [s[0] + p[0] / n, s[1] + p[1] / n, s[2] + p[2] / n]);
        let lab = to_oklab(m);
        lab[1].hypot(lab[2])
    }

    #[test]
    fn black_pixels_are_lifted_to_the_denoised_level() {
        // A deep grey at an extreme ISO, cut off at black as a decoded file is:
        // a third of its pixels are black.
        let (w, h, level, sd) = (256u32, 256u32, 0.004f32, 0.01f32);
        let src = grey(&unit_noise(w, h, 61, 0.0).iter().map(|v| (level + sd * v).max(0.0)).collect::<Vec<_>>());
        let black = |img: &[[f32; 4]]| img.iter().filter(|p| p[0].max(p[1]).max(p[2]) <= 0.0).count() as f32 / img.len() as f32;
        assert!(black(&src) > 0.3, "{}", black(&src));
        for out in [apply_noise_reduction_cpu(&src, w, h, &nr(55.0, 0.0, 50.0)), apply_noise_reduction_cpu(&src, w, h, &nr(55.0, 65.0, 25.0))] {
            assert!(black(&out) < 0.01, "black pixels left: {}", black(&out));
            assert!(out.iter().all(|p| p[0] >= 0.0 && p[1] >= 0.0 && p[2] >= 0.0), "a channel below black");
            // The area keeps its brightness: between the truth and the cut-off
            // input's mean, which the cut lifted, and not darkened as black
            // pixels kept black and bright ones pulled down would leave it.
            let mean = out.iter().map(|p| p[1]).sum::<f32>() / out.len() as f32;
            let src_mean = src.iter().map(|p| p[1]).sum::<f32>() / src.len() as f32;
            assert!(mean > level * 0.9 && mean < src_mean, "mean {mean}, truth {level}, input {src_mean}");
            assert!(rms_about(&out, mean) < 0.25 * rms_about(&src, src_mean), "noise left");
        }
    }

    #[test]
    fn a_noisy_grey_shadow_comes_out_grey() {
        // Neutral grey with the noise of a high ISO's demosaiced RAW: luminance
        // noise shared by the channels, red and blue noisier on their own, all
        // cut off at black. The cut lifts red and blue more than green.
        let (w, h, level) = (384u32, 384u32, 0.012f32);
        let (ny, nr_, nb) = (unit_noise(w, h, 71, 0.6), unit_noise(w, h, 72, 1.2), unit_noise(w, h, 73, 1.2));
        let src: Vec<[f32; 4]> = (0..(w * h) as usize)
            .map(|i| {
                let y = 0.01 * ny[i];
                [(level + y + 0.025 * nr_[i]).max(0.0), (level + y - 0.005 * (nr_[i] + nb[i])).max(0.0), (level + y + 0.028 * nb[i]).max(0.0), 1.0]
            })
            .collect();
        let before = oklab_chroma_of_mean(&src);
        assert!(before > 0.012, "the cut must make a cast to begin with: {before}");
        for setting in [nr(30.0, 50.0, 50.0), nr(55.0, 65.0, 25.0), nr(80.0, 80.0, 15.0)] {
            let out = apply_noise_reduction_cpu(&src, w, h, &setting);
            let after = oklab_chroma_of_mean(&out);
            // (The ratio rescale the luminance pass used to make took it up, not down.)
            assert!(after < 0.65 * before, "{setting:?}: cast {before} -> {after}");
        }
    }

    #[test]
    fn a_dim_coloured_wall_keeps_its_colour_through_both_passes() {
        // Unclipped, well above its colour noise: the shadow fade must not touch it.
        let (w, h) = (384u32, 384u32);
        let wall = [0.030f32, 0.022, 0.016];
        let mut g = Gauss(81);
        let src: Vec<[f32; 4]> = (0..w * h)
            .map(|_| {
                let mut c = |v: f32| v + (2e-3 * v + 2e-6).sqrt() * g.next();
                [c(wall[0]), c(wall[1]), c(wall[2]), 1.0]
            })
            .collect();
        let out = apply_noise_reduction_cpu(&src, w, h, &nr(55.0, 65.0, 25.0));
        let mean = |img: &[[f32; 4]], c: usize| img.iter().map(|p| p[c]).sum::<f32>() / img.len() as f32;
        for (c, v) in wall.iter().enumerate() {
            let (a, b) = (mean(&src, c), mean(&out, c));
            assert!((b - a).abs() < 0.03 * v, "channel {c}: mean {a} -> {b}");
        }
    }

    #[test]
    fn coarse_shadow_mottle_goes_too() {
        // Grain plus 4–12 px mottle, as a high ISO's shadows carry them.
        let (w, h, level) = (384u32, 384u32, 0.05f32);
        let (fine, mottle) = (unit_noise(w, h, 91, 0.0), unit_noise(w, h, 92, 4.0));
        let src = grey(&fine.iter().zip(&mottle).map(|(f, m)| level + 0.012 * f + 0.004 * m).collect::<Vec<_>>());
        let out = apply_noise_reduction_cpu(&src, w, h, &nr(55.0, 0.0, 50.0));
        let (before, after) = (band_rms(&src, w, h, 4.0, 12.0), band_rms(&out, w, h, 4.0, 12.0));
        assert!(after < 0.45 * before, "4–12 px mottle {before} -> {after}");
    }

    #[test]
    fn detail_protects_texture_without_leaving_a_noise_floor() {
        let (w, h, level) = (384u32, 384u32, 0.1f32);
        let n = unit_noise(w, h, 101, 0.0);
        let flat = grey(&n.iter().map(|v| level + 0.01 * v).collect::<Vec<_>>());
        let (d15, d50) = (apply_noise_reduction_cpu(&flat, w, h, &nr(80.0, 0.0, 15.0)), apply_noise_reduction_cpu(&flat, w, h, &nr(80.0, 0.0, 50.0)));
        let noisy = rms_about(&flat, level);
        let (r15, r50) = (rms_about(&d15, level), rms_about(&d50, level));
        // Detail 50 used to keep a third of the noise wherever it was.
        assert!(r50 < 0.15 * noisy && r50 < 1.3 * r15, "flat noise {noisy}: Detail 15 {r15}, Detail 50 {r50}");
        // Where there is texture, Detail keeps more of it.
        let tex: Vec<f32> = (0..w * h).map(|i| if i % w < w / 2 { 0.012 * (std::f32::consts::TAU * (i % w) as f32 / 6.0).sin() } else { 0.0 }).collect();
        let src = grey(&n.iter().zip(&tex).map(|(v, t)| level + 0.01 * v + t).collect::<Vec<_>>());
        let gain = |out: &[[f32; 4]]| -> f32 {
            let (mut num, mut den) = (0.0f32, 0.0f32);
            for (p, t) in out.iter().zip(&tex) {
                num += (p[1] - level) * t;
                den += t * t;
            }
            num / den
        };
        let (g15, g50) = (gain(&apply_noise_reduction_cpu(&src, w, h, &nr(55.0, 0.0, 15.0))), gain(&apply_noise_reduction_cpu(&src, w, h, &nr(55.0, 0.0, 50.0))));
        assert!(g50 > g15 * 1.1, "texture kept at Luminance 55: Detail 15 {g15}, Detail 50 {g50}");
    }

    #[test]
    fn lone_spikes_go_and_a_strong_edge_keeps_its_contrast() {
        let (w, h) = (256u32, 256u32);
        let n = unit_noise(w, h, 111, 0.0);
        // A step from 0.1 to 0.3 down the middle, noise, and lone spikes of
        // four times the noise on the dark side.
        let spike = |x: u32, y: u32| x < w / 2 - 16 && x % 16 == 5 && y % 16 == 5;
        let src: Vec<[f32; 4]> = (0..w * h)
            .map(|i| {
                let (x, y) = (i % w, i / w);
                let base = if x < w / 2 { 0.1 } else { 0.3 };
                let v = base + 0.01 * n[i as usize] + if spike(x, y) { 0.04 } else { 0.0 };
                [v, v, v, 1.0]
            })
            .collect();
        let out = apply_noise_reduction_cpu(&src, w, h, &nr(80.0, 0.0, 15.0));
        let (mut left, mut kept) = (0usize, 0usize);
        for y in 0..h {
            for x in 0..w {
                if spike(x, y) {
                    left += 1;
                    kept += usize::from(out[(y * w + x) as usize][1] > 0.1 + 0.02);
                }
            }
        }
        assert!(kept * 20 < left, "{kept} of {left} spikes survive");
        // The step, two pixels either side, averaged down the rows.
        let col = |img: &[[f32; 4]], x: u32| (0..h).map(|y| img[(y * w + x) as usize][1]).sum::<f32>() / h as f32;
        let contrast = col(&out, w / 2 + 2) - col(&out, w / 2 - 3);
        assert!(contrast > 0.19, "step 0.2 -> {contrast}");
    }
}

