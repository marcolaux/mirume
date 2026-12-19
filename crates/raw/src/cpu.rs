//! CPU reference implementation of the exact same RAW pipeline as
//! `demosaic.wgsl` (plan, design rule 5: shared parameter struct and GPU/CPU
//! parity within 1/255).

use rayon::prelude::*;

use crate::highlights::{self, HighlightGuide};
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
    let spp = meta.cfa.samples_per_pixel();
    let total = w.checked_mul(h).ok_or("raw dimensions overflow")?;
    let sample_count = total.checked_mul(spp).ok_or("raw sample count overflow")?;
    if frame.pixels.len() < sample_count || total == 0 {
        return Err("raw pixel buffer shorter than width * height * samples_per_pixel".into());
    }

    let (out_w, out_h) = meta.output_size();
    let (ax, ay) = meta.active_origin();
    let base_ev = if meta.baseline_exposure_ev.is_finite()
        && (-20.0..=20.0).contains(&meta.baseline_exposure_ev)
    {
        meta.baseline_exposure_ev
    } else {
        0.0
    };
    let gain = (base_ev + params.exposure_ev).exp2();
    let m = meta.cam_to_srgb;
    let ceil = params.wb[0].min(params.wb[1]).min(params.wb[2]);
    let guide = (params.highlights == HighlightMode::Reconstruct).then(|| HighlightGuide::analyse(frame, params.wb));

    // 3-channel LinearRgb: exact 1:1 passthrough with per-channel black/white/WB.
    if matches!(meta.cfa, CfaPattern::LinearRgb) {
        let mut out = vec![0.0f32; (out_w as usize) * (out_h as usize) * 4];
        let out_row_floats = out_w as usize * 4;
        out.par_chunks_mut(out_row_floats).enumerate().for_each(|(oy, dst_row)| {
            let sy = (ay + oy as u32) as usize;
            for ox in 0..out_w {
                let sx = (ax + ox) as usize;
                let base = (sy * w + sx) * 3;
                let mut cam = [0.0f32; 3];
                let mut clipped = false;
                for c in 0..3 {
                    let raw = f32::from(frame.pixels[base + c]);
                    let blk = meta.black_level[c];
                    let wht = meta.white_level[c];
                    let span = (wht - blk).max(1.0);
                    let v = ((raw - blk) / span).max(0.0);
                    if raw >= wht - 2.0 {
                        clipped = true;
                    }
                    cam[c] = v * params.wb[c];
                }
                cam = handle_highlights_cpu(cam, clipped, ceil, params.highlights, guide.as_ref(), sx as u32, sy as u32);
                let dst = ox as usize * 4;
                dst_row[dst] = (m[0][0] * cam[0] + m[0][1] * cam[1] + m[0][2] * cam[2]).max(0.0) * gain;
                dst_row[dst + 1] =
                    (m[1][0] * cam[0] + m[1][1] * cam[1] + m[1][2] * cam[2]).max(0.0) * gain;
                dst_row[dst + 2] =
                    (m[2][0] * cam[0] + m[2][1] * cam[1] + m[2][2] * cam[2]).max(0.0) * gain;
                dst_row[dst + 3] = 1.0;
            }
        });
        return Ok(LinearImage { width: out_w, height: out_h, rgba_f32: out });
    }

    let is_mono = matches!(meta.cfa, CfaPattern::Monochrome);
    let mut norm = vec![(0.0f32, false); total];
    norm.par_chunks_mut(w).enumerate().for_each(|(y_us, norm_row)| {
        let y = y_us as u32;
        let row_off = y_us * w;
        for x in 0..meta.width {
            let idx = row_off + x as usize;
            let raw = f32::from(frame.pixels[idx]);
            let q = CfaPattern::quad_index(x, y);
            let blk = meta.black_level[q];
            let wht = meta.white_level[q];
            let span = (wht - blk).max(1.0);
            let v = ((raw - blk) / span).max(0.0);
            let clipped = raw >= wht - 2.0;
            let ch = meta.cfa.channel_at(x, y) as usize;
            let wb = if is_mono { 1.0 } else { params.wb[ch.min(2)] };
            norm_row[x as usize] = (v * wb, clipped);
        }
    });

    let clamp_x = |x: i32| -> i32 { x.clamp(0, meta.width as i32 - 1) };
    let clamp_y = |y: i32| -> i32 { y.clamp(0, meta.height as i32 - 1) };
    let cfa_at = |x: i32, y: i32| -> u8 {
        meta.cfa.channel_at(clamp_x(x) as u32, clamp_y(y) as u32)
    };
    let sample = |x: i32, y: i32| -> (f32, bool) {
        let cx = clamp_x(x) as usize;
        let cy = clamp_y(y) as usize;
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

    let interp_green_xtrans = |sx: i32, sy: i32| -> f32 {
        let own_ch = cfa_at(sx, sy);
        if own_ch == 1 {
            return sval(sx, sy);
        }
        let c = sval(sx, sy);
        let dirs = [(1, 0), (0, 1), (1, 1), (1, -1)];
        let perps = [(0, 1), (1, 0), (1, -1), (1, 1)];
        let base_dist = [1.0f32, 1.0, std::f32::consts::SQRT_2, std::f32::consts::SQRT_2];

        let mut g_sum = 0.0f32;
        let mut w_sum = 0.0f32;
        let mut g_min = 1e9f32;
        let mut g_max = -1e9f32;

        for d in 0..4 {
            let (dx, dy) = dirs[d];
            let (px, py) = perps[d];

            let mut kn = 1.0f32;
            let mut gn = sval(sx - dx, sy - dy);
            if cfa_at(sx - dx, sy - dy) != 1 {
                kn = 2.0;
                gn = sval(sx - 2 * dx, sy - 2 * dy);
            }
            let mut kp = 1.0f32;
            let mut gp = sval(sx + dx, sy + dy);
            if cfa_at(sx + dx, sy + dy) != 1 {
                kp = 2.0;
                gp = sval(sx + 2 * dx, sy + 2 * dy);
            }

            g_min = g_min.min(gn.min(gp));
            g_max = g_max.max(gn.max(gp));

            let mut g_est = (kp * gn + kn * gp) / (kn + kp);
            if kn == 1.0
                && kp == 1.0
                && cfa_at(sx - 2 * dx, sy - 2 * dy) == own_ch
                && cfa_at(sx + 2 * dx, sy + 2 * dy) == own_ch
            {
                let s2n = sval(sx - 2 * dx, sy - 2 * dy);
                let s2p = sval(sx + 2 * dx, sy + 2 * dy);
                g_est += 0.25 * (2.0 * c - s2n - s2p);
            }

            let mut grad = (gn - gp).abs();
            if cfa_at(sx - dx, sy - dy) == own_ch {
                grad += (c - sval(sx - dx, sy - dy)).abs();
            }
            if cfa_at(sx + dx, sy + dy) == own_ch {
                grad += (c - sval(sx + dx, sy + dy)).abs();
            }
            if cfa_at(sx - 2 * dx, sy - 2 * dy) == own_ch {
                grad += 0.5 * (c - sval(sx - 2 * dx, sy - 2 * dy)).abs();
            }
            if cfa_at(sx + 2 * dx, sy + 2 * dy) == own_ch {
                grad += 0.5 * (c - sval(sx + 2 * dx, sy + 2 * dy)).abs();
            }
            if cfa_at(sx + px - dx, sy + py - dy) == cfa_at(sx + px + dx, sy + py + dy) {
                grad += 0.5
                    * (sval(sx + px - dx, sy + py - dy) - sval(sx + px + dx, sy + py + dy)).abs();
            }
            if cfa_at(sx - px - dx, sy - py - dy) == cfa_at(sx - px + dx, sy - py + dy) {
                grad += 0.5
                    * (sval(sx - px - dx, sy - py - dy) - sval(sx - px + dx, sy - py + dy)).abs();
            }

            let span_scale = base_dist[d] * 0.5 * (kn + kp);
            let w = (1.0 / span_scale) / (grad * grad + 1e-6);
            g_sum += g_est * w;
            w_sum += w;
        }

        (g_sum / w_sum.max(1e-6)).clamp(g_min, g_max)
    };

    let mut out = vec![0.0f32; (out_w as usize) * (out_h as usize) * 4];
    let out_row_floats = out_w as usize * 4;
    out.par_chunks_mut(out_row_floats).enumerate().for_each(|(oy_us, dst_row)| {
        let oy = oy_us as u32;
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
                            let opp = (g
                                + (wp * 0.5 * (cd_nw + cd_se) + wn * 0.5 * (cd_ne + cd_sw))
                                    / (wp + wn))
                                .max(0.0);
                            if ch == 0 { [own, g, opp] } else { [opp, g, own] }
                        }
                    }
                    CfaPattern::XTrans(_) => {
                        let own_ch = cfa_at(sx, sy);
                        let g = interp_green_xtrans(sx, sy);

                        let mut cd_sum_r = 0.0f32;
                        let mut w_sum_r = 0.0f32;
                        let mut cd_min_r = 1e9f32;
                        let mut cd_max_r = -1e9f32;

                        let mut cd_sum_b = 0.0f32;
                        let mut w_sum_b = 0.0f32;
                        let mut cd_min_b = 1e9f32;
                        let mut cd_max_b = -1e9f32;

                        for dy in -2..=2 {
                            for dx in -2..=2 {
                                if dx == 0 && dy == 0 {
                                    continue;
                                }
                                let nx = clamp_x(sx + dx);
                                let ny = clamp_y(sy + dy);
                                let ch = cfa_at(nx, ny);
                                if ch == 1 {
                                    continue;
                                }
                                let gn = interp_green_xtrans(nx, ny);
                                let cd = sval(nx, ny) - gn;
                                let d2 = (dx * dx + dy * dy) as f32;

                                let mut dg = (g - gn).abs();
                                if dx.abs() == 2 || dy.abs() == 2 {
                                    let mx = clamp_x(sx + dx / 2);
                                    let my = clamp_y(sy + dy / 2);
                                    dg += (g - interp_green_xtrans(mx, my)).abs();
                                }
                                let w = (1.0 / d2) / (dg * dg + 1e-4);

                                if ch == 0 {
                                    cd_sum_r += cd * w;
                                    w_sum_r += w;
                                    cd_min_r = cd_min_r.min(cd);
                                    cd_max_r = cd_max_r.max(cd);
                                } else {
                                    cd_sum_b += cd * w;
                                    w_sum_b += w;
                                    cd_min_b = cd_min_b.min(cd);
                                    cd_max_b = cd_max_b.max(cd);
                                }
                            }
                        }

                        let r = if own_ch == 0 {
                            sval(sx, sy)
                        } else if w_sum_r > 0.0 {
                            (g + (cd_sum_r / w_sum_r).clamp(cd_min_r, cd_max_r)).max(0.0)
                        } else {
                            g
                        };
                        let b = if own_ch == 2 {
                            sval(sx, sy)
                        } else if w_sum_b > 0.0 {
                            (g + (cd_sum_b / w_sum_b).clamp(cd_min_b, cd_max_b)).max(0.0)
                        } else {
                            g
                        };
                        [r, g, b]
                    }
                    CfaPattern::Monochrome | CfaPattern::LinearRgb => unreachable!(),
                };

                let mut clipped = false;
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        if sample(sx + dx, sy + dy).1 {
                            clipped = true;
                        }
                    }
                }
                cam = handle_highlights_cpu(cam, clipped, ceil, params.highlights, guide.as_ref(), sx as u32, sy as u32);
                [
                    (m[0][0] * cam[0] + m[0][1] * cam[1] + m[0][2] * cam[2]).max(0.0) * gain,
                    (m[1][0] * cam[0] + m[1][1] * cam[1] + m[1][2] * cam[2]).max(0.0) * gain,
                    (m[2][0] * cam[0] + m[2][1] * cam[1] + m[2][2] * cam[2]).max(0.0) * gain,
                ]
            };
            let dst = ox as usize * 4;
            dst_row[dst] = srgb[0];
            dst_row[dst + 1] = srgb[1];
            dst_row[dst + 2] = srgb[2];
            dst_row[dst + 3] = 1.0;
        }
    });

    Ok(LinearImage { width: out_w, height: out_h, rgba_f32: out })
}

fn handle_highlights_cpu(
    rgb: [f32; 3],
    clipped: bool,
    ceil: f32,
    mode: HighlightMode,
    guide: Option<&HighlightGuide>,
    sx: u32,
    sy: u32,
) -> [f32; 3] {
    if mode == HighlightMode::Clip {
        return [rgb[0].min(ceil), rgb[1].min(ceil), rgb[2].min(ceil)];
    }
    if let Some(guide) = guide {
        if !guide.any_clipped {
            return rgb;
        }
        return highlights::reconstruct(rgb, guide.sample(sx, sy), guide.clip);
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
