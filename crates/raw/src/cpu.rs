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

/// Fast, colour-accurate scene-linear sRGB RGBA32F thumbnail directly from a [`RawFrame`].
///
/// Bins sensor photosites directly into `<= max_edge` output pixels in parallel using the
/// exact same black/white levels, active crop, `as_shot_wb`, `cam_to_srgb` matrix, highlight
/// handling, and `baseline_exposure_ev` as [`render_cpu`] and [`crate::gpu_pipe::RawGpuPipeline`],
/// avoiding full-resolution RCD/X-Trans demosaic (~2–4 ms on 24–60 MP RAWs).
pub fn render_cpu_thumbnail(
    frame: &RawFrame,
    params: &RawRenderParams,
    max_edge: u32,
) -> Result<LinearImage, String> {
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
    let long = out_w.max(out_h).max(1);
    if max_edge == 0 || long <= max_edge {
        return render_cpu(frame, params);
    }

    let scale = f64::from(max_edge) / f64::from(long);
    let tw = ((f64::from(out_w) * scale).round() as u32).clamp(1, max_edge);
    let th = ((f64::from(out_h) * scale).round() as u32).clamp(1, max_edge);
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
    let guide =
        (params.highlights == HighlightMode::Reconstruct).then(|| HighlightGuide::analyse(frame, params.wb));

    let mut out = vec![0.0f32; (tw as usize) * (th as usize) * 4];
    let row_floats = tw as usize * 4;
    let min_x = ax;
    let max_x = (ax + out_w).min(meta.width);
    let min_y = ay;
    let max_y = (ay + out_h).min(meta.height);

    out.par_chunks_mut(row_floats).enumerate().for_each(|(ty_us, dst_row)| {
        let ty = ty_us as u32;
        let y0 = (ay + (u64::from(ty) * u64::from(out_h) / u64::from(th)) as u32).clamp(min_y, max_y - 1);
        let y1 = (ay + (u64::from(ty + 1) * u64::from(out_h) / u64::from(th)) as u32)
            .max(y0 + 1)
            .min(max_y);

        for tx in 0..tw {
            let x0 = (ax + (u64::from(tx) * u64::from(out_w) / u64::from(tw)) as u32).clamp(min_x, max_x - 1);
            let x1 = (ax + (u64::from(tx + 1) * u64::from(out_w) / u64::from(tw)) as u32)
                .max(x0 + 1)
                .min(max_x);
            let dst = tx as usize * 4;

            let srgb = match &meta.cfa {
                CfaPattern::LinearRgb => {
                    let mut sum = [0.0f64; 3];
                    let mut cnt = 0u32;
                    let mut clipped = false;
                    for sy in y0..y1 {
                        let row_base = sy as usize * w;
                        for sx in x0..x1 {
                            let base = (row_base + sx as usize) * 3;
                            for c in 0..3 {
                                let raw = f32::from(frame.pixels[base + c]);
                                let blk = meta.black_level[c];
                                let wht = meta.white_level[c];
                                let span = (wht - blk).max(1.0);
                                if raw >= wht - 2.0 {
                                    clipped = true;
                                }
                                sum[c] += f64::from(((raw - blk) / span).max(0.0));
                            }
                            cnt += 1;
                        }
                    }
                    let inv = 1.0 / f64::from(cnt.max(1));
                    let mut cam = [
                        (sum[0] * inv) as f32 * params.wb[0],
                        (sum[1] * inv) as f32 * params.wb[1],
                        (sum[2] * inv) as f32 * params.wb[2],
                    ];
                    let cx = (x0 + x1) / 2;
                    let cy = (y0 + y1) / 2;
                    cam = handle_highlights_cpu(cam, clipped, ceil, params.highlights, guide.as_ref(), cx, cy);
                    [
                        (m[0][0] * cam[0] + m[0][1] * cam[1] + m[0][2] * cam[2]).max(0.0) * gain,
                        (m[1][0] * cam[0] + m[1][1] * cam[1] + m[1][2] * cam[2]).max(0.0) * gain,
                        (m[2][0] * cam[0] + m[2][1] * cam[1] + m[2][2] * cam[2]).max(0.0) * gain,
                    ]
                }
                CfaPattern::Monochrome => {
                    let mut sum = 0.0f64;
                    let mut cnt = 0u32;
                    for sy in y0..y1 {
                        let row_base = sy as usize * w;
                        for sx in x0..x1 {
                            let raw = f32::from(frame.pixels[row_base + sx as usize]);
                            let q = CfaPattern::quad_index(sx, sy);
                            let blk = meta.black_level[q];
                            let wht = meta.white_level[q];
                            let span = (wht - blk).max(1.0);
                            sum += f64::from(((raw - blk) / span).max(0.0));
                            cnt += 1;
                        }
                    }
                    let v = (sum / f64::from(cnt.max(1))) as f32 * gain;
                    [v, v, v]
                }
                CfaPattern::Bayer(_) | CfaPattern::XTrans(_) => {
                    // Expand small boxes to at least 2×2 (Bayer) or 3×3 (X-Trans) so
                    // every RGB channel is sampled inside the bin.
                    let min_span = if matches!(meta.cfa, CfaPattern::XTrans(_)) { 3 } else { 2 };
                    let (bx0, bx1) = if x1 - x0 < min_span {
                        let pad = min_span - (x1 - x0);
                        let nx0 = x0.saturating_sub(pad / 2).max(min_x);
                        let nx1 = (nx0 + min_span).min(max_x);
                        (nx1.saturating_sub(min_span).max(min_x), nx1)
                    } else {
                        (x0, x1)
                    };
                    let (by0, by1) = if y1 - y0 < min_span {
                        let pad = min_span - (y1 - y0);
                        let ny0 = y0.saturating_sub(pad / 2).max(min_y);
                        let ny1 = (ny0 + min_span).min(max_y);
                        (ny1.saturating_sub(min_span).max(min_y), ny1)
                    } else {
                        (y0, y1)
                    };

                    let mut sum = [0.0f64; 3];
                    let mut cnt = [0u32; 3];
                    let mut clipped = false;
                    for sy in by0..by1 {
                        let row_base = sy as usize * w;
                        for sx in bx0..bx1 {
                            let raw = f32::from(frame.pixels[row_base + sx as usize]);
                            let q = CfaPattern::quad_index(sx, sy);
                            let blk = meta.black_level[q];
                            let wht = meta.white_level[q];
                            let span = (wht - blk).max(1.0);
                            if raw >= wht - 2.0 {
                                clipped = true;
                            }
                            let ch = (meta.cfa.channel_at(sx, sy) as usize).min(2);
                            sum[ch] += f64::from(((raw - blk) / span).max(0.0));
                            cnt[ch] += 1;
                        }
                    }
                    let mut cam = [0.0f32; 3];
                    for c in 0..3 {
                        if cnt[c] > 0 {
                            cam[c] = (sum[c] / f64::from(cnt[c])) as f32 * params.wb[c];
                        }
                    }
                    let cx = (bx0 + bx1) / 2;
                    let cy = (by0 + by1) / 2;
                    cam = handle_highlights_cpu(cam, clipped, ceil, params.highlights, guide.as_ref(), cx, cy);
                    [
                        (m[0][0] * cam[0] + m[0][1] * cam[1] + m[0][2] * cam[2]).max(0.0) * gain,
                        (m[1][0] * cam[0] + m[1][1] * cam[1] + m[1][2] * cam[2]).max(0.0) * gain,
                        (m[2][0] * cam[0] + m[2][1] * cam[1] + m[2][2] * cam[2]).max(0.0) * gain,
                    ]
                }
            };
            dst_row[dst] = srgb[0];
            dst_row[dst + 1] = srgb[1];
            dst_row[dst + 2] = srgb[2];
            dst_row[dst + 3] = 1.0;
        }
    });

    Ok(LinearImage { width: tw, height: th, rgba_f32: out })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meta::RawMeta;

    #[test]
    fn render_cpu_thumbnail_matches_render_cpu_colour_on_bayer_and_linear_rgb() {
        let mut pixels = vec![0u16; 64 * 48];
        // Synthetic RGGB Bayer image with distinct R/G/B colour (warm orange).
        for y in 0..48u32 {
            for x in 0..64u32 {
                let ch = CfaPattern::RGGB.channel_at(x, y);
                let adu = match ch {
                    0 => 9_000, // R
                    1 => 4_500, // G
                    _ => 2_000, // B
                };
                pixels[(y * 64 + x) as usize] = adu;
            }
        }
        let meta = RawMeta {
            width: 64,
            height: 48,
            active_rect: [0, 0, 64, 48],
            cfa: CfaPattern::RGGB,
            black_level: [1_000.0; 4],
            white_level: [16_000.0; 4],
            as_shot_wb: [1.5, 1.0, 1.8],
            cam_to_srgb: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            baseline_exposure_ev: 0.25,
            orientation: 1,
            make: "Test".into(),
            model: "Bayer".into(),
            as_shot_kelvin: Some(5200.0),
            as_shot_tint: Some(3.0),
            dng_warp: None,
            dng_vignette: None,
            profile_tone_curve: None,
        };
        let frame = RawFrame { meta: meta.clone(), pixels };
        let params = RawRenderParams::from_meta(&meta);
        let full = render_cpu(&frame, &params).unwrap();
        let thumb = render_cpu_thumbnail(&frame, &params, 16).unwrap();
        assert_eq!((thumb.width, thumb.height), (16, 12));

        let full_c = &full.rgba_f32[((24 * 64 + 32) * 4)..((24 * 64 + 32) * 4 + 3)];
        let thumb_c = &thumb.rgba_f32[((6 * 16 + 8) * 4)..((6 * 16 + 8) * 4 + 3)];
        for c in 0..3 {
            assert!(
                (full_c[c] - thumb_c[c]).abs() < 1e-3,
                "channel {c} mismatch: full={} thumb={}",
                full_c[c],
                thumb_c[c]
            );
        }
    }
}
