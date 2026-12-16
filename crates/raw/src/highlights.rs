//! Highlight reconstruction: what a clipped sensor channel most plausibly was.
//!
//! A channel that reached the sensor's ceiling holds no information, but the
//! other channels of the same pixel often do, and the pixels around a clipped
//! area say what colour it was on its way into the clip. Reconstruction here
//! rebuilds a clipped channel from both, in white-balanced camera RGB, before
//! the colour matrix:
//!
//! 1. [`HighlightGuide::analyse`] measures, once per frame on the CPU, where
//!    each channel really clips (the nominal white level is not always where
//!    the data stops) and a coarse map of the chromaticity of bright,
//!    *unclipped* pixels. Cells with nothing to measure (the inside of a blown
//!    area) are filled from their surroundings.
//! 2. [`reconstruct`] runs per pixel, on the GPU (`demosaic.wgsl`) and in the
//!    CPU reference alike. Channels still below their ceiling are trusted and
//!    fix the brightness; clipped ones are raised to the map's chromaticity at
//!    that brightness. Where every channel clipped, the result is the darkest
//!    colour of that chromaticity that is at least as bright as what was
//!    measured in every channel. A channel is never lowered.
//!
//! The result keeps going above sensor white (up to [`HEADROOM`] times a
//! channel's ceiling), which is what Exposure and Highlights pull back into
//! view: a sun stays a disc with a colour instead of a flat grey patch.

use crate::meta::{CfaPattern, RawFrame};

/// A reconstructed channel may exceed its own ceiling by at most this factor.
pub const HEADROOM: f32 = 4.0;
/// Fraction of a channel's ceiling where it starts to be distrusted, and where
/// it counts as clipped. Between the two the reconstruction fades in.
pub const TRUST_END: f32 = 0.90;
pub const CLIP_START: f32 = 0.985;
/// A chromaticity component is never taken below this (a channel the
/// surroundings barely have would otherwise decide the brightness).
const CHROMA_FLOOR: f32 = 0.02;
/// Sensor pixels per guide cell, approximately (rounded to whole CFA blocks).
const CELL_PIXELS: u32 = 32;
/// Bins per unit of normalised signal in the ceiling histogram.
const HIST_SCALE: f32 = 4096.0;
const HIST_LO: f32 = 0.7;
const HIST_BINS: usize = 1536;

/// What the per-pixel reconstruction needs to know about the whole frame.
#[derive(Clone, Debug, PartialEq)]
pub struct HighlightGuide {
    /// Each channel's ceiling in white-balanced units (normalised signal × WB gain).
    pub clip: [f32; 3],
    /// Sensor pixels per guide cell on both axes.
    pub cell: u32,
    pub width: u32,
    pub height: u32,
    /// Row-major chromaticity `[r, g, b, 1]` of bright unclipped pixels, `r + g + b = 1`.
    pub chroma: Vec<[f32; 4]>,
    /// False when no sample reached a ceiling: the reconstruction is a no-op.
    pub any_clipped: bool,
}

impl HighlightGuide {
    /// A guide that reconstructs towards neutral, for frames with nothing to measure.
    pub fn neutral(wb: [f32; 3]) -> Self {
        Self { clip: wb, cell: CELL_PIXELS, width: 1, height: 1, chroma: vec![[1.0 / 3.0, 1.0 / 3.0, 1.0 / 3.0, 1.0]], any_clipped: false }
    }

    /// Measures `frame` with the white balance `wb` the decode will apply.
    pub fn analyse(frame: &RawFrame, wb: [f32; 3]) -> Self {
        let meta = &frame.meta;
        let (w, h) = (meta.width as usize, meta.height as usize);
        let spp = meta.cfa.samples_per_pixel();
        if matches!(meta.cfa, CfaPattern::Monochrome) || w == 0 || h == 0 || frame.pixels.len() < w * h * spp {
            return Self::neutral(wb);
        }
        let reader = Reader::new(frame);
        let ceilings = reader.ceilings();
        let clip = [ceilings[0] * wb[0], ceilings[1] * wb[1], ceilings[2] * wb[2]];

        let block = match meta.cfa {
            CfaPattern::Bayer(_) => 2,
            CfaPattern::XTrans(_) => 3,
            CfaPattern::Monochrome | CfaPattern::LinearRgb => 1,
        };
        let cell = (CELL_PIXELS / block).max(1) * block;
        let gw = (meta.width.div_ceil(cell)).max(1);
        let gh = (meta.height.div_ceil(cell)).max(1);

        // One guide row per task: [qr·w, qg·w, qb·w, w] per cell, and whether anything clipped.
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(gh as usize).max(1);
        let rows_per = (gh as usize).div_ceil(threads);
        let mut acc = vec![[0.0f32; 4]; (gw * gh) as usize];
        let mut clipped_rows = vec![false; gh as usize];
        std::thread::scope(|scope| {
            for (band, (acc_band, clip_band)) in
                acc.chunks_mut(rows_per * gw as usize).zip(clipped_rows.chunks_mut(rows_per)).enumerate()
            {
                let reader = &reader;
                scope.spawn(move || {
                    for (i, (row, any)) in acc_band.chunks_mut(gw as usize).zip(clip_band.iter_mut()).enumerate() {
                        let gy = (band * rows_per + i) as u32;
                        *any = reader.accumulate_row(gy, cell, block, wb, ceilings, clip, row);
                    }
                });
            }
        });
        let any_clipped = clipped_rows.iter().any(|&c| c);
        if !any_clipped {
            return Self { clip, ..Self::neutral(wb) };
        }
        let chroma = pull_push(&acc, gw as usize, gh as usize);
        Self { clip, cell, width: gw, height: gh, chroma, any_clipped }
    }

    /// Chromaticity at a sensor pixel, bilinear between cell centres. Mirrors
    /// `guide_chroma` in `demosaic.wgsl` operation for operation.
    #[inline]
    pub fn sample(&self, sx: u32, sy: u32) -> [f32; 3] {
        let cell = self.cell as f32;
        let fx = ((sx as f32 + 0.5) / cell - 0.5).clamp(0.0, (self.width - 1) as f32);
        let fy = ((sy as f32 + 0.5) / cell - 0.5).clamp(0.0, (self.height - 1) as f32);
        let (x0, y0) = (fx.floor() as u32, fy.floor() as u32);
        let (x1, y1) = ((x0 + 1).min(self.width - 1), (y0 + 1).min(self.height - 1));
        let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
        let at = |x: u32, y: u32| self.chroma[(y * self.width + x) as usize];
        let (a, b, c, d) = (at(x0, y0), at(x1, y0), at(x0, y1), at(x1, y1));
        let mut out = [0.0f32; 3];
        for (i, o) in out.iter_mut().enumerate() {
            let top = a[i] + (b[i] - a[i]) * tx;
            let bottom = c[i] + (d[i] - c[i]) * tx;
            *o = top + (bottom - top) * ty;
        }
        out
    }
}

/// What a window of the sensor holds, for diagnosis (`mirume-quality probe`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WindowStats {
    /// Mean white-balanced signal per channel.
    pub mean: [f32; 3],
    /// Share of each channel's samples at its ceiling.
    pub clipped: [f32; 3],
}

/// Measures the sensor window `[x0, x1) × [y0, y1)` against `guide`'s ceilings.
pub fn window_stats(frame: &RawFrame, wb: [f32; 3], guide: &HighlightGuide, x0: u32, y0: u32, x1: u32, y1: u32) -> WindowStats {
    let reader = Reader::new(frame);
    if reader.frame.pixels.len() < reader.w * reader.h * reader.spp {
        return WindowStats::default();
    }
    let (mut sum, mut n, mut hit) = ([0.0f64; 3], [0u32; 3], [0u32; 3]);
    for y in (y0 as usize)..(y1 as usize).min(reader.h) {
        for x in (x0 as usize)..(x1 as usize).min(reader.w) {
            for s in 0..reader.spp {
                let (c, v) = reader.sample(x, y, s);
                let v = v * wb[c];
                sum[c] += f64::from(v);
                n[c] += 1;
                hit[c] += u32::from(v >= guide.clip[c] * CLIP_START);
            }
        }
    }
    let mut out = WindowStats::default();
    for c in 0..3 {
        if n[c] > 0 {
            out.mean[c] = (sum[c] / f64::from(n[c])) as f32;
            out.clipped[c] = hit[c] as f32 / n[c] as f32;
        }
    }
    out
}

#[inline]
fn smoothstep(lo: f32, hi: f32, x: f32) -> f32 {
    let t = ((x - lo) / (hi - lo)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Rebuilds clipped channels of one white-balanced camera RGB pixel.
///
/// `chroma` is the guide's chromaticity at the pixel, `clip` each channel's
/// ceiling. Mirrors `reconstruct` in `demosaic.wgsl` operation for operation.
#[inline]
pub fn reconstruct(cam: [f32; 3], chroma: [f32; 3], clip: [f32; 3]) -> [f32; 3] {
    let w = [
        smoothstep(TRUST_END, CLIP_START, cam[0] / clip[0]),
        smoothstep(TRUST_END, CLIP_START, cam[1] / clip[1]),
        smoothstep(TRUST_END, CLIP_START, cam[2] / clip[2]),
    ];
    if w[0].max(w[1]).max(w[2]) <= 0.0 {
        return cam;
    }
    // Where every channel clipped, the surrounding colour is all there is to
    // go by, and it is used as it is. (Fading it towards white there was
    // tried: the last channel clips over a few pixels at a cloud's edge, so
    // the fade drew a hard outline around every blown patch.)
    let q = [chroma[0].max(CHROMA_FLOOR), chroma[1].max(CHROMA_FLOOR), chroma[2].max(CHROMA_FLOOR)];
    let trust = [1.0 - w[0], 1.0 - w[1], 1.0 - w[2]];
    // Brightness the trusted channels imply for this chromaticity.
    let known = (trust[0] * cam[0] + trust[1] * cam[1] + trust[2] * cam[2])
        / (trust[0] * q[0] + trust[1] * q[1] + trust[2] * q[2]).max(1e-4);
    // The least brightness at which no channel falls below what was measured.
    let floor = (cam[0] / q[0]).max(cam[1] / q[1]).max(cam[2] / q[2]);
    let trusted = trust[0].max(trust[1]).max(trust[2]);
    let s = floor + (known - floor) * trusted;
    let mut out = cam;
    for c in 0..3 {
        let rebuilt = (q[c] * s).min(clip[c] * HEADROOM).max(cam[c]);
        out[c] = cam[c] + (rebuilt - cam[c]) * w[c];
    }
    out
}

/// Reads normalised samples of any CFA layout the same way the shader does.
struct Reader<'a> {
    frame: &'a RawFrame,
    w: usize,
    h: usize,
    spp: usize,
}

impl<'a> Reader<'a> {
    fn new(frame: &'a RawFrame) -> Self {
        Self {
            frame,
            w: frame.meta.width as usize,
            h: frame.meta.height as usize,
            spp: frame.meta.cfa.samples_per_pixel(),
        }
    }

    /// `(channel, normalised value)` of sample `s` (0 for a mosaic, 0…2 for linear RGB).
    #[inline]
    fn sample(&self, x: usize, y: usize, s: usize) -> (usize, f32) {
        let meta = &self.frame.meta;
        let raw = f32::from(self.frame.pixels[(y * self.w + x) * self.spp + s]);
        let (channel, level) = if self.spp == 3 {
            (s, s)
        } else {
            (usize::from(meta.cfa.channel_at(x as u32, y as u32)), CfaPattern::quad_index(x as u32, y as u32))
        };
        let black = meta.black_level[level];
        let span = (meta.white_level[level] - black).max(1.0);
        (channel.min(2), ((raw - black) / span).max(0.0))
    }

    /// Where each channel's data actually stops, as a fraction of its nominal
    /// range: 1 unless the frame shows a pile-up of samples below the nominal
    /// white level (a sensor that saturates early).
    fn ceilings(&self) -> [f32; 3] {
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(self.h).max(1);
        let rows_per = self.h.div_ceil(threads);
        let mut parts: Vec<Vec<u32>> = Vec::new();
        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..threads)
                .map(|t| {
                    scope.spawn(move || {
                        let mut hist = vec![0u32; HIST_BINS * 3];
                        for y in (t * rows_per)..((t + 1) * rows_per).min(self.h) {
                            for x in 0..self.w {
                                for s in 0..self.spp {
                                    let (c, v) = self.sample(x, y, s);
                                    if v >= HIST_LO {
                                        let bin = (((v - HIST_LO) * HIST_SCALE) as usize).min(HIST_BINS - 1);
                                        hist[c * HIST_BINS + bin] += 1;
                                    }
                                }
                            }
                        }
                        hist
                    })
                })
                .collect();
            parts = handles.into_iter().filter_map(|h| h.join().ok()).collect();
        });
        let mut out = [1.0f32; 3];
        let samples = (self.w * self.h) as f64 * if self.spp == 3 { 1.0 } else { 0.33 };
        let enough = (samples * 2e-5).max(24.0) as u64;
        for (c, ceiling) in out.iter_mut().enumerate() {
            let count = |bin: usize| -> u64 { parts.iter().map(|p| u64::from(p[c * HIST_BINS + bin])).sum() };
            // The highest level that a meaningful number of samples reach.
            let mut seen = 0u64;
            let mut top = None;
            for bin in (0..HIST_BINS).rev() {
                seen += count(bin);
                if seen >= enough {
                    top = Some(bin);
                    break;
                }
            }
            let Some(top) = top else { continue };
            let level = HIST_LO + (top as f32 + 0.5) / HIST_SCALE;
            if level >= 0.99 || top < 40 {
                continue; // at the nominal white level, or nothing bright at all
            }
            // A ceiling is a pile-up: far more samples at the top than just below it.
            let pile: u64 = (top.saturating_sub(7)..=top).map(count).sum();
            let below: u64 = (top - 39..top - 7).map(count).sum();
            if pile >= enough * 4 && pile as f64 / 8.0 >= 4.0 * (below as f64 / 32.0).max(0.5) {
                *ceiling = level;
            }
        }
        out
    }

    /// Fills one row of the guide grid with `[qr·w, qg·w, qb·w, w]`; true if any block held a clipped sample.
    #[allow(clippy::too_many_arguments)]
    fn accumulate_row(&self, gy: u32, cell: u32, block: u32, wb: [f32; 3], ceilings: [f32; 3], clip: [f32; 3], row: &mut [[f32; 4]]) -> bool {
        let (cell, block) = (cell as usize, block as usize);
        let y0 = gy as usize * cell;
        let y1 = (y0 + cell).min(self.h);
        let mut any_clipped = false;
        for (gx, out) in row.iter_mut().enumerate() {
            let x0 = gx * cell;
            let x1 = (x0 + cell).min(self.w);
            let mut by = y0;
            while by + block <= y1 {
                let mut bx = x0;
                while bx + block <= x1 {
                    let mut sum = [0.0f32; 3];
                    let mut n = [0u32; 3];
                    let mut clipped = false;
                    for y in by..by + block {
                        for x in bx..bx + block {
                            for s in 0..self.spp {
                                let (c, v) = self.sample(x, y, s);
                                clipped |= v >= ceilings[c] * CLIP_START;
                                sum[c] += v * wb[c];
                                n[c] += 1;
                            }
                        }
                    }
                    bx += block;
                    if clipped {
                        any_clipped = true;
                        continue;
                    }
                    if n[0] == 0 || n[1] == 0 || n[2] == 0 {
                        continue;
                    }
                    let rgb = [sum[0] / n[0] as f32, sum[1] / n[1] as f32, sum[2] / n[2] as f32];
                    let nearness = (rgb[0] / clip[0]).max(rgb[1] / clip[1]).max(rgb[2] / clip[2]);
                    let total = rgb[0] + rgb[1] + rgb[2];
                    if nearness < 0.2 || total <= 1e-6 {
                        continue;
                    }
                    // The closer to the clip, the more a pixel says about what clipped.
                    let weight = nearness * nearness * nearness * nearness;
                    out[0] += rgb[0] / total * weight;
                    out[1] += rgb[1] / total * weight;
                    out[2] += rgb[2] / total * weight;
                    out[3] += weight;
                }
                by += block;
            }
        }
        any_clipped
    }
}

/// Weight at which a cell's own measurement is fully believed.
const FULL_WEIGHT: f32 = 2.0;

/// Fills cells without (enough) measurements from the cells around them:
/// sums are pulled down a pyramid, then each level takes its parent's answer
/// in proportion to what it lacks. Ends with a small blur so cell borders do
/// not show.
fn pull_push(acc: &[[f32; 4]], w: usize, h: usize) -> Vec<[f32; 4]> {
    let mut levels = vec![(acc.to_vec(), w, h)];
    while let Some((prev, pw, ph)) = levels.last() {
        if *pw == 1 && *ph == 1 {
            break;
        }
        let (nw, nh) = (pw.div_ceil(2), ph.div_ceil(2));
        let mut next = vec![[0.0f32; 4]; nw * nh];
        for y in 0..*ph {
            for x in 0..*pw {
                let src = prev[y * pw + x];
                let dst = &mut next[(y / 2) * nw + x / 2];
                for i in 0..4 {
                    dst[i] += src[i];
                }
            }
        }
        levels.push((next, nw, nh));
    }
    let neutral = [1.0 / 3.0; 3];
    let resolve = |cell: [f32; 4], parent: [f32; 3]| -> [f32; 4] {
        let own = (cell[3] / FULL_WEIGHT).min(1.0);
        let mut out = [0.0, 0.0, 0.0, 1.0];
        for i in 0..3 {
            let mine = if cell[3] > 0.0 { cell[i] / cell[3] } else { parent[i] };
            out[i] = parent[i] + (mine - parent[i]) * own;
        }
        out
    };
    let mut resolved: Vec<[f32; 4]> = Vec::new();
    let (mut rw, mut rh) = (0usize, 0usize);
    for (cells, lw, lh) in levels.iter().rev() {
        let mut next = vec![[0.0f32; 4]; lw * lh];
        for y in 0..*lh {
            for x in 0..*lw {
                let parent = if resolved.is_empty() {
                    neutral
                } else {
                    // Bilinear in the coarser level, between its cell centres.
                    let fx = ((x as f32 + 0.5) / 2.0 - 0.5).clamp(0.0, (rw - 1) as f32);
                    let fy = ((y as f32 + 0.5) / 2.0 - 0.5).clamp(0.0, (rh - 1) as f32);
                    let (x0, y0) = (fx.floor() as usize, fy.floor() as usize);
                    let (x1, y1) = ((x0 + 1).min(rw - 1), (y0 + 1).min(rh - 1));
                    let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
                    let mut p = [0.0f32; 3];
                    for (i, v) in p.iter_mut().enumerate() {
                        let top = resolved[y0 * rw + x0][i] * (1.0 - tx) + resolved[y0 * rw + x1][i] * tx;
                        let bottom = resolved[y1 * rw + x0][i] * (1.0 - tx) + resolved[y1 * rw + x1][i] * tx;
                        *v = top * (1.0 - ty) + bottom * ty;
                    }
                    p
                };
                next[y * lw + x] = resolve(cells[y * lw + x], parent);
            }
        }
        resolved = next;
        rw = *lw;
        rh = *lh;
    }
    // Two passes of a 3×3 binomial, edges repeated.
    for _ in 0..2 {
        let src = resolved.clone();
        for y in 0..h {
            for x in 0..w {
                let mut sum = [0.0f32; 3];
                for (dy, wy) in [(-1i64, 1.0f32), (0, 2.0), (1, 1.0)] {
                    for (dx, wx) in [(-1i64, 1.0f32), (0, 2.0), (1, 1.0)] {
                        let sx = (x as i64 + dx).clamp(0, w as i64 - 1) as usize;
                        let sy = (y as i64 + dy).clamp(0, h as i64 - 1) as usize;
                        for (i, s) in sum.iter_mut().enumerate() {
                            *s += src[sy * w + sx][i] * wx * wy;
                        }
                    }
                }
                let total = (sum[0] + sum[1] + sum[2]).max(1e-6);
                resolved[y * w + x] = [sum[0] / total, sum[1] / total, sum[2] / total, 1.0];
            }
        }
    }
    resolved
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meta::{CfaPattern, RawMeta};

    fn meta(w: u32, h: u32) -> RawMeta {
        RawMeta {
            width: w,
            height: h,
            active_rect: [0, 0, w, h],
            cfa: CfaPattern::RGGB,
            black_level: [0.0; 4],
            white_level: [16383.0; 4],
            as_shot_wb: [2.0, 1.0, 1.5],
            cam_to_srgb: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            baseline_exposure_ev: 0.0,
            orientation: 1,
            make: String::new(),
            model: String::new(),
            as_shot_kelvin: None,
            as_shot_tint: None,
            dng_warp: None,
            dng_vignette: None,
            profile_tone_curve: None,
        }
    }

    /// An orange light whose brightness rises towards the centre until every
    /// channel clips, on an RGGB mosaic.
    fn orange_sun(w: u32, h: u32, wb: [f32; 3]) -> RawFrame {
        let m = meta(w, h);
        let mut pixels = vec![0u16; (w * h) as usize];
        for y in 0..h {
            for x in 0..w {
                let d = (((x as f32 - w as f32 / 2.0).powi(2) + (y as f32 - h as f32 / 2.0).powi(2)).sqrt()) / (w as f32 / 2.0);
                let brightness = 0.25 + 6.0 * (1.0 - d).max(0.0).powi(3);
                let scene = [1.0 * brightness, 0.5 * brightness, 0.2 * brightness]; // white-balanced
                let c = usize::from(m.cfa.channel_at(x, y));
                let raw = (scene[c] / wb[c] * 16383.0).min(16383.0);
                pixels[(y * w + x) as usize] = raw as u16;
            }
        }
        RawFrame { meta: m, pixels }
    }

    #[test]
    fn unclipped_pixels_are_left_alone() {
        let clip = [2.0, 1.0, 1.5];
        // A saturated warm colour whose red exceeds the *smallest* ceiling but not its own.
        let cam = [1.6, 0.6, 0.2];
        assert_eq!(reconstruct(cam, [0.33, 0.33, 0.34], clip), cam);
    }

    #[test]
    fn a_channel_is_never_lowered_and_stays_within_headroom() {
        let clip = [2.0, 1.0, 1.5];
        for cam in [[2.0, 1.0, 1.5], [2.0, 1.0, 0.3], [0.4, 1.0, 0.2], [2.0, 0.5, 1.5]] {
            for q in [[0.6, 0.3, 0.1], [0.33, 0.33, 0.34], [0.05, 0.15, 0.8]] {
                let out = reconstruct(cam, q, clip);
                for c in 0..3 {
                    assert!(out[c] >= cam[c] - 1e-6, "{cam:?} {q:?} -> {out:?}");
                    assert!(out[c] <= clip[c] * HEADROOM + 1e-4, "{cam:?} {q:?} -> {out:?}");
                }
            }
        }
    }

    #[test]
    fn a_clipped_channel_follows_the_trusted_ones() {
        // Green clipped, red and blue known: green is rebuilt to the neutral chromaticity.
        let out = reconstruct([1.4, 1.0, 1.4], [1.0 / 3.0; 3], [2.0, 1.0, 1.5]);
        assert!((out[1] - 1.4).abs() < 0.02, "{out:?}");
        assert_eq!((out[0], out[2]), (1.4, 1.4));
    }

    #[test]
    fn a_fully_clipped_pixel_takes_the_surrounding_colour() {
        let clip = [2.0, 1.0, 1.5];
        let orange = [0.6, 0.3, 0.1];
        let out = reconstruct(clip, orange, clip);
        // Same hue order as the surroundings, at least as bright as measured
        // in every channel (the headroom limit bounds how saturated it gets).
        assert!(out[0] > out[1] && out[1] > out[2], "{out:?}");
        assert!(out[0] >= clip[0] && out[1] >= clip[1] && out[2] >= clip[2], "{out:?}");
        assert!((out[1] / out[0] - 0.5).abs() < 0.05, "{out:?}");
        // Neutral surroundings give a neutral result, not the magenta of the raw ceilings.
        let white = reconstruct(clip, [1.0 / 3.0; 3], clip);
        assert!((white[0] - white[1]).abs() < 1e-4 && (white[1] - white[2]).abs() < 1e-4, "{white:?}");
        assert!(white[0] >= 2.0);
    }

    #[test]
    fn the_guide_learns_the_colour_around_a_clipped_area_and_fills_its_inside() {
        let wb = [2.0, 1.0, 1.5];
        let frame = orange_sun(256, 256, wb);
        let guide = HighlightGuide::analyse(&frame, wb);
        assert!(guide.any_clipped);
        assert_eq!(guide.clip, wb, "nominal ceilings on a frame that clips at white");
        // The centre is fully clipped (no measurement of its own) and still comes out orange.
        let q = guide.sample(128, 128);
        assert!(q[0] > q[1] && q[1] > q[2], "centre chromaticity {q:?}");
        assert!((q[0] - 1.0 / 1.7).abs() < 0.06 && (q[1] - 0.5 / 1.7).abs() < 0.05, "centre chromaticity {q:?}");
    }

    #[test]
    fn a_frame_without_clipping_needs_no_guide() {
        let wb = [2.0, 1.0, 1.5];
        let mut frame = orange_sun(256, 256, wb);
        for p in &mut frame.pixels {
            *p = (*p).min(14000);
        }
        let guide = HighlightGuide::analyse(&frame, wb);
        // 14000 is a pile-up below the nominal white of 16383, so it is found as the ceiling …
        for c in 0..2 {
            assert!((guide.clip[c] / wb[c] - 14000.0 / 16383.0).abs() < 0.002, "{:?}", guide.clip);
        }
        // Blue never gets that far in this scene, so it keeps its nominal ceiling.
        assert_eq!(guide.clip[2], wb[2]);
        assert!(guide.any_clipped);
        let plain = HighlightGuide::analyse(&RawFrame { meta: meta(64, 64), pixels: vec![3000; 64 * 64] }, wb);
        // … while a frame that never gets near any ceiling reports nothing clipped.
        assert!(!plain.any_clipped);
        assert_eq!((plain.width, plain.height), (1, 1));
    }
}
