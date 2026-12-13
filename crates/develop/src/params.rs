//! Shared GPU/CPU parameter structs and deterministic parameter baking
//! (Design Rule 5: one parameter struct per filter, shared by GPU and CPU).

use bytemuck::{Pod, Zeroable};

use crate::recipe::{ClarityMode, CurvePoint, EditRecipe, Layer, Mask, ProcessVersion, WhiteBalance};

/// Maximum local adjustment layers evaluated in one fused pass.
pub const MAX_LAYERS: usize = 8;
/// Number of samples in the baked 1D tone curve LUT (`64 * vec4<f32>`).
pub const CURVE_LUT_LEN: usize = 256;
/// Number of reference intensities `K` in Fast Local Laplacian (Aubry et al. 2014).
pub const LLAP_SAMPLES: usize = 9;
/// Fixed photographic log2-luminance domain for Fast Local Laplacian (`[-8, +4]` stops).
pub const LLAP_MIN_LOG: f32 = -8.0;
pub const LLAP_MAX_LOG: f32 = 4.0;
/// `log2(0.18)` mid-grey pivot.
pub const PIVOT: f32 = -2.473931;
/// Rec.709 / linear sRGB luminance weights.
pub const LUMA: [f32; 3] = [0.2126, 0.7152, 0.0722];

/// Packed local adjustment layer shared identically by WGSL and CPU.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct GpuLayer {
    /// `[mask_kind (0=off, 1=linear, 2=radial, 3=luma), opacity, invert (0/1), feather]`
    pub meta: [f32; 4],
    /// Linear: `[x0, y0, x1, y1]`; Radial: `[cx, cy, rx, ry]`; Luma: `[low, high, 0, 0]`.
    pub geom: [f32; 4],
    /// `[exposure_stops, contrast_scale, saturation_scale, clarity_gain]`
    pub adj0: [f32; 4],
    /// `[wb_r, wb_g, wb_b, 0.0]`
    pub adj1: [f32; 4],
}

/// Complete pointwise uniform block shared identically by GPU (`common.wgsl`)
/// and CPU (`cpu::develop_pixel`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct DevelopUniforms {
    /// `[wb_r, wb_g, wb_b, process_version]`
    pub wb: [f32; 4],
    /// `[exposure_stops, clarity_guided, compress, saturation]`
    pub tone0: [f32; 4],
    /// `[contrast_scale, brightness, clarity_llap, dehaze]`
    pub tone1: [f32; 4],
    /// `[highlights, shadows, whites, blacks]` (each normalised `-1..=1`)
    pub hdr: [f32; 4],
    /// `[input_black, input_white, midtone_gamma, output_black]`
    pub levels0: [f32; 4],
    /// `[output_white, levels_enabled (0/1), curve_enabled (0/1), bw_enabled (0/1)]`
    pub levels1: [f32; 4],
    /// `[red, yellow, green, cyan]` B&W channel tweaks (`-1..=1`)
    pub bw0: [f32; 4],
    /// `[blue, magenta, tone_strength (0..1), 0.0]`
    pub bw1: [f32; 4],
    /// `[tone_r, tone_g, tone_b, 0.0]`
    pub bw_tint: [f32; 4],
    /// `[vignette_amount (-1..1), midpoint (0..1), feather (0..1), 0.0]`
    pub vignette: [f32; 4],
    /// `[grain_amount (0..1), grain_scale_px, grain_seed, layer_count]`
    pub grain_layers: [f32; 4],
    /// `[source_w, source_h, ab_w, ab_h]`
    pub sizes: [f32; 4],
    /// `[origin_x, origin_y, src_px_per_target_px, mip_lod]`
    pub view: [f32; 4],
    /// `[dest_w, dest_h, mode (0=fit/mip, 1=actual/level0), orientation (1..=8)]`
    pub dest: [f32; 4],
    /// Up to 8 local adjustment layers.
    pub layers: [GpuLayer; MAX_LAYERS],
    /// 256-entry monotone tone curve LUT packed as `64 * vec4<f32>`.
    pub curve_lut: [[f32; 4]; CURVE_LUT_LEN / 4],
}

impl Default for DevelopUniforms {
    fn default() -> Self {
        let mut lut = [[0.0f32; 4]; CURVE_LUT_LEN / 4];
        for (i, chunk) in lut.iter_mut().enumerate() {
            for (j, slot) in chunk.iter_mut().enumerate() {
                *slot = (i * 4 + j) as f32 / (CURVE_LUT_LEN - 1) as f32;
            }
        }
        Self {
            wb: [1.0, 1.0, 1.0, ProcessVersion::CURRENT.as_u32() as f32],
            tone0: [0.0, 0.0, 0.0, 1.0],
            tone1: [1.0, 0.0, 0.0, 0.0],
            hdr: [0.0; 4],
            levels0: [0.0, 1.0, 1.0, 0.0],
            levels1: [1.0, 0.0, 0.0, 0.0],
            bw0: [0.0; 4],
            bw1: [0.0; 4],
            bw_tint: [1.0, 1.0, 1.0, 0.0],
            vignette: [0.0, 0.5, 0.5, 0.0],
            grain_layers: [0.0, 1.0, 0.0, 0.0],
            sizes: [1.0, 1.0, 1.0, 1.0],
            view: [0.0, 0.0, 1.0, 0.0],
            dest: [1.0, 1.0, 1.0, 1.0],
            layers: [GpuLayer::default(); MAX_LAYERS],
            curve_lut: lut,
        }
    }
}

/// Uniform block for the self-guided filter passes (`shaders/guided.wgsl`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct GuidedUniforms {
    /// `[wb_r, wb_g, wb_b, 0.0]`
    pub wb: [f32; 4],
    /// `[radius_proxy_px, eps_stops2, plain_blur (0/1), scale_factor]`
    pub cfg: [f32; 4],
}

/// Uniform block for the Fast Local Laplacian passes (`shaders/laplacian.wgsl`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct LaplacianUniforms {
    /// `[g_k (stops), sigma_r (stops), min_log, max_log]`
    pub p0: [f32; 4],
    /// `[sample_index_k, num_samples_K, 0.0, 0.0]`
    pub p1: [f32; 4],
}

/// Baked develop plan derived once from an [`EditRecipe`], holding both the
/// stage cache keys and the shared [`DevelopUniforms`].
#[derive(Clone, Debug)]
pub struct DevelopPlan {
    pub process_version: ProcessVersion,
    pub wb: [f32; 3],
    pub guided_radius: f32,
    pub guided_eps: f32,
    pub plain_blur: bool,
    pub clarity_mode: ClarityMode,
    pub llap_active: bool,
    pub llap_sigma_r: f32,
    pub uniforms: DevelopUniforms,
}

impl DevelopPlan {
    pub fn from_recipe(recipe: &EditRecipe) -> Self {
        let norm = recipe.normalized();
        let wb = match norm.white_balance {
            Some(w) => wb_multipliers(w.temperature, w.tint),
            None => [1.0, 1.0, 1.0],
        };
        let exp = norm.exposure.unwrap_or_default();
        let hdr = norm.high_dynamic_range.unwrap_or_default();
        let clarity = norm.clarity.unwrap_or_default();
        let dehaze = norm.dehaze.unwrap_or_default();
        let vignette = norm.vignette.unwrap_or_default();
        let grain = norm.grain.unwrap_or_default();

        // Map clarity sliders:
        // - `LocalLaplacian`: clarity.amount drives multi-scale Local Laplacian,
        //   while `clarity.structure` drives fine guided high-frequency detail.
        // - `Guided` / `Blur`: clarity.amount + structure drive guided detail.
        let clarity_amt = (clarity.amount / 100.0).clamp(-1.0, 1.0) as f32;
        let structure_amt = (clarity.structure / 100.0).clamp(-1.0, 1.0) as f32;
        let (clarity_guided, clarity_llap, llap_active) = match clarity.mode {
            ClarityMode::LocalLaplacian => (structure_amt, clarity_amt, clarity_amt.abs() > 1e-5),
            ClarityMode::Guided | ClarityMode::Blur => ((clarity_amt + structure_amt).clamp(-1.0, 2.0), 0.0, false),
        };

        let mut u = DevelopUniforms {
            wb: [wb[0], wb[1], wb[2], norm.process_version.as_u32() as f32],
            tone0: [
                exp.exposure.clamp(-4.0, 4.0) as f32,
                clarity_guided,
                (clarity.compress / 100.0).clamp(0.0, 1.0) as f32,
                (1.0 + exp.saturation / 100.0).clamp(0.0, 2.0) as f32,
            ],
            tone1: [
                (1.0 + exp.contrast / 100.0 * 0.75).clamp(0.25, 2.0) as f32,
                (exp.brightness / 100.0).clamp(-1.0, 1.0) as f32,
                clarity_llap,
                (dehaze.amount / 100.0).clamp(-1.0, 1.0) as f32,
            ],
            hdr: [
                (hdr.highlights / 100.0).clamp(-1.0, 1.0) as f32,
                (hdr.shadows / 100.0).clamp(-1.0, 1.0) as f32,
                (hdr.whites / 100.0).clamp(-1.0, 1.0) as f32,
                (hdr.blacks / 100.0).clamp(-1.0, 1.0) as f32,
            ],
            ..DevelopUniforms::default()
        };

        if let Some(lv) = norm.levels {
            let ib = lv.input_black.clamp(0.0, 0.99) as f32;
            let iw = lv.input_white.clamp(f64::from(ib) + 0.01, 1.0) as f32;
            let mid = lv.midtone.clamp(0.1, 10.0) as f32;
            let ob = lv.output_black.clamp(0.0, 1.0) as f32;
            let ow = lv.output_white.clamp(0.0, 1.0) as f32;
            u.levels0 = [ib, iw, mid, ob];
            u.levels1[0] = ow;
            u.levels1[1] = 1.0;
        }

        if let Some(curve) = &norm.curves {
            let lut = bake_curve_lut(&curve.points);
            for i in 0..(CURVE_LUT_LEN / 4) {
                u.curve_lut[i] = [lut[i * 4], lut[i * 4 + 1], lut[i * 4 + 2], lut[i * 4 + 3]];
            }
            u.levels1[2] = 1.0;
        }

        if let Some(bw) = norm.black_and_white
            && bw.enabled
        {
            u.levels1[3] = 1.0;
            u.bw0 = [
                (bw.red / 100.0).clamp(-1.0, 1.0) as f32,
                (bw.yellow / 100.0).clamp(-1.0, 1.0) as f32,
                (bw.green / 100.0).clamp(-1.0, 1.0) as f32,
                (bw.cyan / 100.0).clamp(-1.0, 1.0) as f32,
            ];
            u.bw1 = [
                (bw.blue / 100.0).clamp(-1.0, 1.0) as f32,
                (bw.magenta / 100.0).clamp(-1.0, 1.0) as f32,
                (bw.tone_strength / 100.0).clamp(0.0, 1.0) as f32,
                0.0,
            ];
            let tint = hue_to_rgb_tint(bw.tone_hue as f32);
            u.bw_tint = [tint[0], tint[1], tint[2], 0.0];
        }

        u.vignette = [
            (vignette.amount / 100.0).clamp(-1.0, 1.0) as f32,
            (vignette.midpoint / 100.0).clamp(0.0, 1.0) as f32,
            (vignette.feather / 100.0).clamp(0.02, 1.0) as f32,
            0.0,
        ];

        let mut layer_count = 0usize;
        if let Some(layers) = &norm.layers {
            for layer in layers.iter().filter(|l| !l.is_identity()).take(MAX_LAYERS) {
                u.layers[layer_count] = pack_layer(layer);
                layer_count += 1;
            }
        }

        let grain_amt = (grain.amount / 100.0).clamp(0.0, 1.0) as f32;
        let grain_scale = (1.0 + (grain.size / 100.0).clamp(0.0, 1.0) * 3.0) as f32;
        u.grain_layers = [grain_amt, grain_scale, (grain.seed % 4096) as f32, layer_count as f32];

        Self {
            process_version: norm.process_version,
            wb,
            guided_radius: clarity.radius.clamp(8.0, 1024.0) as f32,
            guided_eps: clarity.eps.clamp(1e-4, 4.0) as f32,
            plain_blur: clarity.mode == ClarityMode::Blur,
            clarity_mode: clarity.mode,
            llap_active,
            llap_sigma_r: clarity.sigma_r.clamp(0.2, 4.0) as f32,
            uniforms: u,
        }
    }

    /// Cache key for proxy moments (changes ONLY on white balance).
    pub fn moments_key(&self) -> [u32; 3] {
        self.wb.map(f32::to_bits)
    }

    /// Cache key for guided `(a, b)` coefficients (changes on WB, radius, eps, mode).
    pub fn guided_key(&self) -> [u32; 6] {
        [
            self.wb[0].to_bits(),
            self.wb[1].to_bits(),
            self.wb[2].to_bits(),
            self.guided_radius.to_bits(),
            self.guided_eps.to_bits(),
            u32::from(self.plain_blur),
        ]
    }

    /// Cache key for the unit-strength Fast Local Laplacian delta field.
    /// Notice: does NOT include `clarity.amount`, so dragging Local Laplacian
    /// clarity reruns ONLY the pointwise view pass!
    pub fn llap_key(&self) -> [u32; 4] {
        [
            self.wb[0].to_bits(),
            self.wb[1].to_bits(),
            self.wb[2].to_bits(),
            self.llap_sigma_r.to_bits(),
        ]
    }
}

fn pack_layer(layer: &Layer) -> GpuLayer {
    let opacity = layer.opacity.clamp(0.0, 1.0) as f32;
    let (kind, invert, feather, geom) = match layer.mask {
        Mask::LinearGradient { start, end, invert } => (1.0, invert, 0.0, [start[0], start[1], end[0], end[1]]),
        Mask::RadialGradient { center, radius, feather, invert } => {
            (2.0, invert, feather.clamp(0.01, 1.0), [center[0], center[1], radius[0].max(1e-3), radius[1].max(1e-3)])
        }
        Mask::LuminanceRange { low, high, feather, invert } => {
            (3.0, invert, feather.clamp(0.01, 0.5), [low.clamp(0.0, 1.0), high.clamp(0.0, 1.0), 0.0, 0.0])
        }
    };
    let a = layer.adjustments;
    let lwb = shift_wb_multipliers(a.warmth, a.tint);
    GpuLayer {
        meta: [kind, opacity, if invert { 1.0 } else { 0.0 }, feather],
        geom,
        adj0: [
            a.exposure.clamp(-4.0, 4.0) as f32,
            (1.0 + a.contrast / 100.0 * 0.75).clamp(0.25, 2.0) as f32,
            (1.0 + a.saturation / 100.0).clamp(0.0, 2.0) as f32,
            (a.clarity / 100.0).clamp(-1.0, 1.0) as f32,
        ],
        adj1: [lwb[0], lwb[1], lwb[2], 0.0],
    }
}

/// Converts Kelvin temperature (`2000..=50000`, D65 = 6500) and green–magenta
/// tint (`-150..=150`) to smooth, luminance-normalised linear RGB multipliers.
///
/// Exact identity `[1.0, 1.0, 1.0]` at `(None | Some(6500), None | Some(0))`.
pub fn wb_multipliers(temperature: Option<f64>, tint: Option<f64>) -> [f32; 3] {
    let temp = temperature.unwrap_or(WhiteBalance::NEUTRAL_TEMP).clamp(WhiteBalance::TEMP_MIN, WhiteBalance::TEMP_MAX);
    let tint = tint.unwrap_or(0.0).clamp(WhiteBalance::TINT_MIN, WhiteBalance::TINT_MAX);
    if (temp - WhiteBalance::NEUTRAL_TEMP).abs() < 1e-4 && tint.abs() < 1e-4 {
        return [1.0, 1.0, 1.0];
    }
    // Mired shift relative to D65 (1e6 / 6500 ≈ 153.846 mireds).
    // Higher Kelvin = warmer scene correction (more R, less B) in photographic WB sliders.
    let mired_ref = 1_000_000.0 / WhiteBalance::NEUTRAL_TEMP;
    let mired = 1_000_000.0 / temp;
    let warm = (mired_ref - mired) / 250.0; // positive when temp > 6500 K
    let magenta = tint / 150.0; // positive = more magenta (less green)

    let r = (2.0_f64.powf(warm * 0.55 + magenta * 0.15)) as f32;
    let g = (2.0_f64.powf(-magenta * 0.35)) as f32;
    let b = (2.0_f64.powf(-warm * 0.65 + magenta * 0.15)) as f32;
    // Normalise luminance so WB shifts colour without changing mid-grey brightness.
    let y = (r * LUMA[0] + g * LUMA[1] + b * LUMA[2]).max(1e-4);
    [r / y, g / y, b / y]
}

fn shift_wb_multipliers(warmth: f64, tint: f64) -> [f32; 3] {
    if warmth.abs() < 1e-5 && tint.abs() < 1e-5 {
        return [1.0, 1.0, 1.0];
    }
    let w = (warmth / 100.0).clamp(-1.0, 1.0);
    let t = (tint / 100.0).clamp(-1.0, 1.0);
    let r = 2.0_f64.powf(w * 0.40 + t * 0.12) as f32;
    let g = 2.0_f64.powf(-t * 0.25) as f32;
    let b = 2.0_f64.powf(-w * 0.45 + t * 0.12) as f32;
    let y = (r * LUMA[0] + g * LUMA[1] + b * LUMA[2]).max(1e-4);
    [r / y, g / y, b / y]
}

/// Converts a toning hue angle (`0..360°`) to a gentle unit-luma RGB tint.
fn hue_to_rgb_tint(hue_deg: f32) -> [f32; 3] {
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
    // Mix halfway toward neutral white and luminance-normalise for pleasing monochrome toning.
    let rgb = [0.5 + 0.5 * r, 0.5 + 0.5 * g, 0.5 + 0.5 * b];
    let y = (rgb[0] * LUMA[0] + rgb[1] * LUMA[1] + rgb[2] * LUMA[2]).max(1e-4);
    [rgb[0] / y, rgb[1] / y, rgb[2] / y]
}

/// Bakes a Fritsch-Carlson monotone cubic Hermite spline from control points
/// into a 256-entry `[0, 1]` LUT. Shared identically by GPU and CPU.
pub fn bake_curve_lut(raw_points: &[CurvePoint]) -> [f32; CURVE_LUT_LEN] {
    let mut out = [0.0f32; CURVE_LUT_LEN];
    let mut pts: Vec<(f64, f64)> = raw_points
        .iter()
        .map(|p| (p.x.clamp(0.0, 1.0), p.y.clamp(0.0, 1.0)))
        .collect();
    pts.sort_by(|a, b| a.0.total_cmp(&b.0));
    pts.dedup_by(|b, a| (b.0 - a.0).abs() < 1e-6);
    if pts.len() < 2 {
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = i as f32 / (CURVE_LUT_LEN - 1) as f32;
        }
        return out;
    }

    let n = pts.len();
    let mut dx = vec![0.0; n - 1];
    let mut delta = vec![0.0; n - 1];
    for i in 0..(n - 1) {
        dx[i] = (pts[i + 1].0 - pts[i].0).max(1e-9);
        delta[i] = (pts[i + 1].1 - pts[i].1) / dx[i];
    }

    let mut m = vec![0.0; n];
    m[0] = delta[0];
    m[n - 1] = delta[n - 2];
    for i in 1..(n - 1) {
        if delta[i - 1] * delta[i] <= 0.0 {
            m[i] = 0.0;
        } else {
            m[i] = 0.5 * (delta[i - 1] + delta[i]);
        }
    }
    for i in 0..(n - 1) {
        if delta[i].abs() < 1e-12 {
            m[i] = 0.0;
            m[i + 1] = 0.0;
        } else {
            let alpha = m[i] / delta[i];
            let beta = m[i + 1] / delta[i];
            let r = alpha.hypot(beta);
            if r > 3.0 {
                let tau = 3.0 / r;
                m[i] = tau * alpha * delta[i];
                m[i + 1] = tau * beta * delta[i];
            }
        }
    }

    for (idx, slot) in out.iter_mut().enumerate() {
        let x = idx as f64 / (CURVE_LUT_LEN - 1) as f64;
        if x <= pts[0].0 {
            *slot = pts[0].1 as f32;
            continue;
        }
        if x >= pts[n - 1].0 {
            *slot = pts[n - 1].1 as f32;
            continue;
        }
        let seg = pts.partition_point(|p| p.0 <= x).saturating_sub(1).min(n - 2);
        let h = dx[seg];
        let t = ((x - pts[seg].0) / h).clamp(0.0, 1.0);
        let t2 = t * t;
        let t3 = t2 * t;
        let h00 = 2.0 * t3 - 3.0 * t2 + 1.0;
        let h10 = t3 - 2.0 * t2 + t;
        let h01 = -2.0 * t3 + 3.0 * t2;
        let h11 = t3 - t2;
        let y = h00 * pts[seg].1 + h10 * h * m[seg] + h01 * pts[seg + 1].1 + h11 * h * m[seg + 1];
        *slot = y.clamp(0.0, 1.0) as f32;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wb_is_exact_identity_at_d65() {
        assert_eq!(wb_multipliers(None, None), [1.0, 1.0, 1.0]);
        assert_eq!(wb_multipliers(Some(6500.0), Some(0.0)), [1.0, 1.0, 1.0]);
        let warm = wb_multipliers(Some(8000.0), Some(0.0));
        assert!(warm[0] > warm[2], "warmer temp boosts red relative to blue: {warm:?}");
        let y = warm[0] * LUMA[0] + warm[1] * LUMA[1] + warm[2] * LUMA[2];
        assert!((y - 1.0).abs() < 1e-5, "luminance preserved: {y}");
    }

    #[test]
    fn curve_lut_is_monotone_and_identity() {
        let id = bake_curve_lut(&[CurvePoint { x: 0.0, y: 0.0 }, CurvePoint { x: 1.0, y: 1.0 }]);
        for (i, &v) in id.iter().enumerate() {
            let expected = i as f32 / 255.0;
            assert!((v - expected).abs() < 1e-5);
        }
        let s = bake_curve_lut(&[
            CurvePoint { x: 0.0, y: 0.0 },
            CurvePoint { x: 0.25, y: 0.15 },
            CurvePoint { x: 0.75, y: 0.85 },
            CurvePoint { x: 1.0, y: 1.0 },
        ]);
        for w in s.windows(2) {
            assert!(w[1] >= w[0] - 1e-6, "monotone curve violated: {w:?}");
        }
        assert!((s[64] - 0.15).abs() < 0.02);
        assert!((s[192] - 0.85).abs() < 0.02);
    }

    #[test]
    fn uniform_struct_alignment_matches_wgsl() {
        assert_eq!(std::mem::size_of::<GpuLayer>(), 64);
        assert_eq!(std::mem::size_of::<DevelopUniforms>() % 16, 0);
        assert_eq!(std::mem::size_of::<GuidedUniforms>(), 32);
        assert_eq!(std::mem::size_of::<LaplacianUniforms>(), 32);
    }
}
