//! Silver-Efex `AdaptiveTone` (4-blur 9-knot curves) and `Monochrome`
//! (1400px 7-step paired-tap à-trous + `smoothedBase` + 3200px `FineStructure`).

use mirume_gpu::wgpu;

use crate::params::LUMA;
use crate::pointwise::{decode_display_scalar, encode_display_scalar, sstep};
use crate::recipe::{AdaptiveTone, Monochrome};

use super::detail::{edge_aware_step_cpu, gaussian_blur_cpu, gaussian_blur_pyramid_cpu};
use super::gpu_pass::{SpatialGpuPass, make_storage_tex, view};
use super::{SpatialUniforms, dot3, downsample_rgba_cpu, proxy_dims, sample_bilin_rgba};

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

// ---- AdaptiveTone & Monochrome Structure (GPU) ----------------------------------

impl SpatialGpuPass {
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
}
