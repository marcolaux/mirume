// 2-pass RAW compute pipeline:
//   Pass 1 (`cs_normalize_wb`): unpack u16 CFA -> subtract black -> normalise
//     to [0, 1+] -> record saturation clip -> apply pre-matrix white balance.
//   Pass 2 (`cs_demosaic_color`): Monochrome (exact 1:1, zero smoothing),
//     Bayer (clean-room edge-directed RCD/colour-difference), or X-Trans (6×6)
//     -> neutral highlight reconstruction -> camera-to-linear-sRGB 3×3 matrix
//     -> exposure gain -> unclipped scene-linear Rgba16Float output.

struct Params {
    // [raw_w, raw_h, out_w, out_h]
    dims: vec4<u32>,
    // [active_x, active_y, cfa_mode (0=Bayer,1=XTrans,2=Mono), highlight_mode (0=Clip,1=NeutralReconstruct)]
    mode: vec4<u32>,
    // Bayer 2×2 channels [tl, tr, bl, br] (0=R, 1=G, 2=B)
    bayer: vec4<u32>,
    // Per-2×2-phase black level
    black: vec4<f32>,
    // Per-2×2-phase white level
    white: vec4<f32>,
    // [wb_r, wb_g, wb_b, exposure_gain]
    wb_gain: vec4<f32>,
    // Camera -> linear sRGB D65 3×3 (row-major, padded to vec4 per row)
    mat_r: vec4<f32>,
    mat_g: vec4<f32>,
    mat_b: vec4<f32>,
    // 6×6 X-Trans pattern packed as 9 vec4<u32> (36 entries)
    xtrans: array<vec4<u32>, 9>,
};

@group(0) @binding(0) var<uniform> p: Params;
// Pass 1 input: raw u16 sensor mosaic (R16Uint, zero CPU repacking).
@group(0) @binding(1) var raw_tex: texture_2d<u32>;
// Pass 1 output: signed WB-normalised value (negative sign bit encodes sensor clip).
@group(0) @binding(2) var norm_out: texture_storage_2d<r32float, write>;
// Pass 2 input: same R32Float texture sampled via 2D texture cache.
@group(0) @binding(3) var norm_in: texture_2d<f32>;
// Pass 2 output: unclipped scene-linear sRGB texture (Rgba16Float).
@group(0) @binding(4) var out_tex: texture_storage_2d<rgba16float, write>;

fn cfa_channel(x: u32, y: u32) -> u32 {
    if p.mode.z == 2u {
        return 1u;
    }
    if p.mode.z == 0u {
        let q = ((y & 1u) << 1u) | (x & 1u);
        return p.bayer[q];
    }
    let idx = (y % 6u) * 6u + (x % 6u);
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
    let q = ((gid.y & 1u) << 1u) | (gid.x & 1u);
    let blk = p.black[q];
    let wht = p.white[q];
    let span = max(wht - blk, 1.0);
    let norm = max((raw - blk) / span, 0.0);
    let clipped = raw >= wht - 2.0;
    let ch = cfa_channel(gid.x, gid.y);
    let wb = select(wb_for(ch), 1.0, p.mode.z == 2u);
    let val = norm * wb;
    let enc = select(val, -max(val, 1e-4), clipped);
    textureStore(norm_out, coord, vec4<f32>(enc, 0.0, 0.0, 0.0));
}

fn sample_cfa(x: i32, y: i32) -> vec2<f32> {
    let cx = clamp(x, 0, i32(p.dims.x) - 1);
    let cy = clamp(y, 0, i32(p.dims.y) - 1);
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
    let ch = cfa_channel(u32(sx), u32(sy));
    if ch == 1u {
        // Green site: horizontal neighbours share one chroma channel, vertical the other.
        let g = sval(sx, sy);
        let ch_h = cfa_channel(u32(sx + 1), u32(sy));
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

// 5×5 neighbourhood interpolation for 6×6 X-Trans sensors.
fn demosaic_xtrans(sx: i32, sy: i32) -> vec3<f32> {
    var sum = vec3<f32>(0.0);
    var wsum = vec3<f32>(0.0);
    for (var dy: i32 = -2; dy <= 2; dy = dy + 1) {
        for (var dx: i32 = -2; dx <= 2; dx = dx + 1) {
            let nx = clamp(sx + dx, 0, i32(p.dims.x) - 1);
            let ny = clamp(sy + dy, 0, i32(p.dims.y) - 1);
            let ch = cfa_channel(u32(nx), u32(ny));
            let d2 = f32(dx * dx + dy * dy);
            let w = 1.0 / (1.0 + d2 * 1.5);
            let v = sval(nx, ny);
            if ch == 0u {
                sum.x += v * w;
                wsum.x += w;
            } else if ch == 1u {
                sum.y += v * w;
                wsum.y += w;
            } else {
                sum.z += v * w;
                wsum.z += w;
            }
        }
    }
    var rgb = vec3<f32>(
        sum.x / max(wsum.x, 1e-6),
        sum.y / max(wsum.y, 1e-6),
        sum.z / max(wsum.z, 1e-6),
    );
    let ch = cfa_channel(u32(sx), u32(sy));
    let own = sval(sx, sy);
    if ch == 0u {
        rgb.x = own;
    } else if ch == 1u {
        rgb.y = own;
    } else {
        rgb.z = own;
    }
    return rgb;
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

// Neutral highlight handling: ensures saturated highlights never take on a
// magenta/pink tint from asymmetric WB multipliers.
fn handle_highlights(rgb: vec3<f32>, clipped: bool) -> vec3<f32> {
    let ceil = min(p.wb_gain.x, min(p.wb_gain.y, p.wb_gain.z));
    if p.mode.w == 0u {
        return min(rgb, vec3<f32>(ceil));
    }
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
    } else {
        var cam: vec3<f32>;
        if p.mode.z == 0u {
            cam = demosaic_bayer(sx, sy);
        } else {
            cam = demosaic_xtrans(sx, sy);
        }
        let clipped = any_clipped_3x3(sx, sy);
        cam = handle_highlights(cam, clipped);
        let r = dot(p.mat_r.xyz, cam);
        let g = dot(p.mat_g.xyz, cam);
        let b = dot(p.mat_b.xyz, cam);
        srgb = max(vec3<f32>(r, g, b), vec3<f32>(0.0)) * p.wb_gain.w;
    }
    textureStore(out_tex, vec2<i32>(i32(gid.x), i32(gid.y)), vec4<f32>(srgb, 1.0));
}
