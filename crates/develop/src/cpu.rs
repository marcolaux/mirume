//! CPU reference oracle for the develop engine (Design Rule 5).
//!
//! Executes the exact same parameter structs ([`DevelopUniforms`],
//! [`GuidedUniforms`], [`LaplacianUniforms`]), guided filter, Fast Local
//! Laplacian, mask evaluation, and pointwise `develop()` math as the WGSL
//! shaders, serving as both:
//! 1. the CI parity oracle (verifying GPU/CPU agreement within `1/255`), and
//! 2. the headless fallback renderer when no GPU adapter is available.

use std::sync::Arc;

use rayon::prelude::*;

use crate::compositor::{MaskOverlayConfig, composite_layers_cpu};
use crate::lut::LutResolver;
use crate::masks::ExternalMaskProvider;
use crate::optics::{DngOptics, apply_geometry_cpu, apply_lens_cpu};
use crate::params::{
    CURVE_LUT_LEN, DevelopPlan, DevelopUniforms, GpuLayer, LLAP_MAX_LOG, LLAP_MIN_LOG, LLAP_SAMPLES, LUMA, MAX_LAYERS,
    PIVOT, StageFlags, effective_base_characteristics,
};
use crate::base_curve::BaseLut;
use crate::pointwise::{
    Stage3Plan, apply_base_curve, apply_finish_cpu, apply_stage3_cpu, compute_tonality_extremes_cpu, from_oklab,
    to_oklab,
};
use crate::recipe::EditRecipe;
use crate::retouch::apply_smoothing_cpu;
use crate::spatial::{
    apply_adaptive_tone_with_origin_cpu, apply_dehaze_cpu, apply_moire_cpu, apply_monochrome_structure_with_origin_cpu,
    apply_detail_band_cpu, apply_noise_reduction_cpu, apply_purple_fringe_cpu, apply_sharpening_cpu,
    apply_structure_cpu, downsample_rgba_cpu, proxy_dims,
};
use crate::tiles::{RgbaTile, TILE_SIZE, TileImage};

/// Optional context for [`render_cpu_with_context`] (EXIF orientation, DNG opcodes, LUT resolver,
/// external AI/Face masks, Red Mask Overlay `M`, RAW source flag, and as-shot white balance).
#[derive(Clone, Copy)]
pub struct DevelopContext<'a> {
    pub orientation: u16,
    pub dng: Option<&'a DngOptics>,
    pub lut_resolver: Option<&'a dyn LutResolver>,
    pub external_masks: Option<&'a ExternalMaskProvider>,
    pub mask_overlay: MaskOverlayConfig,
    pub is_raw: bool,
    /// The source is a monochrome sensor's RAW: no default noise reduction
    /// ([`crate::params::effective_noise_reduction`]).
    pub monochrome_sensor: bool,
    pub as_shot_wb: Option<(f64, f64)>,
    /// The source's own base curve (a DNG profile's `ProfileToneCurve`), used
    /// in place of the default one wherever the base curve is on.
    pub base_curve: Option<&'a BaseLut>,
    /// Output pixels per source pixel (`1.0` for full-res export; `< 1.0` for Fit/thumbnail
    /// previews so film grain octave damping matches Swift's `DevelopEngine.finish`).
    pub render_scale: f32,
}

impl Default for DevelopContext<'_> {
    fn default() -> Self {
        Self {
            orientation: 1,
            dng: None,
            lut_resolver: None,
            external_masks: None,
            mask_overlay: MaskOverlayConfig::default(),
            is_raw: false,
            monochrome_sensor: false,
            as_shot_wb: None,
            base_curve: None,
            render_scale: 1.0,
        }
    }
}

impl<'a> DevelopContext<'a> {
    pub fn with_is_raw(mut self, is_raw: bool) -> Self {
        self.is_raw = is_raw;
        self
    }

    pub fn with_monochrome_sensor(mut self, monochrome_sensor: bool) -> Self {
        self.monochrome_sensor = monochrome_sensor;
        self
    }

    pub fn with_as_shot_wb(mut self, wb: Option<(f64, f64)>) -> Self {
        self.as_shot_wb = wb;
        self
    }

    pub fn with_base_curve(mut self, curve: Option<&'a BaseLut>) -> Self {
        self.base_curve = curve;
        self
    }
}

/// Selects how proxy moments are computed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MomentsQuality {
    /// Full-resolution moments (exact variance for fine textures; used when settled and on export).
    #[default]
    Full,
    /// Mip-level-1 moments (~2.1 ms on 100 MP, `<= 0.33` stops max error; used while dragging WB).
    Drag,
}

/// Chooses the guided/Laplacian proxy mip level so the proxy long edge stays `<= 1024` px.
/// For 11648×8736 (100 MP) this selects level 4 (728×546), matching `spikes/edit`.
pub fn choose_proxy_level(width: u32, height: u32) -> u32 {
    let mut level = 0u32;
    let mut long = width.max(height);
    while long > 1024 && level < 5 {
        long = (long >> 1).max(1);
        level += 1;
    }
    level
}

/// Dimensions of mip level `level`.
#[inline]
pub fn mip_size(width: u32, height: u32, level: u32) -> (u32, u32) {
    ((width >> level).max(1), (height >> level).max(1))
}

/// Number of mip levels needed for a source of `(width, height)`.
pub fn mip_level_count(width: u32, height: u32) -> u32 {
    let max_dim = width.max(height).max(1);
    let max_possible = (u32::BITS - max_dim.leading_zeros()).max(1);
    let wanted = (choose_proxy_level(width, height) + 2).max(6);
    wanted.min(max_possible)
}

/// Pyramid depth for Fast Local Laplacian on a proxy of `(pw, ph)`.
pub fn llap_levels(pw: u32, ph: u32) -> usize {
    let mut levels = 1usize;
    let mut w = pw;
    let mut h = ph;
    while levels < 4 && w >= 16 && h >= 16 {
        w = (w >> 1).max(1);
        h = (h >> 1).max(1);
        levels += 1;
    }
    levels
}

#[inline]
fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
fn mix3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [mix(a[0], b[0], t), mix(a[1], b[1], t), mix(a[2], b[2], t)]
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let d = edge1 - edge0;
    if d.abs() < 1e-7 {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / d).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn linear_to_srgb_scalar(v: f32) -> f32 {
    let x = v.max(0.0);
    if x <= 0.0031308 { x * 12.92 } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 }
}

#[inline]
fn srgb_to_linear_scalar(v: f32) -> f32 {
    let x = v.max(0.0);
    if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
}

/// Bilinear lookup of a 2D field at source pixel position `src_px` (matches `coefficients` in WGSL).
pub fn sample_field_2d<const N: usize>(
    field: &[[f32; N]],
    fw: u32,
    fh: u32,
    src_px: [f32; 2],
    src_size: [f32; 2],
) -> [f32; N] {
    let fx = src_px[0] * fw as f32 / src_size[0] - 0.5;
    let fy = src_px[1] * fh as f32 / src_size[1] - 0.5;
    let ix = fx.floor() as i32;
    let iy = fy.floor() as i32;
    let tx = fx - fx.floor();
    let ty = fy - fy.floor();
    let max_x = fw as i32 - 1;
    let max_y = fh as i32 - 1;
    let at = |x: i32, y: i32| -> [f32; N] {
        let cx = x.clamp(0, max_x) as usize;
        let cy = y.clamp(0, max_y) as usize;
        field[cy * fw as usize + cx]
    };
    let c00 = at(ix, iy);
    let c10 = at(ix + 1, iy);
    let c01 = at(ix, iy + 1);
    let c11 = at(ix + 1, iy + 1);
    std::array::from_fn(|k| mix(mix(c00[k], c10[k], tx), mix(c01[k], c11[k], tx), ty))
}

/// Bilinear lookup of a scalar 2D field (used for `llap_delta` and pyramid upsample).
pub fn sample_scalar_2d(field: &[f32], fw: u32, fh: u32, dst_px: [f32; 2], dst_size: [f32; 2]) -> f32 {
    let fx = dst_px[0] * fw as f32 / dst_size[0] - 0.5;
    let fy = dst_px[1] * fh as f32 / dst_size[1] - 0.5;
    let ix = fx.floor() as i32;
    let iy = fy.floor() as i32;
    let tx = fx - fx.floor();
    let ty = fy - fy.floor();
    let max_x = fw as i32 - 1;
    let max_y = fh as i32 - 1;
    let at = |x: i32, y: i32| -> f32 {
        let cx = x.clamp(0, max_x) as usize;
        let cy = y.clamp(0, max_y) as usize;
        field[cy * fw as usize + cx]
    };
    let c00 = at(ix, iy);
    let c10 = at(ix + 1, iy);
    let c01 = at(ix, iy + 1);
    let c11 = at(ix + 1, iy + 1);
    mix(mix(c00, c10, tx), mix(c01, c11, tx), ty)
}

#[inline]
fn sample_tone_lut(u: &DevelopUniforms, x: f32) -> [f32; 4] {
    let t = x.clamp(0.0, 1.0) * (CURVE_LUT_LEN - 1) as f32;
    let i0 = (t.floor() as usize).min(CURVE_LUT_LEN - 1);
    let i1 = (i0 + 1).min(CURVE_LUT_LEN - 1);
    let f = t - t.floor();
    let v0 = u.tone_lut[i0];
    let v1 = u.tone_lut[i1];
    [
        mix(v0[0], v1[0], f),
        mix(v0[1], v1[1], f),
        mix(v0[2], v1[2], f),
        mix(v0[3], v1[3], f),
    ]
}

#[inline]
fn eval_mask(layer: &GpuLayer, uv: [f32; 2], y_linear: f32) -> f32 {
    let kind = layer.meta[0];
    let opacity = layer.meta[1];
    let invert = layer.meta[2];
    let feather = layer.meta[3];
    if kind < 0.5 || opacity <= 0.0 {
        return 0.0;
    }
    let mut m = if kind < 1.5 {
        // Linear gradient: start (mask=1) -> end (mask=0)
        let dx = layer.geom[2] - layer.geom[0];
        let dy = layer.geom[3] - layer.geom[1];
        let len2 = (dx * dx + dy * dy).max(1e-6);
        let proj = ((uv[0] - layer.geom[0]) * dx + (uv[1] - layer.geom[1]) * dy) / len2;
        1.0 - smoothstep(0.0, 1.0, proj)
    } else if kind < 2.5 {
        // Radial gradient: elliptical distance from center
        let rx = layer.geom[2].max(1e-4);
        let ry = layer.geom[3].max(1e-4);
        let nx = (uv[0] - layer.geom[0]) / rx;
        let ny = (uv[1] - layer.geom[1]) / ry;
        let d = (nx * nx + ny * ny).sqrt();
        let inner = (1.0 - feather).clamp(0.0, 0.99);
        1.0 - smoothstep(inner, 1.0, d)
    } else {
        // Luminance range in display-like [0, 1]
        let y_disp = linear_to_srgb_scalar(y_linear.clamp(0.0, 1.0));
        let lo = layer.geom[0];
        let hi = layer.geom[1].max(lo + 1e-4);
        let f = feather.max(1e-3);
        let up = smoothstep(lo - f, lo, y_disp);
        let dn = 1.0 - smoothstep(hi, hi + f, y_disp);
        up * dn
    };
    if invert > 0.5 {
        m = 1.0 - m;
    }
    (m * opacity).clamp(0.0, 1.0)
}

#[inline]
fn grain_hash(ix: u32, iy: u32, seed: u32) -> f32 {
    let mut h = ix.wrapping_mul(374_761_393) ^ iy.wrapping_mul(668_265_263) ^ seed.wrapping_mul(2_246_822_519);
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    h ^= h >> 16;
    (h & 0x00ff_ffff) as f32 / 16_777_215.0
}

/// Where contrast stops acting, in stops from mid-grey: display white above
/// (1.0 is 2.47 stops over 0.18) and near-black below.
pub const CONTRAST_WHITE_STOPS: f32 = 2.474;
pub const CONTRAST_BLACK_STOPS: f32 = -7.0;

/// Contrast as a change in stops for a tone `x` stops from mid-grey: slope
/// `1 + k` at mid-grey, fading to no change at white and at black, and none
/// beyond them. A plain slope around the pivot pushes the ends out of range
/// (Contrast +50 put a sixth of a finished picture at pure white); this is an
/// S that pins them. Monotonic for every `k` the slider reaches (−0.75…1):
/// its slope never falls below `1 − 0.8·k`.
#[inline]
pub fn contrast_delta(x: f32, k: f32) -> f32 {
    let edge = if x >= 0.0 { CONTRAST_WHITE_STOPS } else { CONTRAST_BLACK_STOPS };
    let u = (x / edge).min(1.0);
    let window = (1.0 - u * u) * (1.0 - u * u);
    k * x * window
}

/// Brightness as a change in stops for a tone at `log2_y` (0 = white): a
/// midtone gamma, `2^-b` on the tone's distance below white. Nothing moves at
/// white or above it, mid-grey moves about 0.6 stops at ±50, and black stays
/// black. `b` is −1…1; the 0.8 is the v0.1.4 engine's strength for the slider.
#[inline]
pub fn brightness_delta(log2_y: f32, b: f32) -> f32 {
    ((-0.8 * b).exp2() - 1.0) * log2_y.min(0.0)
}

/// Shared pointwise `develop()` operator. Matches `develop()` in `shaders/common.wgsl`
/// instruction-for-instruction. Scene-linear in, scene-linear out.
pub fn develop_pixel(
    rgb_in: [f32; 3],
    ab: [f32; 4],
    llap_delta: f32,
    src_px: [f32; 2],
    u: &DevelopUniforms,
) -> [f32; 3] {
    let rgb = [rgb_in[0] * u.wb[0], rgb_in[1] * u.wb[1], rgb_in[2] * u.wb[2]];
    let i = dot3(rgb, LUMA).max(1e-6).log2();
    let base = ab[0] * i + ab[1];
    let detail = i - base;
    let rel = base - PIVOT;

    // Highlights and shadows pick their zone from the tone base (`ab[2..]`,
    // smooth across texture, following only strong edges), so a pull or a
    // lift keeps the local contrast inside it; whites and blacks are global
    // and read the pixel itself. Both zones are placed on
    // the picture as exposed, stop short of mid-grey, and are gentle enough
    // that a brighter base never ends up darker (2 stops over 3.5, 2.5 over
    // 4; a smoothstep's steepest slope is 1.5 / span). The shape the v0.1.4
    // engine's `hdrTone` settled on; `compositor.rs` has it for layers.
    let ev = u.tone0[0] + u.vignette[3];
    let lb = ab[2] * i + ab[3] - PIVOT + ev;
    let ll = i - PIVOT + ev;
    let w_sh = 1.0 - smoothstep(-4.25, -0.25, lb);
    let w_hl = smoothstep(0.25, 3.75, lb);
    let w_wh = smoothstep(-0.5, 2.5, ll);
    let w_bl = 1.0 - smoothstep(-6.0, -2.0, ll);
    let tone_delta = u.hdr[1] * 2.5 * w_sh - u.hdr[0] * 2.0 * w_hl + u.hdr[2] * w_wh + u.hdr[3] * 1.5 * w_bl;

    // Base-relative dehaze (zeroed when Stage 2 spatial dehaze already ran).
    let dehaze = u.tone1[3];
    let dehaze_delta = dehaze * (0.45 * rel - 0.35 * smoothstep(0.0, -3.0, rel));

    // Base compression + guided clarity + Fast Local Laplacian clarity (ClarityMethod aware).
    let clarity_method = u.bw1[3];
    let mut clarity_delta = u.tone0[1] * detail + u.tone1[2] * llap_delta;
    if clarity_method > 0.5 && clarity_method < 1.5 {
        clarity_delta *= 1.3;
    } else if clarity_method > 1.5 {
        let edge2 = detail * detail + llap_delta * llap_delta;
        clarity_delta /= 1.0 + edge2 / 2.25;
    }

    let compressed = mix(base, PIVOT, u.tone0[2]) + tone_delta + dehaze_delta;
    let neutral_mode = clarity_method > 1.5 && clarity_delta.abs() > 1e-6;
    let mut o = compressed + detail + if neutral_mode { 0.0 } else { clarity_delta };

    // Exposure, then contrast, then brightness, each on the result of the one
    // before (added together their slopes could cancel and fold the tones).
    // Contrast and brightness hold the ends in place (`contrast_delta`,
    // `brightness_delta`), so neither blows out white nor crushes black.
    o += u.tone0[0];
    o += contrast_delta(o - PIVOT, u.tone1[0] - 1.0);
    o += brightness_delta(o, u.tone1[1]);

    let gain = (o - i).exp2();
    let mut c = [rgb[0] * gain, rgb[1] * gain, rgb[2] * gain];

    // RAW perceptual highlight desaturation rolloff (0.4 per 1.4 stops of pull, capped at 0.55).
    if u.bw_tint[3] > 1e-5 && u.hdr[0] > 0.0 {
        let pull = 2.0 * u.hdr[0] * w_hl;
        let desat = (u.bw_tint[3] * pull / 1.4).min(0.55);
        let yc = dot3(c, LUMA);
        c = [mix(c[0], yc, desat), mix(c[1], yc, desat), mix(c[2], yc, desat)];
    }

    // ClarityMethod::Punch saturation coupling.
    if clarity_method > 0.5 && clarity_method < 1.5 && clarity_delta.abs() > 1e-6 {
        let lp = dot3(c, LUMA);
        let sat_p = (1.0 + 0.5 * clarity_delta.clamp(-1.0, 1.0)).max(0.0);
        c = [
            mix(lp, c[0], sat_p).max(0.0),
            mix(lp, c[1], sat_p).max(0.0),
            mix(lp, c[2], sat_p).max(0.0),
        ];
    }

    // ClarityMethod::Neutral strict chromaticity-preserving OKLab L contrast.
    if neutral_mode {
        let l_before = dot3(c, LUMA).max(1e-6);
        let l_after = l_before * (clarity_delta * u.tone1[0]).clamp(-2.0, 2.0).exp2();
        let mut lab = to_oklab(c);
        lab[0] = to_oklab([l_after, l_after, l_after])[0];
        let o_rgb = from_oklab(lab);
        c = [o_rgb[0].max(0.0), o_rgb[1].max(0.0), o_rgb[2].max(0.0)];
    }

    // Local masked adjustment layers.
    let uv = [src_px[0] / u.sizes[0].max(1.0), src_px[1] / u.sizes[1].max(1.0)];
    let layer_count = (u.grain_layers[3] as usize).min(MAX_LAYERS);
    for layer in u.layers.iter().take(layer_count) {
        let y_cur = dot3(c, LUMA);
        let m = eval_mask(layer, uv, y_cur);
        if m > 1e-5 {
            let lrgb = [c[0] * layer.adj1[0], c[1] * layer.adj1[1], c[2] * layer.adj1[2]];
            let li = dot3(lrgb, LUMA).max(1e-6).log2();
            let lt = li + layer.adj0[3] * detail;
            let lo = lt + contrast_delta(lt - PIVOT, layer.adj0[1] - 1.0) + layer.adj0[0];
            let lg = (lo - li).exp2();
            let mut lc = [lrgb[0] * lg, lrgb[1] * lg, lrgb[2] * lg];
            let ly = dot3(lc, LUMA);
            lc = [
                mix(ly, lc[0], layer.adj0[2]).max(0.0),
                mix(ly, lc[1], layer.adj0[2]).max(0.0),
                mix(ly, lc[2], layer.adj0[2]).max(0.0),
            ];
            c = mix3(c, lc, m);
        }
    }

    // Multi-channel Levels (RGB, R, G, B) + Curves (RGB, R, G, B) baked 1D LUT
    // (preserves HDR headroom above 1.0 per channel).
    if u.levels1[1] > 0.5 {
        let hdr_r = (c[0] - 1.0).max(0.0);
        let hdr_g = (c[1] - 1.0).max(0.0);
        let hdr_b = (c[2] - 1.0).max(0.0);
        let dr = linear_to_srgb_scalar(c[0].clamp(0.0, 1.0));
        let dg = linear_to_srgb_scalar(c[1].clamp(0.0, 1.0));
        let db = linear_to_srgb_scalar(c[2].clamp(0.0, 1.0));
        let mr = sample_tone_lut(u, dr)[0];
        let mg = sample_tone_lut(u, dg)[1];
        let mb = sample_tone_lut(u, db)[2];
        c = [
            srgb_to_linear_scalar(mr) + hdr_r,
            srgb_to_linear_scalar(mg) + hdr_g,
            srgb_to_linear_scalar(mb) + hdr_b,
        ];
    }

    // Luma Curve 1D LUT (luminance only, preserves hue, saturation, and HDR headroom).
    if u.levels1[2] > 0.5 {
        let y = dot3(c, LUMA).max(1e-6);
        let yd = linear_to_srgb_scalar(y.min(1.0));
        let mapped_d = sample_tone_lut(u, yd)[3];
        let mapped_lin = srgb_to_linear_scalar(mapped_d);
        let hdr_extra = (y - 1.0).max(0.0);
        let scale = (mapped_lin + hdr_extra) / y;
        c = [c[0] * scale, c[1] * scale, c[2] * scale];
    }

    // Saturation (+ gentle dehaze vibrance lift).
    let y = dot3(c, LUMA);
    let sat = (u.tone0[3] + dehaze * 0.15).max(0.0);
    c = [mix(y, c[0], sat).max(0.0), mix(y, c[1], sat).max(0.0), mix(y, c[2], sat).max(0.0)];

    // Black & White 6-hue mixer + optional toning.
    if u.levels1[3] > 0.5 {
        let y0 = dot3(c, LUMA);
        let max_c = c[0].max(c[1]).max(c[2]);
        let min_c = c[0].min(c[1]).min(c[2]);
        let chroma = max_c - min_c;
        let mut adj = 0.0f32;
        if chroma > 1e-5 {
            let r_w = (c[0] - c[1].max(c[2])).max(0.0);
            let g_w = (c[1] - c[0].max(c[2])).max(0.0);
            let b_w = (c[2] - c[0].max(c[1])).max(0.0);
            let y_w = (c[0].min(c[1]) - c[2]).max(0.0);
            let c_w = (c[1].min(c[2]) - c[0]).max(0.0);
            let m_w = (c[0].min(c[2]) - c[1]).max(0.0);
            adj = (r_w * u.bw0[0]
                + y_w * u.bw0[1]
                + g_w * u.bw0[2]
                + c_w * u.bw0[3]
                + b_w * u.bw1[0]
                + m_w * u.bw1[1])
                * 0.8;
        }
        let bw_y = (y0 + adj).max(0.0);
        let mono = [bw_y, bw_y, bw_y];
        let tinted = [bw_y * u.bw_tint[0], bw_y * u.bw_tint[1], bw_y * u.bw_tint[2]];
        c = mix3(mono, tinted, u.bw1[2]);
    }

    // Vignette (matches Swift KernelLibrary.finish: 1.5 EV reach, roundness 0.5 default).
    if u.vignette[0].abs() > 1e-5 {
        let mx = u.sizes[0] * 0.5;
        let my = u.sizes[1] * 0.5;
        let half_diag = (mx * mx + my * my).sqrt();
        let rx = (mx * std::f32::consts::SQRT_2 * 0.5 + half_diag * 0.5).max(1.0);
        let ry = (my * std::f32::consts::SQRT_2 * 0.5 + half_diag * 0.5).max(1.0);
        let dx = (src_px[0] - mx) / rx;
        let dy = (src_px[1] - my) / ry;
        let r = (dx * dx + dy * dy).sqrt();
        let width = 0.15 + 0.85 * u.vignette[2];
        let t = (0.5 + (r - u.vignette[1]) / width).clamp(0.0, 1.0);
        let v = t * t * (3.0 - 2.0 * t);
        let vg = (u.vignette[0] * 1.5 * v).exp2();
        c = [c[0] * vg, c[1] * vg, c[2] * vg];
    }

    // Procedural seeded film grain in image pixel space.
    if u.grain_layers[0] > 1e-5 {
        let scale = u.grain_layers[1].max(1.0);
        let gx = (src_px[0] / scale).floor().max(0.0) as u32;
        let gy = (src_px[1] / scale).floor().max(0.0) as u32;
        let seed = u.grain_layers[2] as u32;
        // Sum of two uniform hashes -> triangular zero-mean noise in [-1, 1].
        let n = grain_hash(gx, gy, seed) + grain_hash(gx.wrapping_add(17), gy.wrapping_add(31), seed ^ 0x5a5a) - 1.0;
        let y_g = dot3(c, LUMA);
        let mid_weight = smoothstep(0.0, 0.05, y_g) * (1.0 - smoothstep(0.8, 2.0, y_g));
        let factor = (n * u.grain_layers[0] * 0.35 * mid_weight).exp2();
        c = [(c[0] * factor).max(0.0), (c[1] * factor).max(0.0), (c[2] * factor).max(0.0)];
    }

    c
}

/// Downsamples a linear RGBA buffer by 2×2 box (matches `shaders/mip.wgsl`).
pub fn downsample_rgba_2x(src: &[[f32; 4]], sw: u32, sh: u32) -> (Vec<[f32; 4]>, u32, u32) {
    if sw == 0 || sh == 0 {
        return (Vec::new(), 0, 0);
    }
    let (dw, dh) = mip_size(sw, sh, 1);
    let mut dst = vec![[0.0f32; 4]; dw as usize * dh as usize];
    dst.par_chunks_mut(dw as usize).enumerate().for_each(|(y_us, row)| {
        let y = y_us as u32;
        let y0 = (y * 2).min(sh - 1) as usize;
        let y1 = (y * 2 + 1).min(sh - 1) as usize;
        for (x_us, out_px) in row.iter_mut().enumerate() {
            let x = x_us as u32;
            let x0 = (x * 2).min(sw - 1) as usize;
            let x1 = (x * 2 + 1).min(sw - 1) as usize;
            let a = src[y0 * sw as usize + x0];
            let b = src[y0 * sw as usize + x1];
            let c = src[y1 * sw as usize + x0];
            let d = src[y1 * sw as usize + x1];
            *out_px = [
                (a[0] + b[0] + c[0] + d[0]) * 0.25,
                (a[1] + b[1] + c[1] + d[1]) * 0.25,
                (a[2] + b[2] + c[2] + d[2]) * 0.25,
                (a[3] + b[3] + c[3] + d[3]) * 0.25,
            ];
        }
    });
    (dst, dw, dh)
}

/// Computes `(mean I, mean I²)` at `(dw, dh)` from a source image `(sw, sh)`
/// (matches `prep` / `prep_full` in `shaders/guided.wgsl`).
pub fn compute_moments(src: &[[f32; 4]], sw: u32, sh: u32, dw: u32, dh: u32, wb: [f32; 3]) -> Vec<[f32; 2]> {
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
        return Vec::new();
    }
    let bx = (sw / dw).max(1);
    let by = (sh / dh).max(1);
    let inv_n = 1.0 / (bx * by) as f32;
    let mut out = vec![[0.0f32; 2]; dw as usize * dh as usize];
    out.par_chunks_mut(dw as usize).enumerate().for_each(|(y_us, row)| {
        let oy = y_us as u32 * by;
        for (x_us, slot) in row.iter_mut().enumerate() {
            let ox = x_us as u32 * bx;
            let mut s = 0.0f32;
            let mut s2 = 0.0f32;
            for dy in 0..by {
                let sy = (oy + dy).min(sh - 1) as usize;
                for dx in 0..bx {
                    let sx = (ox + dx).min(sw - 1) as usize;
                    let p = src[sy * sw as usize + sx];
                    let rgb = [p[0] * wb[0], p[1] * wb[1], p[2] * wb[2]];
                    let i = dot3(rgb, LUMA).max(1e-6).log2();
                    s += i;
                    s2 += i * i;
                }
            }
            *slot = [s * inv_n, s2 * inv_n];
        }
    });
    out
}

/// Second-stage reduction of moments (matches `reduce` in `shaders/guided.wgsl`).
pub fn reduce_moments(src: &[[f32; 2]], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<[f32; 2]> {
    let bx = (sw / dw).max(1);
    let by = (sh / dh).max(1);
    let inv_n = 1.0 / (bx * by) as f32;
    let mut out = vec![[0.0f32; 2]; dw as usize * dh as usize];
    for y in 0..dh {
        let oy = y * by;
        for x in 0..dw {
            let ox = x * bx;
            let mut m = [0.0f32; 2];
            for dy in 0..by {
                let sy = (oy + dy).min(sh - 1) as usize;
                for dx in 0..bx {
                    let sx = (ox + dx).min(sw - 1) as usize;
                    let v = src[sy * sw as usize + sx];
                    m[0] += v[0];
                    m[1] += v[1];
                }
            }
            out[y as usize * dw as usize + x as usize] = [m[0] * inv_n, m[1] * inv_n];
        }
    }
    out
}

fn box_filter_2d<const N: usize>(src: &[[f32; N]], w: u32, h: u32, radius: i32) -> Vec<[f32; N]> {
    let r = radius.clamp(1, 128);
    let wi = w as i32;
    let hi = h as i32;
    let mut tmp = vec![[0.0f32; N]; w as usize * h as usize];
    for y in 0..hi {
        let row = y as usize * w as usize;
        for x in 0..wi {
            let lo = (x - r).max(0);
            let hi_x = (x + r).min(wi - 1);
            let mut sum = [0.0f32; N];
            for q in lo..=hi_x {
                let v = src[row + q as usize];
                for k in 0..N {
                    sum[k] += v[k];
                }
            }
            let n = (hi_x - lo + 1) as f32;
            tmp[row + x as usize] = sum.map(|s| s / n);
        }
    }
    let mut out = vec![[0.0f32; N]; w as usize * h as usize];
    for x in 0..wi {
        for y in 0..hi {
            let lo = (y - r).max(0);
            let hi_y = (y + r).min(hi - 1);
            let mut sum = [0.0f32; N];
            for q in lo..=hi_y {
                let v = tmp[q as usize * w as usize + x as usize];
                for k in 0..N {
                    sum[k] += v[k];
                }
            }
            let n = (hi_y - lo + 1) as f32;
            out[y as usize * w as usize + x as usize] = sum.map(|s| s / n);
        }
    }
    out
}

/// Regularisation of the tone base, in stops². Highlights and Shadows pick
/// their zone from a base that must stay smooth across texture (grass, hair,
/// cloud structure are within a stop of their surroundings) and follow only
/// the picture's large steps (a skyline is several stops), so a lift or a pull
/// keeps the local contrast inside the zone. The clarity base uses the
/// recipe's much smaller `eps` and follows fine edges; zoning from it flattens
/// what it lifts. Mirrors `TONE_BASE_EPS` in `shaders/guided.wgsl`.
pub const TONE_BASE_EPS: f32 = 2.0;

/// How much of the picture's own value the tone base keeps where the local
/// variance is `variance` stops²: `v² / (v² + eps²)`. Steeper than the guided
/// filter's `v / (v + eps)`, so texture (a standard deviation up to about a
/// stop) is smoothed almost completely while a step of three stops and more
/// is still followed, which a single ratio cannot do at any `eps`.
#[inline]
pub fn tone_base_weight(variance: f32) -> f32 {
    let v2 = variance * variance;
    v2 / (v2 + TONE_BASE_EPS * TONE_BASE_EPS)
}

/// Computes the self-guided `(mean_a, mean_b)` coefficient fields from proxy moments
/// (matches `box_h -> box_v -> coef -> box_h -> box_v` in `shaders/guided.wgsl`):
/// `[a, b]` of the clarity base, then `[a, b]` of the tone base ([`TONE_BASE_EPS`]).
pub fn compute_guided_ab(
    moments: &[[f32; 2]],
    pw: u32,
    ph: u32,
    radius_proxy_px: f32,
    eps: f32,
    plain_blur: bool,
) -> Vec<[f32; 4]> {
    let r = radius_proxy_px.round().max(1.0) as i32;
    let m = box_filter_2d(moments, pw, ph, r);
    let mut ab = vec![[0.0f32; 4]; m.len()];
    for (dst, v) in ab.iter_mut().zip(&m) {
        let (a, ta) = if plain_blur {
            (0.0, 0.0)
        } else {
            let variance = (v[1] - v[0] * v[0]).max(0.0);
            (variance / (variance + eps), tone_base_weight(variance))
        };
        *dst = [a, v[0] - a * v[0], ta, v[0] - ta * v[0]];
    }
    box_filter_2d(&ab, pw, ph, r)
}

/// 3×3 tent Gaussian downsample (matches `gauss_down` in `shaders/laplacian.wgsl`).
fn gauss_down_scalar(src: &[f32], sw: u32, sh: u32) -> (Vec<f32>, u32, u32) {
    let (dw, dh) = mip_size(sw, sh, 1);
    let mut dst = vec![0.0f32; dw as usize * dh as usize];
    let max_x = sw as i32 - 1;
    let max_y = sh as i32 - 1;
    for y in 0..dh {
        let cy = (y * 2) as i32;
        for x in 0..dw {
            let cx = (x * 2) as i32;
            let mut sum = 0.0f32;
            for dy in -1i32..=1 {
                let wy = if dy == 0 { 2.0 } else { 1.0 };
                let sy = (cy + dy).clamp(0, max_y) as usize;
                for dx in -1i32..=1 {
                    let wx = if dx == 0 { 2.0 } else { 1.0 };
                    let sx = (cx + dx).clamp(0, max_x) as usize;
                    sum += src[sy * sw as usize + sx] * (wx * wy);
                }
            }
            dst[y as usize * dw as usize + x as usize] = sum * (1.0 / 16.0);
        }
    }
    (dst, dw, dh)
}

/// Fast Local Laplacian unit-strength detail delta (Aubry et al. 2014).
///
/// Matches `shaders/laplacian.wgsl` identically:
/// - Input: proxy log2 luminance `mean_I` (channel 0 of `moments`)
/// - Output: unit-strength halo-free detail delta `Δ_unit(x, y)` at `(pw, ph)`
///   such that `I + clarity_llap * Δ_unit` enhances or smooths local contrast
///   without halos across high-contrast edges.
pub fn compute_local_laplacian(moments: &[[f32; 2]], pw: u32, ph: u32, sigma_r: f32) -> Vec<f32> {
    let n_levels = llap_levels(pw, ph);
    if n_levels < 2 {
        return vec![0.0; pw as usize * ph as usize];
    }

    // 1. Gaussian pyramid of input log2 luminance.
    let mut g_pyr: Vec<(Vec<f32>, u32, u32)> = Vec::with_capacity(n_levels);
    let base_i: Vec<f32> = moments.iter().map(|m| m[0]).collect();
    g_pyr.push((base_i, pw, ph));
    for l in 1..n_levels {
        let (prev, sw, sh) = &g_pyr[l - 1];
        g_pyr.push(gauss_down_scalar(prev, *sw, *sh));
    }

    // 2. Output Laplacian pyramid accumulator (detail levels 0..n_levels-1).
    let mut out_lap: Vec<Vec<f32>> = g_pyr
        .iter()
        .take(n_levels - 1)
        .map(|(_, w, h)| vec![0.0f32; *w as usize * *h as usize])
        .collect();

    let step = (LLAP_MAX_LOG - LLAP_MIN_LOG) / (LLAP_SAMPLES - 1) as f32;
    let inv_2sig2 = 0.5 / (sigma_r * sigma_r).max(1e-4);

    // 3. Remap around each reference intensity g_k and blend into output Laplacian.
    for k in 0..LLAP_SAMPLES {
        let gk = LLAP_MIN_LOG + k as f32 * step;
        let remap0: Vec<f32> = g_pyr[0]
            .0
            .iter()
            .map(|&i| {
                let d = i - gk;
                d * (-d * d * inv_2sig2).exp()
            })
            .collect();
        let mut r_pyr: Vec<(Vec<f32>, u32, u32)> = Vec::with_capacity(n_levels);
        r_pyr.push((remap0, pw, ph));
        for l in 1..n_levels {
            let (prev, sw, sh) = &r_pyr[l - 1];
            r_pyr.push(gauss_down_scalar(prev, *sw, *sh));
        }

        for l in 0..(n_levels - 1) {
            let (ref g_buf, lw, lh) = g_pyr[l];
            let (ref r_cur, _, _) = r_pyr[l];
            let (ref r_nxt, nw, nh) = r_pyr[l + 1];
            let acc = &mut out_lap[l];
            for y in 0..lh {
                for x in 0..lw {
                    let idx = y as usize * lw as usize + x as usize;
                    let g_clamped = g_buf[idx].clamp(LLAP_MIN_LOG, LLAP_MAX_LOG);
                    let w = (1.0 - (g_clamped - gk).abs() / step).max(0.0);
                    if w > 0.0 {
                        let up = sample_scalar_2d(
                            r_nxt,
                            nw,
                            nh,
                            [x as f32 + 0.5, y as f32 + 0.5],
                            [lw as f32, lh as f32],
                        );
                        let lap = r_cur[idx] - up;
                        acc[idx] += w * lap;
                    }
                }
            }
        }
    }

    // 4. Collapse from coarsest detail level down to level 0 (coarsest base delta = 0).
    let mut collapsed = vec![0.0f32; g_pyr[n_levels - 1].0.len()];
    let mut cw = g_pyr[n_levels - 1].1;
    let mut ch = g_pyr[n_levels - 1].2;
    for l in (0..(n_levels - 1)).rev() {
        let (_, lw, lh) = g_pyr[l];
        let mut next = vec![0.0f32; lw as usize * lh as usize];
        for y in 0..lh {
            for x in 0..lw {
                let idx = y as usize * lw as usize + x as usize;
                let up = sample_scalar_2d(
                    &collapsed,
                    cw,
                    ch,
                    [x as f32 + 0.5, y as f32 + 0.5],
                    [lw as f32, lh as f32],
                );
                next[idx] = out_lap[l][idx] + up;
            }
        }
        collapsed = next;
        cw = lw;
        ch = lh;
    }
    collapsed
}

fn run_core_develop_cpu(
    src: &[[f32; 4]],
    width: u32,
    height: u32,
    plan: &DevelopPlan,
    u_override: DevelopUniforms,
    quality: MomentsQuality,
) -> Vec<[f32; 4]> {
    if width == 0 || height == 0 {
        return Vec::new();
    }
    let proxy_level = choose_proxy_level(width, height);
    let (pw, ph) = mip_size(width, height, proxy_level);

    let moments = compute_proxy_moments_cpu(src, width, height, proxy_level, plan.wb, quality);
    let scale = pw as f32 / width as f32;
    let ab = compute_guided_ab(&moments, pw, ph, plan.guided_radius * scale, plan.guided_eps, plan.plain_blur);
    let llap = if plan.llap_active {
        compute_local_laplacian(&moments, pw, ph, plan.llap_sigma_r)
    } else {
        vec![0.0f32; pw as usize * ph as usize]
    };

    let mut u = u_override;
    u.sizes = [width as f32, height as f32, pw as f32, ph as f32];
    u.view = [0.0, 0.0, 1.0, 0.0];
    u.dest = [width as f32, height as f32, 1.0, 1.0];

    let mut out = vec![[0.0f32; 4]; width as usize * height as usize];
    let w_us = width as usize;
    let dst_size = [width as f32, height as f32];
    let llap_active = plan.llap_active;
    out.par_chunks_mut(w_us).enumerate().for_each(|(y_us, out_row)| {
        let src_row = &src[y_us * w_us..(y_us + 1) * w_us];
        let gy = y_us as f32 + 0.5;
        for (x_us, (dst_px, &px)) in out_row.iter_mut().zip(src_row.iter()).enumerate() {
            let src_pos = [x_us as f32 + 0.5, gy];
            let ab_v = sample_field_2d(&ab, pw, ph, src_pos, dst_size);
            let llap_v = if llap_active {
                sample_scalar_2d(&llap, pw, ph, src_pos, dst_size)
            } else {
                0.0
            };
            let rgb = develop_pixel([px[0], px[1], px[2]], ab_v, llap_v, src_pos, &u);
            *dst_px = [rgb[0], rgb[1], rgb[2], px[3]];
        }
    });
    out
}

/// Full CPU develop render with optional EXIF orientation, DNG opcodes, and LUT resolver.
/// Returns `(developed_linear_rgba, output_width, output_height)`.
pub fn render_cpu_with_context(
    src: &[[f32; 4]],
    width: u32,
    height: u32,
    recipe: &EditRecipe,
    quality: MomentsQuality,
    ctx: DevelopContext<'_>,
) -> (Vec<[f32; 4]>, u32, u32) {
    let norm = crate::params::normalized_for_source(recipe, ctx.is_raw, ctx.monochrome_sensor);
    let plan = DevelopPlan::from_recipe_with_source(recipe, ctx.is_raw, ctx.as_shot_wb);
    let has_dng = ctx.dng.is_some_and(|d| !d.is_empty());
    let flags = StageFlags::from_recipe_with_source(recipe, has_dng, ctx.is_raw, ctx.monochrome_sensor);

    if !flags.uses_extended_pipeline() && ctx.mask_overlay.active_layer_index.is_none() {
        if ctx.orientation == 1 {
            return (run_core_develop_cpu(src, width, height, &plan, plan.uniforms, quality), width, height);
        }
        // Fast path with EXIF orientation 2..=8 (mirrors `export.wgsl`).
        let core = run_core_develop_cpu(src, width, height, &plan, plan.uniforms, quality);
        return apply_geometry_cpu(&core, width, height, ctx.orientation, None, None);
    }

    // Extended Stage 1 -> Stage 2A/2B -> Core -> Stage 3 -> Orient -> Layers -> Detail -> Geometry -> Finish.
    let mut cur = src.to_vec();
    let mut cur_w = width;
    let mut cur_h = height;

    // 1. Pre-tone Lens Correction (DNG WarpRectilinear/FixVignetteRadial + manual LensCorrection, raw sensor space).
    if flags.has_pre_lens {
        let (_, _, _, vendor_lens) = effective_base_characteristics(recipe, ctx.is_raw);
        cur = apply_lens_cpu(&cur, cur_w, cur_h, norm.lens.as_ref(), ctx.dng, vendor_lens);
    }

    // 2. Pre-tone Spatial Passes (NoiseReduction, Moire, Dehaze).
    if flags.has_noise_reduction
        && let Some(nr) = norm.noise_reduction.as_ref()
    {
        cur = apply_noise_reduction_cpu(&cur, cur_w, cur_h, nr);
    }
    if flags.has_moire
        && let Some(moire) = norm.moire.as_ref()
    {
        cur = apply_moire_cpu(&cur, cur_w, cur_h, moire);
    }
    if flags.has_dehaze
        && let Some(dh) = norm.dehaze.as_ref()
    {
        cur = apply_dehaze_cpu(&cur, cur_w, cur_h, dh, crate::params::dehaze_scene_gain(recipe, ctx.is_raw));
    }

    // 3. Core Guided/Local-Laplacian Tone/HDR/Clarity/Layers pass.
    let core_u = plan.uniforms_for_extended_core(flags);
    cur = run_core_develop_cpu(&cur, cur_w, cur_h, &plan, core_u, quality);

    // 4. Stage 3 Plan (BaseCharacteristics, ToneLut1024, ColorLut361, ColorBalance,
    //    TonalityProtection, 4-slot 3D LutStack, Monochrome darkroom Toning).
    let mut stage3 = Stage3Plan::from_recipe_with_source(
        recipe,
        ctx.lut_resolver,
        flags.stage3_handles_tone_lut(),
        flags.stage3_handles_bw(),
        flags.has_extended_finish,
        ctx.is_raw,
    );
    if let Some(curve) = ctx.base_curve {
        stage3.base_lut = std::sync::Arc::clone(curve);
    }

    // 3b. Monochrome AdaptiveTone + Structure (display-referred local stages):
    // On RAW sources with `BaseToneCurve::Auto`, apply the filmic curve first so AdaptiveTone
    // and MonochromeStructure see display-referred luminance (matching Swift's `CIRAWFilter`
    // order). Both stages and `TonalityProtection` extremes share `pre_mono_origin`.
    let pre_mono_origin = if flags.has_adaptive_tone || flags.has_monochrome_structure {
        if stage3.uniforms.dims[2] > 0.5 {
            let mode = stage3.uniforms.dims[2];
            for px in &mut cur {
                let rgb = apply_base_curve([px[0], px[1], px[2]], mode, &stage3.base_lut);
                px[0] = rgb[0];
                px[1] = rgb[1];
                px[2] = rgb[2];
            }
            stage3.uniforms.dims[2] = 0.0;
        }
        let origin = cur.clone();
        if flags.has_adaptive_tone
            && let Some(at) = norm.adaptive_tone.as_ref()
        {
            cur = apply_adaptive_tone_with_origin_cpu(&cur, Some(&origin), cur_w, cur_h, at);
        }
        if flags.has_monochrome_structure
            && let Some(mono) = norm.monochrome.as_ref()
        {
            cur = apply_monochrome_structure_with_origin_cpu(&cur, Some(&origin), cur_w, cur_h, mono);
        }
        Some(origin)
    } else {
        None
    };

    // Snapshot pre-Stage-3 color image before B&W / darkroom toning so local
    // layers (Control Point Color Selectivity & ColorRange) sample original hues.
    let mut pre_stage3_orig = if flags.has_compositor_layers || ctx.mask_overlay.active_layer_index.is_some() {
        Some(cur.clone())
    } else {
        None
    };

    if stage3.stage3_active {
        if stage3.uniforms.flags1[1] > 0.5 {
            let extremes_src = pre_mono_origin.as_deref().unwrap_or(&cur);
            let (pw, ph) = proxy_dims(cur_w, cur_h, 192);
            let proxy = downsample_rgba_cpu(extremes_src, cur_w, cur_h, pw, ph);
            let (hi, lo) = compute_tonality_extremes_cpu(&proxy, pw, ph, &stage3);
            stage3.set_protection_extremes(hi, lo);
        }
        cur = apply_stage3_cpu(&cur, cur_w, cur_h, &stage3);
    }

    // 4b. Global 3-Band Skin Smoothing + Unlimited-Layer Compositor (upright EXIF-oriented space).
    let mut remaining_orientation = ctx.orientation;
    if remaining_orientation != 1
        && (flags.has_compositor_layers || ctx.mask_overlay.active_layer_index.is_some())
    {
        let (warped, nw, nh) = apply_geometry_cpu(&cur, cur_w, cur_h, remaining_orientation, None, None);
        if let Some(orig) = pre_stage3_orig.take() {
            let (orig_warped, _, _) = apply_geometry_cpu(&orig, cur_w, cur_h, remaining_orientation, None, None);
            pre_stage3_orig = Some(orig_warped);
        }
        cur = warped;
        cur_w = nw;
        cur_h = nh;
        remaining_orientation = 1;
    }
    if flags.has_smoothing
        && let Some(sm) = norm.smoothing
    {
        cur = apply_smoothing_cpu(&cur, cur_w, cur_h, sm);
    }
    if flags.has_compositor_layers || ctx.mask_overlay.active_layer_index.is_some() {
        let mask_layers = norm.effective_mask_layers();
        if !mask_layers.is_empty() {
            let (layered, _) = composite_layers_cpu(
                &cur,
                pre_stage3_orig.as_deref(),
                cur_w,
                cur_h,
                &mask_layers,
                ctx.external_masks,
                ctx.mask_overlay,
            );
            cur = layered;
        }
    }

    // 5. Post-pointwise Detail Passes (Sharpening, PurpleFringe).
    if flags.has_sharpening {
        if let Some((amount, range_sigma)) = crate::params::clarity_fine_band(&norm) {
            let (sigma, fade) = crate::params::clarity_fine_sigma(cur_w, cur_h);
            cur = apply_detail_band_cpu(&cur, cur_w, cur_h, amount * fade, sigma, range_sigma);
        }
        if let Some(amount) = crate::params::structure_amount(&norm) {
            cur = apply_structure_cpu(&cur, cur_w, cur_h, amount, crate::params::STRUCTURE_SIGMA_PX);
        }
        if let Some(sh) = norm.sharpening.as_ref() {
            cur = apply_sharpening_cpu(&cur, cur_w, cur_h, sh);
        }
    }
    if flags.has_purple_fringe
        && let Some(pf) = norm.purple_fringe.as_ref()
    {
        cur = apply_purple_fringe_cpu(&cur, cur_w, cur_h, pf);
    }

    // 6. Stage 1 Geometry & remaining EXIF Orientation (turns, flips, keystone, straighten, crop).
    if flags.has_geometry || remaining_orientation != 1 {
        let (warped, nw, nh) = apply_geometry_cpu(
            &cur,
            cur_w,
            cur_h,
            remaining_orientation,
            norm.geometry.as_ref(),
            norm.keystone.as_ref(),
        );
        cur = warped;
        cur_w = nw;
        cur_h = nh;
    }

    // 7. Finish Pass on final output frame (VignetteFull, BurnEdges, 4-Style GrainFull).
    if stage3.finish_active {
        cur = apply_finish_cpu(&cur, cur_w, cur_h, &stage3, ctx.render_scale.max(1e-3));
    }

    (cur, cur_w, cur_h)
}

/// Full CPU develop render on a flat linear RGBA image, returning developed linear RGBA.
///
/// Mirrors the GPU `DevelopEngine` exactly (same Stage 1–3 passes, proxy level,
/// two-stage moments, guided filter, Local Laplacian, and pointwise math).
pub fn render_cpu(
    src: &[[f32; 4]],
    width: u32,
    height: u32,
    recipe: &EditRecipe,
    quality: MomentsQuality,
) -> Vec<[f32; 4]> {
    render_cpu_with_context(src, width, height, recipe, quality, DevelopContext::default()).0
}

/// Full CPU develop render operating on copy-on-write 256² [`TileImage`] tiles.
/// Output is bit-identical to [`render_cpu`].
pub fn render_cpu_tiled(source: &TileImage, recipe: &EditRecipe, quality: MomentsQuality) -> TileImage {
    render_cpu_tiled_with_context(source, recipe, quality, DevelopContext::default())
}

/// Like [`render_cpu_tiled`], binding full [`DevelopContext`] (EXIF orientation, DNG opcodes,
/// 3D LUT resolver, external AI/Face masks, RAW flag, and as-shot white balance).
pub fn render_cpu_tiled_with_context(
    source: &TileImage,
    recipe: &EditRecipe,
    quality: MomentsQuality,
    ctx: DevelopContext<'_>,
) -> TileImage {
    let width = source.width();
    let height = source.height();
    let flat = source.to_rgba_f32();
    let has_dng = ctx.dng.is_some_and(|d| !d.is_empty());
    let flags = StageFlags::from_recipe_with_source(recipe, has_dng, ctx.is_raw, ctx.monochrome_sensor);
    if flags.uses_extended_pipeline() || ctx.orientation != 1 || ctx.mask_overlay.active_layer_index.is_some() {
        let (out, ow, oh) = render_cpu_with_context(&flat, width, height, recipe, quality, ctx);
        return TileImage::from_rgba_f32(ow, oh, &out);
    }

    let plan = DevelopPlan::from_recipe_with_source(recipe, ctx.is_raw, ctx.as_shot_wb);
    let proxy_level = choose_proxy_level(width, height);
    let (pw, ph) = mip_size(width, height, proxy_level);

    let moments = compute_proxy_moments_cpu(&flat, width, height, proxy_level, plan.wb, quality);
    let scale = pw as f32 / width as f32;
    let ab = compute_guided_ab(&moments, pw, ph, plan.guided_radius * scale, plan.guided_eps, plan.plain_blur);
    let llap = if plan.llap_active {
        compute_local_laplacian(&moments, pw, ph, plan.llap_sigma_r)
    } else {
        vec![0.0f32; pw as usize * ph as usize]
    };

    let mut u = plan.uniforms;
    u.sizes = [width as f32, height as f32, pw as f32, ph as f32];
    u.view = [0.0, 0.0, 1.0, 0.0];
    u.dest = [TILE_SIZE as f32, TILE_SIZE as f32, 1.0, 1.0];

    let tiles_x = source.tiles_x();
    let tiles_y = source.tiles_y();
    let tile_total = (tiles_x as usize) * (tiles_y as usize);
    let dst_size = [width as f32, height as f32];
    let llap_active = plan.llap_active;

    let rendered_tiles: Vec<(u32, u32, Arc<RgbaTile>)> = (0..tile_total)
        .into_par_iter()
        .map(|idx| {
            let ty = (idx as u32) / tiles_x;
            let tx = (idx as u32) % tiles_x;
            let rect = source.tile_rect(tx, ty);
            let src_tile = source.tile(tx, ty);
            let mut pixels = vec![[0.0f32; 4]; rect.width as usize * rect.height as usize];
            for ly in 0..rect.height {
                let gy = (rect.y + ly) as f32 + 0.5;
                let row_off = ly as usize * rect.width as usize;
                for lx in 0..rect.width {
                    let px = src_tile.get(lx, ly);
                    let src_pos = [(rect.x + lx) as f32 + 0.5, gy];
                    let ab_v = sample_field_2d(&ab, pw, ph, src_pos, dst_size);
                    let llap_v = if llap_active {
                        sample_scalar_2d(&llap, pw, ph, src_pos, dst_size)
                    } else {
                        0.0
                    };
                    let rgb = develop_pixel([px[0], px[1], px[2]], ab_v, llap_v, src_pos, &u);
                    pixels[row_off + lx as usize] = [rgb[0], rgb[1], rgb[2], px[3]];
                }
            }
            (tx, ty, Arc::new(RgbaTile { width: rect.width, height: rect.height, pixels }))
        })
        .collect();

    let mut dst = TileImage::new(width, height);
    for (tx, ty, tile) in rendered_tiles {
        dst.replace_tile(tx, ty, tile);
    }
    dst
}

fn compute_proxy_moments_cpu(
    src: &[[f32; 4]],
    width: u32,
    height: u32,
    proxy_level: u32,
    wb: [f32; 3],
    quality: MomentsQuality,
) -> Vec<[f32; 2]> {
    let (pw, ph) = mip_size(width, height, proxy_level);
    let (input_buf, iw, ih) = match quality {
        MomentsQuality::Drag if proxy_level >= 1 && width >= 2 && height >= 2 => {
            let (m1, w1, h1) = downsample_rgba_2x(src, width, height);
            (std::borrow::Cow::Owned(m1), w1, h1)
        }
        _ => (std::borrow::Cow::Borrowed(src), width, height),
    };
    if proxy_level > 2 {
        let (sw, sh) = mip_size(width, height, 2);
        let stage = compute_moments(&input_buf, iw, ih, sw, sh, wb);
        reduce_moments(&stage, sw, sh, pw, ph)
    } else {
        compute_moments(&input_buf, iw, ih, pw, ph, wb)
    }
}

/// Generates a rich synthetic scene-linear test image (backlit high-contrast
/// window with crossbar for halo testing, HDR highlights > 1.0, stop wedge,
/// colour patches, mid-contrast texture, and radial skin gradient).
/// Synthetic only — never reads real photographs.
pub fn generate_synthetic_target(width: u32, height: u32) -> Vec<[f32; 4]> {
    let mut out = vec![[0.0f32; 4]; width as usize * height as usize];
    for y in 0..height {
        let v = (y as f32 + 0.5) / height as f32;
        for x in 0..width {
            let u = (x as f32 + 0.5) / width as f32;
            let rgb = if u < 0.5 && v < 0.5 {
                // Panel 0: Backlit HDR window with dark crossbar (halo test)
                let in_win = u > 0.12 && u < 0.38 && v > 0.10 && v < 0.40;
                let on_bar = (u - 0.25).abs() < 0.015 || (v - 0.25).abs() < 0.015;
                if in_win && !on_bar {
                    [3.5, 3.3, 3.0]
                } else {
                    [0.04, 0.042, 0.045]
                }
            } else if u >= 0.5 && v < 0.5 {
                // Panel 1: −6..+3 stop linear exposure wedge + mid-contrast sine texture
                let stop = -6.0 + (u - 0.5) * 2.0 * 9.0;
                let base = 0.18 * stop.exp2();
                let tex = if v > 0.25 {
                    let s = ((u * 90.0).sin() * (v * 90.0).sin()) * 0.25;
                    (1.0 + s).max(0.1)
                } else {
                    1.0
                };
                [base * tex, base * tex, base * tex]
            } else if u < 0.5 && v >= 0.5 {
                // Panel 2: Saturated colour patches (R, Y, G, C, B, M)
                let col = ((u * 2.0 * 6.0).floor() as u32).min(5);
                let row = if v < 0.75 { 0.45 } else { 0.14 };
                let p = match col {
                    0 => [0.95, 0.12, 0.10],
                    1 => [0.90, 0.80, 0.10],
                    2 => [0.12, 0.85, 0.16],
                    3 => [0.10, 0.75, 0.88],
                    4 => [0.14, 0.20, 0.92],
                    _ => [0.85, 0.15, 0.80],
                };
                [p[0] * row, p[1] * row, p[2] * row]
            } else {
                // Panel 3: Soft warm sphere over cool sky (radial & luminance mask test)
                let dx = (u - 0.75) * 4.0;
                let dy = (v - 0.75) * 4.0;
                let r2 = dx * dx + dy * dy;
                if r2 < 0.7 {
                    let shade = (1.0 - r2 * 0.75).max(0.08);
                    [0.42 * shade, 0.26 * shade, 0.18 * shade]
                } else {
                    [0.10, 0.22, 0.48]
                }
            };
            out[y as usize * width as usize + x as usize] = [rgb[0], rgb[1], rgb[2], 1.0];
        }
    }
    out
}

/// Computes a 256-bin R/G/B/Luma histogram on CPU (matches `shaders/histogram.wgsl`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Histogram {
    pub r: [u32; 256],
    pub g: [u32; 256],
    pub b: [u32; 256],
    pub luma: [u32; 256],
}

impl Default for Histogram {
    fn default() -> Self {
        Self { r: [0; 256], g: [0; 256], b: [0; 256], luma: [0; 256] }
    }
}

pub fn compute_histogram_cpu(pixels: &[[f32; 4]]) -> Histogram {
    let mut h = Histogram::default();
    let bin = |v: f32| -> usize {
        let s = linear_to_srgb_scalar(v.clamp(0.0, 1.0));
        ((s * 255.0 + 0.5) as usize).min(255)
    };
    for p in pixels {
        h.r[bin(p[0])] += 1;
        h.g[bin(p[1])] += 1;
        h.b[bin(p[2])] += 1;
        let y = dot3([p[0], p[1], p[2]], LUMA);
        h.luma[bin(y)] += 1;
    }
    h
}

#[cfg(test)]
mod tone_zone_tests {
    use super::*;

    /// A flat grey of `stops` above mid-grey, through the tone stage with `hdr` set.
    fn toned(stops: f32, hdr: [f32; 4]) -> f32 {
        let v = 0.18 * stops.exp2();
        let u = DevelopUniforms { hdr, ..DevelopUniforms::default() };
        // A flat area: both bases equal the pixel (a = 0, b = its log luminance).
        let log = v.log2();
        let out = develop_pixel([v, v, v], [0.0, log, 0.0, log], 0.0, [0.0, 0.0], &u);
        (out[1] / v).log2()
    }

    /// A flat grey of linear value `v` through the tone stage with contrast
    /// scale `con` and brightness `bri`; the linear value that comes out.
    fn graded(v: f32, con: f32, bri: f32) -> f32 {
        let u = DevelopUniforms { tone1: [con, bri, 0.0, 0.0], ..DevelopUniforms::default() };
        let log = v.log2();
        develop_pixel([v, v, v], [0.0, log, 0.0, log], 0.0, [0.0, 0.0], &u)[1]
    }

    #[test]
    fn contrast_and_brightness_hold_white_and_black_in_place() {
        // Every strength the sliders reach: contrast ±100 is a scale of 0.25…1.75.
        for (con, bri) in [(1.75, 0.0), (0.25, 0.0), (1.0, 1.0), (1.0, -1.0), (1.75, 1.0), (0.25, -1.0)] {
            // White stays white, headroom above it is untouched.
            for v in [1.0f32, 2.0, 6.0] {
                assert!((graded(v, con, bri) - v).abs() < 1e-4 * v, "con {con} bri {bri} at {v}");
            }
            // Black stays black: nothing near it is lifted into view.
            assert!(graded(1e-6, con, bri) < 1e-3, "con {con} bri {bri} lifts black");
            // A brighter tone never ends up darker.
            let mut last = 0.0f32;
            for step in 0..=400 {
                let v = 0.18 * (-12.0 + step as f32 * 0.04).exp2();
                let out = graded(v, con, bri);
                assert!(out >= last, "con {con} bri {bri} folds at {v}");
                last = out;
            }
        }
    }

    #[test]
    fn contrast_steepens_the_midtones_and_brightness_lifts_them() {
        // Mid-grey is the pivot; a stop either side moves apart by the scale.
        assert!((graded(0.18, 1.5, 0.0) - 0.18).abs() < 1e-5);
        let spread = (graded(0.18 * 1.07, 1.5, 0.0) / graded(0.18 / 1.07, 1.5, 0.0)).log2() / (1.07f32 * 1.07).log2();
        assert!((spread - 1.5).abs() < 0.02, "midtone slope {spread}");
        // The old straight slope put a tone 2 stops over mid-grey above white
        // at this strength; the S keeps it below.
        let bright = graded(0.72, 1.5, 0.0);
        assert!(bright > 0.72 && bright < 1.0, "{bright}");
        // Brightness +50 lifts mid-grey by about 0.6 stops, −50 lowers it.
        let up = (graded(0.18, 1.0, 0.5) / 0.18).log2();
        let down = (graded(0.18, 1.0, -0.5) / 0.18).log2();
        assert!((up - 0.6).abs() < 0.05 && down < -0.6, "up {up} down {down}");
    }

    #[test]
    fn highlights_and_shadows_leave_the_midtones_alone() {
        // Mid-grey and a stop around it do not move by more than a twentieth of a stop.
        for stops in [-0.25, 0.0, 0.25] {
            assert!(toned(stops, [1.0, 0.0, 0.0, 0.0]).abs() < 0.05, "highlights at {stops}");
            assert!(toned(stops, [0.0, 1.0, 0.0, 0.0]).abs() < 0.05, "shadows at {stops}");
        }
        // The far ends get the full amount: 2 stops down, 2.5 up.
        assert!((toned(4.0, [1.0, 0.0, 0.0, 0.0]) + 2.0).abs() < 1e-3);
        assert!((toned(-4.5, [0.0, 1.0, 0.0, 0.0]) - 2.5).abs() < 1e-3);
        // Negative amounts do the opposite.
        assert!(toned(4.0, [-1.0, 0.0, 0.0, 0.0]) > 1.9);
        assert!(toned(-4.5, [0.0, -1.0, 0.0, 0.0]) < -2.4);
    }

    #[test]
    fn a_brighter_area_never_ends_up_darker() {
        for hdr in [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [1.0, 1.0, 0.0, 0.0], [0.0, 0.0, -1.0, 1.0]] {
            let mut previous = f32::NEG_INFINITY;
            for step in 0..=200 {
                let stops = -7.0 + step as f32 * 0.06;
                let out = stops + toned(stops, hdr);
                assert!(out > previous, "{hdr:?}: {stops} stops came out at {out}, below {previous}");
                previous = out;
            }
        }
    }

    #[test]
    fn a_raw_has_its_zones_a_little_higher() {
        let raw = DevelopPlan::from_recipe_with_source(&EditRecipe::default(), true, None).uniforms;
        let still = DevelopPlan::from_recipe_with_source(&EditRecipe::default(), false, None).uniforms;
        assert_eq!(raw.vignette[3], crate::params::RAW_ZONE_OFFSET_STOPS);
        assert_eq!(still.vignette[3], 0.0);
    }

    #[test]
    fn the_tone_base_smooths_texture_and_follows_large_steps() {
        // Texture: a standard deviation of half a stop. A skyline: a five-stop step.
        assert!(tone_base_weight(0.25) < 0.02);
        assert!(tone_base_weight(1.0) < 0.25);
        assert!(tone_base_weight(6.25) > 0.9);

        // On a half-and-half picture with fine texture on both sides, the tone
        // base ignores the texture and keeps the step.
        let (w, h) = (96u32, 48u32);
        let mut moments = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            for x in 0..w {
                let side = if x < w / 2 { -3.0f32 } else { 2.0 };
                let texture = if (x + y) % 2 == 0 { 0.4 } else { -0.4 };
                let i = side + texture;
                moments.push([i, i * i]);
            }
        }
        let ab = compute_guided_ab(&moments, w, h, 6.0, 0.05, false);
        let base = |x: u32, y: u32, i: f32| {
            let c = ab[(y * w + x) as usize];
            c[2] * i + c[3]
        };
        // Deep inside the dark side, a light and a dark texel share one base value.
        let (light, dark) = (base(12, 24, -2.6), base(13, 24, -3.4));
        assert!((light - dark).abs() < 0.05, "{light} vs {dark}");
        assert!((light + 3.0).abs() < 0.1, "{light}");
        // Across the step the base still differs by most of the five stops.
        let (left, right) = (base(46, 24, -3.0), base(49, 24, 2.0));
        assert!(right - left > 3.5, "{left} -> {right}");
    }
}
