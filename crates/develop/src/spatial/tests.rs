//! Unit tests for Stage 2A/2B spatial passes (structure, luma/chroma noise models & NR).

use crate::params::LUMA;
use crate::pointwise::to_oklab;
use crate::recipe::NoiseReduction;

use super::detail::{atrous_plain_step_cpu, gaussian_blur_cpu};
use super::noise::cnr_opponent;
use super::*;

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
