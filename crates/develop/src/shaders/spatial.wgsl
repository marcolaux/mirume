// Stage 2A/2B Spatial compute shaders:
// - Separable Gaussian blur (clamp/mirror), box blur, morphology min erosion, downsample
// - Paired-tap edge-aware à-trous + plain B3 spline à-trous
// - Dark-channel Dehaze + top-0.1% airlight bins + self-guided transmission
// - AdaptiveTone (4-blur Silver-Efex 9-knot dynamic tone curves)
// - Monochrome spatial engine (7-step à-trous + smoothedBase + FineStructure)
// - Wavelet Luma + opponent-colour NoiseReduction, both against the measured noise
// - Multi-scale OKLab Moire suppression
// - USM Sharpening (tanh halo suppression) + OKLab PurpleFringe
// - ClarityMethod::{Natural, Punch, Neutral} local contrast
// Exact GPU mirror of `spatial.rs`.

struct SpatialUniforms {
    // [src_w, src_h, dst_w, dst_h]
    dims: vec4<f32>,
    // [p0, p1, p2, p3] pass-specific parameters
    p0: vec4<f32>,
    // [p4, p5, p6, p7] pass-specific parameters
    p1: vec4<f32>,
    // AdaptiveTone 9-knot curves (interior knots 1..7, ends 0 and 8 are 0)
    s0: vec4<f32>,
    s1: vec4<f32>,
    w0: vec4<f32>,
    w1: vec4<f32>,
    c0: vec4<f32>,
    c1: vec4<f32>,
    n0: vec4<f32>,
    n1: vec4<f32>,
};

@group(0) @binding(0) var<uniform> su: SpatialUniforms;
@group(0) @binding(1) var tex0: texture_2d<f32>;
@group(0) @binding(2) var tex1: texture_2d<f32>;
@group(0) @binding(3) var tex2: texture_2d<f32>;
@group(0) @binding(4) var tex3: texture_2d<f32>;
@group(0) @binding(5) var tex4: texture_2d<f32>;
@group(0) @binding(6) var dst_tex: texture_storage_2d<rgba32float, write>;
@group(0) @binding(7) var<storage, read_write> airlight_bins: array<atomic<u32>, 1024>;

const SP_LUMA: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);

fn sp_sstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let d = edge1 - edge0;
    if (abs(d) < 1e-7) {
        return select(0.0, 1.0, x >= edge1);
    }
    let t = clamp((x - edge0) / d, 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

fn sp_encode_disp(v: f32) -> f32 {
    let a = abs(v);
    let s = select(-1.0, 1.0, v >= 0.0);
    if (a <= 0.0031308) { return s * a * 12.92; }
    return s * (1.055 * pow(a, 1.0 / 2.4) - 0.055);
}

fn sp_decode_disp(v: f32) -> f32 {
    let a = abs(v);
    let s = select(-1.0, 1.0, v >= 0.0);
    if (a <= 0.04045) { return s * (a / 12.92); }
    return s * pow((a + 0.055) / 1.055, 2.4);
}

fn sp_encode_disp3(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(sp_encode_disp(c.r), sp_encode_disp(c.g), sp_encode_disp(c.b));
}

fn sp_decode_disp3(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(sp_decode_disp(c.r), sp_decode_disp(c.g), sp_decode_disp(c.b));
}

fn sp_cbrt(v: f32) -> f32 {
    let a = abs(v);
    if (a < 1e-12) { return 0.0; }
    return select(-1.0, 1.0, v >= 0.0) * pow(a, 1.0 / 3.0);
}

fn sp_to_oklab(c: vec3<f32>) -> vec3<f32> {
    let l = sp_cbrt(0.4122214708 * c.r + 0.5363325363 * c.g + 0.0514459929 * c.b);
    let m = sp_cbrt(0.2119034982 * c.r + 0.6806995451 * c.g + 0.1073969566 * c.b);
    let s = sp_cbrt(0.0883024619 * c.r + 0.2817188376 * c.g + 0.6299787005 * c.b);
    return vec3<f32>(
        0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
        1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
        0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
    );
}

fn sp_from_oklab(lab: vec3<f32>) -> vec3<f32> {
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

fn sp_ok_hue(lab: vec3<f32>) -> f32 {
    if (length(lab.yz) > 1e-6) { return atan2(lab.z, lab.y); }
    return 0.0;
}

fn mirror_idx(i: i32, n: i32) -> i32 {
    if (n <= 1) { return 0; }
    var x = i;
    if (x < 0) { x = -1 - x; }
    if (x >= n) { x = 2 * n - 1 - x; }
    return clamp(x, 0, n - 1);
}

fn sample_bilin(tex: texture_2d<f32>, dst_px: vec2<f32>, dst_size: vec2<f32>) -> vec4<f32> {
    let tdim = vec2<f32>(textureDimensions(tex));
    let f = dst_px * tdim / max(dst_size, vec2<f32>(1.0)) - vec2<f32>(0.5);
    let i = vec2<i32>(floor(f));
    let t = f - floor(f);
    let hi = vec2<i32>(tdim) - vec2<i32>(1);
    let c00 = textureLoad(tex, clamp(i, vec2<i32>(0), hi), 0);
    let c10 = textureLoad(tex, clamp(i + vec2<i32>(1, 0), vec2<i32>(0), hi), 0);
    let c01 = textureLoad(tex, clamp(i + vec2<i32>(0, 1), vec2<i32>(0), hi), 0);
    let c11 = textureLoad(tex, clamp(i + vec2<i32>(1, 1), vec2<i32>(0), hi), 0);
    return mix(mix(c00, c10, t.x), mix(c01, c11, t.x), t.y);
}

// ---- Generic Primitives ----------------------------------------------------------

@compute @workgroup_size(16, 16)
fn downsample_rgba(@builtin(global_invocation_id) id: vec3<u32>) {
    let dw = u32(su.dims.z + 0.5);
    let dh = u32(su.dims.w + 0.5);
    if (id.x >= dw || id.y >= dh) { return; }
    let pos = vec2<f32>(f32(id.x) + 0.5, f32(id.y) + 0.5);
    let px = sample_bilin(tex0, pos, su.dims.zw);
    textureStore(dst_tex, vec2<i32>(id.xy), px);
}

@compute @workgroup_size(16, 16)
fn gauss_h(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = i32(su.dims.x + 0.5);
    let h = i32(su.dims.y + 0.5);
    let x = i32(id.x);
    let y = i32(id.y);
    if (x >= w || y >= h) { return; }
    let sigma = max(su.p0.x, 0.1);
    let r = clamp(i32(ceil(sigma * 3.0)), 1, 64);
    let mirror = su.p0.y > 0.5;
    let inv_2s2 = 0.5 / (sigma * sigma);
    var acc = vec4<f32>(0.0);
    var wsum = 0.0;
    for (var k = -r; k <= r; k = k + 1) {
        let sx = select(clamp(x + k, 0, w - 1), mirror_idx(x + k, w), mirror);
        let wt = exp(-f32(k * k) * inv_2s2);
        acc = acc + textureLoad(tex0, vec2<i32>(sx, y), 0) * wt;
        wsum = wsum + wt;
    }
    textureStore(dst_tex, vec2<i32>(x, y), acc / max(wsum, 1e-6));
}

@compute @workgroup_size(16, 16)
fn gauss_v(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = i32(su.dims.x + 0.5);
    let h = i32(su.dims.y + 0.5);
    let x = i32(id.x);
    let y = i32(id.y);
    if (x >= w || y >= h) { return; }
    let sigma = max(su.p0.x, 0.1);
    let r = clamp(i32(ceil(sigma * 3.0)), 1, 64);
    let mirror = su.p0.y > 0.5;
    let inv_2s2 = 0.5 / (sigma * sigma);
    var acc = vec4<f32>(0.0);
    var wsum = 0.0;
    for (var k = -r; k <= r; k = k + 1) {
        let sy = select(clamp(y + k, 0, h - 1), mirror_idx(y + k, h), mirror);
        let wt = exp(-f32(k * k) * inv_2s2);
        acc = acc + textureLoad(tex0, vec2<i32>(x, sy), 0) * wt;
        wsum = wsum + wt;
    }
    textureStore(dst_tex, vec2<i32>(x, y), acc / max(wsum, 1e-6));
}

@compute @workgroup_size(16, 16)
fn box_h(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = i32(su.dims.x + 0.5);
    let h = i32(su.dims.y + 0.5);
    let x = i32(id.x);
    let y = i32(id.y);
    if (x >= w || y >= h) { return; }
    let r = clamp(i32(su.p0.x + 0.5), 1, 64);
    let lo = max(x - r, 0);
    let hi = min(x + r, w - 1);
    var acc = vec4<f32>(0.0);
    for (var q = lo; q <= hi; q = q + 1) {
        acc = acc + textureLoad(tex0, vec2<i32>(q, y), 0);
    }
    textureStore(dst_tex, vec2<i32>(x, y), acc / f32(hi - lo + 1));
}

@compute @workgroup_size(16, 16)
fn box_v(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = i32(su.dims.x + 0.5);
    let h = i32(su.dims.y + 0.5);
    let x = i32(id.x);
    let y = i32(id.y);
    if (x >= w || y >= h) { return; }
    let r = clamp(i32(su.p0.x + 0.5), 1, 64);
    let lo = max(y - r, 0);
    let hi = min(y + r, h - 1);
    var acc = vec4<f32>(0.0);
    for (var q = lo; q <= hi; q = q + 1) {
        acc = acc + textureLoad(tex0, vec2<i32>(x, q), 0);
    }
    textureStore(dst_tex, vec2<i32>(x, y), acc / f32(hi - lo + 1));
}

@compute @workgroup_size(16, 16)
fn erode_h(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = i32(su.dims.x + 0.5);
    let h = i32(su.dims.y + 0.5);
    let x = i32(id.x);
    let y = i32(id.y);
    if (x >= w || y >= h) { return; }
    let r = clamp(i32(su.p0.x + 0.5), 1, 32);
    let center = textureLoad(tex0, vec2<i32>(x, y), 0);
    var m = center.x;
    for (var k = -r; k <= r; k = k + 1) {
        let sx = clamp(x + k, 0, w - 1);
        let v = textureLoad(tex0, vec2<i32>(sx, y), 0).x;
        // p0.y: 0 = the smallest value in reach, 1 = the largest.
        m = select(min(m, v), max(m, v), su.p0.y > 0.5);
    }
    textureStore(dst_tex, vec2<i32>(x, y), vec4<f32>(m, center.y, center.z, center.w));
}

@compute @workgroup_size(16, 16)
fn erode_v(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = i32(su.dims.x + 0.5);
    let h = i32(su.dims.y + 0.5);
    let x = i32(id.x);
    let y = i32(id.y);
    if (x >= w || y >= h) { return; }
    let r = clamp(i32(su.p0.x + 0.5), 1, 32);
    let center = textureLoad(tex0, vec2<i32>(x, y), 0);
    var m = center.x;
    for (var k = -r; k <= r; k = k + 1) {
        let sy = clamp(y + k, 0, h - 1);
        let v = textureLoad(tex0, vec2<i32>(x, sy), 0).x;
        // p0.y: 0 = the smallest value in reach, 1 = the largest.
        m = select(min(m, v), max(m, v), su.p0.y > 0.5);
    }
    textureStore(dst_tex, vec2<i32>(x, y), vec4<f32>(m, center.y, center.z, center.w));
}

@compute @workgroup_size(16, 16)
fn display_luma(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = u32(su.dims.x + 0.5);
    let h = u32(su.dims.y + 0.5);
    if (id.x >= w || id.y >= h) { return; }
    let rgb = textureLoad(tex0, vec2<i32>(id.xy), 0).rgb;
    let y = sp_encode_disp(max(dot(rgb, SP_LUMA), 0.0));
    textureStore(dst_tex, vec2<i32>(id.xy), vec4<f32>(y, y, y, 1.0));
}

@compute @workgroup_size(16, 16)
fn oklab_encode(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = u32(su.dims.x + 0.5);
    let h = u32(su.dims.y + 0.5);
    if (id.x >= w || id.y >= h) { return; }
    let px = textureLoad(tex0, vec2<i32>(id.xy), 0);
    let lab = sp_to_oklab(px.rgb);
    textureStore(dst_tex, vec2<i32>(id.xy), vec4<f32>(lab, px.a));
}

// ---- Paired-tap Edge-Aware À-Trous & Plain B3 À-Trous ----------------------------

fn edge_aware_eval(y: f32, a: f32, b: f32, d: f32, e: f32, t0: f32, t1: f32) -> f32 {
    let outer = 0.0625 * (1.0 - sp_sstep(t0, t1, max(abs(a - y), abs(e - y))));
    let inner = 0.25 * (1.0 - sp_sstep(t0, t1, max(abs(b - y), abs(d - y))));
    return (0.375 * y + outer * (a + e) + inner * (b + d)) / (0.375 + 2.0 * (outer + inner));
}

@compute @workgroup_size(16, 16)
fn edge_aware_h(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = i32(su.dims.x + 0.5);
    let h = i32(su.dims.y + 0.5);
    let x = i32(id.x);
    let y = i32(id.y);
    if (x >= w || y >= h) { return; }
    let step = i32(su.p0.x + 0.5);
    let c = textureLoad(tex0, vec2<i32>(x, y), 0).x;
    let a = textureLoad(tex0, vec2<i32>(clamp(x - 2 * step, 0, w - 1), y), 0).x;
    let b = textureLoad(tex0, vec2<i32>(clamp(x - step, 0, w - 1), y), 0).x;
    let d = textureLoad(tex0, vec2<i32>(clamp(x + step, 0, w - 1), y), 0).x;
    let e = textureLoad(tex0, vec2<i32>(clamp(x + 2 * step, 0, w - 1), y), 0).x;
    let v = edge_aware_eval(c, a, b, d, e, su.p0.y, su.p0.z);
    textureStore(dst_tex, vec2<i32>(x, y), vec4<f32>(v, v, v, 1.0));
}

@compute @workgroup_size(16, 16)
fn edge_aware_v(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = i32(su.dims.x + 0.5);
    let h = i32(su.dims.y + 0.5);
    let x = i32(id.x);
    let y = i32(id.y);
    if (x >= w || y >= h) { return; }
    let step = i32(su.p0.x + 0.5);
    let c = textureLoad(tex0, vec2<i32>(x, y), 0).x;
    let a = textureLoad(tex0, vec2<i32>(x, clamp(y - 2 * step, 0, h - 1)), 0).x;
    let b = textureLoad(tex0, vec2<i32>(x, clamp(y - step, 0, h - 1)), 0).x;
    let d = textureLoad(tex0, vec2<i32>(x, clamp(y + step, 0, h - 1)), 0).x;
    let e = textureLoad(tex0, vec2<i32>(x, clamp(y + 2 * step, 0, h - 1)), 0).x;
    let v = edge_aware_eval(c, a, b, d, e, su.p0.y, su.p0.z);
    textureStore(dst_tex, vec2<i32>(x, y), vec4<f32>(v, v, v, 1.0));
}

// Plain B3 spline à-trous, on the first three channels alike.
@compute @workgroup_size(16, 16)
fn atrous_plain_h(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = i32(su.dims.x + 0.5);
    let h = i32(su.dims.y + 0.5);
    let x = i32(id.x);
    let y = i32(id.y);
    if (x >= w || y >= h) { return; }
    let step = i32(su.p0.x + 0.5);
    let a = textureLoad(tex0, vec2<i32>(clamp(x - 2 * step, 0, w - 1), y), 0).xyz;
    let b = textureLoad(tex0, vec2<i32>(clamp(x - step, 0, w - 1), y), 0).xyz;
    let c = textureLoad(tex0, vec2<i32>(x, y), 0).xyz;
    let d = textureLoad(tex0, vec2<i32>(clamp(x + step, 0, w - 1), y), 0).xyz;
    let e = textureLoad(tex0, vec2<i32>(clamp(x + 2 * step, 0, w - 1), y), 0).xyz;
    let v = (a + 4.0 * b + 6.0 * c + 4.0 * d + e) * 0.0625;
    textureStore(dst_tex, vec2<i32>(x, y), vec4<f32>(v, 1.0));
}

@compute @workgroup_size(16, 16)
fn atrous_plain_v(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = i32(su.dims.x + 0.5);
    let h = i32(su.dims.y + 0.5);
    let x = i32(id.x);
    let y = i32(id.y);
    if (x >= w || y >= h) { return; }
    let step = i32(su.p0.x + 0.5);
    let a = textureLoad(tex0, vec2<i32>(x, clamp(y - 2 * step, 0, h - 1)), 0).xyz;
    let b = textureLoad(tex0, vec2<i32>(x, clamp(y - step, 0, h - 1)), 0).xyz;
    let c = textureLoad(tex0, vec2<i32>(x, y), 0).xyz;
    let d = textureLoad(tex0, vec2<i32>(x, clamp(y + step, 0, h - 1)), 0).xyz;
    let e = textureLoad(tex0, vec2<i32>(x, clamp(y + 2 * step, 0, h - 1)), 0).xyz;
    let v = (a + 4.0 * b + 6.0 * c + 4.0 * d + e) * 0.0625;
    textureStore(dst_tex, vec2<i32>(x, y), vec4<f32>(v, 1.0));
}

// ---- Dehaze (Dark Channel + Top-0.1% Airlight + Self-Guided Transmission) --------

@compute @workgroup_size(16, 16)
fn dark_channel(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = u32(su.dims.x + 0.5);
    let h = u32(su.dims.y + 0.5);
    if (id.x >= w || id.y >= h) { return; }
    // p0.x = scene gain (`params::dehaze_scene_gain`)
    let rgb = max(textureLoad(tex0, vec2<i32>(id.xy), 0).rgb, vec3<f32>(0.0)) * su.p0.x;
    let e = sp_encode_disp3(rgb);
    let d = min(e.r, min(e.g, e.b));
    let y = sp_encode_disp(dot(rgb, SP_LUMA));
    textureStore(dst_tex, vec2<i32>(id.xy), vec4<f32>(d, y, 0.0, 1.0));
}

@compute @workgroup_size(16, 16)
fn dehaze_airlight_bins(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = u32(su.dims.x + 0.5);
    let h = u32(su.dims.y + 0.5);
    if (id.x >= w || id.y >= h) { return; }
    // tex0 = proxy RGBA linear, tex1 = dark_eroded (.x = dark)
    // p0.x = scene gain
    let rgb = clamp(textureLoad(tex0, vec2<i32>(id.xy), 0).rgb * su.p0.x, vec3<f32>(0.0), vec3<f32>(4.0));
    let d = clamp(textureLoad(tex1, vec2<i32>(id.xy), 0).x, 0.0, 1.0);
    let bin = min(u32(d * 255.0 + 0.5), 255u);
    let base = bin * 4u;
    atomicAdd(&airlight_bins[base + 0u], u32(rgb.r * 1024.0 + 0.5));
    atomicAdd(&airlight_bins[base + 1u], u32(rgb.g * 1024.0 + 0.5));
    atomicAdd(&airlight_bins[base + 2u], u32(rgb.b * 1024.0 + 0.5));
    atomicAdd(&airlight_bins[base + 3u], 1u);
}

@compute @workgroup_size(16, 16)
fn dehaze_guide_moments(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = u32(su.dims.x + 0.5);
    let h = u32(su.dims.y + 0.5);
    if (id.x >= w || id.y >= h) { return; }
    // tex0 = dark_eroded (.x = dark, .y = display luma I)
    // p0 = [amount, airlight_disp_mean, 0, 0]
    let dy = textureLoad(tex0, vec2<i32>(id.xy), 0);
    let dark = dy.x;
    let i_g = dy.y;
    let d_norm = dark / max(su.p0.y, 0.3);
    let t_raw = clamp(1.0 - 0.85 * su.p0.x * d_norm, 0.25, 1.0);
    textureStore(dst_tex, vec2<i32>(id.xy), vec4<f32>(i_g, t_raw, i_g * i_g, i_g * t_raw));
}

@compute @workgroup_size(16, 16)
fn dehaze_guide_coef(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = u32(su.dims.x + 0.5);
    let h = u32(su.dims.y + 0.5);
    if (id.x >= w || id.y >= h) { return; }
    // tex0 = box(I, t, I^2, I*t)
    let m = textureLoad(tex0, vec2<i32>(id.xy), 0);
    let var_i = max(m.z - m.x * m.x, 0.0);
    let cov_it = m.w - m.x * m.y;
    let a = cov_it / (var_i + su.p0.x);
    let b = m.y - a * m.x;
    textureStore(dst_tex, vec2<i32>(id.xy), vec4<f32>(a, b, 0.0, 1.0));
}

@compute @workgroup_size(16, 16)
fn dehaze_apply(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = u32(su.dims.x + 0.5);
    let h = u32(su.dims.y + 0.5);
    if (id.x >= w || id.y >= h) { return; }
    // tex0 = full-res linear RGBA, tex1 = proxy guided (mean_a, mean_b)
    // p0 = [amount (-1..1), a_disp_r, a_disp_g, a_disp_b]; p1.x = scene gain
    let px = textureLoad(tex0, vec2<i32>(id.xy), 0);
    let rgb = max(px.rgb, vec3<f32>(0.0)) * su.p1.x;
    let i_disp = sp_encode_disp3(rgb);
    let a_disp = su.p0.yzw;
    var j: vec3<f32>;
    if (su.p0.x >= 0.0) {
        let ab = sample_bilin(tex1, vec2<f32>(f32(id.x) + 0.5, f32(id.y) + 0.5), su.dims.xy).xy;
        let i_g = sp_encode_disp(dot(rgb, SP_LUMA));
        let t = clamp(ab.x * i_g + ab.y, 0.25, 1.0);
        j = (i_disp - a_disp) / t + a_disp;
    } else {
        let t = 1.0 + 0.6 * su.p0.x;
        j = i_disp * t + a_disp * (1.0 - t);
    }
    let out_rgb = sp_decode_disp3(max(j, vec3<f32>(0.0))) / su.p1.x;
    textureStore(dst_tex, vec2<i32>(id.xy), vec4<f32>(out_rgb, px.a));
}

// ---- AdaptiveTone (4-blur Silver-Efex 9-knot curves) -----------------------------

fn eval_knots9(a: vec4<f32>, b: vec4<f32>, t: f32) -> f32 {
    var v: array<f32, 9>;
    v[0] = 0.0;
    v[1] = a.x; v[2] = a.y; v[3] = a.z; v[4] = a.w;
    v[5] = b.x; v[6] = b.y; v[7] = b.z;
    v[8] = 0.0;
    let x = clamp(t, 0.0, 1.0) * 8.0;
    let i = min(u32(floor(x)), 7u);
    return mix(v[i], v[i + 1u], x - f32(i));
}

@compute @workgroup_size(16, 16)
fn adaptive_spread(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = u32(su.dims.x + 0.5);
    let h = u32(su.dims.y + 0.5);
    if (id.x >= w || id.y >= h) { return; }
    let d = textureLoad(tex0, vec2<i32>(id.xy), 0).x - textureLoad(tex1, vec2<i32>(id.xy), 0).x;
    textureStore(dst_tex, vec2<i32>(id.xy), vec4<f32>(d * d, 0.0, 0.0, 1.0));
}

@compute @workgroup_size(16, 16)
fn adaptive_tone_apply(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = u32(su.dims.x + 0.5);
    let h = u32(su.dims.y + 0.5);
    if (id.x >= w || id.y >= h) { return; }
    // tex0 = full image, tex1 = wide, tex2 = narrow, tex3 = near, tex4 = spread
    let px = textureLoad(tex0, vec2<i32>(id.xy), 0);
    let l = dot(px.rgb, SP_LUMA);
    if (l < 1e-5) {
        textureStore(dst_tex, vec2<i32>(id.xy), px);
        return;
    }
    let pos = vec2<f32>(f32(id.x) + 0.5, f32(id.y) + 0.5);
    let wide = sample_bilin(tex1, pos, su.dims.xy).x;
    let narrow = sample_bilin(tex2, pos, su.dims.xy).x;
    let near_v = sample_bilin(tex3, pos, su.dims.xy).x;
    let spread = sample_bilin(tex4, pos, su.dims.xy).x;
    let y = sp_encode_disp(l);
    let lim = su.p0.x;
    let d = near_v - y;
    let t = y + d * (1.0 - sp_sstep(lim * lim, 6.25 * lim * lim, spread));
    let ny = y
        + eval_knots9(su.s0, su.s1, t)
        + eval_knots9(su.w0, su.w1, t) * (y - wide)
        + eval_knots9(su.c0, su.c1, y)
        + eval_knots9(su.n0, su.n1, y) * (y - narrow);
    let nl = sp_decode_disp(max(ny, 0.0));
    textureStore(dst_tex, vec2<i32>(id.xy), vec4<f32>(px.rgb * (nl / l), px.a));
}

// ---- Monochrome Structure (7-step à-trous + smoothedBase + FineStructure) --------

@compute @workgroup_size(16, 16)
fn structure_moments(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = u32(su.dims.x + 0.5);
    let h = u32(su.dims.y + 0.5);
    if (id.x >= w || id.y >= h) { return; }
    // tex0 = luma, tex1 = top, tex2 = wide
    let y = textureLoad(tex0, vec2<i32>(id.xy), 0).x;
    let top = textureLoad(tex1, vec2<i32>(id.xy), 0).x;
    let wide = textureLoad(tex2, vec2<i32>(id.xy), 0).x;
    let i = y - wide;
    let p = top - wide;
    textureStore(dst_tex, vec2<i32>(id.xy), vec4<f32>(i, p, i * p, i * i));
}

@compute @workgroup_size(16, 16)
fn structure_coef(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = u32(su.dims.x + 0.5);
    let h = u32(su.dims.y + 0.5);
    if (id.x >= w || id.y >= h) { return; }
    let m = textureLoad(tex0, vec2<i32>(id.xy), 0);
    let a = (m.z - m.x * m.y) / (max(m.w - m.x * m.x, 0.0) + su.p0.x);
    let b = m.y - a * m.x;
    textureStore(dst_tex, vec2<i32>(id.xy), vec4<f32>(a, b, 0.0, 1.0));
}

@compute @workgroup_size(16, 16)
fn structure_smooth(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = u32(su.dims.x + 0.5);
    let h = u32(su.dims.y + 0.5);
    if (id.x >= w || id.y >= h) { return; }
    // tex0 = luma, tex1 = wide, tex2 = blurred ab
    let y = textureLoad(tex0, vec2<i32>(id.xy), 0).x;
    let wide = textureLoad(tex1, vec2<i32>(id.xy), 0).x;
    let ab = textureLoad(tex2, vec2<i32>(id.xy), 0).xy;
    let v = wide + ab.x * (y - wide) + ab.y;
    // Pack smoothed base (.x = top) and frame-unit luma (.y = w_luma) together so
    // `monochrome_structure_apply` can bind `before` (pre-AdaptiveTone origin) in `tex1`.
    textureStore(dst_tex, vec2<i32>(id.xy), vec4<f32>(v, y, 0.0, 1.0));
}

@compute @workgroup_size(16, 16)
fn monochrome_structure_apply(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = u32(su.dims.x + 0.5);
    let h = u32(su.dims.y + 0.5);
    if (id.x >= w || id.y >= h) { return; }
    // tex0 = image (post-AdaptiveTone), tex1 = before (pre-AdaptiveTone origin),
    // tex2 = broad_packed (.x = top, .y = w_luma), tex3 = fine_f0, tex4 = fine_f1
    // p0 = [shadows, midtones, highlights, master], p1 = [fine, has_broad, has_fine, 0]
    let px = textureLoad(tex0, vec2<i32>(id.xy), 0);
    let l = dot(px.rgb, SP_LUMA);
    if (l < 1e-5) {
        textureStore(dst_tex, vec2<i32>(id.xy), px);
        return;
    }
    let pos = vec2<f32>(f32(id.x) + 0.5, f32(id.y) + 0.5);
    let y = sp_encode_disp(l);
    var delta = 0.0;
    if (su.p1.y > 0.5) {
        let before_px = textureLoad(tex1, vec2<i32>(id.xy), 0);
        let y_before = sp_encode_disp(max(dot(before_px.rgb, SP_LUMA), 0.0));
        let bt = sample_bilin(tex2, pos, su.dims.xy);
        let top = bt.x;
        let w_luma = bt.y;
        let sub = y_before - w_luma;
        let e = sub / 0.08;
        let detail = sub / (1.0 + e * e) + (w_luma - top);
        let zone = clamp(top, 0.0, 1.0);
        let sh = exp(-pow(zone / 0.30, 1.6));
        let hi = exp(-pow((1.0 - zone) / 0.28, 1.6));
        let m = (zone - 0.5) / 0.27;
        let mid = exp(-m * m);
        let amount = su.p0.w + su.p0.x * sh + su.p0.y * mid + su.p0.z * hi;
        let gain = select(max(0.5 * amount, -1.0), min(1.5 * amount, 4.5), amount > 0.0);
        delta = delta + gain * detail;
    }
    if (su.p1.z > 0.5) {
        let f0 = sample_bilin(tex3, pos, su.dims.xy).x;
        let f1 = sample_bilin(tex4, pos, su.dims.xy).x;
        let fine_gain = select(0.3 * su.p1.x, 1.3 * su.p1.x, su.p1.x > 0.0);
        delta = delta + fine_gain * (f0 - f1);
    }
    let ny = max(y + delta, 0.0);
    let nl = sp_decode_disp(ny);
    textureStore(dst_tex, vec2<i32>(id.xy), vec4<f32>(px.rgb * (nl / l), px.a));
}

// ---- Wavelet Luma Noise Reduction ------------------------------------------------
// The luminance half works in `s = sqrt(y + NR_FLOOR)` and thresholds each band
// against the noise measured in it (`spatial.rs`, `NoiseModel`).

const NR_FLOOR: f32 = 0.375 / 255.0;
const NOISE_CELL: u32 = 32u;

@compute @workgroup_size(16, 16)
fn anscombe_fwd(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = u32(su.dims.x + 0.5);
    let h = u32(su.dims.y + 0.5);
    if (id.x >= w || id.y >= h) { return; }
    let rgb = textureLoad(tex0, vec2<i32>(id.xy), 0).rgb;
    let y = max(dot(rgb, SP_LUMA), 0.0);
    textureStore(dst_tex, vec2<i32>(id.xy), vec4<f32>(sqrt(y + NR_FLOOR), 0.0, 0.0, 1.0));
}

// One texel per NOISE_CELL cell of one band: the mean of the coarser level and
// the mean square of the band. `noise_stats_cpu`, operation for operation.
// tex0 = the finer level, tex1 = the coarser; dims.zw = cells across, down.
@compute @workgroup_size(16, 16)
fn nr_band_stats(@builtin(global_invocation_id) id: vec3<u32>) {
    let cw = u32(su.dims.z + 0.5);
    let ch = u32(su.dims.w + 0.5);
    if (id.x >= cw || id.y >= ch) { return; }
    var acc = vec2<f32>(0.0);
    for (var y = 0u; y < NOISE_CELL; y = y + 1u) {
        for (var x = 0u; x < NOISE_CELL; x = x + 1u) {
            let p = vec2<i32>(i32(id.x * NOISE_CELL + x), i32(id.y * NOISE_CELL + y));
            let f = textureLoad(tex0, p, 0).x;
            let c = textureLoad(tex1, p, 0).x;
            acc = acc + vec2<f32>(c, (f - c) * (f - c));
        }
    }
    textureStore(dst_tex, vec2<i32>(id.xy), vec4<f32>(acc / f32(NOISE_CELL * NOISE_CELL), 0.0, 0.0));
}

const NR_VAR_FLOOR: f32 = 1e-12;
const NR_COHERENT_ENERGY: f32 = 1.6;
const NR_RATIO_FROM: f32 = 3.0;
const NR_RATIO_FULL: f32 = 12.0;
const NR_RATIO_MAX: f32 = 4.0;

const NR_PARENT_WEIGHT: f32 = 0.5;

// One band: how much of it survives at each pixel, added to the bands so far.
// `nr_band_gain_cpu`, operation for operation.
// tex0 = the finer level, tex1 = the coarser, tex2 = the sum so far, tex3 = the level below tex1.
// p0 = [step, 1 when tex2 counts, the band's threshold, Detail's reach];
// p1 = the band's [a, b], the parent band's [a, b]; s0.x = 1 when tex3 counts.
@compute @workgroup_size(16, 16)
fn nr_band_shrink(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = i32(su.dims.x + 0.5);
    let h = i32(su.dims.y + 0.5);
    let x = i32(id.x);
    let y = i32(id.y);
    if (x >= w || y >= h) { return; }
    let step = i32(su.p0.x + 0.5);
    let has_parent = su.s0.x > 0.5;
    var e = 0.0;
    var ep = 0.0;
    for (var dy = -1; dy <= 1; dy = dy + 1) {
        for (var dx = -1; dx <= 1; dx = dx + 1) {
            let q = vec2<i32>(clamp(x + dx * step, 0, w - 1), clamp(y + dy * step, 0, h - 1));
            let f = textureLoad(tex0, q, 0).x;
            let c = textureLoad(tex1, q, 0).x;
            let d = f - c;
            let yq = max(c * c - NR_FLOOR, 0.0);
            e = e + d * d / max((su.p1.x * yq + su.p1.y) / (yq + NR_FLOOR), NR_VAR_FLOOR);
            if (has_parent) {
                let pq = textureLoad(tex3, q, 0).x;
                let dp = c - pq;
                let yp = max(pq * pq - NR_FLOOR, 0.0);
                ep = ep + dp * dp / max((su.p1.z * yp + su.p1.w) / (yp + NR_FLOOR), NR_VAR_FLOOR);
            }
        }
    }
    if (has_parent) {
        e = (e + NR_PARENT_WEIGHT * ep) * (1.0 / (9.0 * (1.0 + NR_PARENT_WEIGHT)));
    } else {
        e = e * (1.0 / 9.0);
    }
    let coh = clamp((e - NR_COHERENT_ENERGY) / (e + NR_COHERENT_ENERGY), 0.0, 1.0);
    let k = su.p0.z * (1.0 - su.p0.w * coh);
    let g = max(1.0 - k * k / max(e, 1e-12), 0.0);
    let p = vec2<i32>(x, y);
    let band = textureLoad(tex0, p, 0).x - textureLoad(tex1, p, 0).x;
    var sum = 0.0;
    if (su.p0.y > 0.5) { sum = textureLoad(tex2, p, 0).x; }
    textureStore(dst_tex, p, vec4<f32>(sum + band * g, 0.0, 0.0, 1.0));
}

// `nr_luma_sigma`: a pixel's luminance noise, scene-linear, from all five bands.
fn nr_luma_sigma(y_in: f32) -> f32 {
    let y = max(y_in, 0.0);
    var v = 0.0;
    v = v + max((su.p1.x * y + su.p1.y) / (y + NR_FLOOR), 0.0);
    v = v + max((su.p1.z * y + su.p1.w) / (y + NR_FLOOR), 0.0);
    v = v + max((su.s0.x * y + su.s0.y) / (y + NR_FLOOR), 0.0);
    v = v + max((su.s0.z * y + su.s0.w) / (y + NR_FLOOR), 0.0);
    v = v + max((su.s1.x * y + su.s1.y) / (y + NR_FLOOR), 0.0);
    return max(2.0 * sqrt(y + NR_FLOOR) * sqrt(v), 1e-4);
}

// `nr_nonneg`: no channel below black unless the luminance is.
fn nr_nonneg(rgb: vec3<f32>, y: f32) -> vec3<f32> {
    let lo = min(min(rgb.r, rgb.g), rgb.b);
    if (lo >= 0.0 || y < 0.0) { return rgb; }
    let k = y / (y - lo);
    return vec3<f32>(y) + (rgb - vec3<f32>(y)) * k;
}

// `nr_luma_reconstruct_px`. tex0 = linear RGB, tex1 = the kept bands' sum, tex2 = the coarsest level.
// p0.x = 1 when no colour pass follows (the result is made non-negative here);
// p1, s0, s1.xy = the five bands' [a, b].
@compute @workgroup_size(16, 16)
fn nr_luma_reconstruct(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = u32(su.dims.x + 0.5);
    let h = u32(su.dims.y + 0.5);
    if (id.x >= w || id.y >= h) { return; }
    let p = vec2<i32>(id.xy);
    let px = textureLoad(tex0, p, 0);
    let s_base = textureLoad(tex2, p, 0).x;
    let s_out = s_base + textureLoad(tex1, p, 0).x;
    let y0 = dot(px.rgb, SP_LUMA);
    let y_out = max(s_out * s_out - NR_FLOOR, 0.0);
    let y_loc = max(s_base * s_base - NR_FLOOR, 0.0);
    let sig = nr_luma_sigma(y_loc);
    let wr = sp_sstep(NR_RATIO_FROM * sig, NR_RATIO_FULL * sig, y_out);
    let t = 1.0 + wr * (min(y_out / max(y0, sig), NR_RATIO_MAX) - 1.0);
    let add = y_out - t * y0;
    var rgb = px.rgb * t + vec3<f32>(add);
    if (su.p0.x > 0.5) { rgb = nr_nonneg(rgb, dot(rgb, SP_LUMA)); }
    textureStore(dst_tex, p, vec4<f32>(rgb, px.a));
}

// ---- Colour noise reduction ------------------------------------------------------
// `spatial.rs`, `apply_chroma_noise_reduction_cpu`, operation for operation.
// The pyramid's texels are `[R − G, B − G, luminance]`, scene-linear.

const CNR_VAR_FLOOR: f32 = 1e-12;

@compute @workgroup_size(16, 16)
fn cnr_opponent(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = u32(su.dims.x + 0.5);
    let h = u32(su.dims.y + 0.5);
    if (id.x >= w || id.y >= h) { return; }
    let rgb = textureLoad(tex0, vec2<i32>(id.xy), 0).rgb;
    textureStore(dst_tex, vec2<i32>(id.xy), vec4<f32>(rgb.r - rgb.g, rgb.b - rgb.g, dot(rgb, SP_LUMA), 1.0));
}

// One texel per NOISE_CELL cell of one band: the mean luminance of the coarser
// level and the mean square of each opponent channel's band.
// tex0 = the finer level, tex1 = the coarser; dims.zw = cells across, down.
@compute @workgroup_size(16, 16)
fn cnr_stats(@builtin(global_invocation_id) id: vec3<u32>) {
    let cw = u32(su.dims.z + 0.5);
    let ch = u32(su.dims.w + 0.5);
    if (id.x >= cw || id.y >= ch) { return; }
    var acc = vec3<f32>(0.0);
    for (var y = 0u; y < NOISE_CELL; y = y + 1u) {
        for (var x = 0u; x < NOISE_CELL; x = x + 1u) {
            let p = vec2<i32>(i32(id.x * NOISE_CELL + x), i32(id.y * NOISE_CELL + y));
            let f = textureLoad(tex0, p, 0).xyz;
            let c = textureLoad(tex1, p, 0).xyz;
            acc = acc + vec3<f32>(c.z, (f.x - c.x) * (f.x - c.x), (f.y - c.y) * (f.y - c.y));
        }
    }
    textureStore(dst_tex, vec2<i32>(id.xy), vec4<f32>(acc / f32(NOISE_CELL * NOISE_CELL), 0.0));
}

// One band: how much of it survives at each pixel, added to the bands so far.
// `cnr_band_gain_cpu`, operation for operation.
// tex0 = the finer level, tex1 = the coarser, tex2 = the sum so far, tex3 = the level below tex1.
// p0 = [step, 1 when tex2 counts, sigmas, 1 when tex3 counts];
// p1 = [a, b] of R − G, [a, b] of B − G; s0 = the same for the parent band.
@compute @workgroup_size(16, 16)
fn cnr_shrink(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = i32(su.dims.x + 0.5);
    let h = i32(su.dims.y + 0.5);
    let x = i32(id.x);
    let y = i32(id.y);
    if (x >= w || y >= h) { return; }
    let step = i32(su.p0.x + 0.5);
    let sig = su.p0.z;
    let has_parent = su.p0.w > 0.5;
    var e = 0.0;
    var ep = 0.0;
    for (var dy = -1; dy <= 1; dy = dy + 1) {
        for (var dx = -1; dx <= 1; dx = dx + 1) {
            let q = vec2<i32>(clamp(x + dx * step, 0, w - 1), clamp(y + dy * step, 0, h - 1));
            let f = textureLoad(tex0, q, 0).xyz;
            let c = textureLoad(tex1, q, 0).xyz;
            let d = f.xy - c.xy;
            let yl = max(c.z, 0.0);
            e = e + d.x * d.x / max(su.p1.x * yl + su.p1.y, CNR_VAR_FLOOR)
                  + d.y * d.y / max(su.p1.z * yl + su.p1.w, CNR_VAR_FLOOR);
            if (has_parent) {
                let pq = textureLoad(tex3, q, 0).xyz;
                let dp = c.xy - pq.xy;
                let ypl = max(pq.z, 0.0);
                ep = ep + dp.x * dp.x / max(su.s0.x * ypl + su.s0.y, CNR_VAR_FLOOR)
                        + dp.y * dp.y / max(su.s0.z * ypl + su.s0.w, CNR_VAR_FLOOR);
            }
        }
    }
    if (has_parent) {
        e = (e + CNR_PARENT_WEIGHT * ep) / (18.0 * (1.0 + CNR_PARENT_WEIGHT));
    } else {
        e = e / 18.0;
    }
    let g = max(1.0 - sig * sig / max(e, 1e-12), 0.0);
    let p = vec2<i32>(x, y);
    let band = textureLoad(tex0, p, 0).xyz - textureLoad(tex1, p, 0).xyz;
    var sum = vec3<f32>(0.0);
    if (su.p0.y > 0.5) { sum = textureLoad(tex2, p, 0).xyz; }
    textureStore(dst_tex, p, vec4<f32>(sum + band * g, 1.0));
}

const CNR_SHADOW_FROM: f32 = 0.25;
const CNR_PARENT_WEIGHT: f32 = 1.0;
const CNR_SHADOW_FULL: f32 = 1.0;

// tex0 = linear RGB, tex1 = the kept bands' sum, tex2 = the coarsest level.
// p0.xy = a pixel's colour noise as the line `a · y + b` (`pixel_noise_line`).
@compute @workgroup_size(16, 16)
fn cnr_reconstruct(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = u32(su.dims.x + 0.5);
    let h = u32(su.dims.y + 0.5);
    if (id.x >= w || id.y >= h) { return; }
    let p = vec2<i32>(id.xy);
    let px = textureLoad(tex0, p, 0);
    let sm0 = textureLoad(tex2, p, 0).xyz + textureLoad(tex1, p, 0).xyz;
    let yd = sm0.z;
    let q = sp_sstep(CNR_SHADOW_FROM, CNR_SHADOW_FULL, yd / sqrt(max(su.p0.x * max(yd, 0.0) + su.p0.y, CNR_VAR_FLOOR)));
    let sm = vec3<f32>(sm0.xy * q, yd);
    let g = yd - SP_LUMA.x * sm.x - SP_LUMA.z * sm.y;
    let y0 = dot(px.rgb, SP_LUMA);
    var sc = 1.0;
    if (yd > 1e-5) { sc = clamp(y0 / yd, 0.0, 2.0); }
    let rest = y0 - yd * sc;
    let rgb = vec3<f32>(g + sm.x, g, g + sm.y) * sc + vec3<f32>(rest);
    textureStore(dst_tex, p, vec4<f32>(nr_nonneg(rgb, y0), px.a));
}

// ---- Multi-Scale OKLab Moire Suppression -----------------------------------------

@compute @workgroup_size(16, 16)
fn moire_apply(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = u32(su.dims.x + 0.5);
    let h = u32(su.dims.y + 0.5);
    if (id.x >= w || id.y >= h) { return; }
    // tex0 = OKLab, tex1 = blur1 (sigma=2), tex2 = blur2 (sigma=5), p0.x = amount (0..1)
    let p = vec2<i32>(id.xy);
    let orig = textureLoad(tex0, p, 0);
    let b1 = textureLoad(tex1, p, 0);
    let b2 = textureLoad(tex2, p, 0);
    let edge_l = abs(orig.x - b1.x);
    let conf = sp_sstep(0.008, 0.06, edge_l);
    let atten_hi = clamp(su.p0.x * (0.35 + 0.65 * conf), 0.0, 1.0);
    let atten_mid = clamp(su.p0.x * 0.55 * conf, 0.0, 1.0);
    let hf = orig.yz - b1.yz;
    let mf = b1.yz - b2.yz;
    let ab = b2.yz + mf * (1.0 - atten_mid) + hf * (1.0 - atten_hi);
    let rgb = sp_from_oklab(vec3<f32>(orig.x, ab));
    textureStore(dst_tex, p, vec4<f32>(rgb, orig.a));
}

// ---- USM Sharpening (tanh halo suppression) + OKLab PurpleFringe -----------------

@compute @workgroup_size(16, 16)
fn sharpen_apply(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = u32(su.dims.x + 0.5);
    let h = u32(su.dims.y + 0.5);
    if (id.x >= w || id.y >= h) { return; }
    // tex0 = src linear RGB, tex1 = blurred linear RGB
    // p0 = [gain, threshold_disp, soft_limit (0=none), detail band (0/1)]
    let p = vec2<i32>(id.xy);
    let px = textureLoad(tex0, p, 0);
    let l = dot(px.rgb, SP_LUMA);
    if (l < 1e-5) {
        textureStore(dst_tex, p, px);
        return;
    }
    let blur = textureLoad(tex1, p, 0).rgb;
    // Either may raise an edge's bright side up to white and no further (see
    // `apply_sharpening_cpu`).
    let peak = max(px.r, max(px.g, px.b));
    let ceiling = clamp(1.0 / max(peak, 1e-5), 1.0, 8.0);
    if (su.p0.w > 0.5) {
        // Detail band (Structure, Clarity's fine part): detail in stops
        // against the blur, range-limited by p0.y = 1 / (2 sigma^2) (0 = no
        // limit) and midtone-weighted (`apply_detail_band_cpu`).
        // -2.4739313 is log2(0.18).
        let ll = log2(l);
        let lb = log2(max(dot(blur, SP_LUMA), 1e-5));
        let mid = ll + 2.4739313;
        let weight = exp(-(mid * mid) / 12.5);
        let d = ll - lb;
        let stops = clamp(su.p0.x * d * exp(-d * d * su.p0.y) * weight, -2.0, 2.0);
        textureStore(dst_tex, p, vec4<f32>(px.rgb * min(exp2(stops), ceiling), px.a));
        return;
    }
    let y = sp_encode_disp(l);
    let yb = sp_encode_disp(max(dot(blur, SP_LUMA), 0.0));
    let d = y - yb;
    let gate = select(1.0, sp_sstep(su.p0.y * 0.5, su.p0.y * 1.5, abs(d)), su.p0.y > 0.0);
    var delta = su.p0.x * d * gate;
    if (su.p0.z > 0.0) {
        delta = su.p0.z * tanh(delta / su.p0.z);
    }
    let nl = sp_decode_disp(y + delta);
    let out_rgb = px.rgb * clamp(nl / l, 0.0, ceiling);
    textureStore(dst_tex, p, vec4<f32>(out_rgb, px.a));
}

@compute @workgroup_size(16, 16)
fn purple_fringe_apply(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = u32(su.dims.x + 0.5);
    let h = u32(su.dims.y + 0.5);
    if (id.x >= w || id.y >= h) { return; }
    // tex0 = src linear RGB, tex1 = blurred linear RGB, p0.x = amount (0..1)
    let p = vec2<i32>(id.xy);
    let px = textureLoad(tex0, p, 0);
    let blur = textureLoad(tex1, p, 0).rgb;
    var lab = sp_to_oklab(px.rgb);
    let lb = sp_to_oklab(blur).x;
    let hue_deg = ((sp_ok_hue(lab) * 57.29577951) % 360.0 + 360.0) % 360.0;
    let hue_w = sp_sstep(265.0, 280.0, hue_deg) * (1.0 - sp_sstep(345.0, 360.0, hue_deg));
    let edge_w = sp_sstep(0.015, 0.09, abs(lab.x - lb));
    let k = clamp(su.p0.x * hue_w * edge_w, 0.0, 1.0);
    lab = vec3<f32>(lab.x, lab.yz * (1.0 - k));
    let out_rgb = sp_from_oklab(lab);
    textureStore(dst_tex, p, vec4<f32>(out_rgb, px.a));
}

// ---- Standalone ClarityMethod::{Natural, Punch, Neutral} + fine_structure --------

@compute @workgroup_size(16, 16)
fn clarity_apply(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = u32(su.dims.x + 0.5);
    let h = u32(su.dims.y + 0.5);
    if (id.x >= w || id.y >= h) { return; }
    // tex0 = src linear RGB, tex1 = large blur, tex2 = small blur
    // p0 = [clarity (-1..1), fine_structure (-1..1), method (0=Natural, 1=Punch, 2=Neutral), 0]
    let p = vec2<i32>(id.xy);
    let px = textureLoad(tex0, p, 0);
    let pos = vec2<f32>(f32(id.x) + 0.5, f32(id.y) + 0.5);
    let large = sample_bilin(tex1, pos, su.dims.xy).rgb;
    let small = textureLoad(tex2, p, 0).rgb;

    let c = px.rgb;
    let l = max(dot(c, SP_LUMA), 1e-5);
    let ll = log2(l);
    let d_large = ll - log2(max(dot(large, SP_LUMA), 1e-5));
    let d_small = ll - log2(max(dot(small, SP_LUMA), 1e-5));
    let mid = log2(l / 0.18);
    let mid_w = exp(-(mid * mid) / 12.5);
    var stops = (su.p0.x * d_large + su.p0.y * d_small) * 0.9 * mid_w;

    if (su.p0.z > 1.5) {
        // Neutral: edge-attenuated, strict chromaticity-preserving OKLab L contrast
        let edge = max(abs(d_large), abs(d_small));
        stops = clamp(stops / (1.0 + (edge * edge) / 2.25), -2.0, 2.0);
        let nl = l * exp2(stops);
        var lab = sp_to_oklab(c);
        let lab_ref = sp_to_oklab(vec3<f32>(nl));
        lab.x = lab_ref.x;
        let out_rgb = max(sp_from_oklab(lab), vec3<f32>(0.0));
        textureStore(dst_tex, p, vec4<f32>(out_rgb, px.a));
        return;
    }

    if (su.p0.z > 0.5) {
        // Punch: 1.3x contrast + saturation coupling
        stops = clamp(stops * 1.3, -2.0, 2.0);
        let f = exp2(stops);
        var o = c * f;
        let lo = l * f;
        o = vec3<f32>(lo) + (o - vec3<f32>(lo)) * (1.0 + 0.5 * clamp(stops, -1.0, 1.0));
        textureStore(dst_tex, p, vec4<f32>(max(o, vec3<f32>(0.0)), px.a));
        return;
    }

    // Natural: luminance-only local contrast
    stops = clamp(stops, -2.0, 2.0);
    textureStore(dst_tex, p, vec4<f32>(c * exp2(stops), px.a));
}
