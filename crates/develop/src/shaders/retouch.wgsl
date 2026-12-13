// WGSL compute kernels for Retouch (Clone & normalized-convolution Heal) and
// 3-band frequency-separation skin Smoothing (Design Rule 5: exact mirror of `retouch.rs`).

struct RetouchUniforms {
    // [width, height, dx_px, dy_px]
    geom: vec4<f32>,
    // [amount (0..1), texture (0..1), opacity (0..1), 0.0]
    params: vec4<f32>,
};

struct BlurUniforms {
    // [width, height, radius, 0]
    info: vec4<u32>,
    // Packed weights w[0..=64] (17 vec4s)
    weights: array<vec4<f32>, 17>,
};

struct ResampleUniforms {
    // [src_w, src_h, dst_w, dst_h]
    sizes: vec4<u32>,
};

fn sstep(e0: f32, e1: f32, x: f32) -> f32 {
    let d = e1 - e0;
    if (abs(d) < 1e-7) {
        return select(0.0, 1.0, x >= e1);
    }
    let t = clamp((x - e0) / d, 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

fn encode_display_scalar(c: f32) -> f32 {
    let a = abs(c);
    let lo = a * 12.92;
    let hi = 1.055 * pow(max(a, 1e-12), 1.0 / 2.4) - 0.055;
    let mag = select(hi, lo, a <= 0.0031308);
    return select(-mag, mag, c >= 0.0);
}

fn decode_display_scalar(c: f32) -> f32 {
    let a = abs(c);
    let lo = a / 12.92;
    let hi = pow((a + 0.055) / 1.055, 2.4);
    let mag = select(hi, lo, a <= 0.04045);
    return select(-mag, mag, c >= 0.0);
}

fn encode_display(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        encode_display_scalar(c.x),
        encode_display_scalar(c.y),
        encode_display_scalar(c.z),
    );
}

fn decode_display(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        decode_display_scalar(c.x),
        decode_display_scalar(c.y),
        decode_display_scalar(c.z),
    );
}

fn sample_rgba_bilinear(tex: texture_2d<f32>, w: i32, h: i32, fx: f32, fy: f32) -> vec4<f32> {
    let x0 = i32(floor(fx));
    let y0 = i32(floor(fy));
    let tx = fx - f32(x0);
    let ty = fy - f32(y0);
    let hi = vec2<i32>(w - 1, h - 1);
    let c00 = textureLoad(tex, clamp(vec2<i32>(x0, y0), vec2<i32>(0), hi), 0);
    let c10 = textureLoad(tex, clamp(vec2<i32>(x0 + 1, y0), vec2<i32>(0), hi), 0);
    let c01 = textureLoad(tex, clamp(vec2<i32>(x0, y0 + 1), vec2<i32>(0), hi), 0);
    let c11 = textureLoad(tex, clamp(vec2<i32>(x0 + 1, y0 + 1), vec2<i32>(0), hi), 0);
    return mix(mix(c00, c10, tx), mix(c01, c11, tx), ty);
}

// ---- Clone / Shift + Masked Outside Weight ---------------------------------------

@group(0) @binding(0) var<uniform> ru: RetouchUniforms;
@group(0) @binding(1) var img_tex: texture_2d<f32>;
@group(0) @binding(2) var mask_tex: texture_2d<f32>;
@group(0) @binding(3) var dst_a: texture_storage_2d<rgba32float, write>;
@group(0) @binding(4) var dst_b: texture_storage_2d<rgba32float, write>;

@compute @workgroup_size(16, 16)
fn clone_shift(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = u32(ru.geom.x);
    let h = u32(ru.geom.y);
    if (id.x >= w || id.y >= h) {
        return;
    }
    let sx = f32(id.x) + ru.geom.z;
    let sy = f32(id.y) + ru.geom.w;
    let shifted = sample_rgba_bilinear(img_tex, i32(w), i32(h), sx, sy);
    textureStore(dst_a, vec2<i32>(i32(id.x), i32(id.y)), shifted);
}

@compute @workgroup_size(16, 16)
fn heal_prep(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = u32(ru.geom.x);
    let h = u32(ru.geom.y);
    if (id.x >= w || id.y >= h) {
        return;
    }
    let coord = vec2<i32>(i32(id.x), i32(id.y));
    let sx = f32(id.x) + ru.geom.z;
    let sy = f32(id.y) + ru.geom.w;
    let shifted = sample_rgba_bilinear(img_tex, i32(w), i32(h), sx, sy);
    let orig = textureLoad(img_tex, coord, 0);
    let m = clamp(textureLoad(mask_tex, coord, 0).r, 0.0, 1.0);
    let outside = 1.0 - m;
    textureStore(dst_a, coord, shifted);
    textureStore(dst_b, coord, vec4<f32>(orig.rgb * outside, outside));
}

// ---- Bilinear RGBA Resample (for proxy-scale membrane blur) ----------------------

@group(0) @binding(0) var<uniform> res_u: ResampleUniforms;
@group(0) @binding(1) var res_src: texture_2d<f32>;
@group(0) @binding(2) var res_dst: texture_storage_2d<rgba32float, write>;

@compute @workgroup_size(16, 16)
fn resample_rgba(@builtin(global_invocation_id) id: vec3<u32>) {
    let dw = res_u.sizes.z;
    let dh = res_u.sizes.w;
    if (id.x >= dw || id.y >= dh) {
        return;
    }
    let sw = res_u.sizes.x;
    let sh = res_u.sizes.y;
    let fx = (f32(id.x) + 0.5) * f32(sw) / f32(dw) - 0.5;
    let fy = (f32(id.y) + 0.5) * f32(sh) / f32(dh) - 0.5;
    let v = sample_rgba_bilinear(res_src, i32(sw), i32(sh), fx, fy);
    textureStore(res_dst, vec2<i32>(i32(id.x), i32(id.y)), v);
}

// ---- Separable RGBA32F Gaussian Blur ---------------------------------------------

@group(0) @binding(0) var<uniform> bu: BlurUniforms;
@group(0) @binding(1) var blur_src: texture_2d<f32>;
@group(0) @binding(2) var blur_dst: texture_storage_2d<rgba32float, write>;

fn blur_weight(idx: u32) -> f32 {
    let v = bu.weights[idx >> 2u];
    let lane = idx & 3u;
    if (lane == 0u) { return v.x; }
    if (lane == 1u) { return v.y; }
    if (lane == 2u) { return v.z; }
    return v.w;
}

@compute @workgroup_size(16, 16)
fn blur_rgba_h(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = i32(bu.info.x);
    let h = i32(bu.info.y);
    if (i32(id.x) >= w || i32(id.y) >= h) {
        return;
    }
    let rad = i32(bu.info.z);
    let y = i32(id.y);
    var sum = textureLoad(blur_src, vec2<i32>(i32(id.x), y), 0) * blur_weight(0u);
    for (var k = 1; k <= rad; k = k + 1) {
        let wt = blur_weight(u32(k));
        let xl = clamp(i32(id.x) - k, 0, w - 1);
        let xr = clamp(i32(id.x) + k, 0, w - 1);
        sum = sum + (textureLoad(blur_src, vec2<i32>(xl, y), 0) + textureLoad(blur_src, vec2<i32>(xr, y), 0)) * wt;
    }
    textureStore(blur_dst, vec2<i32>(i32(id.x), y), sum);
}

@compute @workgroup_size(16, 16)
fn blur_rgba_v(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = i32(bu.info.x);
    let h = i32(bu.info.y);
    if (i32(id.x) >= w || i32(id.y) >= h) {
        return;
    }
    let rad = i32(bu.info.z);
    let x = i32(id.x);
    var sum = textureLoad(blur_src, vec2<i32>(x, i32(id.y)), 0) * blur_weight(0u);
    for (var k = 1; k <= rad; k = k + 1) {
        let wt = blur_weight(u32(k));
        let yu = clamp(i32(id.y) - k, 0, h - 1);
        let yd = clamp(i32(id.y) + k, 0, h - 1);
        sum = sum + (textureLoad(blur_src, vec2<i32>(x, yu), 0) + textureLoad(blur_src, vec2<i32>(x, yd), 0)) * wt;
    }
    textureStore(blur_dst, vec2<i32>(x, i32(id.y)), sum);
}

// ---- Heal Compose (2-Scale Normalized Convolution Proxy Membrane) ----------------

@group(0) @binding(0) var<uniform> hc_u: RetouchUniforms;
@group(0) @binding(1) var hc_shifted: texture_2d<f32>;
@group(0) @binding(2) var hc_shifted_low1: texture_2d<f32>;
@group(0) @binding(3) var hc_num_den1: texture_2d<f32>;
@group(0) @binding(4) var hc_shifted_low2: texture_2d<f32>;
@group(0) @binding(5) var hc_num_den2: texture_2d<f32>;
@group(0) @binding(6) var hc_out: texture_storage_2d<rgba32float, write>;

@compute @workgroup_size(16, 16)
fn heal_compose(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = u32(hc_u.geom.x);
    let h = u32(hc_u.geom.y);
    if (id.x >= w || id.y >= h) {
        return;
    }
    let coord = vec2<i32>(i32(id.x), i32(id.y));
    let shifted = textureLoad(hc_shifted, coord, 0);
    let sl1 = textureLoad(hc_shifted_low1, coord, 0).rgb;
    let nd1 = textureLoad(hc_num_den1, coord, 0);
    let sl2 = textureLoad(hc_shifted_low2, coord, 0).rgb;
    let nd2 = textureLoad(hc_num_den2, coord, 0);

    let w1 = sstep(0.05, 0.25, nd1.a);
    let w2 = sstep(0.02, 0.20, nd2.a);
    let t_low2 = mix(sl2, nd2.rgb / max(nd2.a, 1e-4), w2);
    let t_low1 = nd1.rgb / max(nd1.a, 1e-4);
    let target_low = mix(t_low2, t_low1, w1);
    let source_low = mix(sl2, sl1, w1);
    let out_rgb = max(target_low + (shifted.rgb - source_low), vec3<f32>(0.0));
    textureStore(hc_out, coord, vec4<f32>(out_rgb, shifted.a));
}

// ---- 3-Band Frequency-Separation Skin Smoothing ----------------------------------

@group(0) @binding(0) var<uniform> sm_u: RetouchUniforms;
@group(0) @binding(1) var sm_src: texture_2d<f32>;
@group(0) @binding(2) var sm_fine: texture_2d<f32>;
@group(0) @binding(3) var sm_coarse: texture_2d<f32>;
@group(0) @binding(4) var sm_out: texture_storage_2d<rgba32float, write>;

@compute @workgroup_size(16, 16)
fn smooth_3band(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = u32(sm_u.geom.x);
    let h = u32(sm_u.geom.y);
    if (id.x >= w || id.y >= h) {
        return;
    }
    let coord = vec2<i32>(i32(id.x), i32(id.y));
    let s = textureLoad(sm_src, coord, 0);
    let f_px = textureLoad(sm_fine, coord, 0);
    let k_px = textureLoad(sm_coarse, coord, 0);
    let c = encode_display(s.rgb);
    let f = encode_display(f_px.rgb);
    let k = encode_display(k_px.rgb);
    let amt = sm_u.params.x;
    let tex = sm_u.params.y;
    let o = k + (f - k) * (1.0 - amt) + (c - f) * (1.0 - amt * (1.0 - tex));
    textureStore(sm_out, coord, vec4<f32>(decode_display(o), s.a));
}
