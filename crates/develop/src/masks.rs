//! Pre-geometry oriented pixel-space `MaskEvaluator` (`Full`, `Linear`, `Radial`/`ControlPoint`
//! Bell + `similarityMask` Tone/Color Selectivity, `ColorRange` + eyedropper,
//! `LuminanceRange`, `Add`/`Subtract`/`Intersect`, separable 1D FIR Gaussian `feather`,
//! joint self-guided mask upsampling, and tight `MaskBounds` scissor).

use std::collections::HashMap;

use bytemuck::{Pod, Zeroable};
use mirume_gpu::wgpu;

use crate::brush::{BrushGpuRasterizer, make_r32f_tex, rasterize_strokes_cpu, readback_r32f_texture, tile_mask_to_vec};
use crate::recipe::{
    AiSelection, ColorRange, FaceRegion, LinearGradient, LuminanceRange, MaskComponent, MaskComponentMode, MaskShape,
    NormalizedPoint, RadialFalloff, RadialGradient, SwiftMask,
};

pub(crate) const MASKS_WGSL: &str = include_str!("shaders/masks.wgsl");

/// Pixel threshold (`1/512`) used to compute tight [`MaskBounds`] scissors.
pub const MASK_BOUNDS_THRESHOLD: f32 = 1.0 / 512.0;

/// Maximum 1D FIR Gaussian feather kernel radius in pixels.
pub const MAX_FEATHER_RADIUS: usize = 64;

const LUMA: [f32; 3] = [0.2126, 0.7152, 0.0722];

/// Tight exclusive pixel bounding rectangle `[x0, y0, x1, y1)` where `mask > 1/512`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MaskBounds {
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
}

impl MaskBounds {
    pub fn width(self) -> u32 {
        self.x1.saturating_sub(self.x0)
    }

    pub fn height(self) -> u32 {
        self.y1.saturating_sub(self.y0)
    }

    pub fn is_empty(self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }

    pub fn area(self) -> u64 {
        u64::from(self.width()) * u64::from(self.height())
    }
}

/// Externally provided R8 mask buffer (AI subject/people/select or Portrait face part).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalMask {
    pub width: u32,
    pub height: u32,
    /// Row-major `R8Unorm` mask (`0` = unmasked, `255` = full mask).
    pub data: Vec<u8>,
}

impl ExternalMask {
    pub fn new(width: u32, height: u32, data: Vec<u8>) -> Self {
        assert_eq!(data.len(), width as usize * height as usize, "external mask size mismatch");
        Self { width, height, data }
    }

    /// Bilinearly samples the R8 mask at target pixel `(px, py)` of a `(dst_w, dst_h)` grid.
    pub fn sample_bilinear(&self, px: u32, py: u32, dst_w: u32, dst_h: u32) -> f32 {
        if self.width == 0 || self.height == 0 || dst_w == 0 || dst_h == 0 {
            return 0.0;
        }
        let fx = (px as f32 + 0.5) * self.width as f32 / dst_w as f32 - 0.5;
        let fy = (py as f32 + 0.5) * self.height as f32 / dst_h as f32 - 0.5;
        let x0 = fx.floor() as i32;
        let y0 = fy.floor() as i32;
        let tx = fx - x0 as f32;
        let ty = fy - y0 as f32;
        let get = |x: i32, y: i32| -> f32 {
            let cx = x.clamp(0, self.width as i32 - 1) as usize;
            let cy = y.clamp(0, self.height as i32 - 1) as usize;
            f32::from(self.data[cy * self.width as usize + cx]) / 255.0
        };
        let c00 = get(x0, y0);
        let c10 = get(x0 + 1, y0);
        let c01 = get(x0, y0 + 1);
        let c11 = get(x0 + 1, y0 + 1);
        let top = c00 + (c10 - c00) * tx;
        let bot = c01 + (c11 - c01) * tx;
        (top + (bot - top) * ty).clamp(0.0, 1.0)
    }

    pub fn to_f32(&self) -> Vec<f32> {
        self.data.iter().map(|&b| f32::from(b) / 255.0).collect()
    }
}

/// Lookup provider for externally computed segmentation (`Subject`, `People`, `Select`)
/// and portrait (`Face`) R8 masks.
#[derive(Clone, Debug, Default)]
pub struct ExternalMaskProvider {
    pub subject: Option<ExternalMask>,
    pub people: Option<ExternalMask>,
    pub selections: Vec<(AiSelection, ExternalMask)>,
    pub faces: HashMap<FaceRegion, ExternalMask>,
}

impl ExternalMaskProvider {
    pub fn lookup(&self, shape: &MaskShape) -> Option<&ExternalMask> {
        match shape {
            MaskShape::Subject => self.subject.as_ref(),
            MaskShape::People => self.people.as_ref(),
            MaskShape::Select(sel) => self.selections.iter().find(|(s, _)| s == sel).map(|(_, m)| m),
            MaskShape::Face(region) => self.faces.get(region),
            _ => None,
        }
    }
}

// ---- Shared Colour & Transfer Helpers (exact mirror of KernelLibrary.swift) ------

#[inline]
pub(crate) fn sstep(e0: f32, e1: f32, x: f32) -> f32 {
    let d = e1 - e0;
    if d.abs() < 1e-7 {
        return if x >= e1 { 1.0 } else { 0.0 };
    }
    let t = ((x - e0) / d).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Symmetric sRGB display transfer matching Swift `KernelLibrary.encodeDisplay`.
#[inline]
pub fn encode_display_scalar(c: f32) -> f32 {
    let a = c.abs();
    let mag = if a <= 0.0031308 {
        a * 12.92
    } else {
        1.055 * a.powf(1.0 / 2.4) - 0.055
    };
    if c >= 0.0 { mag } else { -mag }
}

/// Symmetric sRGB inverse transfer matching Swift `KernelLibrary.decodeDisplay`.
#[inline]
pub fn decode_display_scalar(c: f32) -> f32 {
    let a = c.abs();
    let mag = if a <= 0.04045 {
        a / 12.92
    } else {
        ((a + 0.055) / 1.055).powf(2.4)
    };
    if c >= 0.0 { mag } else { -mag }
}

#[inline]
pub fn encode_display_rgb(c: [f32; 3]) -> [f32; 3] {
    [
        encode_display_scalar(c[0]),
        encode_display_scalar(c[1]),
        encode_display_scalar(c[2]),
    ]
}

#[inline]
pub fn decode_display_rgb(c: [f32; 3]) -> [f32; 3] {
    [
        decode_display_scalar(c[0]),
        decode_display_scalar(c[1]),
        decode_display_scalar(c[2]),
    ]
}

#[inline]
fn cbrt_signed(x: f32) -> f32 {
    let mag = x.abs().powf(1.0 / 3.0);
    if x >= 0.0 { mag } else { -mag }
}

/// Converts scene-linear sRGB to OKLab (Björn Ottosson), matching `KernelLibrary.toOKLab`.
#[inline]
pub fn linear_rgb_to_oklab(c: [f32; 3]) -> [f32; 3] {
    let l = cbrt_signed(0.412_221_47 * c[0] + 0.536_332_55 * c[1] + 0.051_445_99 * c[2]);
    let m = cbrt_signed(0.211_903_5 * c[0] + 0.680_699_5 * c[1] + 0.107_396_96 * c[2]);
    let s = cbrt_signed(0.088_302_46 * c[0] + 0.281_718_84 * c[1] + 0.629_978_7 * c[2]);
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

/// Converts OKLab back to scene-linear sRGB, matching `KernelLibrary.fromOKLab`.
#[inline]
pub fn oklab_to_linear_rgb(lab: [f32; 3]) -> [f32; 3] {
    let l_ = lab[0] + 0.396_337_78 * lab[1] + 0.215_803_76 * lab[2];
    let m_ = lab[0] - 0.105_561_35 * lab[1] - 0.063_854_17 * lab[2];
    let s_ = lab[0] - 0.089_484_18 * lab[1] - 1.291_485_5 * lab[2];
    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;
    [
        4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_93 * s,
        -1.268_438 * l + 2.609_757_4 * m - 0.341_319_4 * s,
        -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s,
    ]
}

#[inline]
pub fn oklab_hue_deg(lab: [f32; 3]) -> f32 {
    let c = (lab[1] * lab[1] + lab[2] * lab[2]).sqrt();
    if c <= 1e-6 {
        return 0.0;
    }
    let mut deg = lab[2].atan2(lab[1]) * 57.295_78;
    if deg < 0.0 {
        deg += 360.0;
    }
    deg
}

/// Eyedropper constructor: samples an OKLab pixel patch and returns a [`ColorRange`]
/// centred on the chroma-weighted mean OKLCh hue with adaptive angular width.
pub fn sample_color_range_from_patch(oklab_patch: &[[f32; 3]]) -> ColorRange {
    if oklab_patch.is_empty() {
        return ColorRange { hue: 0.0, width: 30.0, smoothness: 20.0 };
    }
    let mut sum_sin = 0.0f64;
    let mut sum_cos = 0.0f64;
    let mut weight_sum = 0.0f64;
    let mut hues = Vec::with_capacity(oklab_patch.len());
    for &lab in oklab_patch {
        let c = f64::from(lab[1]).hypot(f64::from(lab[2]));
        if c > 1e-5 {
            let rad = f64::from(lab[2]).atan2(f64::from(lab[1]));
            sum_sin += rad.sin() * c;
            sum_cos += rad.cos() * c;
            weight_sum += c;
            let mut deg = rad.to_degrees();
            if deg < 0.0 {
                deg += 360.0;
            }
            hues.push(deg);
        }
    }
    let mean_hue = if weight_sum > 1e-9 {
        let mut d = sum_sin.atan2(sum_cos).to_degrees();
        if d < 0.0 {
            d += 360.0;
        }
        d
    } else {
        0.0
    };
    let width = if hues.len() >= 2 {
        let mut max_dev = 0.0f64;
        for h in hues {
            let dev = ((h - mean_hue + 540.0).rem_euclid(360.0) - 180.0).abs();
            max_dev = max_dev.max(dev);
        }
        (max_dev * 2.2).clamp(15.0, 90.0)
    } else {
        30.0
    };
    ColorRange {
        hue: (mean_hue * 10.0).round() / 10.0,
        width: width.round(),
        smoothness: 20.0,
    }
}

// ---- Selectivity, Bell & Feather Parameters (exact MaskBuilder.swift) ------------

/// A feather of 100 is a Gaussian blur of 4% of the long edge (`MaskBuilder.featherSigma`).
#[inline]
pub fn feather_sigma(feather: f64, long_edge: f64) -> f64 {
    (feather.clamp(0.0, 100.0) / 100.0) * 0.04 * long_edge
}

/// Control point bell shape `(a, p)` matching `MaskBuilder.bellShape`.
#[inline]
pub fn bell_shape(feather: f64) -> (f32, f32) {
    let f = (feather / 100.0).clamp(0.0, 1.0);
    ((1.0 + 0.068 * f) as f32, (2.95 / f.max(0.07)) as f32)
}

/// Tone selectivity `(half_distance, exponent)` matching `MaskBuilder.toneSelectivity`.
#[inline]
pub fn tone_selectivity_params(value: f64) -> (f32, f32) {
    let s = (value / 100.0).clamp(0.0, 1.0);
    (((6.36 - 3.79 * s).exp() / 255.0) as f32, (1.17 + 1.13 * s) as f32)
}

/// Colour selectivity half-distance matching `MaskBuilder.colorSelectivity`.
#[inline]
pub fn color_selectivity_param(value: f64) -> f32 {
    let s = (value / 100.0).clamp(0.0, 1.0);
    (0.94 - 5.54 * s).exp() as f32
}

/// Samples the average linear RGB in a `0.4% × long_edge` square patch around `point`
/// (matching `MaskBuilder.referenceReach = 0.004`).
pub fn sample_reference_patch_rgb(
    image: &[[f32; 4]],
    width: u32,
    height: u32,
    point: NormalizedPoint,
) -> [f32; 3] {
    if image.is_empty() || width == 0 || height == 0 {
        return [0.0; 3];
    }
    let long = f64::from(width.max(height));
    let reach = (0.004 * long).max(1.0);
    let cx = point.x.clamp(0.0, 1.0) * f64::from(width);
    let cy = point.y.clamp(0.0, 1.0) * f64::from(height);
    let x0 = (cx - reach).floor().max(0.0) as u32;
    let y0 = (cy - reach).floor().max(0.0) as u32;
    let x1 = ((cx + reach).ceil() as u32).min(width).max(x0 + 1).min(width);
    let y1 = ((cy + reach).ceil() as u32).min(height).max(y0 + 1).min(height);
    let mut sum = [0.0f64; 3];
    let mut count = 0u64;
    for y in y0..y1 {
        let row = y as usize * width as usize;
        for x in x0..x1 {
            let p = image[row + x as usize];
            sum[0] += f64::from(p[0].max(0.0));
            sum[1] += f64::from(p[1].max(0.0));
            sum[2] += f64::from(p[2].max(0.0));
            count += 1;
        }
    }
    if count == 0 {
        return [0.0; 3];
    }
    let inv = 1.0 / count as f64;
    [(sum[0] * inv) as f32, (sum[1] * inv) as f32, (sum[2] * inv) as f32]
}

/// Computes normalized 1D Gaussian half-kernel weights `w[0..=radius]`.
pub fn build_gaussian_kernel(sigma: f64) -> (usize, Vec<f32>) {
    if sigma <= 1e-4 {
        return (0, vec![1.0]);
    }
    let radius = ((sigma * 3.0).ceil() as usize).clamp(1, MAX_FEATHER_RADIUS);
    let inv2s2 = 1.0 / (2.0 * sigma * sigma);
    let mut w = Vec::with_capacity(radius + 1);
    let mut sum = 1.0f64;
    w.push(1.0f64);
    for k in 1..=radius {
        let val = (-(k as f64 * k as f64) * inv2s2).exp();
        w.push(val);
        sum += 2.0 * val;
    }
    let norm: Vec<f32> = w.into_iter().map(|v| (v / sum) as f32).collect();
    (radius, norm)
}

/// Separable 1D FIR Gaussian blur on a single-channel `f32` mask (clamp-to-edge).
pub fn gaussian_blur_mask_cpu(src: &[f32], width: u32, height: u32, sigma: f64) -> Vec<f32> {
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 || sigma <= 1e-4 {
        return src.to_vec();
    }
    let (radius, weights) = build_gaussian_kernel(sigma);
    if radius == 0 {
        return src.to_vec();
    }
    let mut tmp = vec![0.0f32; w * h];
    for y in 0..h {
        let row = y * w;
        for x in 0..w {
            let mut sum = src[row + x] * weights[0];
            for (k, &wt) in weights.iter().enumerate().skip(1) {
                let xl = x.saturating_sub(k);
                let xr = (x + k).min(w - 1);
                sum += (src[row + xl] + src[row + xr]) * wt;
            }
            tmp[row + x] = sum.clamp(0.0, 1.0);
        }
    }
    let mut out = vec![0.0f32; w * h];
    for y in 0..h {
        for x in 0..w {
            let mut sum = tmp[y * w + x] * weights[0];
            for (k, &wt) in weights.iter().enumerate().skip(1) {
                let yu = y.saturating_sub(k);
                let yd = (y + k).min(h - 1);
                sum += (tmp[yu * w + x] + tmp[yd * w + x]) * wt;
            }
            out[y * w + x] = sum.clamp(0.0, 1.0);
        }
    }
    out
}

/// Computes the tight pixel bounding box where `mask > 1/512`.
pub fn compute_mask_bounds(mask: &[f32], width: u32, height: u32) -> Option<MaskBounds> {
    if width == 0 || height == 0 || mask.len() < width as usize * height as usize {
        return None;
    }
    let mut min_x = width;
    let mut min_y = height;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    let mut any = false;
    for y in 0..height {
        let row = y as usize * width as usize;
        for x in 0..width {
            if mask[row + x as usize] > MASK_BOUNDS_THRESHOLD {
                any = true;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x + 1);
                max_y = max_y.max(y + 1);
            }
        }
    }
    any.then_some(MaskBounds { x0: min_x, y0: min_y, x1: max_x, y1: max_y })
}

/// Returns `true` if evaluating `mask` depends on image pixel values (`ColorRange`,
/// `LuminanceRange`, or selective `Linear`/`Radial` gradients).
pub fn mask_depends_on_image(mask: &SwiftMask) -> bool {
    mask.components.iter().any(|c| match &c.shape {
        MaskShape::ColorRange(_) | MaskShape::LuminanceRange(_) => true,
        MaskShape::Linear(g) => g.is_selective(),
        MaskShape::Radial(g) => g.is_selective(),
        _ => false,
    })
}

fn union_mask_bounds(a: Option<MaskBounds>, b: Option<MaskBounds>) -> Option<MaskBounds> {
    match (a, b) {
        (Some(a), Some(b)) => Some(MaskBounds {
            x0: a.x0.min(b.x0),
            y0: a.y0.min(b.y0),
            x1: a.x1.max(b.x1),
            y1: a.y1.max(b.y1),
        }),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn intersect_mask_bounds(a: Option<MaskBounds>, b: Option<MaskBounds>) -> Option<MaskBounds> {
    let (a, b) = (a?, b?);
    let x0 = a.x0.max(b.x0);
    let y0 = a.y0.max(b.y0);
    let x1 = a.x1.min(b.x1);
    let y1 = a.y1.min(b.y1);
    (x0 < x1 && y0 < y1).then_some(MaskBounds { x0, y0, x1, y1 })
}

fn expand_mask_bounds(b: MaskBounds, pad: u32, w: u32, h: u32) -> MaskBounds {
    MaskBounds {
        x0: b.x0.saturating_sub(pad),
        y0: b.y0.saturating_sub(pad),
        x1: b.x1.saturating_add(pad).min(w),
        y1: b.y1.saturating_add(pad).min(h),
    }
}

fn feather_pad_px(feather: f64, long: f64) -> u32 {
    if feather <= 0.0 {
        0
    } else {
        let sigma = feather_sigma(feather, long);
        if sigma <= 1e-4 {
            0
        } else {
            ((sigma * 3.0).ceil() as usize).clamp(1, MAX_FEATHER_RADIUS) as u32
        }
    }
}

/// Clips the unit square `[0, 1]^2` against `(x - ex)*dx + (y - ey)*dy <= 0`
/// and returns its conservative `[min_x, min_y, max_x, max_y]` AABB in `[0, 1]`.
fn clip_unit_square_halfplane(ex: f64, ey: f64, dx: f64, dy: f64) -> Option<(f64, f64, f64, f64)> {
    let f = |p: (f64, f64)| (p.0 - ex) * dx + (p.1 - ey) * dy;
    let poly = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
    let mut out = Vec::with_capacity(5);
    for i in 0..4 {
        let a = poly[i];
        let b = poly[(i + 1) & 3];
        let fa = f(a);
        let fb = f(b);
        let a_in = fa <= 0.0;
        let b_in = fb <= 0.0;
        match (a_in, b_in) {
            (true, true) => out.push(b),
            (true, false) => {
                let t = fa / (fa - fb);
                out.push((a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t));
            }
            (false, true) => {
                let t = fa / (fa - fb);
                out.push((a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t));
                out.push(b);
            }
            (false, false) => {}
        }
    }
    if out.is_empty() {
        return None;
    }
    let mut min_x = 1.0f64;
    let mut min_y = 1.0f64;
    let mut max_x = 0.0f64;
    let mut max_y = 0.0f64;
    for (x, y) in out {
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    }
    Some((min_x.clamp(0.0, 1.0), min_y.clamp(0.0, 1.0), max_x.clamp(0.0, 1.0), max_y.clamp(0.0, 1.0)))
}

/// Computes conservative analytical tight pixel bounds `[x0, y0, x1, y1)` directly on CPU
/// from [`SwiftMask`] geometry without reading back the GPU mask texture.
///
/// Guaranteed to cover every pixel where the evaluated mask exceeds [`MASK_BOUNDS_THRESHOLD`].
pub fn compute_analytical_mask_bounds(
    mask: &SwiftMask,
    width: u32,
    height: u32,
    external: Option<&ExternalMaskProvider>,
    invert: bool,
) -> Option<MaskBounds> {
    if width == 0 || height == 0 {
        return None;
    }
    let full = MaskBounds { x0: 0, y0: 0, x1: width, y1: height };
    if invert {
        return Some(full);
    }
    if mask.components.is_empty() {
        return None;
    }

    let wf = f64::from(width);
    let hf = f64::from(height);
    let long = wf.max(hf);
    let mut acc: Option<MaskBounds> = None;

    for (idx, comp) in mask.components.iter().enumerate() {
        let mut cb: Option<MaskBounds> = if comp.is_inverted {
            Some(full)
        } else {
            match &comp.shape {
                MaskShape::Full | MaskShape::ColorRange(_) | MaskShape::LuminanceRange(_) => Some(full),
                MaskShape::Linear(g) => {
                    let dx_px = (g.end.x - g.start.x) * wf;
                    let dy_px = (g.end.y - g.start.y) * hf;
                    let len2 = dx_px * dx_px + dy_px * dy_px;
                    if len2 <= 1e-6 {
                        Some(full)
                    } else {
                        clip_unit_square_halfplane(g.end.x, g.end.y, dx_px * wf, dy_px * hf).and_then(
                            |(mx0, my0, mx1, my1)| {
                                let x0 = ((mx0 * wf).floor() as i64 - 1).clamp(0, i64::from(width)) as u32;
                                let y0 = ((my0 * hf).floor() as i64 - 1).clamp(0, i64::from(height)) as u32;
                                let x1 = ((mx1 * wf).ceil() as i64 + 1).clamp(0, i64::from(width)) as u32;
                                let y1 = ((my1 * hf).ceil() as i64 + 1).clamp(0, i64::from(height)) as u32;
                                (x0 < x1 && y0 < y1).then_some(MaskBounds { x0, y0, x1, y1 })
                            },
                        )
                    }
                }
                MaskShape::Radial(g) => {
                    let cx = g.center.x * wf;
                    let cy = g.center.y * hf;
                    let rx = (g.radius_x * long).max(1.0);
                    let ry = (g.radius_y * long).max(1.0);
                    let u_max = match g.falloff {
                        RadialFalloff::Plain => 1.0,
                        RadialFalloff::Bell => {
                            let (a, p) = bell_shape(g.feather);
                            f64::from(a) * 512.0_f64.powf(1.0 / f64::from(p).max(1e-3))
                        }
                    };
                    let erx = rx * u_max;
                    let ery = ry * u_max;
                    let rad = g.angle * std::f64::consts::PI / 180.0;
                    let (sin_a, cos_a) = rad.sin_cos();
                    let half_w = (erx * cos_a).hypot(ery * sin_a);
                    let half_h = (erx * sin_a).hypot(ery * cos_a);
                    let x0 = ((cx - half_w).floor() as i64 - 1).clamp(0, i64::from(width)) as u32;
                    let y0 = ((cy - half_h).floor() as i64 - 1).clamp(0, i64::from(height)) as u32;
                    let x1 = ((cx + half_w).ceil() as i64 + 1).clamp(0, i64::from(width)) as u32;
                    let y1 = ((cy + half_h).ceil() as i64 + 1).clamp(0, i64::from(height)) as u32;
                    (x0 < x1 && y0 < y1).then_some(MaskBounds { x0, y0, x1, y1 })
                }
                MaskShape::Brush(strokes) => {
                    let mut min_x = f64::INFINITY;
                    let mut min_y = f64::INFINITY;
                    let mut max_x = f64::NEG_INFINITY;
                    let mut max_y = f64::NEG_INFINITY;
                    for s in &strokes.strokes {
                        if s.is_eraser || s.points.is_empty() {
                            continue;
                        }
                        let r = (s.radius * long).max(0.75);
                        for p in &s.points {
                            let px = p.x * wf;
                            let py = p.y * hf;
                            min_x = min_x.min(px - r);
                            min_y = min_y.min(py - r);
                            max_x = max_x.max(px + r);
                            max_y = max_y.max(py + r);
                        }
                    }
                    if !min_x.is_finite() {
                        None
                    } else {
                        let x0 = (min_x.floor() as i64 - 1).clamp(0, i64::from(width)) as u32;
                        let y0 = (min_y.floor() as i64 - 1).clamp(0, i64::from(height)) as u32;
                        let x1 = (max_x.ceil() as i64 + 1).clamp(0, i64::from(width)) as u32;
                        let y1 = (max_y.ceil() as i64 + 1).clamp(0, i64::from(height)) as u32;
                        (x0 < x1 && y0 < y1).then_some(MaskBounds { x0, y0, x1, y1 })
                    }
                }
                MaskShape::Subject | MaskShape::People | MaskShape::Select(_) | MaskShape::Face(_) => {
                    external.and_then(|p| p.lookup(&comp.shape)).and_then(|ext| {
                        if ext.width == 0 || ext.height == 0 {
                            return None;
                        }
                        let mut ex0 = ext.width;
                        let mut ey0 = ext.height;
                        let mut ex1 = 0u32;
                        let mut ey1 = 0u32;
                        let mut any = false;
                        for y in 0..ext.height {
                            let row = y as usize * ext.width as usize;
                            for x in 0..ext.width {
                                if ext.data[row + x as usize] > 0 {
                                    any = true;
                                    ex0 = ex0.min(x);
                                    ey0 = ey0.min(y);
                                    ex1 = ex1.max(x);
                                    ey1 = ey1.max(y);
                                }
                            }
                        }
                        if !any {
                            return None;
                        }
                        let x0 = ((ex0.saturating_sub(1) as f64) * wf / f64::from(ext.width))
                            .floor()
                            .clamp(0.0, wf) as u32;
                        let y0 = ((ey0.saturating_sub(1) as f64) * hf / f64::from(ext.height))
                            .floor()
                            .clamp(0.0, hf) as u32;
                        let x1 = (((ex1 + 2) as f64) * wf / f64::from(ext.width))
                            .ceil()
                            .clamp(0.0, wf) as u32;
                        let y1 = (((ey1 + 2) as f64) * hf / f64::from(ext.height))
                            .ceil()
                            .clamp(0.0, hf) as u32;
                        (x0 < x1 && y0 < y1).then_some(MaskBounds { x0, y0, x1, y1 })
                    })
                }
            }
        };

        if comp.feather > 0.0
            && let Some(b) = cb
        {
            cb = Some(expand_mask_bounds(b, feather_pad_px(comp.feather, long), width, height));
        }

        if idx == 0 {
            acc = if comp.mode == MaskComponentMode::Add { cb } else { None };
        } else {
            acc = match comp.mode {
                MaskComponentMode::Add => union_mask_bounds(acc, cb),
                MaskComponentMode::Subtract => acc,
                MaskComponentMode::Intersect => intersect_mask_bounds(acc, cb),
            };
        }
    }

    if mask.feather > 0.0
        && let Some(b) = acc
    {
        acc = Some(expand_mask_bounds(b, feather_pad_px(mask.feather, long), width, height));
    }

    acc
}

// ---- CPU MaskEvaluator -----------------------------------------------------------

#[inline]
fn eval_similarity_cpu(rgb: [f32; 3], ref_rgb: [f32; 3], tone: f64, color: f64) -> f32 {
    let (tone_half, tone_exp) = tone_selectivity_params(tone);
    let color_half = color_selectivity_param(color);
    let tone_blend = (tone / 10.0).clamp(0.0, 1.0) as f32;
    let color_blend = (color / 10.0).clamp(0.0, 1.0) as f32;

    let c = encode_display_rgb([rgb[0].max(0.0), rgb[1].max(0.0), rgb[2].max(0.0)]);
    let r = encode_display_rgb([ref_rgb[0].max(0.0), ref_rgb[1].max(0.0), ref_rgb[2].max(0.0)]);
    let mc = (c[0] + c[1] + c[2]) / 3.0;
    let mr = (r[0] + r[1] + r[2]) / 3.0;
    let tone_w = 1.0 / (1.0 + ((mc - mr).abs() / tone_half.max(1e-6)).powf(tone_exp));
    let dc0 = (c[0] - mc) - (r[0] - mr);
    let dc1 = (c[1] - mc) - (r[1] - mr);
    let dc2 = (c[2] - mc) - (r[2] - mr);
    let dc = (dc0 * dc0 + dc1 * dc1 + dc2 * dc2).sqrt() / color_half.max(1e-6);
    let color_w = 1.0 / (1.0 + dc * dc);
    let mt = 1.0 + (tone_w - 1.0) * tone_blend;
    let mc_w = 1.0 + (color_w - 1.0) * color_blend;
    mt * mc_w
}

/// Evaluates one [`MaskShape`] on CPU at `(width, height)`.
pub fn evaluate_shape_cpu(
    shape: &MaskShape,
    width: u32,
    height: u32,
    picture: Option<&[[f32; 4]]>,
    original: Option<&[[f32; 4]]>,
    external: Option<&ExternalMaskProvider>,
) -> Vec<f32> {
    let w = width as usize;
    let h = height as usize;
    let n = w * h;
    if n == 0 {
        return Vec::new();
    }
    let long = f64::from(width.max(height));

    match shape {
        MaskShape::Full => vec![1.0f32; n],
        MaskShape::Brush(strokes) => {
            let tiled = rasterize_strokes_cpu(strokes, width, height);
            tile_mask_to_vec(&tiled)
        }
        MaskShape::Subject | MaskShape::People | MaskShape::Select(_) | MaskShape::Face(_) => {
            let Some(ext) = external.and_then(|p| p.lookup(shape)) else {
                return vec![0.0f32; n];
            };
            let mut out = vec![0.0f32; n];
            for y in 0..height {
                let row = y as usize * w;
                for x in 0..width {
                    out[row + x as usize] = ext.sample_bilinear(x, y, width, height);
                }
            }
            out
        }
        MaskShape::Linear(LinearGradient { start, end, tone, color }) => {
            let wf = width as f32;
            let hf = height as f32;
            let sx = start.x as f32 * wf;
            let sy = start.y as f32 * hf;
            let dx = end.x as f32 * wf - sx;
            let dy = end.y as f32 * hf - sy;
            let len2 = (dx * dx + dy * dy).max(1e-6);
            let sel_src = original.or(picture);
            let selective = (*tone > 0.0 || *color > 0.0) && sel_src.is_some();
            let ref_rgb = sel_src
                .filter(|_| selective)
                .map_or([0.0; 3], |img| sample_reference_patch_rgb(img, width, height, *start));

            let mut out = vec![0.0f32; n];
            for y in 0..height {
                let py = y as f32 + 0.5;
                let row = y as usize * w;
                for x in 0..width {
                    let px = x as f32 + 0.5;
                    let t = (((px - sx) * dx + (py - sy) * dy) / len2).clamp(0.0, 1.0);
                    let mut m = 1.0 - t;
                    if selective && let Some(src) = sel_src {
                        let px = src[row + x as usize];
                        m *= eval_similarity_cpu([px[0], px[1], px[2]], ref_rgb, *tone, *color);
                    }
                    out[row + x as usize] = m.clamp(0.0, 1.0);
                }
            }
            out
        }
        MaskShape::Radial(RadialGradient {
            center,
            radius_x,
            radius_y,
            angle,
            feather,
            falloff,
            tone,
            color,
        }) => {
            let cx = (center.x * f64::from(width)) as f32;
            let cy = (center.y * f64::from(height)) as f32;
            let rx = (radius_x * long).max(1.0) as f32;
            let ry = (radius_y * long).max(1.0) as f32;
            let inv_rx = 1.0 / rx;
            let inv_ry = 1.0 / ry;
            let rad = (*angle * std::f64::consts::PI / 180.0) as f32;
            let (sin_a, cos_a) = rad.sin_cos();

            let f_norm = (*feather / 100.0).clamp(0.0, 1.0) as f32;
            let inner = 1.0 - f_norm;
            let inv_span = 1.0 / (1.0 - inner).max(1e-6);
            let (bell_a, bell_p) = bell_shape(*feather);

            let sel_src = original.or(picture);
            let selective = (*tone > 0.0 || *color > 0.0) && sel_src.is_some();
            let ref_rgb = sel_src
                .filter(|_| selective)
                .map_or([0.0; 3], |img| sample_reference_patch_rgb(img, width, height, *center));

            let mut out = vec![0.0f32; n];
            for y in 0..height {
                let dy = y as f32 + 0.5 - cy;
                let row = y as usize * w;
                for x in 0..width {
                    let dx = x as f32 + 0.5 - cx;
                    let qx = (dx * cos_a + dy * sin_a) * inv_rx;
                    let qy = (-dx * sin_a + dy * cos_a) * inv_ry;
                    let u = (qx * qx + qy * qy).sqrt();
                    let mut m = match falloff {
                        RadialFalloff::Plain => {
                            if u <= inner {
                                1.0
                            } else if u >= 1.0 {
                                0.0
                            } else {
                                (1.0 - (u - inner) * inv_span).clamp(0.0, 1.0)
                            }
                        }
                        RadialFalloff::Bell => 1.0 / (1.0 + (u / bell_a).max(1e-6).powf(bell_p)),
                    };
                    if selective && let Some(src) = sel_src {
                        let px = src[row + x as usize];
                        m *= eval_similarity_cpu([px[0], px[1], px[2]], ref_rgb, *tone, *color);
                    }
                    out[row + x as usize] = m.clamp(0.0, 1.0);
                }
            }
            out
        }
        MaskShape::ColorRange(ColorRange { hue, width: r_width, smoothness }) => {
            let Some(pic) = picture else {
                return vec![0.0f32; n];
            };
            let target_h = *hue as f32;
            let core = (*r_width as f32).max(1.0) * 0.5;
            let feather = (*r_width as f32 * *smoothness as f32 / 100.0).max(0.5);
            let mut out = vec![0.0f32; n];
            for i in 0..n {
                let px = pic[i];
                let lab = linear_rgb_to_oklab([px[0], px[1], px[2]]);
                let chroma = (lab[1] * lab[1] + lab[2] * lab[2]).sqrt();
                let h_deg = oklab_hue_deg(lab);
                let d_ang = ((h_deg - target_h + 540.0).rem_euclid(360.0) - 180.0).abs();
                let w_hue = if d_ang <= core {
                    1.0
                } else if d_ang < core + feather {
                    0.5 * (1.0 + (std::f32::consts::PI * (d_ang - core) / feather).cos())
                } else {
                    0.0
                };
                out[i] = (w_hue * sstep(0.01, 0.05, chroma)).clamp(0.0, 1.0);
            }
            out
        }
        MaskShape::LuminanceRange(LuminanceRange { low, high, softness }) => {
            let Some(pic) = picture else {
                return vec![0.0f32; n];
            };
            let lo = *low as f32;
            let hi = *high as f32;
            let soft = (*softness as f32).max(1e-3);
            let mut out = vec![0.0f32; n];
            for i in 0..n {
                let px = pic[i];
                let l = (px[0] * LUMA[0] + px[1] * LUMA[1] + px[2] * LUMA[2]).max(0.0);
                let y = encode_display_scalar(l);
                out[i] = (sstep(lo - soft, lo, y) * (1.0 - sstep(hi, hi + soft, y))).clamp(0.0, 1.0);
            }
            out
        }
    }
}

/// Evaluates a full composable [`SwiftMask`] on CPU (`Add`/`Subtract`/`Intersect`,
/// per-component `feather` & `is_inverted`, overall `feather`, optional layer `invert`).
pub fn evaluate_mask_cpu(
    mask: &SwiftMask,
    width: u32,
    height: u32,
    picture: Option<&[[f32; 4]]>,
    original: Option<&[[f32; 4]]>,
    external: Option<&ExternalMaskProvider>,
    invert: bool,
) -> Vec<f32> {
    let n = width as usize * height as usize;
    if n == 0 {
        return Vec::new();
    }
    let long = f64::from(width.max(height));
    let mut combined: Option<Vec<f32>> = None;

    for comp in &mask.components {
        let mut shape = evaluate_shape_cpu(&comp.shape, width, height, picture, original, external);
        if comp.feather > 0.0 {
            let sigma = feather_sigma(comp.feather, long);
            shape = gaussian_blur_mask_cpu(&shape, width, height, sigma);
        }
        if comp.is_inverted {
            for v in &mut shape {
                *v = 1.0 - *v;
            }
        }
        match combined {
            None => {
                combined = Some(if comp.mode == MaskComponentMode::Add {
                    shape
                } else {
                    vec![0.0f32; n]
                });
            }
            Some(ref mut acc) => match comp.mode {
                MaskComponentMode::Add => {
                    for (a, &m) in acc.iter_mut().zip(&shape) {
                        *a = a.max(m);
                    }
                }
                MaskComponentMode::Subtract => {
                    for (a, &m) in acc.iter_mut().zip(&shape) {
                        *a *= 1.0 - m;
                    }
                }
                MaskComponentMode::Intersect => {
                    for (a, &m) in acc.iter_mut().zip(&shape) {
                        *a *= m;
                    }
                }
            },
        }
    }

    let mut result = combined.unwrap_or_else(|| vec![0.0f32; n]);
    if mask.feather > 0.0 {
        let sigma = feather_sigma(mask.feather, long);
        result = gaussian_blur_mask_cpu(&result, width, height, sigma);
    }
    if invert {
        for v in &mut result {
            *v = (1.0 - *v).clamp(0.0, 1.0);
        }
    }
    result
}

// ---- Joint Self-Guided Mask Upsampling (CPU) -------------------------------------

fn box_filter_rgba_cpu(src: &[[f32; 4]], width: usize, height: usize, radius: usize) -> Vec<[f32; 4]> {
    let r = radius.max(1);
    let mut tmp = vec![[0.0f32; 4]; width * height];
    for y in 0..height {
        let row = y * width;
        for x in 0..width {
            let x0 = x.saturating_sub(r);
            let x1 = (x + r).min(width - 1);
            let mut sum = [0.0f32; 4];
            for ix in x0..=x1 {
                let p = src[row + ix];
                for c in 0..4 {
                    sum[c] += p[c];
                }
            }
            let inv = 1.0 / (x1 - x0 + 1) as f32;
            tmp[row + x] = [sum[0] * inv, sum[1] * inv, sum[2] * inv, sum[3] * inv];
        }
    }
    let mut out = vec![[0.0f32; 4]; width * height];
    for y in 0..height {
        let y0 = y.saturating_sub(r);
        let y1 = (y + r).min(height - 1);
        let inv = 1.0 / (y1 - y0 + 1) as f32;
        for x in 0..width {
            let mut sum = [0.0f32; 4];
            for iy in y0..=y1 {
                let p = tmp[iy * width + x];
                for c in 0..4 {
                    sum[c] += p[c];
                }
            }
            out[y * width + x] = [sum[0] * inv, sum[1] * inv, sum[2] * inv, sum[3] * inv];
        }
    }
    out
}

/// Joint self-guided mask upsampling (He, Sun & Tang 2013): upsamples a proxy
/// mask (`proxy_w × proxy_h`) to full resolution (`full_w × full_h`) guided by
/// the full-resolution scene-linear RGB image so mask boundaries hug real edges.
#[allow(clippy::too_many_arguments)]
pub fn joint_guided_upsample_cpu(
    proxy_mask: &[f32],
    proxy_w: u32,
    proxy_h: u32,
    full_guide_rgb: &[[f32; 4]],
    full_w: u32,
    full_h: u32,
    radius_proxy_px: u32,
    eps: f32,
) -> Vec<f32> {
    let pw = proxy_w as usize;
    let ph = proxy_h as usize;
    let fw = full_w as usize;
    let fh = full_h as usize;
    if pw == 0 || ph == 0 || fw == 0 || fh == 0 {
        return Vec::new();
    }

    // 1. Downsample full guide to proxy via bilinear lookup and pack (I, p, I*p, I*I).
    let mut moments = vec![[0.0f32; 4]; pw * ph];
    let sample_guide = |x: i32, y: i32| -> [f32; 3] {
        let cx = x.clamp(0, fw as i32 - 1) as usize;
        let cy = y.clamp(0, fh as i32 - 1) as usize;
        let px = full_guide_rgb[cy * fw + cx];
        [px[0], px[1], px[2]]
    };
    for y in 0..ph {
        let fy = (y as f32 + 0.5) * fh as f32 / ph as f32 - 0.5;
        let y0 = fy.floor() as i32;
        let ty = fy - y0 as f32;
        for x in 0..pw {
            let fx = (x as f32 + 0.5) * fw as f32 / pw as f32 - 0.5;
            let x0 = fx.floor() as i32;
            let tx = fx - x0 as f32;
            let c00 = sample_guide(x0, y0);
            let c10 = sample_guide(x0 + 1, y0);
            let c01 = sample_guide(x0, y0 + 1);
            let c11 = sample_guide(x0 + 1, y0 + 1);
            let mut rgb = [0.0f32; 3];
            for ch in 0..3 {
                let top = c00[ch] + (c10[ch] - c00[ch]) * tx;
                let bot = c01[ch] + (c11[ch] - c01[ch]) * tx;
                rgb[ch] = top + (bot - top) * ty;
            }
            let i_val = encode_display_scalar((rgb[0] * LUMA[0] + rgb[1] * LUMA[1] + rgb[2] * LUMA[2]).max(0.0));
            let p_val = proxy_mask[y * pw + x];
            moments[y * pw + x] = [i_val, p_val, i_val * p_val, i_val * i_val];
        }
    }

    // 2. Box-average moments at proxy resolution.
    let rad = radius_proxy_px.max(1) as usize;
    let avg = box_filter_rgba_cpu(&moments, pw, ph, rad);

    // 3. Solve linear coefficients (a, b) and box-average them.
    let mut ab = vec![[0.0f32; 4]; pw * ph];
    for i in 0..(pw * ph) {
        let mean_i = avg[i][0];
        let mean_p = avg[i][1];
        let corr_ip = avg[i][2];
        let corr_ii = avg[i][3];
        let var_i = (corr_ii - mean_i * mean_i).max(0.0);
        let cov_ip = corr_ip - mean_i * mean_p;
        let a = cov_ip / (var_i + eps);
        let b = mean_p - a * mean_i;
        ab[i] = [a, b, 0.0, 0.0];
    }
    let mean_ab = box_filter_rgba_cpu(&ab, pw, ph, rad);

    // 4. Bilinearly upsample (mean_a, mean_b) to full resolution and apply to full guide.
    let mut out = vec![0.0f32; fw * fh];
    let get_ab = |x: i32, y: i32| -> [f32; 2] {
        let cx = x.clamp(0, pw as i32 - 1) as usize;
        let cy = y.clamp(0, ph as i32 - 1) as usize;
        let v = mean_ab[cy * pw + cx];
        [v[0], v[1]]
    };
    for y in 0..fh {
        let fy = (y as f32 + 0.5) * ph as f32 / fh as f32 - 0.5;
        let y0 = fy.floor() as i32;
        let ty = fy - y0 as f32;
        let row = y * fw;
        for x in 0..fw {
            let fx = (x as f32 + 0.5) * pw as f32 / fw as f32 - 0.5;
            let x0 = fx.floor() as i32;
            let tx = fx - x0 as f32;
            let c00 = get_ab(x0, y0);
            let c10 = get_ab(x0 + 1, y0);
            let c01 = get_ab(x0, y0 + 1);
            let c11 = get_ab(x0 + 1, y0 + 1);
            let a = (c00[0] + (c10[0] - c00[0]) * tx) * (1.0 - ty) + (c01[0] + (c11[0] - c01[0]) * tx) * ty;
            let b = (c00[1] + (c10[1] - c00[1]) * tx) * (1.0 - ty) + (c01[1] + (c11[1] - c01[1]) * tx) * ty;
            let px = full_guide_rgb[row + x];
            let i_val = encode_display_scalar((px[0] * LUMA[0] + px[1] * LUMA[1] + px[2] * LUMA[2]).max(0.0));
            out[row + x] = (a * i_val + b).clamp(0.0, 1.0);
        }
    }
    out
}

// ---- GPU MaskEvaluator (WGSL compute) --------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
struct ShapeUniforms {
    meta: [f32; 4],
    p0: [f32; 4],
    p1: [f32; 4],
    sel_ref: [f32; 4],
    sel_params: [f32; 4],
    sel_blend: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
struct ComposeUniforms {
    cfg: [u32; 4],
    extra: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct GaussUniforms {
    meta: [u32; 4],
    weights: [[f32; 4]; 17],
}

impl Default for GaussUniforms {
    fn default() -> Self {
        Self { meta: [0; 4], weights: [[0.0; 4]; 17] }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
struct GuidedUpsampleUniforms {
    sizes: [u32; 4],
    params: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
struct RefPatchUniforms {
    rect: [u32; 4],
}

fn ref_patch_rect(width: u32, height: u32, point: NormalizedPoint) -> Option<[u32; 4]> {
    if width == 0 || height == 0 {
        return None;
    }
    let long = f64::from(width.max(height));
    let reach = (0.004 * long).max(1.0);
    let cx = point.x.clamp(0.0, 1.0) * f64::from(width);
    let cy = point.y.clamp(0.0, 1.0) * f64::from(height);
    let x0 = (cx - reach).floor().max(0.0) as u32;
    let y0 = (cy - reach).floor().max(0.0) as u32;
    let x1 = ((cx + reach).ceil() as u32).min(width).max(x0 + 1).min(width);
    let y1 = ((cy + reach).ceil() as u32).min(height).max(y0 + 1).min(height);
    let pw = x1.saturating_sub(x0);
    let ph = y1.saturating_sub(y0);
    (pw > 0 && ph > 0).then_some([x0, y0, pw, ph])
}

struct MaskScratchTextures {
    w: u32,
    h: u32,
    acc_tex: wgpu::Texture,
    acc_next: wgpu::Texture,
    comp_tex: wgpu::Texture,
    blur_tmp: wgpu::Texture,
}

impl MaskScratchTextures {
    fn new(device: &wgpu::Device, w: u32, h: u32) -> Self {
        Self {
            w,
            h,
            acc_tex: make_r32f_tex(device, "mask acc", w, h),
            acc_next: make_r32f_tex(device, "mask acc next", w, h),
            comp_tex: make_r32f_tex(device, "mask comp", w, h),
            blur_tmp: make_r32f_tex(device, "mask blur tmp", w, h),
        }
    }
}

/// GPU `wgpu` compute evaluator for [`SwiftMask`] and joint self-guided mask upsampling.
pub struct MaskGpuEvaluator {
    eval_shape_pipe: wgpu::ComputePipeline,
    sample_ref_patch_pipe: wgpu::ComputePipeline,
    sample_ext_pipe: wgpu::ComputePipeline,
    compose_pipe: wgpu::ComputePipeline,
    gauss_h_pipe: wgpu::ComputePipeline,
    gauss_v_pipe: wgpu::ComputePipeline,
    guided_prep_pipe: wgpu::ComputePipeline,
    guided_box_h_pipe: wgpu::ComputePipeline,
    guided_box_v_pipe: wgpu::ComputePipeline,
    guided_solve_pipe: wgpu::ComputePipeline,
    guided_apply_pipe: wgpu::ComputePipeline,
    shape_buf: wgpu::Buffer,
    ref_patch_u_buf: wgpu::Buffer,
    ref_patch_out_buf: wgpu::Buffer,
    compose_buf: wgpu::Buffer,
    gauss_buf: wgpu::Buffer,
    guided_buf: wgpu::Buffer,
    dummy_rgba: wgpu::Texture,
    brush_raster: BrushGpuRasterizer,
    scratch: Option<MaskScratchTextures>,
}

impl MaskGpuEvaluator {
    pub fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("masks.wgsl"),
            source: wgpu::ShaderSource::Wgsl(MASKS_WGSL.into()),
        });
        let mk = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let shape_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("mask shape uniforms"),
            size: std::mem::size_of::<ShapeUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let ref_patch_u_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("mask ref patch uniforms"),
            size: std::mem::size_of::<RefPatchUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let ref_patch_out_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("mask ref patch out"),
            size: 16,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let compose_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("mask compose uniforms"),
            size: std::mem::size_of::<ComposeUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let gauss_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("mask gauss uniforms"),
            size: std::mem::size_of::<GaussUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let guided_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("mask guided uniforms"),
            size: std::mem::size_of::<GuidedUpsampleUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let dummy_rgba = make_rgba32f_tex(device, "mask dummy rgba", 1, 1);
        let brush_raster = BrushGpuRasterizer::new(device, 64, 64);

        Self {
            eval_shape_pipe: mk("eval_shape"),
            sample_ref_patch_pipe: mk("sample_ref_patch"),
            sample_ext_pipe: mk("sample_external"),
            compose_pipe: mk("compose_component"),
            gauss_h_pipe: mk("gauss_h"),
            gauss_v_pipe: mk("gauss_v"),
            guided_prep_pipe: mk("guided_prep"),
            guided_box_h_pipe: mk("guided_box_h"),
            guided_box_v_pipe: mk("guided_box_v"),
            guided_solve_pipe: mk("guided_solve"),
            guided_apply_pipe: mk("guided_apply"),
            shape_buf,
            ref_patch_u_buf,
            ref_patch_out_buf,
            compose_buf,
            gauss_buf,
            guided_buf,
            dummy_rgba,
            brush_raster,
            scratch: None,
        }
    }

    fn take_or_alloc_scratch(&mut self, device: &wgpu::Device, w: u32, h: u32) -> MaskScratchTextures {
        match self.scratch.take() {
            Some(s) if s.w == w && s.h == h => s,
            _ => MaskScratchTextures::new(device, w, h),
        }
    }

    /// Returns a reusable 2D `R32Float` scratch texture sized `(width, height)`.
    pub(crate) fn ensure_scratch_r32f(&mut self, device: &wgpu::Device, width: u32, height: u32) -> &wgpu::Texture {
        let w = width.max(1);
        let h = height.max(1);
        let need_alloc = self.scratch.as_ref().is_none_or(|s| s.w != w || s.h != h);
        if need_alloc {
            self.scratch = Some(MaskScratchTextures::new(device, w, h));
        }
        &self.scratch.as_ref().expect("scratch allocated").comp_tex
    }

    /// Evaluates a composable [`SwiftMask`] on GPU into persistent scratch textures
    /// (zero allocations when `(width, height)` is unchanged) and returns a borrow of
    /// the resulting `R32Float` texture.
    #[allow(clippy::too_many_arguments)]
    pub fn evaluate_mask_ref(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mask: &SwiftMask,
        width: u32,
        height: u32,
        picture_tex: Option<&wgpu::Texture>,
        picture_cpu_for_ref: Option<&[[f32; 4]]>,
        original_tex: Option<&wgpu::Texture>,
        original_cpu_for_ref: Option<&[[f32; 4]]>,
        external: Option<&ExternalMaskProvider>,
        invert: bool,
    ) -> &wgpu::Texture {
        let w = width.max(1);
        let h = height.max(1);
        let long = f64::from(w.max(h));
        let mut scratch = self.take_or_alloc_scratch(device, w, h);

        if mask.components.is_empty() {
            // Clear to 0 (kind = 6 -> m = 0.0) or 1 (kind = 0 -> m = 1.0) on GPU without CPU upload.
            let kind = if invert { 0.0 } else { 6.0 };
            let u = ShapeUniforms { meta: [kind, w as f32, h as f32, 0.0], ..Default::default() };
            self.dispatch_shape(device, queue, &u, None, None, None, &scratch.acc_tex);
            self.scratch = Some(scratch);
            return &self.scratch.as_ref().expect("scratch stored").acc_tex;
        }

        let sel_cpu = original_cpu_for_ref.or(picture_cpu_for_ref);
        let orig_opt = original_tex.or(picture_tex);

        for (idx, comp) in mask.components.iter().enumerate() {
            self.eval_component_shape(
                device,
                queue,
                comp,
                w,
                h,
                picture_tex,
                orig_opt,
                sel_cpu,
                external,
                &scratch.comp_tex,
            );
            if comp.feather > 0.0 {
                let sigma = feather_sigma(comp.feather, long);
                self.dispatch_gaussian(
                    device,
                    queue,
                    &scratch.comp_tex,
                    &scratch.blur_tmp,
                    &scratch.acc_next,
                    w,
                    h,
                    sigma,
                );
                // Copy blurred result back to comp_tex.
                copy_tex_2d(device, queue, &scratch.acc_next, &scratch.comp_tex, w, h);
            }

            let is_last = idx + 1 == mask.components.len();
            let apply_final_invert = is_last && mask.feather <= 0.0 && invert;
            let mode = match comp.mode {
                MaskComponentMode::Add => 0u32,
                MaskComponentMode::Subtract => 1u32,
                MaskComponentMode::Intersect => 2u32,
            };
            let cu = ComposeUniforms {
                cfg: [mode, u32::from(idx == 0), u32::from(comp.is_inverted), w],
                extra: [h, u32::from(apply_final_invert), 0, 0],
            };
            queue.write_buffer(&self.compose_buf, 0, bytemuck::bytes_of(&cu));
            let acc_in_v = scratch.acc_tex.create_view(&wgpu::TextureViewDescriptor::default());
            let comp_v = scratch.comp_tex.create_view(&wgpu::TextureViewDescriptor::default());
            let acc_out_v = scratch.acc_next.create_view(&wgpu::TextureViewDescriptor::default());
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("mask compose bg"),
                layout: &self.compose_pipe.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: self.compose_buf.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&acc_in_v) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&comp_v) },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&acc_out_v) },
                ],
            });
            let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("mask compose") });
            {
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("mask compose"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.compose_pipe);
                pass.set_bind_group(0, &bg, &[]);
                pass.dispatch_workgroups(w.div_ceil(16), h.div_ceil(16), 1);
            }
            queue.submit([enc.finish()]);
            std::mem::swap(&mut scratch.acc_tex, &mut scratch.acc_next);
        }

        if mask.feather > 0.0 {
            let sigma = feather_sigma(mask.feather, long);
            self.dispatch_gaussian(
                device,
                queue,
                &scratch.acc_tex,
                &scratch.blur_tmp,
                &scratch.acc_next,
                w,
                h,
                sigma,
            );
            std::mem::swap(&mut scratch.acc_tex, &mut scratch.acc_next);
            if invert {
                let cu = ComposeUniforms { cfg: [0, 1, 1, w], extra: [h, 0, 0, 0] };
                queue.write_buffer(&self.compose_buf, 0, bytemuck::bytes_of(&cu));
                let in_v = scratch.acc_tex.create_view(&wgpu::TextureViewDescriptor::default());
                let out_v = scratch.acc_next.create_view(&wgpu::TextureViewDescriptor::default());
                let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("mask invert bg"),
                    layout: &self.compose_pipe.get_bind_group_layout(0),
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: self.compose_buf.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&in_v) },
                        wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&in_v) },
                        wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&out_v) },
                    ],
                });
                let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("mask invert") });
                {
                    let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                        label: Some("mask invert"),
                        timestamp_writes: None,
                    });
                    pass.set_pipeline(&self.compose_pipe);
                    pass.set_bind_group(0, &bg, &[]);
                    pass.dispatch_workgroups(w.div_ceil(16), h.div_ceil(16), 1);
                }
                queue.submit([enc.finish()]);
                std::mem::swap(&mut scratch.acc_tex, &mut scratch.acc_next);
            }
        }

        self.scratch = Some(scratch);
        &self.scratch.as_ref().expect("scratch stored").acc_tex
    }

    /// Evaluates a composable [`SwiftMask`] on GPU into a fresh `R32Float` texture.
    #[allow(clippy::too_many_arguments)]
    pub fn evaluate_mask(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mask: &SwiftMask,
        width: u32,
        height: u32,
        picture_tex: Option<&wgpu::Texture>,
        picture_cpu_for_ref: Option<&[[f32; 4]]>,
        original_tex: Option<&wgpu::Texture>,
        original_cpu_for_ref: Option<&[[f32; 4]]>,
        external: Option<&ExternalMaskProvider>,
        invert: bool,
    ) -> wgpu::Texture {
        let w = width.max(1);
        let h = height.max(1);
        let out = make_r32f_tex(device, "mask out", w, h);
        let src = self.evaluate_mask_ref(
            device,
            queue,
            mask,
            w,
            h,
            picture_tex,
            picture_cpu_for_ref,
            original_tex,
            original_cpu_for_ref,
            external,
            invert,
        );
        copy_tex_2d(device, queue, src, &out, w, h);
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_component_shape(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        comp: &MaskComponent,
        w: u32,
        h: u32,
        picture_tex: Option<&wgpu::Texture>,
        original_tex: Option<&wgpu::Texture>,
        sel_cpu: Option<&[[f32; 4]]>,
        external: Option<&ExternalMaskProvider>,
        dst_tex: &wgpu::Texture,
    ) {
        let long = f64::from(w.max(h));
        match &comp.shape {
            MaskShape::Brush(strokes) => {
                self.brush_raster.resize(device, w, h);
                self.brush_raster.rasterize_strokes(device, queue, strokes);
                copy_tex_2d(device, queue, self.brush_raster.texture(), dst_tex, w, h);
            }
            MaskShape::Subject | MaskShape::People | MaskShape::Select(_) | MaskShape::Face(_) => {
                if let Some(ext) = external.and_then(|p| p.lookup(&comp.shape)) {
                    let src_tex = make_r32f_tex(device, "ext mask", ext.width, ext.height);
                    upload_r32f_texture(queue, &src_tex, ext.width, ext.height, &ext.to_f32());
                    let src_v = src_tex.create_view(&wgpu::TextureViewDescriptor::default());
                    let dst_v = dst_tex.create_view(&wgpu::TextureViewDescriptor::default());
                    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("mask sample ext bg"),
                        layout: &self.sample_ext_pipe.get_bind_group_layout(0),
                        entries: &[
                            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&src_v) },
                            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&dst_v) },
                        ],
                    });
                    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("mask ext") });
                    {
                        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                            label: Some("mask ext"),
                            timestamp_writes: None,
                        });
                        pass.set_pipeline(&self.sample_ext_pipe);
                        pass.set_bind_group(0, &bg, &[]);
                        pass.dispatch_workgroups(w.div_ceil(16), h.div_ceil(16), 1);
                    }
                    queue.submit([enc.finish()]);
                } else {
                    let u = ShapeUniforms { meta: [6.0, w as f32, h as f32, 0.0], ..Default::default() };
                    self.dispatch_shape(device, queue, &u, None, None, None, dst_tex);
                }
            }
            MaskShape::Full => {
                let u = ShapeUniforms { meta: [0.0, w as f32, h as f32, 0.0], ..Default::default() };
                self.dispatch_shape(device, queue, &u, picture_tex, original_tex, None, dst_tex);
            }
            MaskShape::Linear(g) => {
                let mut gpu_ref_patch = None;
                let cpu_ref_rgb = if g.tone > 0.0 || g.color > 0.0 {
                    if let Some(src) = sel_cpu {
                        Some(sample_reference_patch_rgb(src, w, h, g.start))
                    } else if let Some(tex) = original_tex.or(picture_tex) {
                        gpu_ref_patch = ref_patch_rect(w, h, g.start).map(|rect| (tex, rect));
                        None
                    } else {
                        None
                    }
                } else {
                    None
                };
                let selective = cpu_ref_rgb.is_some() || gpu_ref_patch.is_some();
                let mut u = ShapeUniforms {
                    meta: [1.0, w as f32, h as f32, if selective { 1.0 } else { 0.0 }],
                    p0: [g.start.x as f32, g.start.y as f32, g.end.x as f32, g.end.y as f32],
                    ..Default::default()
                };
                if selective {
                    let (th, te) = tone_selectivity_params(g.tone);
                    if let Some(ref_rgb) = cpu_ref_rgb {
                        u.sel_ref = [ref_rgb[0], ref_rgb[1], ref_rgb[2], 0.0];
                    }
                    u.sel_params = [th, te, color_selectivity_param(g.color), 0.0];
                    u.sel_blend = [(g.tone / 10.0).clamp(0.0, 1.0) as f32, (g.color / 10.0).clamp(0.0, 1.0) as f32, 0.0, 0.0];
                }
                self.dispatch_shape(device, queue, &u, picture_tex, original_tex, gpu_ref_patch, dst_tex);
            }
            MaskShape::Radial(g) => {
                let mut gpu_ref_patch = None;
                let cpu_ref_rgb = if g.tone > 0.0 || g.color > 0.0 {
                    if let Some(src) = sel_cpu {
                        Some(sample_reference_patch_rgb(src, w, h, g.center))
                    } else if let Some(tex) = original_tex.or(picture_tex) {
                        gpu_ref_patch = ref_patch_rect(w, h, g.center).map(|rect| (tex, rect));
                        None
                    } else {
                        None
                    }
                } else {
                    None
                };
                let selective = cpu_ref_rgb.is_some() || gpu_ref_patch.is_some();
                let cx = (g.center.x * f64::from(w)) as f32;
                let cy = (g.center.y * f64::from(h)) as f32;
                let rx = (g.radius_x * long).max(1.0) as f32;
                let ry = (g.radius_y * long).max(1.0) as f32;
                let rad = (g.angle * std::f64::consts::PI / 180.0) as f32;
                let (sin_a, cos_a) = rad.sin_cos();
                let mut u = ShapeUniforms { p0: [cx, cy, cos_a, sin_a], ..Default::default() };
                match g.falloff {
                    RadialFalloff::Plain => {
                        let inner = 1.0 - (g.feather / 100.0).clamp(0.0, 1.0) as f32;
                        let inv_span = 1.0 / (1.0 - inner).max(1e-6);
                        u.meta = [2.0, w as f32, h as f32, if selective { 1.0 } else { 0.0 }];
                        u.p1 = [1.0 / rx, 1.0 / ry, inner, inv_span];
                    }
                    RadialFalloff::Bell => {
                        let (a, p) = bell_shape(g.feather);
                        u.meta = [3.0, w as f32, h as f32, if selective { 1.0 } else { 0.0 }];
                        u.p1 = [1.0 / rx, 1.0 / ry, a, p];
                    }
                }
                if selective {
                    let (th, te) = tone_selectivity_params(g.tone);
                    if let Some(ref_rgb) = cpu_ref_rgb {
                        u.sel_ref = [ref_rgb[0], ref_rgb[1], ref_rgb[2], 0.0];
                    }
                    u.sel_params = [th, te, color_selectivity_param(g.color), 0.0];
                    u.sel_blend = [(g.tone / 10.0).clamp(0.0, 1.0) as f32, (g.color / 10.0).clamp(0.0, 1.0) as f32, 0.0, 0.0];
                }
                self.dispatch_shape(device, queue, &u, picture_tex, original_tex, gpu_ref_patch, dst_tex);
            }
            MaskShape::ColorRange(r) => {
                let u = ShapeUniforms {
                    meta: [4.0, w as f32, h as f32, 0.0],
                    p0: [r.hue as f32, r.width as f32, r.smoothness as f32, 0.0],
                    ..Default::default()
                };
                self.dispatch_shape(device, queue, &u, picture_tex, original_tex, None, dst_tex);
            }
            MaskShape::LuminanceRange(r) => {
                let u = ShapeUniforms {
                    meta: [5.0, w as f32, h as f32, 0.0],
                    p0: [r.low as f32, r.high as f32, r.softness as f32, 0.0],
                    ..Default::default()
                };
                self.dispatch_shape(device, queue, &u, picture_tex, original_tex, None, dst_tex);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_shape(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        u: &ShapeUniforms,
        pic: Option<&wgpu::Texture>,
        orig: Option<&wgpu::Texture>,
        gpu_ref_patch: Option<(&wgpu::Texture, [u32; 4])>,
        dst: &wgpu::Texture,
    ) {
        let w = u.meta[1] as u32;
        let h = u.meta[2] as u32;
        queue.write_buffer(&self.shape_buf, 0, bytemuck::bytes_of(u));
        let pic_v = pic.unwrap_or(&self.dummy_rgba).create_view(&wgpu::TextureViewDescriptor::default());
        let orig_v = orig.unwrap_or(&self.dummy_rgba).create_view(&wgpu::TextureViewDescriptor::default());
        let dst_v = dst.create_view(&wgpu::TextureViewDescriptor::default());
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("mask shape bg"),
            layout: &self.eval_shape_pipe.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.shape_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&pic_v) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&orig_v) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&dst_v) },
            ],
        });
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("mask shape") });
        if let Some((ref_tex, rect)) = gpu_ref_patch {
            let rpu = RefPatchUniforms { rect };
            queue.write_buffer(&self.ref_patch_u_buf, 0, bytemuck::bytes_of(&rpu));
            let ref_v = ref_tex.create_view(&wgpu::TextureViewDescriptor {
                base_mip_level: 0,
                mip_level_count: Some(1),
                ..Default::default()
            });
            let rp_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("mask ref patch bg"),
                layout: &self.sample_ref_patch_pipe.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: self.ref_patch_u_buf.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&ref_v) },
                    wgpu::BindGroupEntry { binding: 2, resource: self.ref_patch_out_buf.as_entire_binding() },
                ],
            });
            {
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("mask sample ref patch"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.sample_ref_patch_pipe);
                pass.set_bind_group(0, &rp_bg, &[]);
                pass.dispatch_workgroups(1, 1, 1);
            }
            enc.copy_buffer_to_buffer(
                &self.ref_patch_out_buf,
                0,
                &self.shape_buf,
                std::mem::offset_of!(ShapeUniforms, sel_ref) as u64,
                16,
            );
        }
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("mask shape"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.eval_shape_pipe);
            pass.set_bind_group(0, &bg, &[]);
            pass.dispatch_workgroups(w.div_ceil(16), h.div_ceil(16), 1);
        }
        queue.submit([enc.finish()]);
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_gaussian(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        src: &wgpu::Texture,
        tmp: &wgpu::Texture,
        dst: &wgpu::Texture,
        w: u32,
        h: u32,
        sigma: f64,
    ) {
        let (radius, weights) = build_gaussian_kernel(sigma);
        if radius == 0 {
            copy_tex_2d(device, queue, src, dst, w, h);
            return;
        }
        let mut gu = GaussUniforms { meta: [w, h, radius as u32, 0], weights: [[0.0; 4]; 17] };
        for (i, &wt) in weights.iter().enumerate() {
            gu.weights[i >> 2][i & 3] = wt;
        }
        queue.write_buffer(&self.gauss_buf, 0, bytemuck::bytes_of(&gu));

        let src_v = src.create_view(&wgpu::TextureViewDescriptor::default());
        let tmp_v = tmp.create_view(&wgpu::TextureViewDescriptor::default());
        let dst_v = dst.create_view(&wgpu::TextureViewDescriptor::default());

        let bg_h = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("gauss h bg"),
            layout: &self.gauss_h_pipe.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.gauss_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&src_v) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&tmp_v) },
            ],
        });
        let bg_v = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("gauss v bg"),
            layout: &self.gauss_v_pipe.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.gauss_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&tmp_v) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&dst_v) },
            ],
        });

        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("mask gauss") });
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("mask gauss h"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.gauss_h_pipe);
            pass.set_bind_group(0, &bg_h, &[]);
            pass.dispatch_workgroups(w.div_ceil(16), h.div_ceil(16), 1);
        }
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("mask gauss v"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.gauss_v_pipe);
            pass.set_bind_group(0, &bg_v, &[]);
            pass.dispatch_workgroups(w.div_ceil(16), h.div_ceil(16), 1);
        }
        queue.submit([enc.finish()]);
    }

    /// GPU joint self-guided mask upsampling from proxy resolution to full resolution.
    #[allow(clippy::too_many_arguments)]
    pub fn joint_guided_upsample(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        proxy_mask: &wgpu::Texture,
        proxy_w: u32,
        proxy_h: u32,
        full_guide: &wgpu::Texture,
        full_w: u32,
        full_h: u32,
        radius_proxy_px: u32,
        eps: f32,
    ) -> wgpu::Texture {
        let u = GuidedUpsampleUniforms {
            sizes: [proxy_w, proxy_h, full_w, full_h],
            params: [radius_proxy_px.max(1) as f32, eps, 0.0, 0.0],
        };
        queue.write_buffer(&self.guided_buf, 0, bytemuck::bytes_of(&u));

        let t0 = make_rgba32f_tex(device, "gu t0", proxy_w, proxy_h);
        let t1 = make_rgba32f_tex(device, "gu t1", proxy_w, proxy_h);
        let t2 = make_rgba32f_tex(device, "gu t2", proxy_w, proxy_h);
        let out_mask = make_r32f_tex(device, "gu out", full_w, full_h);

        let guide_v = full_guide.create_view(&wgpu::TextureViewDescriptor::default());
        let pmask_v = proxy_mask.create_view(&wgpu::TextureViewDescriptor::default());
        let t0_v = t0.create_view(&wgpu::TextureViewDescriptor::default());
        let t1_v = t1.create_view(&wgpu::TextureViewDescriptor::default());
        let t2_v = t2.create_view(&wgpu::TextureViewDescriptor::default());
        let out_v = out_mask.create_view(&wgpu::TextureViewDescriptor::default());

        let bg_prep = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("gu prep"),
            layout: &self.guided_prep_pipe.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.guided_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&guide_v) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&pmask_v) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&t0_v) },
            ],
        });
        let bg_bh1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("gu bh1"),
            layout: &self.guided_box_h_pipe.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.guided_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&t0_v) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&t1_v) },
            ],
        });
        let bg_bv1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("gu bv1"),
            layout: &self.guided_box_v_pipe.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.guided_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&t1_v) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&t2_v) },
            ],
        });
        let bg_solve = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("gu solve"),
            layout: &self.guided_solve_pipe.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.guided_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&t2_v) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&t0_v) },
            ],
        });
        let bg_bh2 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("gu bh2"),
            layout: &self.guided_box_h_pipe.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.guided_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&t0_v) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&t1_v) },
            ],
        });
        let bg_bv2 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("gu bv2"),
            layout: &self.guided_box_v_pipe.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.guided_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&t1_v) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&t2_v) },
            ],
        });
        let bg_apply = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("gu apply"),
            layout: &self.guided_apply_pipe.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.guided_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&guide_v) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&t2_v) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&out_v) },
            ],
        });

        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("mask guided upsample") });
        let (pgx, pgy) = (proxy_w.div_ceil(16), proxy_h.div_ceil(16));
        let (fgx, fgy) = (full_w.div_ceil(16), full_h.div_ceil(16));
        for (pipe, bg, gx, gy) in [
            (&self.guided_prep_pipe, &bg_prep, pgx, pgy),
            (&self.guided_box_h_pipe, &bg_bh1, pgx, pgy),
            (&self.guided_box_v_pipe, &bg_bv1, pgx, pgy),
            (&self.guided_solve_pipe, &bg_solve, pgx, pgy),
            (&self.guided_box_h_pipe, &bg_bh2, pgx, pgy),
            (&self.guided_box_v_pipe, &bg_bv2, pgx, pgy),
            (&self.guided_apply_pipe, &bg_apply, fgx, fgy),
        ] {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("guided upsample step"),
                timestamp_writes: None,
            });
            pass.set_pipeline(pipe);
            pass.set_bind_group(0, bg, &[]);
            pass.dispatch_workgroups(gx, gy, 1);
        }
        queue.submit([enc.finish()]);
        out_mask
    }

    /// Reads back an `R32Float` GPU mask texture to a flat `Vec<f32>`.
    pub fn readback_mask(&self, device: &wgpu::Device, queue: &wgpu::Queue, tex: &wgpu::Texture, w: u32, h: u32) -> Vec<f32> {
        readback_r32f_texture(device, queue, tex, w, h)
    }
}

// ---- Shared GPU Texture Upload / Readback Helpers --------------------------------

pub(crate) fn make_rgba32f_tex(device: &wgpu::Device, label: &str, w: u32, h: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba32Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::STORAGE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

pub(crate) fn upload_rgba32f_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    w: u32,
    h: u32,
    pixels: &[[f32; 4]],
) -> wgpu::Texture {
    let tex = make_rgba32f_tex(device, label, w, h);
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        bytemuck::cast_slice(pixels),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(w * 16),
            rows_per_image: Some(h),
        },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    tex
}

pub(crate) fn upload_r32f_texture(queue: &wgpu::Queue, tex: &wgpu::Texture, w: u32, h: u32, values: &[f32]) {
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        bytemuck::cast_slice(values),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(w * 4),
            rows_per_image: Some(h),
        },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
}

pub(crate) fn readback_rgba32f_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    tex: &wgpu::Texture,
    width: u32,
    height: u32,
) -> Vec<[f32; 4]> {
    let unpadded_row = width * 16;
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let padded_row = unpadded_row.div_ceil(align) * align;
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("rgba32f readback"),
        size: u64::from(padded_row) * u64::from(height),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("rgba32f readback") });
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_row),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
    );
    queue.submit([enc.finish()]);
    let slice = staging.slice(..);
    slice.map_async(wgpu::MapMode::Read, |_| {});
    let _ = device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None });
    let mapped = match slice.get_mapped_range() {
        Ok(m) => m,
        Err(_) => return vec![[0.0; 4]; width as usize * height as usize],
    };
    let mut out = vec![[0.0f32; 4]; width as usize * height as usize];
    for y in 0..height as usize {
        let off = y * padded_row as usize;
        let row: &[[f32; 4]] = bytemuck::cast_slice(&mapped[off..off + width as usize * 16]);
        out[y * width as usize..(y + 1) * width as usize].copy_from_slice(row);
    }
    drop(mapped);
    staging.unmap();
    out
}

pub(crate) fn copy_tex_2d(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    src: &wgpu::Texture,
    dst: &wgpu::Texture,
    w: u32,
    h: u32,
) {
    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("copy tex 2d") });
    enc.copy_texture_to_texture(
        wgpu::TexelCopyTextureInfo {
            texture: src,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyTextureInfo {
            texture: dst,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    queue.submit([enc.finish()]);
}
