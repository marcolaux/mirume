// Stage 3 Pointwise & Finish compute shaders (`stage3_color` and `finish_pass`).
// Exact GPU mirror of `pointwise.rs` (`eval_stage3_pixel` and `eval_finish_pixel`).

struct GpuLutSlot {
    // [data_offset_texels, dimension, domain_id, intensity]
    slot_cfg: vec4<f32>,
    // [domain_min.r, domain_min.g, domain_min.b, 0]
    dmin: vec4<f32>,
    // [domain_max.r, domain_max.g, domain_max.b, 0]
    dmax: vec4<f32>,
    // Row 0..2 of rec709 -> domain_gamut
    mat0: vec4<f32>,
    mat1: vec4<f32>,
    mat2: vec4<f32>,
};

struct PointwiseUniforms {
    // [width, height, base_mode (0=off, 1=AutoSDR, 2=AutoHDR), tone_lut_active (0/1)]
    dims: vec4<f32>,
    // [tone_lut_luma_active, editor_active, balance_active, skin_active]
    flags0: vec4<f32>,
    // [bw_active, protection_active, lut_count (0..5), toning_active]
    flags1: vec4<f32>,
    // ColorBalance zones: (da, db, sat, light)
    cb_master: vec4<f32>,
    cb_shadows: vec4<f32>,
    cb_midtones: vec4<f32>,
    cb_highlights: vec4<f32>,
    // SkinTone: [center_hue_rad, unif_hue, unif_sat, unif_light]
    skin0: vec4<f32>,
    // SkinTone: [target_chroma, target_lightness, 0, 0]
    skin1: vec4<f32>,
    // B&W split toning: [hi_da, hi_db, sh_da, sh_db]
    bw_split: vec4<f32>,
    // B&W legacy single-hue fallback: [tint_r, tint_g, tint_b, legacy_strength]
    bw_legacy: vec4<f32>,
    // TonalityProtection: [knee_low, knee_high, scene_high_disp, scene_low_disp]
    protection: vec4<f32>,
    // Monochrome darkroom toning: [silver_da, silver_db, paper_da, paper_db]
    toning0: vec4<f32>,
    // Monochrome darkroom toning: [pivot, half_width, 0, 0]
    toning1: vec4<f32>,
    // 5-slot 3D LUT stack descriptors (4 user .cube slots + 1 LookMatch slot)
    lut_slots: array<GpuLutSlot, 5>,

    // Finish section:
    // [out_w, out_h, render_scale, grain_seed]
    fin_frame: vec4<f32>,
    // [vig_ev, midpoint (0..1), roundness (0..1), feather (0..1)]
    fin_vig: vec4<f32>,
    // [center_x (-1..1), center_y (-1..1), grain_amount (0..1), grain_kind (0..3)]
    fin_cg: vec4<f32>,
    // [grain_cell_px, grain_hardness (-1..1), film_cell_px, 0]
    fin_grain: vec4<f32>,
    // BurnEdges [left, right, top, bottom]
    burn_strength: vec4<f32>,
    burn_low: vec4<f32>,
    burn_high: vec4<f32>,
};

@group(0) @binding(0) var<uniform> pu: PointwiseUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var dst_tex: texture_storage_2d<rgba32float, write>;
@group(0) @binding(3) var<storage, read> tone_lut: array<vec4<f32>, 1024>;
@group(0) @binding(4) var<storage, read> color_lut: array<vec4<f32>, 722>;
@group(0) @binding(5) var<storage, read> lut_data: array<vec4<f32>>;
@group(0) @binding(6) var<storage, read> base_lut: array<f32, 1025>;

const PW_LUMA: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);

fn pw_sstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let d = edge1 - edge0;
    if (abs(d) < 1e-7) {
        return select(0.0, 1.0, x >= edge1);
    }
    let t = clamp((x - edge0) / d, 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

fn pw_sstep4(edge0: vec4<f32>, edge1: vec4<f32>, x: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(
        pw_sstep(edge0.x, edge1.x, x.x),
        pw_sstep(edge0.y, edge1.y, x.y),
        pw_sstep(edge0.z, edge1.z, x.z),
        pw_sstep(edge0.w, edge1.w, x.w),
    );
}

fn encode_display_scalar(v: f32) -> f32 {
    let a = abs(v);
    let s = select(-1.0, 1.0, v >= 0.0);
    if (a <= 0.0031308) {
        return s * a * 12.92;
    }
    return s * (1.055 * pow(a, 1.0 / 2.4) - 0.055);
}

fn decode_display_scalar(v: f32) -> f32 {
    let a = abs(v);
    let s = select(-1.0, 1.0, v >= 0.0);
    if (a <= 0.04045) {
        return s * (a / 12.92);
    }
    return s * pow((a + 0.055) / 1.055, 2.4);
}

fn encode_display3(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(encode_display_scalar(c.r), encode_display_scalar(c.g), encode_display_scalar(c.b));
}

fn decode_display3(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(decode_display_scalar(c.r), decode_display_scalar(c.g), decode_display_scalar(c.b));
}

fn signed_cbrt(v: f32) -> f32 {
    let a = abs(v);
    if (a < 1e-12) {
        return 0.0;
    }
    return select(-1.0, 1.0, v >= 0.0) * pow(a, 1.0 / 3.0);
}

fn to_oklab(c: vec3<f32>) -> vec3<f32> {
    let l = signed_cbrt(0.4122214708 * c.r + 0.5363325363 * c.g + 0.0514459929 * c.b);
    let m = signed_cbrt(0.2119034982 * c.r + 0.6806995451 * c.g + 0.1073969566 * c.b);
    let s = signed_cbrt(0.0883024619 * c.r + 0.2817188376 * c.g + 0.6299787005 * c.b);
    return vec3<f32>(
        0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
        1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
        0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
    );
}

fn ok_hue(lab: vec3<f32>) -> f32 {
    if (length(lab.yz) > 1e-6) {
        return atan2(lab.z, lab.y);
    }
    return 0.0;
}

fn from_oklab(lab: vec3<f32>) -> vec3<f32> {
    let l = lab.x + 0.3963377774 * lab.y + 0.2158037573 * lab.z;
    let m = lab.x - 0.1055613458 * lab.y - 0.0638541728 * lab.z;
    let s = lab.x - 0.0894841775 * lab.y - 1.2914855480 * lab.z;
    let l3 = l * l * l;
    let m3 = m * m * m;
    let s3 = s * s * s;
    return vec3<f32>(
        4.0767416621 * l3 - 3.3077115913 * m3 + 0.2309699292 * s3,
        -1.2684380046 * l3 + 2.6097574011 * m3 - 0.3413193965 * s3,
        -0.0041960863 * l3 - 0.7034186147 * m3 + 1.7076147010 * s3,
    );
}

// The base curve of `base_curve.rs`, operation for operation.
const BASE_LUT_LAST: f32 = 1024.0;
const BASE_KNEE: f32 = 0.75;
const HDR_PIVOT: f32 = 0.25;
const HDR_CEILING: f32 = 4.0;
const HDR_SHOULDER_Q: f32 = 1.8;

fn base_lut_sample(x: f32) -> f32 {
    let t = clamp(x, 0.0, 1.0) * BASE_LUT_LAST;
    let i0 = min(u32(floor(t)), 1023u);
    let frac = t - f32(i0);
    return base_lut[i0] + (base_lut[i0 + 1u] - base_lut[i0]) * frac;
}

fn base_curve(x: f32, mode: f32) -> f32 {
    // `!(x > 0)` also catches NaN.
    if (!(x > 0.0)) {
        return 0.0;
    }
    if (mode > 1.5) {
        if (x <= HDR_PIVOT) {
            return base_lut_sample(x);
        }
        let y0 = base_lut[256];
        let s0 = max((base_lut[257] - base_lut[255]) * 512.0, 1e-3);
        let span = HDR_CEILING - y0;
        let u = s0 * (x - HDR_PIVOT) / span;
        let q = HDR_SHOULDER_Q;
        var roll: f32;
        if (u <= 1.0) {
            roll = u / pow(1.0 + pow(u, q), 1.0 / q);
        } else {
            roll = 1.0 / pow(1.0 + pow(1.0 / u, q), 1.0 / q);
        }
        return y0 + span * roll;
    }
    if (x <= BASE_KNEE) {
        return base_lut_sample(x);
    }
    let u = (x - BASE_KNEE) / (1.0 - BASE_KNEE);
    return base_lut_sample(BASE_KNEE + (1.0 - BASE_KNEE) * (1.0 - 1.0 / (1.0 + u)));
}

fn apply_base_curve(rgb: vec3<f32>, mode: f32) -> vec3<f32> {
    if (mode < 0.5) {
        return rgb;
    }
    let c = max(rgb, vec3<f32>(0.0));
    let hi = max(c.r, max(c.g, c.b));
    let lo = min(c.r, min(c.g, c.b));
    let fh = base_curve(hi, mode);
    let range = hi - lo;
    if (range <= hi * 1e-6) {
        return vec3<f32>(fh);
    }
    let fl = base_curve(lo, mode);
    let k = (fh - fl) / range;
    return vec3<f32>(fl) + (c - vec3<f32>(lo)) * k;
}

fn sample_tone_lut_1024(x: f32, ch: u32) -> f32 {
    let clamped = clamp(x, 0.0, 1.0);
    let t = clamped * 1023.0;
    let i0 = min(u32(floor(t)), 1023u);
    let i1 = min(i0 + 1u, 1023u);
    let frac = t - floor(t);
    let v = mix(tone_lut[i0], tone_lut[i1], frac);
    var y = v.r;
    if (ch == 1u) { y = v.g; }
    else if (ch == 2u) { y = v.b; }
    else if (ch == 3u) { y = v.a; }
    return y + (x - clamped);
}

fn sample_color_lut_row(hue_deg: f32, row: u32) -> vec4<f32> {
    let h = clamp(hue_deg, 0.0, 360.0);
    let i0 = min(u32(floor(h)), 360u);
    let i1 = min(i0 + 1u, 360u);
    let frac = h - floor(h);
    let base = row * 361u;
    return mix(color_lut[base + i0], color_lut[base + i1], frac);
}

fn encode_domain_curve(l: f32, domain_id: u32) -> f32 {
    switch domain_id {
        case 0u: {
            let x = max(l, 0.0);
            if (x <= 0.0031308) { return x * 12.92; }
            return 1.055 * pow(x, 1.0 / 2.4) - 0.055;
        }
        case 1u: { // AppleLog
            if (l >= 0.01) { return 0.08550479 * log2(l + 0.00964052) + 0.69336945; }
            if (l >= -0.05641088) {
                let d = l + 0.05641088;
                return 47.287112 * d * d;
            }
            return 0.0;
        }
        case 2u: { // SonySLog3
            if (l >= 0.01125) {
                return (420.0 + (log((l + 0.01) / 0.19) / 2.30258509) * 261.5) / 1023.0;
            }
            return (l * (171.21029 - 95.0) / 0.01125 + 95.0) / 1023.0;
        }
        case 3u: { // SonySLog2
            let x = (l * (155.0 / 219.0)) / 0.9;
            var full = x * 5.0 + 0.030001223;
            if (x >= 0.0) {
                full = 0.432699 * (log(x + 0.037584) / 2.30258509) + 0.646596;
            }
            return (64.0 + full * 876.0) / 1023.0;
        }
        case 4u: { // PanasonicVLog
            if (l < 0.01) { return 5.6 * l + 0.125; }
            return 0.241514 * (log(l + 0.00873) / 2.30258509) + 0.598206;
        }
        case 5u: { // CanonCLog3
            let x = l / 0.9;
            var full = 2.3069815 * x + 0.07305936;
            if (x < -0.014) {
                full = -0.42889912 * (log(-x * 14.98325 + 1.0) / 2.30258509) + 0.07623209;
            } else if (x > 0.014) {
                full = 0.42889912 * (log(x * 14.98325 + 1.0) / 2.30258509) + 0.06988663;
            }
            return (64.0 + full * 876.0) / 1023.0;
        }
        case 6u: { // NikonNLog
            if (l < 0.328) {
                return (650.0 / 1023.0) * signed_cbrt(l + 0.0075);
            }
            return (150.0 / 1023.0) * log(l) + (619.0 / 1023.0);
        }
        case 7u: { // FujiFLog2
            if (l < 0.000889) { return 8.799461 * l + 0.092864; }
            return 0.245281 * (log(5.555556 * l + 0.064829) / 2.30258509) + 0.384316;
        }
        default: { // DjiDLogM (8)
            if (l <= 0.0078) { return 6.025 * l + 0.0929; }
            return (log(l * 0.9892 + 0.0108) / 2.30258509) * 0.256663 + 0.584555;
        }
    }
}

fn bt709_to_lin(v: f32) -> f32 {
    let x = max(v, 0.0);
    if (x < 0.081) { return x / 4.5; }
    return pow((x + 0.099) / 1.099, 1.0 / 0.45);
}

fn lut_at(base: u32, dim: u32, i: u32, j: u32, k: u32) -> vec3<f32> {
    return lut_data[base + (k * dim + j) * dim + i].rgb;
}

fn sample_lut_tetrahedral(slot: GpuLutSlot, rgb_in: vec3<f32>) -> vec3<f32> {
    let base = u32(slot.slot_cfg.x + 0.5);
    let dim = u32(slot.slot_cfg.y + 0.5);
    let max_idx = f32(dim - 1u);
    let span = slot.dmax.rgb - slot.dmin.rgb;
    let nr = select(0.0, clamp((rgb_in.r - slot.dmin.r) / span.r, 0.0, 1.0), span.r > 1e-7) * max_idx;
    let ng = select(0.0, clamp((rgb_in.g - slot.dmin.g) / span.g, 0.0, 1.0), span.g > 1e-7) * max_idx;
    let nb = select(0.0, clamp((rgb_in.b - slot.dmin.b) / span.b, 0.0, 1.0), span.b > 1e-7) * max_idx;

    let i0 = min(u32(floor(nr)), dim - 2u);
    let j0 = min(u32(floor(ng)), dim - 2u);
    let k0 = min(u32(floor(nb)), dim - 2u);
    let fx = nr - f32(i0);
    let fy = ng - f32(j0);
    let fz = nb - f32(k0);

    let c000 = lut_at(base, dim, i0, j0, k0);
    let c111 = lut_at(base, dim, i0 + 1u, j0 + 1u, k0 + 1u);

    if (fx >= fy) {
        if (fy >= fz) {
            let c100 = lut_at(base, dim, i0 + 1u, j0, k0);
            let c110 = lut_at(base, dim, i0 + 1u, j0 + 1u, k0);
            return c000 + fx * (c100 - c000) + fy * (c110 - c100) + fz * (c111 - c110);
        } else if (fx >= fz) {
            let c100 = lut_at(base, dim, i0 + 1u, j0, k0);
            let c101 = lut_at(base, dim, i0 + 1u, j0, k0 + 1u);
            return c000 + fx * (c100 - c000) + fz * (c101 - c100) + fy * (c111 - c101);
        } else {
            let c001 = lut_at(base, dim, i0, j0, k0 + 1u);
            let c101 = lut_at(base, dim, i0 + 1u, j0, k0 + 1u);
            return c000 + fz * (c001 - c000) + fx * (c101 - c001) + fy * (c111 - c101);
        }
    } else if (fz > fy) {
        let c001 = lut_at(base, dim, i0, j0, k0 + 1u);
        let c011 = lut_at(base, dim, i0, j0 + 1u, k0 + 1u);
        return c000 + fz * (c001 - c000) + fy * (c011 - c001) + fx * (c111 - c011);
    } else if (fz > fx) {
        let c010 = lut_at(base, dim, i0, j0 + 1u, k0);
        let c011 = lut_at(base, dim, i0, j0 + 1u, k0 + 1u);
        return c000 + fy * (c010 - c000) + fz * (c011 - c010) + fx * (c111 - c011);
    } else {
        let c010 = lut_at(base, dim, i0, j0 + 1u, k0);
        let c110 = lut_at(base, dim, i0 + 1u, j0 + 1u, k0);
        return c000 + fy * (c010 - c000) + fx * (c110 - c010) + fz * (c111 - c110);
    }
}

fn apply_lut_slot(linear: vec3<f32>, slot: GpuLutSlot) -> vec3<f32> {
    let t = clamp(slot.slot_cfg.w, 0.0, 1.0);
    if (t <= 1e-6) {
        return linear;
    }
    let dom = u32(slot.slot_cfg.z + 0.5);
    let in_gamut = vec3<f32>(
        dot(slot.mat0.xyz, linear),
        dot(slot.mat1.xyz, linear),
        dot(slot.mat2.xyz, linear),
    );
    let encoded = vec3<f32>(
        encode_domain_curve(in_gamut.r, dom),
        encode_domain_curve(in_gamut.g, dom),
        encode_domain_curve(in_gamut.b, dom),
    );
    let sampled = sample_lut_tetrahedral(slot, encoded);
    var graded: vec3<f32>;
    if (dom == 0u) {
        graded = vec3<f32>(
            decode_display_scalar(max(sampled.r, 0.0)),
            decode_display_scalar(max(sampled.g, 0.0)),
            decode_display_scalar(max(sampled.b, 0.0)),
        );
    } else {
        graded = vec3<f32>(bt709_to_lin(sampled.r), bt709_to_lin(sampled.g), bt709_to_lin(sampled.b));
    }
    return mix(linear, graded, t);
}

@compute @workgroup_size(16, 16)
fn stage3_color(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = u32(pu.dims.x + 0.5);
    let h = u32(pu.dims.y + 0.5);
    if (id.x >= w || id.y >= h) {
        return;
    }
    let px = textureLoad(src_tex, vec2<i32>(id.xy), 0);
    var c = px.rgb;

    // 1. BaseCharacteristics base curve (Auto SDR / Auto HDR vs Linear).
    c = apply_base_curve(c, pu.dims.z);

    // 2. 1024-sample ToneLUT (RGB channels + Luma, with optional slope-1 beyond ends).
    if (pu.dims.w > 0.5 || pu.flags0.x > 0.5) {
        var d = encode_display3(c);
        if (pu.dims.w > 0.5) {
            d = vec3<f32>(
                sample_tone_lut_1024(d.r, 0u),
                sample_tone_lut_1024(d.g, 1u),
                sample_tone_lut_1024(d.b, 2u),
            );
        }
        if (pu.flags0.x > 0.5) {
            let y = dot(d, PW_LUMA);
            if (y > 1e-5) {
                d = d * (sample_tone_lut_1024(y, 3u) / y);
            }
        }
        c = decode_display3(d);
    }

    // 3. OKLab ColorEditor + SkinTone uniformity + 4-Zone ColorBalance + B&W 6-hue mixer + split toning.
    let editor_on = pu.flags0.y > 0.5;
    let balance_on = pu.flags0.z > 0.5;
    let skin_on = pu.flags0.w > 0.5;
    let bw_on = pu.flags1.x > 0.5;
    if (editor_on || balance_on || skin_on || bw_on) {
        let lab = to_oklab(c);
        var L = lab.x;
        var C = length(lab.yz);
        var h_rad = ok_hue(lab);
        let hue_deg = ((h_rad * 57.29577951) % 360.0 + 360.0) % 360.0;
        let chroma_w = pw_sstep(0.008, 0.05, C);

        if (editor_on || skin_on) {
            let edit = sample_color_lut_row(hue_deg, 0u);
            h_rad = h_rad + edit.x * 1.0471976 * chroma_w;
            C = C * max(1.0 + edit.y * chroma_w, 0.0);
            L = L * (1.0 + 0.35 * edit.z * chroma_w);
            if (skin_on) {
                let sw = sample_color_lut_row(hue_deg, 1u).g * chroma_w;
                let dh = atan2(sin(pu.skin0.x - h_rad), cos(pu.skin0.x - h_rad));
                h_rad = h_rad + dh * sw * pu.skin0.y;
                C = mix(C, pu.skin1.x, sw * pu.skin0.z);
                L = mix(L, pu.skin1.y, sw * pu.skin0.w * 0.5);
            }
        }
        var ab = C * vec2<f32>(cos(h_rad), sin(h_rad));

        if (balance_on) {
            let l = clamp(L, 0.0, 1.0);
            let ws = (1.0 - l) * (1.0 - l);
            let wh = l * l;
            let wm = 2.0 * l * (1.0 - l);
            let total = pu.cb_master + pu.cb_shadows * ws + pu.cb_midtones * wm + pu.cb_highlights * wh;
            let sat = (1.0 + pu.cb_master.z)
                * (1.0 + pu.cb_shadows.z * ws)
                * (1.0 + pu.cb_midtones.z * wm)
                * (1.0 + pu.cb_highlights.z * wh);
            ab = ab * max(sat, 0.0) + total.xy;
            L = L * exp2(0.6 * (pu.cb_master.w + pu.cb_shadows.w * ws + pu.cb_midtones.w * wm + pu.cb_highlights.w * wh));
        }

        if (bw_on) {
            let sensitivity = sample_color_lut_row(hue_deg, 1u).r;
            L = L * exp2(sensitivity * min(C / 0.12, 1.0));
            let l = clamp(L, 0.0, 1.0);
            ab = pu.bw_split.xy * pw_sstep(0.45, 1.0, l) + pu.bw_split.zw * (1.0 - pw_sstep(0.0, 0.55, l));
        }
        c = from_oklab(vec3<f32>(L, ab));

        if (bw_on && pu.bw_legacy.w > 1e-5) {
            let y_bw = max(dot(c, PW_LUMA), 0.0);
            let mono = vec3<f32>(y_bw);
            c = mix(mono, mono * pu.bw_legacy.rgb, pu.bw_legacy.w);
        }
    }

    // 4. TonalityProtection (toe & shoulder rolloff).
    if (pu.flags1.y > 0.5) {
        let l = dot(c, PW_LUMA);
        let y = encode_display_scalar(l);
        let knee_lo = pu.protection.x;
        let knee_hi = pu.protection.y;
        let top = max(pu.protection.z, 1.0);
        let bottom = min(pu.protection.w, 0.0);
        var ny = y;
        if (knee_hi < 1.0 && y > knee_hi && top > 1.0) {
            let a = (top - knee_hi) / (1.0 - knee_hi);
            let t = clamp((y - knee_hi) / (top - knee_hi), 0.0, 1.0);
            ny = knee_hi + (1.0 - knee_hi) * (1.0 - pow(1.0 - t, a));
        } else if (knee_lo > 0.0 && y < knee_lo && bottom < 0.0) {
            let a = (knee_lo - bottom) / knee_lo;
            let t = clamp((knee_lo - y) / (knee_lo - bottom), 0.0, 1.0);
            ny = knee_lo * pow(1.0 - t, a);
        }
        if (ny != y) {
            let nl = decode_display_scalar(ny);
            c = select(vec3<f32>(nl), c * (nl / l), l > 1e-5);
        }
    }

    // 5. 5-Slot Tetrahedral 3D LUT Stack.
    let lut_count = min(u32(pu.flags1.z + 0.5), 5u);
    for (var s = 0u; s < lut_count; s = s + 1u) {
        c = apply_lut_slot(c, pu.lut_slots[s]);
    }

    // 6. Monochrome Darkroom Toning (silver / paper / balance).
    if (pu.flags1.w > 0.5) {
        let lab = to_oklab(c);
        let l = clamp(lab.x, 0.0, 1.0);
        let paper = pw_sstep(pu.toning1.x - pu.toning1.y, pu.toning1.x + pu.toning1.y, l);
        let silver = (1.0 - paper) * pw_sstep(0.0, 0.3, l);
        let ab = pu.toning0.xy * silver + pu.toning0.zw * paper * l;
        var o = from_oklab(vec3<f32>(lab.x, ab));
        let top = max(o.r, max(o.g, o.b));
        let was = max(c.r, max(c.g, c.b));
        if (top > 1.0 && was <= 1.0) {
            o = o / top;
        }
        c = o;
    }

    textureStore(dst_tex, vec2<i32>(id.xy), vec4<f32>(c, px.a));
}

// ---- Finish Pass (VignetteFull, BurnEdges, 4-Style FilmGrain) --------------------

fn pw_hash_u32(ix: i32, iy: i32, seed: u32) -> f32 {
    let ux = bitcast<u32>(ix);
    let uy = bitcast<u32>(iy);
    var h = (ux * 374761393u) ^ (uy * 668265263u) ^ (seed * 2246822519u);
    h = (h ^ (h >> 13u)) * 1274126177u;
    h = h ^ (h >> 16u);
    return f32(h & 0x00ffffffu) / 16777215.0;
}

fn pw_value_noise(p: vec2<f32>, seed: u32) -> f32 {
    let i = vec2<i32>(floor(p));
    let f = p - floor(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = pw_hash_u32(i.x, i.y, seed);
    let b = pw_hash_u32(i.x + 1, i.y, seed);
    let c = pw_hash_u32(i.x, i.y + 1, seed);
    let d = pw_hash_u32(i.x + 1, i.y + 1, seed);
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y) * 2.0 - 1.0;
}

@compute @workgroup_size(16, 16)
fn finish_pass(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = u32(pu.fin_frame.x + 0.5);
    let h = u32(pu.fin_frame.y + 0.5);
    if (id.x >= w || id.y >= h) {
        return;
    }
    let px = textureLoad(src_tex, vec2<i32>(id.xy), 0);
    if (px.a <= 0.0001) {
        textureStore(dst_tex, vec2<i32>(id.xy), vec4<f32>(0.0));
        return;
    }
    var c = px.rgb;
    let frame = pu.fin_frame.xy;
    let pos = vec2<f32>(f32(id.x) + 0.5, f32(id.y) + 0.5);

    // 1. Full Vignette (roundness, center_x, center_y, midpoint, feather).
    if (abs(pu.fin_vig.x) > 1e-6) {
        let middle = frame * 0.5;
        let half_diag = length(middle);
        let radii = mix(middle * 1.41421356, vec2<f32>(half_diag), pu.fin_vig.z);
        let centre = middle * (vec2<f32>(1.0) + pu.fin_cg.xy);
        let r = length((pos - centre) / max(radii, vec2<f32>(1.0)));
        let width = 0.15 + 0.85 * pu.fin_vig.w;
        let t = clamp(0.5 + (r - pu.fin_vig.y) / width, 0.0, 1.0);
        let v = t * t * (3.0 - 2.0 * t);
        c = c * exp2(pu.fin_vig.x * v);
    }

    // 2. BurnEdges (left, right, top, bottom in display space).
    let burn = pu.burn_strength;
    if (burn.x + burn.y + burn.z + burn.w > 0.0) {
        let u_uv = pos / max(frame, vec2<f32>(1.0));
        // Top-left origin: left = u.x, right = 1 - u.x, top = u.y, bottom = 1 - u.y.
        let dists = vec4<f32>(u_uv.x, 1.0 - u_uv.x, u_uv.y, 1.0 - u_uv.y);
        let open = pw_sstep4(pu.burn_low, max(pu.burn_high, pu.burn_low + vec4<f32>(1e-4)), dists);
        let g = vec4<f32>(1.0) - burn * (vec4<f32>(1.0) - open);
        let all = g.x * g.y * g.z * g.w;
        if (all < 0.9999) {
            c = decode_display3(encode_display3(max(c, vec3<f32>(0.0))) * all);
        }
    }

    // 3. 4-Style Procedural Film Grain (0=Fine, 1=Soft, 2=Harsh, 3=Film).
    let g_amt = pu.fin_cg.z;
    let g_kind = pu.fin_cg.w;
    if (g_amt > 1e-5) {
        let seed = u32(pu.fin_frame.w + 0.5);
        let scale = max(pu.fin_frame.z, 1e-3);
        if (g_kind > 2.5) {
            // Film (3-octave hardness-tilted spectrum)
            let cells = vec3<f32>(0.5, 1.0, 2.0) * max(pu.fin_grain.z, 0.05);
            let out_c = cells * scale;
            let keep = min(min(out_c, vec3<f32>(1.0)) / min(cells, vec3<f32>(1.0)), vec3<f32>(1.0));
            let hh = 0.5 + 0.5 * pu.fin_grain.y;
            let wt = vec3<f32>(mix(0.1, 0.55, hh), 0.6, mix(0.8, 0.35, hh));
            var n = wt.x * keep.x * pw_value_noise(pos / out_c.x, seed)
                + wt.y * keep.y * pw_value_noise(pos / out_c.y + vec2<f32>(31.7), seed ^ 0x1b87u)
                + wt.z * keep.z * pw_value_noise(pos / out_c.z + vec2<f32>(71.3), seed ^ 0x5a5au);
            n = n / (0.41 * length(wt));
            var d = encode_display3(c);
            let y = clamp(dot(d, PW_LUMA), 0.0, 1.0);
            let env = pow(max(4.0 * y * (1.0 - y), 0.0), 0.62);
            d = d + vec3<f32>(n * g_amt * 0.125 * env);
            c = decode_display3(d);
        } else {
            let cell = pu.fin_grain.x * scale;
            let damp = sqrt(min(cell, 1.0));
            let q = pos / max(cell, 1.0);
            let qi = vec2<i32>(floor(q));
            var n = 0.0;
            if (g_kind < 0.5) {
                // Fine
                n = (pw_hash_u32(qi.x, qi.y, seed) + pw_hash_u32(qi.x + 17, qi.y + 31, seed ^ 0x5a5au) - 1.0) * 1.2;
            } else if (g_kind < 1.5) {
                // Soft
                n = pw_value_noise(q * 0.7, seed) * 1.5;
            } else {
                // Harsh
                let u_val = pw_hash_u32(qi.x, qi.y, seed) * 2.0 - 1.0;
                n = select(-1.0, 1.0, u_val >= 0.0) * sqrt(abs(u_val)) * 1.1;
            }
            var d = encode_display3(c);
            let y = clamp(dot(d, PW_LUMA), 0.0, 1.0);
            let midtones = 4.0 * y * (1.0 - y);
            d = d + vec3<f32>(n * g_amt * 0.12 * damp * (0.25 + 0.75 * midtones));
            c = decode_display3(d);
        }
    }

    textureStore(dst_tex, vec2<i32>(id.xy), vec4<f32>(c, px.a));
}
