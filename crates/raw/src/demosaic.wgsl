// 2-pass RAW compute pipeline (with tiled 2048² + 16 px halo support):
//   Pass 1 (`cs_normalize_wb`): unpack u16 CFA or 3-channel LinearRgb -> subtract
//     black -> normalise to [0, 1+] -> record saturation clip -> apply pre-matrix WB.
//   Pass 2 (`cs_demosaic_color`): Monochrome (exact 1:1, zero smoothing),
//     LinearRgb (exact 1:1 3-channel passthrough), Bayer (clean-room edge-directed
//     RCD/colour-difference), or X-Trans (4-direction edge-directed green +
//     directional colour-difference) -> highlight reconstruction (`highlights.rs`) ->
//     camera-to-linear-sRGB 3×3 matrix -> exposure gain -> unclipped scene-linear
//     Rgba16Float output at `(tile_origin.z + gid.x, tile_origin.w + gid.y)`.

struct Params {
    // [tile_tex_w, tile_raw_h, tile_out_w, tile_out_h]
    // For LinearRgb, tile_tex_w == tile_raw_w * 3.
    dims: vec4<u32>,
    // [local_active_x, local_active_y, cfa_mode (0=Bayer,1=XTrans,2=Mono,3=LinearRgb),
    //  highlight_mode (0=Clip,1=NeutralReconstruct,2=Reconstruct)]
    mode: vec4<u32>,
    // [src_x0, src_y0, out_x0, out_y0] (global sensor tile origin + output texture offset)
    tile_origin: vec4<u32>,
    // Bayer 2×2 channels [tl, tr, bl, br] (0=R, 1=G, 2=B)
    bayer: vec4<u32>,
    // Per-2×2-phase black level (or [R, G, B, 0] for LinearRgb)
    black: vec4<f32>,
    // Per-2×2-phase white level (or [R, G, B, G] for LinearRgb)
    white: vec4<f32>,
    // [wb_r, wb_g, wb_b, exposure_gain]
    wb_gain: vec4<f32>,
    // Camera -> linear sRGB D65 3×3 (row-major, padded to vec4 per row)
    mat_r: vec4<f32>,
    mat_g: vec4<f32>,
    mat_b: vec4<f32>,
    // 6×6 X-Trans pattern packed as 9 vec4<u32> (36 entries)
    xtrans: array<vec4<u32>, 9>,
    // Highlight reconstruction: each channel's ceiling in white-balanced units
    // [clip_r, clip_g, clip_b, headroom]
    clip: vec4<f32>,
    // Highlight guide grid: [width, height, sensor pixels per cell, any_clipped]
    guide: vec4<u32>,
};

@group(0) @binding(0) var<uniform> p: Params;
// Pass 1 input: raw u16 sensor mosaic or interleaved RGB (R16Uint, zero CPU repacking).
@group(0) @binding(1) var raw_tex: texture_2d<u32>;
// Pass 1 output: signed WB-normalised value (negative sign bit encodes sensor clip).
@group(0) @binding(2) var norm_out: texture_storage_2d<r32float, write>;
// Pass 2 input: same R32Float texture sampled via 2D texture cache.
@group(0) @binding(3) var norm_in: texture_2d<f32>;
// Pass 2 output: unclipped scene-linear sRGB texture (Rgba16Float).
@group(0) @binding(4) var out_tex: texture_storage_2d<rgba16float, write>;
// Pass 2 input: chromaticity of bright unclipped pixels, one texel per guide cell.
@group(0) @binding(5) var guide_tex: texture_2d<f32>;

fn cfa_channel(gx: u32, gy: u32) -> u32 {
    if p.mode.z == 2u {
        return 1u;
    }
    if p.mode.z == 0u {
        let q = ((gy & 1u) << 1u) | (gx & 1u);
        return p.bayer[q];
    }
    let idx = (gy % 6u) * 6u + (gx % 6u);
    return p.xtrans[idx >> 2u][idx & 3u];
}

fn wb_for(ch: u32) -> f32 {
    if ch == 0u {
        return p.wb_gain.x;
    }
    if ch == 2u {
        return p.wb_gain.z;
    }
    return p.wb_gain.y;
}

@compute @workgroup_size(16, 16, 1)
fn cs_normalize_wb(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= p.dims.x || gid.y >= p.dims.y {
        return;
    }
    let coord = vec2<i32>(i32(gid.x), i32(gid.y));
    let raw = f32(textureLoad(raw_tex, coord, 0).r);

    var blk: f32;
    var wht: f32;
    var wb: f32;
    if p.mode.z == 3u {
        // LinearRgb: interleaved [R, G, B] across X.
        let ch = gid.x % 3u;
        blk = p.black[ch];
        wht = p.white[ch];
        wb = wb_for(ch);
    } else {
        let gx = p.tile_origin.x + gid.x;
        let gy = p.tile_origin.y + gid.y;
        let q = ((gy & 1u) << 1u) | (gx & 1u);
        blk = p.black[q];
        wht = p.white[q];
        let ch = cfa_channel(gx, gy);
        wb = select(wb_for(ch), 1.0, p.mode.z == 2u);
    }

    let span = max(wht - blk, 1.0);
    let norm = max((raw - blk) / span, 0.0);
    let clipped = raw >= wht - 2.0;
    let val = norm * wb;
    let enc = select(val, -max(val, 1e-4), clipped);
    textureStore(norm_out, coord, vec4<f32>(enc, 0.0, 0.0, 0.0));
}

fn clamp_x(x: i32) -> i32 {
    return clamp(x, 0, i32(p.dims.x) - 1);
}

fn clamp_y(y: i32) -> i32 {
    return clamp(y, 0, i32(p.dims.y) - 1);
}

fn cfa_at(x: i32, y: i32) -> u32 {
    let cx = clamp_x(x);
    let cy = clamp_y(y);
    return cfa_channel(p.tile_origin.x + u32(cx), p.tile_origin.y + u32(cy));
}

fn sample_cfa(x: i32, y: i32) -> vec2<f32> {
    let cx = clamp_x(x);
    let cy = clamp_y(y);
    let enc = textureLoad(norm_in, vec2<i32>(cx, cy), 0).r;
    return vec2<f32>(abs(enc), select(0.0, 1.0, enc < 0.0));
}

fn sval(x: i32, y: i32) -> f32 {
    return sample_cfa(x, y).x;
}

// Edge-directed green interpolation at a Bayer R or B site (Hamilton-Adams +
// inverse-squared-gradient directional weighting, matching RCD's edge logic).
fn interp_green_bayer(x: i32, y: i32) -> f32 {
    let c = sval(x, y);
    let l1 = sval(x - 1, y);
    let r1 = sval(x + 1, y);
    let t1 = sval(x, y - 1);
    let b1 = sval(x, y + 1);
    let l2 = sval(x - 2, y);
    let r2 = sval(x + 2, y);
    let t2 = sval(x, y - 2);
    let b2 = sval(x, y + 2);

    let dh = abs(l1 - r1) + abs(2.0 * c - l2 - r2);
    let dv = abs(t1 - b1) + abs(2.0 * c - t2 - b2);
    let gh = 0.5 * (l1 + r1) + 0.25 * (2.0 * c - l2 - r2);
    let gv = 0.5 * (t1 + b1) + 0.25 * (2.0 * c - t2 - b2);

    let eps = 1e-6;
    let wh = 1.0 / (dh * dh + eps);
    let wv = 1.0 / (dv * dv + eps);
    let g = (wh * gh + wv * gv) / (wh + wv);
    let lo = min(min(l1, r1), min(t1, b1));
    let hi = max(max(l1, r1), max(t1, b1));
    return clamp(g, lo * 0.5, hi * 1.5);
}

fn demosaic_bayer(sx: i32, sy: i32) -> vec3<f32> {
    let gx = p.tile_origin.x + u32(sx);
    let gy = p.tile_origin.y + u32(sy);
    let ch = cfa_channel(gx, gy);
    if ch == 1u {
        // Green site: horizontal neighbours share one chroma channel, vertical the other.
        let g = sval(sx, sy);
        let ch_h = cfa_channel(gx + 1u, gy);
        let cd_l = sval(sx - 1, sy) - interp_green_bayer(sx - 1, sy);
        let cd_r = sval(sx + 1, sy) - interp_green_bayer(sx + 1, sy);
        let cd_t = sval(sx, sy - 1) - interp_green_bayer(sx, sy - 1);
        let cd_b = sval(sx, sy + 1) - interp_green_bayer(sx, sy + 1);
        let c_h = max(g + 0.5 * (cd_l + cd_r), 0.0);
        let c_v = max(g + 0.5 * (cd_t + cd_b), 0.0);
        if ch_h == 0u {
            return vec3<f32>(c_h, g, c_v);
        }
        return vec3<f32>(c_v, g, c_h);
    }

    // R or B site: own channel known, green edge-directed, opposite channel from
    // edge-directed diagonal colour differences.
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

    let dp = abs(nw - se) + abs(cd_nw - cd_se);
    let dn = abs(ne - sw) + abs(cd_ne - cd_sw);
    let eps = 1e-6;
    let wp = 1.0 / (dp * dp + eps);
    let wn = 1.0 / (dn * dn + eps);
    let opp = max(g + (wp * 0.5 * (cd_nw + cd_se) + wn * 0.5 * (cd_ne + cd_sw)) / (wp + wn), 0.0);
    if ch == 0u {
        return vec3<f32>(own, g, opp);
    }
    return vec3<f32>(opp, g, own);
}

// Edge-directed 4-direction (H, V, D+45, D-45) green interpolator for 6×6 X-Trans,
// clamped to local Green neighbour [min, max] to eliminate ringing/zipper artifacts.
fn interp_green_xtrans(sx: i32, sy: i32) -> f32 {
    let own_ch = cfa_at(sx, sy);
    if own_ch == 1u {
        return sval(sx, sy);
    }
    let c = sval(sx, sy);

    let dirs = array<vec2<i32>, 4>(
        vec2<i32>(1, 0),
        vec2<i32>(0, 1),
        vec2<i32>(1, 1),
        vec2<i32>(1, -1),
    );
    let perps = array<vec2<i32>, 4>(
        vec2<i32>(0, 1),
        vec2<i32>(1, 0),
        vec2<i32>(1, -1),
        vec2<i32>(1, 1),
    );
    let base_dist = array<f32, 4>(1.0, 1.0, 1.4142135, 1.4142135);

    var g_sum = 0.0;
    var w_sum = 0.0;
    var g_min = 1e9;
    var g_max = -1e9;

    for (var d: u32 = 0u; d < 4u; d = d + 1u) {
        let dx = dirs[d].x;
        let dy = dirs[d].y;
        let px = perps[d].x;
        let py = perps[d].y;

        var kn = 1.0;
        var gn = sval(sx - dx, sy - dy);
        if cfa_at(sx - dx, sy - dy) != 1u {
            kn = 2.0;
            gn = sval(sx - 2 * dx, sy - 2 * dy);
        }
        var kp = 1.0;
        var gp = sval(sx + dx, sy + dy);
        if cfa_at(sx + dx, sy + dy) != 1u {
            kp = 2.0;
            gp = sval(sx + 2 * dx, sy + 2 * dy);
        }

        g_min = min(g_min, min(gn, gp));
        g_max = max(g_max, max(gn, gp));

        var g_est = (kp * gn + kn * gp) / (kn + kp);
        if kn == 1.0
            && kp == 1.0
            && cfa_at(sx - 2 * dx, sy - 2 * dy) == own_ch
            && cfa_at(sx + 2 * dx, sy + 2 * dy) == own_ch
        {
            let s2n = sval(sx - 2 * dx, sy - 2 * dy);
            let s2p = sval(sx + 2 * dx, sy + 2 * dy);
            g_est += 0.25 * (2.0 * c - s2n - s2p);
        }

        // Pure same-channel directional gradient (zero false response on flat saturated colours).
        var grad = abs(gn - gp);
        if cfa_at(sx - dx, sy - dy) == own_ch {
            grad += abs(c - sval(sx - dx, sy - dy));
        }
        if cfa_at(sx + dx, sy + dy) == own_ch {
            grad += abs(c - sval(sx + dx, sy + dy));
        }
        if cfa_at(sx - 2 * dx, sy - 2 * dy) == own_ch {
            grad += 0.5 * abs(c - sval(sx - 2 * dx, sy - 2 * dy));
        }
        if cfa_at(sx + 2 * dx, sy + 2 * dy) == own_ch {
            grad += 0.5 * abs(c - sval(sx + 2 * dx, sy + 2 * dy));
        }
        if cfa_at(sx + px - dx, sy + py - dy) == cfa_at(sx + px + dx, sy + py + dy) {
            grad += 0.5 * abs(sval(sx + px - dx, sy + py - dy) - sval(sx + px + dx, sy + py + dy));
        }
        if cfa_at(sx - px - dx, sy - py - dy) == cfa_at(sx - px + dx, sy - py + dy) {
            grad += 0.5 * abs(sval(sx - px - dx, sy - py - dy) - sval(sx - px + dx, sy - py + dy));
        }

        let span_scale = base_dist[d] * 0.5 * (kn + kp);
        let w = (1.0 / span_scale) / (grad * grad + 1e-6);
        g_sum += g_est * w;
        w_sum += w;
    }

    return clamp(g_sum / max(w_sum, 1e-6), g_min, g_max);
}

// 2-stage edge-directed X-Trans demosaic: 4-direction green + Green-edge-weighted
// colour-difference interpolation (clamped to local colour-difference [min, max]).
fn demosaic_xtrans(sx: i32, sy: i32) -> vec3<f32> {
    let own_ch = cfa_at(sx, sy);
    let g = interp_green_xtrans(sx, sy);

    var cd_sum_r = 0.0;
    var w_sum_r = 0.0;
    var cd_min_r = 1e9;
    var cd_max_r = -1e9;

    var cd_sum_b = 0.0;
    var w_sum_b = 0.0;
    var cd_min_b = 1e9;
    var cd_max_b = -1e9;

    for (var dy: i32 = -2; dy <= 2; dy = dy + 1) {
        for (var dx: i32 = -2; dx <= 2; dx = dx + 1) {
            if dx == 0 && dy == 0 {
                continue;
            }
            let nx = clamp_x(sx + dx);
            let ny = clamp_y(sy + dy);
            let ch = cfa_at(nx, ny);
            if ch == 1u {
                continue;
            }
            let gn = interp_green_xtrans(nx, ny);
            let cd = sval(nx, ny) - gn;
            let d2 = f32(dx * dx + dy * dy);

            var dg = abs(g - gn);
            if abs(dx) == 2 || abs(dy) == 2 {
                let mx = clamp_x(sx + dx / 2);
                let my = clamp_y(sy + dy / 2);
                dg += abs(g - interp_green_xtrans(mx, my));
            }
            let w = (1.0 / d2) / (dg * dg + 1e-4);

            if ch == 0u {
                cd_sum_r += cd * w;
                w_sum_r += w;
                cd_min_r = min(cd_min_r, cd);
                cd_max_r = max(cd_max_r, cd);
            } else {
                cd_sum_b += cd * w;
                w_sum_b += w;
                cd_min_b = min(cd_min_b, cd);
                cd_max_b = max(cd_max_b, cd);
            }
        }
    }

    var r: f32;
    if own_ch == 0u {
        r = sval(sx, sy);
    } else if w_sum_r > 0.0 {
        r = max(g + clamp(cd_sum_r / w_sum_r, cd_min_r, cd_max_r), 0.0);
    } else {
        r = g;
    }

    var b: f32;
    if own_ch == 2u {
        b = sval(sx, sy);
    } else if w_sum_b > 0.0 {
        b = max(g + clamp(cd_sum_b / w_sum_b, cd_min_b, cd_max_b), 0.0);
    } else {
        b = g;
    }

    return vec3<f32>(r, g, b);
}

fn any_clipped_3x3(sx: i32, sy: i32) -> bool {
    for (var dy: i32 = -1; dy <= 1; dy = dy + 1) {
        for (var dx: i32 = -1; dx <= 1; dx = dx + 1) {
            if sample_cfa(sx + dx, sy + dy).y > 0.5 {
                return true;
            }
        }
    }
    return false;
}

// Chromaticity at a sensor pixel, bilinear between guide cell centres.
// Mirrors `HighlightGuide::sample` in `highlights.rs` operation for operation.
fn guide_chroma(sx: u32, sy: u32) -> vec3<f32> {
    let cell = f32(p.guide.z);
    let gw = i32(p.guide.x);
    let gh = i32(p.guide.y);
    let fx = clamp((f32(sx) + 0.5) / cell - 0.5, 0.0, f32(gw - 1));
    let fy = clamp((f32(sy) + 0.5) / cell - 0.5, 0.0, f32(gh - 1));
    let x0 = i32(floor(fx));
    let y0 = i32(floor(fy));
    let x1 = min(x0 + 1, gw - 1);
    let y1 = min(y0 + 1, gh - 1);
    let tx = fx - f32(x0);
    let ty = fy - f32(y0);
    let a = textureLoad(guide_tex, vec2<i32>(x0, y0), 0).rgb;
    let b = textureLoad(guide_tex, vec2<i32>(x1, y0), 0).rgb;
    let c = textureLoad(guide_tex, vec2<i32>(x0, y1), 0).rgb;
    let d = textureLoad(guide_tex, vec2<i32>(x1, y1), 0).rgb;
    let top = a + (b - a) * tx;
    let bottom = c + (d - c) * tx;
    return top + (bottom - top) * ty;
}

// Rebuilds clipped channels of one white-balanced camera RGB pixel: trusted
// channels fix the brightness, clipped ones are raised to the surrounding
// chromaticity at that brightness; never lowered. Mirrors `reconstruct` in
// `highlights.rs` operation for operation (TRUST_END 0.90, CLIP_START 0.985,
// CHROMA_FLOOR 0.02).
fn reconstruct(cam: vec3<f32>, chroma: vec3<f32>) -> vec3<f32> {
    let clip = p.clip.xyz;
    let w = smoothstep(vec3<f32>(0.90), vec3<f32>(0.985), cam / clip);
    if max(w.x, max(w.y, w.z)) <= 0.0 {
        return cam;
    }
    let q = max(chroma, vec3<f32>(0.02));
    let trust = vec3<f32>(1.0) - w;
    let known = dot(trust, cam) / max(dot(trust, q), 1e-4);
    let r = cam / q;
    let floor_s = max(r.x, max(r.y, r.z));
    let trusted = max(trust.x, max(trust.y, trust.z));
    let s = floor_s + (known - floor_s) * trusted;
    let rebuilt = max(min(q * s, clip * p.clip.w), cam);
    return cam + (rebuilt - cam) * w;
}

// Highlight handling for one demosaiced pixel at sensor position (sx, sy).
fn handle_highlights(rgb: vec3<f32>, clipped: bool, sx: u32, sy: u32) -> vec3<f32> {
    let ceil = min(p.wb_gain.x, min(p.wb_gain.y, p.wb_gain.z));
    if p.mode.w == 0u {
        return min(rgb, vec3<f32>(ceil));
    }
    if p.mode.w == 2u {
        if p.guide.w == 0u {
            return rgb;
        }
        return reconstruct(rgb, guide_chroma(sx, sy));
    }
    // Legacy neutral mode: converges to grey near the smallest ceiling.
    let hi = max(rgb.x, max(rgb.y, rgb.z));
    if !clipped && hi <= ceil {
        return rgb;
    }
    // Smoothly converge chromaticity toward neutral once any channel saturates
    // or exceeds the neutral clip ceiling, while preserving highlight luminance.
    let lo = min(rgb.x, min(rgb.y, rgb.z));
    let start = ceil * 0.90;
    let span = max(ceil * 0.25, 1e-4);
    var t = clamp((hi - start) / span, 0.0, 1.0);
    t = t * t * (3.0 - 2.0 * t);
    if clipped && lo >= ceil * 0.98 {
        t = 1.0;
    }
    let neutral = clamp(dot(rgb, vec3<f32>(0.25, 0.5, 0.25)), min(ceil, hi), hi);
    return mix(rgb, vec3<f32>(neutral), t);
}

@compute @workgroup_size(16, 16, 1)
fn cs_demosaic_color(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= p.dims.z || gid.y >= p.dims.w {
        return;
    }
    let sx = i32(p.mode.x + gid.x);
    let sy = i32(p.mode.y + gid.y);

    var srgb: vec3<f32>;
    if p.mode.z == 2u {
        // Monochrome: exact 1:1 sensor value, zero smoothing.
        let v = sval(sx, sy);
        srgb = vec3<f32>(v, v, v) * p.wb_gain.w;
    } else if p.mode.z == 3u {
        // 3-channel LinearRgb: exact 1:1 per-pixel RGB without demosaicing.
        let r_s = sample_cfa(sx * 3, sy);
        let g_s = sample_cfa(sx * 3 + 1, sy);
        let b_s = sample_cfa(sx * 3 + 2, sy);
        var cam = vec3<f32>(r_s.x, g_s.x, b_s.x);
        let clipped = (r_s.y > 0.5) || (g_s.y > 0.5) || (b_s.y > 0.5);
        cam = handle_highlights(cam, clipped, p.tile_origin.x + u32(sx), p.tile_origin.y + u32(sy));
        let r = dot(p.mat_r.xyz, cam);
        let g = dot(p.mat_g.xyz, cam);
        let b = dot(p.mat_b.xyz, cam);
        srgb = max(vec3<f32>(r, g, b), vec3<f32>(0.0)) * p.wb_gain.w;
    } else {
        var cam: vec3<f32>;
        if p.mode.z == 0u {
            cam = demosaic_bayer(sx, sy);
        } else {
            cam = demosaic_xtrans(sx, sy);
        }
        let clipped = any_clipped_3x3(sx, sy);
        cam = handle_highlights(cam, clipped, p.tile_origin.x + u32(sx), p.tile_origin.y + u32(sy));
        let r = dot(p.mat_r.xyz, cam);
        let g = dot(p.mat_g.xyz, cam);
        let b = dot(p.mat_b.xyz, cam);
        srgb = max(vec3<f32>(r, g, b), vec3<f32>(0.0)) * p.wb_gain.w;
    }
    let out_coord = vec2<i32>(i32(p.tile_origin.z + gid.x), i32(p.tile_origin.w + gid.y));
    textureStore(out_tex, out_coord, vec4<f32>(srgb, 1.0));
}
