//! Wavelet luminance and opponent-colour noise measurement and reduction (CPU & GPU).

use mirume_gpu::wgpu;

use crate::params::LUMA;
use crate::pointwise::sstep;
use crate::recipe::NoiseReduction;

use super::detail::atrous_plain_step_cpu;
use super::gpu_pass::{SpatialGpuPass, make_storage_tex, make_storage_tex_fmt, read_rgba32f_batch, view};
use super::{SpatialUniforms, dot3};

// ---- Luminance Noise Model & Constants ------------------------------------------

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct NrModelCacheKey {
    pub(super) input_key: [u8; 32],
    pub(super) width: u32,
    pub(super) height: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CnrModelCacheKey {
    pub(super) input_key: [u8; 32],
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) lum_bits: u32,
    pub(super) detail_bits: u32,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct NrModelCache {
    pub(super) luma: Option<(NrModelCacheKey, NoiseModel)>,
    pub(super) chroma: Option<(CnrModelCacheKey, ChromaNoiseModel)>,
}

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
pub(super) fn cnr_opponent(p: [f32; 4]) -> [f32; 4] {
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

// ---- Noise Reduction (GPU) ------------------------------------------------------

impl SpatialGpuPass {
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
}
