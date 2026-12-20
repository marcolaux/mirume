//! Stage 2A/2B Spatial Passes: `AdaptiveTone` (4-blur Silver-Efex 9-knot curves),
//! `Monochrome` (1400px 7-step paired-tap à-trous + `smoothedBase` + 3200px `FineStructure`),
//! wavelet luminance + opponent-colour `NoiseReduction` (both against the noise
//! measured in the picture), multi-scale OKLab `Moire`,
//! USM `Sharpening` (`tanh` halo suppression), OKLab `PurpleFringe`, dark-channel
//! `Dehaze` (top-0.1% atmospheric airlight + self-guided transmission), and
//! `ClarityMethod::{Natural, Punch, Neutral}`.

use bytemuck::{Pod, Zeroable};

mod dehaze;
mod detail;
mod gpu_pass;
mod monochrome;
mod noise;

#[cfg(test)]
mod tests;

pub use dehaze::{apply_dehaze_cpu, resolve_airlight_from_bins};
pub use detail::{
    apply_clarity_cpu, apply_detail_band_cpu, apply_moire_cpu, apply_purple_fringe_cpu, apply_sharpening_cpu,
    apply_structure_cpu,
};
pub use gpu_pass::{SpatialCacheStats, SpatialGpuPass};
pub use monochrome::{
    apply_adaptive_tone_cpu, apply_adaptive_tone_with_origin_cpu, apply_monochrome_structure_cpu,
    apply_monochrome_structure_with_origin_cpu, bake_adaptive_curves, monochrome_atrous_bases_cpu,
};
pub use noise::{
    CNR_LEVELS, CNR_SIGMAS_AT_100, ChromaBandNoise, ChromaNoiseModel, NOISE_CELL, NR_FLOOR, NR_LEVELS,
    NR_SIGMAS_AT_100, NoiseModel, apply_noise_reduction_cpu, chroma_noise_stats_cpu, fit_chroma_noise_model,
    fit_noise_model, noise_stats_cpu,
};

pub(crate) const SPATIAL_WGSL: &str = include_str!("../shaders/spatial.wgsl");

pub(crate) fn spatial_wgsl_with_storage(storage_fmt: &str) -> String {
    SPATIAL_WGSL.replace(
        "texture_storage_2d<rgba32float, write>",
        &format!("texture_storage_2d<{storage_fmt}, write>"),
    )
}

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

// ---- Shared Helpers -------------------------------------------------------------

#[inline]
pub(super) fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
pub(super) fn mirror_idx(i: i32, n: i32) -> i32 {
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

pub(super) fn sample_bilin_rgba(src: &[[f32; 4]], sw: u32, sh: u32, dst_px: [f32; 2], dst_size: [f32; 2]) -> [f32; 4] {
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
