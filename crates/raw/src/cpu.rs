//! CPU reference implementation of the exact same RAW pipeline as
//! `demosaic.wgsl` (plan, design rule 5: shared parameter struct and GPU/CPU
//! parity within 1/255).

use crate::meta::{CfaPattern, HighlightMode, RawFrame, RawRenderParams};

/// Unclipped scene-linear sRGB RGBA32F output image from [`render_cpu`].
#[derive(Clone, Debug)]
pub struct LinearImage {
    pub width: u32,
    pub height: u32,
    pub rgba_f32: Vec<f32>,
}

/// Renders `frame` on the CPU using the exact same normalisation, pre-matrix
/// WB, demosaic, neutral highlight reconstruction, and colour matrix as
/// [`crate::gpu_pipe::RawGpuPipeline`].
pub fn render_cpu(frame: &RawFrame, params: &RawRenderParams) -> Result<LinearImage, String> {
    let meta = &frame.meta;
    let w = meta.width as usize;
    let h = meta.height as usize;
    let total = w.checked_mul(h).ok_or("raw dimensions overflow")?;
    if frame.pixels.len() < total || total == 0 {
        return Err("raw pixel buffer shorter than width * height".into());
    }

    let is_mono = matches!(meta.cfa, CfaPattern::Monochrome);
    let mut norm = vec![(0.0f32, false); total];
    for y in 0..meta.height {
        for x in 0..meta.width {
            let idx = y as usize * w + x as usize;
            let raw = f32::from(frame.pixels[idx]);
            let q = CfaPattern::quad_index(x, y);
            let blk = meta.black_level[q];
            let wht = meta.white_level[q];
            let span = (wht - blk).max(1.0);
            let v = ((raw - blk) / span).max(0.0);
            let clipped = raw >= wht - 2.0;
            let ch = meta.cfa.channel_at(x, y) as usize;
            let wb = if is_mono { 1.0 } else { params.wb[ch.min(2)] };
            norm[idx] = (v * wb, clipped);
        }
    }

    let sample = |x: i32, y: i32| -> (f32, bool) {
        let cx = x.clamp(0, meta.width as i32 - 1) as usize;
        let cy = y.clamp(0, meta.height as i32 - 1) as usize;
        norm[cy * w + cx]
    };
    let sval = |x: i32, y: i32| -> f32 { sample(x, y).0 };

    let interp_green_bayer = |x: i32, y: i32| -> f32 {
        let c = sval(x, y);
        let l1 = sval(x - 1, y);
        let r1 = sval(x + 1, y);
        let t1 = sval(x, y - 1);
        let b1 = sval(x, y + 1);
        let l2 = sval(x - 2, y);
        let r2 = sval(x + 2, y);
        let t2 = sval(x, y - 2);
        let b2 = sval(x, y + 2);

        let dh = (l1 - r1).abs() + (2.0 * c - l2 - r2).abs();
        let dv = (t1 - b1).abs() + (2.0 * c - t2 - b2).abs();
        let gh = 0.5 * (l1 + r1) + 0.25 * (2.0 * c - l2 - r2);
        let gv = 0.5 * (t1 + b1) + 0.25 * (2.0 * c - t2 - b2);

        let eps = 1e-6;
        let wh = 1.0 / (dh * dh + eps);
        let wv = 1.0 / (dv * dv + eps);
        let g = (wh * gh + wv * gv) / (wh + wv);
        let lo = l1.min(r1).min(t1.min(b1));
        let hi = l1.max(r1).max(t1.max(b1));
        g.clamp(lo * 0.5, hi * 1.5)
    };

    let (out_w, out_h) = meta.output_size();
    let (ax, ay) = meta.active_origin();
    let base_ev = if meta.baseline_exposure_ev.is_finite() && (-20.0..=20.0).contains(&meta.baseline_exposure_ev) {
        meta.baseline_exposure_ev
    } else {
        0.0
    };
    let gain = (base_ev + params.exposure_ev).exp2();
    let m = meta.cam_to_srgb;
    let ceil = params.wb[0].min(params.wb[1]).min(params.wb[2]);

    let mut out = vec![0.0f32; (out_w as usize) * (out_h as usize) * 4];
    for oy in 0..out_h {
        for ox in 0..out_w {
            let sx = (ax + ox) as i32;
            let sy = (ay + oy) as i32;
            let srgb = if is_mono {
                let v = sval(sx, sy) * gain;
                [v, v, v]
            } else {
                let mut cam = match &meta.cfa {
                    CfaPattern::Bayer(_) => {
                        let ch = meta.cfa.channel_at(sx as u32, sy as u32);
                        if ch == 1 {
                            let g = sval(sx, sy);
                            let ch_h = meta.cfa.channel_at((sx + 1) as u32, sy as u32);
                            let cd_l = sval(sx - 1, sy) - interp_green_bayer(sx - 1, sy);
                            let cd_r = sval(sx + 1, sy) - interp_green_bayer(sx + 1, sy);
                            let cd_t = sval(sx, sy - 1) - interp_green_bayer(sx, sy - 1);
                            let cd_b = sval(sx, sy + 1) - interp_green_bayer(sx, sy + 1);
                            let c_h = (g + 0.5 * (cd_l + cd_r)).max(0.0);
                            let c_v = (g + 0.5 * (cd_t + cd_b)).max(0.0);
                            if ch_h == 0 { [c_h, g, c_v] } else { [c_v, g, c_h] }
                        } else {
                            let own = sval(sx, sy);
                            let g = interp_green_bayer(sx, sy);
                            let nw = sval(sx - 1, sy - 1);
                            let ne = sval(sx + 1, sy - 1);
                            let sw = sval(sx - 1, sy + 1);
                            let se = sval(sx + 1, sy + 1);
                            let cd_nw = nw - interp_green_bayer(sx - 1, sy - 1);
                            let cd_ne = ne - interp_green_bayer(sx + 1, sy - 1);
                            let cd_sw = sw - interp_green_bayer(sx - 1, sy + 1);
                            let cd_se = se - interp_green_bayer(sx + 1, sy + 1);
                            let dp = (nw - se).abs() + (cd_nw - cd_se).abs();
                            let dn = (ne - sw).abs() + (cd_ne - cd_sw).abs();
                            let eps = 1e-6;
                            let wp = 1.0 / (dp * dp + eps);
                            let wn = 1.0 / (dn * dn + eps);
                            let opp = (g + (wp * 0.5 * (cd_nw + cd_se) + wn * 0.5 * (cd_ne + cd_sw)) / (wp + wn)).max(0.0);
                            if ch == 0 { [own, g, opp] } else { [opp, g, own] }
                        }
                    }
                    CfaPattern::XTrans(_) => {
                        let mut sum = [0.0f32; 3];
                        let mut wsum = [0.0f32; 3];
                        for dy in -2..=2 {
                            for dx in -2..=2 {
                                let nx = (sx + dx).clamp(0, meta.width as i32 - 1);
                                let ny = (sy + dy).clamp(0, meta.height as i32 - 1);
                                let ch = meta.cfa.channel_at(nx as u32, ny as u32) as usize;
                                let d2 = (dx * dx + dy * dy) as f32;
                                let wt = 1.0 / (1.0 + d2 * 1.5);
                                sum[ch] += sval(nx, ny) * wt;
                                wsum[ch] += wt;
                            }
                        }
                        let mut rgb = [
                            sum[0] / wsum[0].max(1e-6),
                            sum[1] / wsum[1].max(1e-6),
                            sum[2] / wsum[2].max(1e-6),
                        ];
                        let ch = meta.cfa.channel_at(sx as u32, sy as u32) as usize;
                        rgb[ch] = sval(sx, sy);
                        rgb
                    }
                    CfaPattern::Monochrome => unreachable!(),
                };

                let mut clipped = false;
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        if sample(sx + dx, sy + dy).1 {
                            clipped = true;
                        }
                    }
                }
                cam = handle_highlights_cpu(cam, clipped, ceil, params.highlights);
                [
                    (m[0][0] * cam[0] + m[0][1] * cam[1] + m[0][2] * cam[2]).max(0.0) * gain,
                    (m[1][0] * cam[0] + m[1][1] * cam[1] + m[1][2] * cam[2]).max(0.0) * gain,
                    (m[2][0] * cam[0] + m[2][1] * cam[1] + m[2][2] * cam[2]).max(0.0) * gain,
                ]
            };
            let dst = (oy as usize * out_w as usize + ox as usize) * 4;
            out[dst] = srgb[0];
            out[dst + 1] = srgb[1];
            out[dst + 2] = srgb[2];
            out[dst + 3] = 1.0;
        }
    }

    Ok(LinearImage { width: out_w, height: out_h, rgba_f32: out })
}

fn handle_highlights_cpu(rgb: [f32; 3], clipped: bool, ceil: f32, mode: HighlightMode) -> [f32; 3] {
    if mode == HighlightMode::Clip {
        return [rgb[0].min(ceil), rgb[1].min(ceil), rgb[2].min(ceil)];
    }
    let hi = rgb[0].max(rgb[1]).max(rgb[2]);
    if !clipped && hi <= ceil {
        return rgb;
    }
    let lo = rgb[0].min(rgb[1]).min(rgb[2]);
    let start = ceil * 0.90;
    let span = (ceil * 0.25).max(1e-4);
    let mut t = ((hi - start) / span).clamp(0.0, 1.0);
    t = t * t * (3.0 - 2.0 * t);
    if clipped && lo >= ceil * 0.98 {
        t = 1.0;
    }
    let neutral = (0.25 * rgb[0] + 0.5 * rgb[1] + 0.25 * rgb[2]).clamp(ceil.min(hi), hi);
    [
        rgb[0] + (neutral - rgb[0]) * t,
        rgb[1] + (neutral - rgb[1]) * t,
        rgb[2] + (neutral - rgb[2]) * t,
    ]
}
