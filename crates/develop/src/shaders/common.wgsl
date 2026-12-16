// Shared pointwise develop shader (Design Rule 5: exact mirror of `cpu::develop_pixel`).
// Concatenated with `view.wgsl`, `export.wgsl`, and `histogram.wgsl`.

struct GpuLayer {
    mask_cfg: vec4<f32>,
    geom: vec4<f32>,
    adj0: vec4<f32>,
    adj1: vec4<f32>,
};

struct DevelopUniforms {
    wb: vec4<f32>,
    tone0: vec4<f32>,
    tone1: vec4<f32>,
    hdr: vec4<f32>,
    levels0: vec4<f32>,
    levels1: vec4<f32>,
    bw0: vec4<f32>,
    bw1: vec4<f32>,
    bw_tint: vec4<f32>,
    vignette: vec4<f32>,
    grain_layers: vec4<f32>,
    sizes: vec4<f32>,
    view: vec4<f32>,
    dest: vec4<f32>,
    layers: array<GpuLayer, 8>,
    tone_lut: array<vec4<f32>, 256>,
};

@group(0) @binding(0) var<uniform> u: DevelopUniforms;

const LUMA3: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);
const PIVOT: f32 = -2.473931; // log2(0.18)

// Safe smoothstep that handles both ascending (e0 < e1) and descending (e0 > e1) edges.
fn sstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let d = edge1 - edge0;
    if (abs(d) < 1e-7) {
        return select(0.0, 1.0, x >= edge1);
    }
    let t = clamp((x - edge0) / d, 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

fn linear_to_srgb_scalar(v: f32) -> f32 {
    let x = max(v, 0.0);
    if (x <= 0.0031308) {
        return x * 12.92;
    }
    return 1.055 * pow(x, 1.0 / 2.4) - 0.055;
}

fn srgb_to_linear_scalar(v: f32) -> f32 {
    let x = max(v, 0.0);
    if (x <= 0.04045) {
        return x / 12.92;
    }
    return pow((x + 0.055) / 1.055, 2.4);
}

// Bilinear lookup of both bases' (a, b) via textureLoad (needs no
// FLOAT32_FILTERABLE, exact CPU parity). xy: clarity base, zw: tone base.
fn coefficients(ab: texture_2d<f32>, src_px: vec2<f32>) -> vec4<f32> {
    let f = src_px * u.sizes.zw / u.sizes.xy - vec2<f32>(0.5);
    let i = vec2<i32>(floor(f));
    let t = f - floor(f);
    let hi = vec2<i32>(u.sizes.zw) - vec2<i32>(1);
    let c00 = textureLoad(ab, clamp(i, vec2<i32>(0), hi), 0);
    let c10 = textureLoad(ab, clamp(i + vec2<i32>(1, 0), vec2<i32>(0), hi), 0);
    let c01 = textureLoad(ab, clamp(i + vec2<i32>(0, 1), vec2<i32>(0), hi), 0);
    let c11 = textureLoad(ab, clamp(i + vec2<i32>(1, 1), vec2<i32>(0), hi), 0);
    return mix(mix(c00, c10, t.x), mix(c01, c11, t.x), t.y);
}

// Bilinear scalar lookup for the proxy Fast Local Laplacian delta field.
fn sample_llap(llap: texture_2d<f32>, src_px: vec2<f32>) -> f32 {
    let f = src_px * u.sizes.zw / u.sizes.xy - vec2<f32>(0.5);
    let i = vec2<i32>(floor(f));
    let t = f - floor(f);
    let hi = vec2<i32>(u.sizes.zw) - vec2<i32>(1);
    let c00 = textureLoad(llap, clamp(i, vec2<i32>(0), hi), 0).x;
    let c10 = textureLoad(llap, clamp(i + vec2<i32>(1, 0), vec2<i32>(0), hi), 0).x;
    let c01 = textureLoad(llap, clamp(i + vec2<i32>(0, 1), vec2<i32>(0), hi), 0).x;
    let c11 = textureLoad(llap, clamp(i + vec2<i32>(1, 1), vec2<i32>(0), hi), 0).x;
    return mix(mix(c00, c10, t.x), mix(c01, c11, t.x), t.y);
}

fn sample_tone_lut(x: f32) -> vec4<f32> {
    let t = clamp(x, 0.0, 1.0) * 255.0;
    let i0 = min(u32(floor(t)), 255u);
    let i1 = min(i0 + 1u, 255u);
    let frac = t - floor(t);
    return mix(u.tone_lut[i0], u.tone_lut[i1], frac);
}

fn eval_mask(layer: GpuLayer, uv: vec2<f32>, y_linear: f32) -> f32 {
    let kind = layer.mask_cfg.x;
    let opacity = layer.mask_cfg.y;
    let invert = layer.mask_cfg.z;
    let feather = layer.mask_cfg.w;
    if (kind < 0.5 || opacity <= 0.0) {
        return 0.0;
    }
    var m = 0.0;
    if (kind < 1.5) {
        let d = layer.geom.zw - layer.geom.xy;
        let len2 = max(dot(d, d), 1e-6);
        let proj = dot(uv - layer.geom.xy, d) / len2;
        m = 1.0 - sstep(0.0, 1.0, proj);
    } else if (kind < 2.5) {
        let r = max(layer.geom.zw, vec2<f32>(1e-4));
        let n = (uv - layer.geom.xy) / r;
        let dist = length(n);
        let inner = clamp(1.0 - feather, 0.0, 0.99);
        m = 1.0 - sstep(inner, 1.0, dist);
    } else {
        let y_disp = linear_to_srgb_scalar(clamp(y_linear, 0.0, 1.0));
        let lo = layer.geom.x;
        let hi = max(layer.geom.y, lo + 1e-4);
        let fe = max(feather, 1e-3);
        let up = sstep(lo - fe, lo, y_disp);
        let dn = 1.0 - sstep(hi, hi + fe, y_disp);
        m = up * dn;
    }
    if (invert > 0.5) {
        m = 1.0 - m;
    }
    return clamp(m * opacity, 0.0, 1.0);
}

fn grain_hash(ix: u32, iy: u32, seed: u32) -> f32 {
    var h = (ix * 374761393u) ^ (iy * 668265263u) ^ (seed * 2246822519u);
    h = (h ^ (h >> 13u)) * 1274126177u;
    h = h ^ (h >> 16u);
    return f32(h & 0x00ffffffu) / 16777215.0;
}

fn c_cbrt(v: f32) -> f32 {
    let a = abs(v);
    if (a < 1e-12) { return 0.0; }
    return select(-1.0, 1.0, v >= 0.0) * pow(a, 1.0 / 3.0);
}

fn c_to_oklab(c: vec3<f32>) -> vec3<f32> {
    let l = c_cbrt(0.4122214708 * c.r + 0.5363325363 * c.g + 0.0514459929 * c.b);
    let m = c_cbrt(0.2119034982 * c.r + 0.6806995451 * c.g + 0.1073969566 * c.b);
    let s = c_cbrt(0.0883024619 * c.r + 0.2817188376 * c.g + 0.6299787005 * c.b);
    return vec3<f32>(
        0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
        1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
        0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
    );
}

fn c_from_oklab(lab: vec3<f32>) -> vec3<f32> {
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

// Contrast in stops for a tone x stops from mid-grey: slope 1 + k at mid-grey,
// no change at white (2.474 stops up), at black (7 down) or beyond either.
fn contrast_delta(x: f32, k: f32) -> f32 {
    let edge = select(-7.0, 2.474, x >= 0.0);
    let t = min(x / edge, 1.0);
    let window = (1.0 - t * t) * (1.0 - t * t);
    return k * x * window;
}

// Scene-linear RGB in, scene-linear RGB out.
fn develop(rgb_in: vec3<f32>, ab: vec4<f32>, llap_delta: f32, src_px: vec2<f32>) -> vec3<f32> {
    let rgb = rgb_in * u.wb.rgb;
    let i = log2(max(dot(rgb, LUMA3), 1e-6));
    let base = ab.x * i + ab.y;
    let detail = i - base;
    let rel = base - PIVOT;

    // Highlights and shadows pick their zone from the tone base (ab.zw), which
    // is smooth across texture and follows only strong edges; whites and
    // blacks are global and read the pixel itself. Zones sit on the picture as
    // exposed and stop short of mid-grey. Mirrors `develop_pixel`.
    let ev = u.tone0.x + u.vignette.w;
    let lb = ab.z * i + ab.w - PIVOT + ev;
    let ll = i - PIVOT + ev;
    let w_sh = 1.0 - sstep(-4.25, -0.25, lb);
    let w_hl = sstep(0.25, 3.75, lb);
    let w_wh = sstep(-0.5, 2.5, ll);
    let w_bl = 1.0 - sstep(-6.0, -2.0, ll);
    let tone_delta = u.hdr.y * 2.5 * w_sh - u.hdr.x * 2.0 * w_hl + u.hdr.z * w_wh + u.hdr.w * 1.5 * w_bl;

    // Base-relative dehaze (zeroed when Stage 2 spatial dehaze already ran).
    let dehaze = u.tone1.w;
    let dehaze_delta = dehaze * (0.45 * rel - 0.35 * sstep(0.0, -3.0, rel));

    // Base compression + guided clarity + Fast Local Laplacian clarity (ClarityMethod aware).
    let clarity_method = u.bw1.w;
    var clarity_delta = u.tone0.y * detail + u.tone1.z * llap_delta;
    if (clarity_method > 0.5 && clarity_method < 1.5) {
        // Punch: stronger local contrast (+30%).
        clarity_delta = clarity_delta * 1.3;
    } else if (clarity_method > 1.5) {
        // Neutral: edge-attenuated contrast (applied in OKLab L below).
        let edge2 = detail * detail + llap_delta * llap_delta;
        clarity_delta = clarity_delta / (1.0 + edge2 / 2.25);
    }

    let compressed = mix(base, PIVOT, u.tone0.z) + tone_delta + dehaze_delta;
    let neutral_mode = clarity_method > 1.5 && abs(clarity_delta) > 1e-6;
    var o = compressed + detail + select(clarity_delta, 0.0, neutral_mode);

    // Exposure, then contrast, then brightness, each on the result of the one
    // before; the last two hold white and black in place. Mirrors
    // `contrast_delta` and `brightness_delta` in `cpu.rs`.
    o = o + u.tone0.x;
    o = o + contrast_delta(o - PIVOT, u.tone1.x - 1.0);
    o = o + (exp2(-0.8 * u.tone1.y) - 1.0) * min(o, 0.0);

    var c = rgb * exp2(o - i);

    // RAW perceptual highlight desaturation rolloff (0.4 per 1.4 stops of pull, capped at 0.55).
    if (u.bw_tint.w > 1e-5 && u.hdr.x > 0.0) {
        let pull = 2.0 * u.hdr.x * w_hl;
        let desat = min(u.bw_tint.w * pull / 1.4, 0.55);
        c = mix(c, vec3<f32>(dot(c, LUMA3)), desat);
    }

    // ClarityMethod::Punch saturation coupling.
    if (clarity_method > 0.5 && clarity_method < 1.5 && abs(clarity_delta) > 1e-6) {
        let lp = dot(c, LUMA3);
        let sat_p = max(1.0 + 0.5 * clamp(clarity_delta, -1.0, 1.0), 0.0);
        c = max(mix(vec3<f32>(lp), c, sat_p), vec3<f32>(0.0));
    }

    // ClarityMethod::Neutral strict chromaticity-preserving OKLab L contrast.
    if (neutral_mode) {
        let l_before = max(dot(c, LUMA3), 1e-6);
        let l_after = l_before * exp2(clamp(clarity_delta * u.tone1.x, -2.0, 2.0));
        var lab = c_to_oklab(c);
        lab.x = c_to_oklab(vec3<f32>(l_after)).x;
        c = max(c_from_oklab(lab), vec3<f32>(0.0));
    }

    // Local masked adjustment layers.
    let uv = src_px / max(u.sizes.xy, vec2<f32>(1.0));
    let layer_count = min(u32(u.grain_layers.w), 8u);
    for (var idx = 0u; idx < layer_count; idx = idx + 1u) {
        let layer = u.layers[idx];
        let y_cur = dot(c, LUMA3);
        let m = eval_mask(layer, uv, y_cur);
        if (m > 1e-5) {
            let lrgb = c * layer.adj1.rgb;
            let li = log2(max(dot(lrgb, LUMA3), 1e-6));
            let lt = li + layer.adj0.w * detail;
            let lo = lt + contrast_delta(lt - PIVOT, layer.adj0.y - 1.0) + layer.adj0.x;
            var lc = lrgb * exp2(lo - li);
            let ly = dot(lc, LUMA3);
            lc = max(mix(vec3<f32>(ly), lc, layer.adj0.z), vec3<f32>(0.0));
            c = mix(c, lc, m);
        }
    }

    // Multi-channel Levels (RGB, R, G, B) + Curves (RGB, R, G, B) baked 1D LUT
    // (preserves HDR headroom above 1.0 per channel).
    if (u.levels1.y > 0.5) {
        let hdr_r = max(c.r - 1.0, 0.0);
        let hdr_g = max(c.g - 1.0, 0.0);
        let hdr_b = max(c.b - 1.0, 0.0);
        let dr = linear_to_srgb_scalar(clamp(c.r, 0.0, 1.0));
        let dg = linear_to_srgb_scalar(clamp(c.g, 0.0, 1.0));
        let db = linear_to_srgb_scalar(clamp(c.b, 0.0, 1.0));
        let mr = sample_tone_lut(dr).r;
        let mg = sample_tone_lut(dg).g;
        let mb = sample_tone_lut(db).b;
        c = vec3<f32>(
            srgb_to_linear_scalar(mr) + hdr_r,
            srgb_to_linear_scalar(mg) + hdr_g,
            srgb_to_linear_scalar(mb) + hdr_b,
        );
    }

    // Luma Curve 1D LUT (luminance only, preserves hue, saturation, and HDR headroom).
    if (u.levels1.z > 0.5) {
        let y = max(dot(c, LUMA3), 1e-6);
        let yd = linear_to_srgb_scalar(min(y, 1.0));
        let mapped_d = sample_tone_lut(yd).a;
        let mapped_lin = srgb_to_linear_scalar(mapped_d);
        let hdr_extra = max(y - 1.0, 0.0);
        let scale = (mapped_lin + hdr_extra) / y;
        c = c * scale;
    }

    // Saturation (+ gentle dehaze vibrance lift).
    let y = dot(c, LUMA3);
    let sat = max(u.tone0.w + dehaze * 0.15, 0.0);
    c = max(mix(vec3<f32>(y), c, sat), vec3<f32>(0.0));

    // Black & White 6-hue mixer + optional toning.
    if (u.levels1.w > 0.5) {
        let y0 = dot(c, LUMA3);
        let max_c = max(c.r, max(c.g, c.b));
        let min_c = min(c.r, min(c.g, c.b));
        let chroma = max_c - min_c;
        var adj = 0.0;
        if (chroma > 1e-5) {
            let r_w = max(c.r - max(c.g, c.b), 0.0);
            let g_w = max(c.g - max(c.r, c.b), 0.0);
            let b_w = max(c.b - max(c.r, c.g), 0.0);
            let y_w = max(min(c.r, c.g) - c.b, 0.0);
            let c_w = max(min(c.g, c.b) - c.r, 0.0);
            let m_w = max(min(c.r, c.b) - c.g, 0.0);
            adj = (r_w * u.bw0.x
                + y_w * u.bw0.y
                + g_w * u.bw0.z
                + c_w * u.bw0.w
                + b_w * u.bw1.x
                + m_w * u.bw1.y) * 0.8;
        }
        let bw_y = max(y0 + adj, 0.0);
        let mono = vec3<f32>(bw_y);
        let tinted = vec3<f32>(bw_y) * u.bw_tint.rgb;
        c = mix(mono, tinted, u.bw1.z);
    }

    // Vignette (matches Swift KernelLibrary.finish: 1.5 EV reach, roundness 0.5 default).
    if (abs(u.vignette.x) > 1e-5) {
        let middle = u.sizes.xy * 0.5;
        let half_diag = length(middle);
        let radii = mix(middle * 1.41421356, vec2<f32>(half_diag), 0.5);
        let r = length((src_px - middle) / max(radii, vec2<f32>(1.0)));
        let width = 0.15 + 0.85 * u.vignette.z;
        let t = clamp(0.5 + (r - u.vignette.y) / width, 0.0, 1.0);
        let v = t * t * (3.0 - 2.0 * t);
        c = c * exp2(u.vignette.x * 1.5 * v);
    }

    // Procedural seeded film grain in image pixel space.
    if (u.grain_layers.x > 1e-5) {
        let scale = max(u.grain_layers.y, 1.0);
        let gx = u32(max(floor(src_px.x / scale), 0.0));
        let gy = u32(max(floor(src_px.y / scale), 0.0));
        let seed = u32(u.grain_layers.z);
        let n = grain_hash(gx, gy, seed) + grain_hash(gx + 17u, gy + 31u, seed ^ 0x5a5au) - 1.0;
        let y_g = dot(c, LUMA3);
        let mid_weight = sstep(0.0, 0.05, y_g) * (1.0 - sstep(0.8, 2.0, y_g));
        let factor = exp2(n * u.grain_layers.x * 0.35 * mid_weight);
        c = max(c * factor, vec3<f32>(0.0));
    }

    return c;
}
