// Pre-geometry oriented pixel-space MaskEvaluator WGSL compute shaders
// (Design Rule 5: exact mirror of `masks.rs` CPU).
//
// Entry points:
//   - `eval_shape`: evaluates Full, Linear, Radial (Plain & Bell), ColorRange,
//     LuminanceRange, and optional Tone/Color `similarityMask` selectivity.
//   - `sample_external`: bilinearly resamples an external R32F mask (Brush / Subject /
//     People / Select / Face) to the target mask size.
//   - `compose_component`: boolean Add (`max`), Subtract (`acc * (1 - m)`),
//     Intersect (`acc * m`), plus per-component `is_inverted` and first-component semantics.
//   - `gauss_h` / `gauss_v`: separable 1D FIR Gaussian feathering (up to radius 64).
//   - `guided_prep`, `guided_box_h`, `guided_box_v`, `guided_solve`, `guided_apply`:
//     joint self-guided mask upsampling from proxy resolution to full resolution.

struct ShapeUniforms {
    // [kind: 0=full, 1=linear, 2=radial_plain, 3=radial_bell, 4=color_range, 5=luma_range,
    //  width, height, has_selectivity (0/1)]
    info: vec4<f32>,
    // linear: [start_x, start_y, end_x, end_y]
    // radial: [cx_px, cy_px, cos_a, sin_a]
    // color_range: [hue_deg, width_deg, smoothness, 0]
    // luma_range: [low, high, softness, 0]
    p0: vec4<f32>,
    // radial_plain: [inv_rx, inv_ry, inner, inv_span]
    // radial_bell:  [inv_rx, inv_ry, a, p]
    p1: vec4<f32>,
    // selectivity reference linear RGB: [ref_r, ref_g, ref_b, 0]
    sel_ref: vec4<f32>,
    // selectivity params: [tone_half, tone_exp, color_half, 0]
    sel_params: vec4<f32>,
    // selectivity blend: [tone_blend, color_blend, 0, 0]
    sel_blend: vec4<f32>,
};

struct ComposeUniforms {
    // [mode: 0=add, 1=subtract, 2=intersect; is_first (0/1); is_inverted (0/1); width]
    cfg: vec4<u32>,
    // [height, invert_final (0/1), 0, 0]
    extra: vec4<u32>,
};

struct GaussUniforms {
    // [width, height, radius, 0]
    info: vec4<u32>,
    // Packed weights w[0..=64] (17 vec4s = 68 floats)
    weights: array<vec4<f32>, 17>,
};

struct GuidedUpsampleUniforms {
    // [proxy_w, proxy_h, full_w, full_h]
    sizes: vec4<u32>,
    // [radius_px, eps, 0.0, 0.0]
    params: vec4<f32>,
};

const LUMA: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);
const PI: f32 = 3.14159265359;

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

fn encode_display(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        encode_display_scalar(c.x),
        encode_display_scalar(c.y),
        encode_display_scalar(c.z),
    );
}

fn cbrt_signed(x: f32) -> f32 {
    let mag = pow(abs(x), 1.0 / 3.0);
    return select(-mag, mag, x >= 0.0);
}

fn to_oklab(c: vec3<f32>) -> vec3<f32> {
    let l = cbrt_signed(0.4122214708 * c.r + 0.5363325363 * c.g + 0.0514459929 * c.b);
    let m = cbrt_signed(0.2119034982 * c.r + 0.6806995451 * c.g + 0.1073969566 * c.b);
    let s = cbrt_signed(0.0883024619 * c.r + 0.2817188376 * c.g + 0.6299787005 * c.b);
    return vec3<f32>(
        0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
        1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
        0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
    );
}

fn ok_hue_deg(lab: vec3<f32>) -> f32 {
    let c = length(lab.yz);
    if (c <= 1e-6) {
        return 0.0;
    }
    var deg = atan2(lab.z, lab.y) * 57.29577951;
    if (deg < 0.0) {
        deg = deg + 360.0;
    }
    return deg;
}

fn similarity_weight(rgb: vec3<f32>, ref_rgb: vec3<f32>, params: vec4<f32>, blend: vec4<f32>) -> f32 {
    let c = encode_display(max(rgb, vec3<f32>(0.0)));
    let r = encode_display(max(ref_rgb, vec3<f32>(0.0)));
    let mc = (c.r + c.g + c.b) / 3.0;
    let mr = (r.r + r.g + r.b) / 3.0;
    let tone = 1.0 / (1.0 + pow(max(abs(mc - mr) / max(params.x, 1e-6), 0.0), params.y));
    let dc = length((c - vec3<f32>(mc)) - (r - vec3<f32>(mr))) / max(params.z, 1e-6);
    let colour = 1.0 / (1.0 + dc * dc);
    return mix(1.0, tone, blend.x) * mix(1.0, colour, blend.y);
}

@group(0) @binding(0) var<uniform> shape_u: ShapeUniforms;
@group(0) @binding(1) var picture_tex: texture_2d<f32>;
@group(0) @binding(2) var original_tex: texture_2d<f32>;
@group(0) @binding(3) var mask_out: texture_storage_2d<r32float, write>;

@compute @workgroup_size(16, 16)
fn eval_shape(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = u32(shape_u.info.y);
    let h = u32(shape_u.info.z);
    if (id.x >= w || id.y >= h) {
        return;
    }
    let coord = vec2<i32>(i32(id.x), i32(id.y));
    let px = f32(id.x) + 0.5;
    let py = f32(id.y) + 0.5;
    let uv = vec2<f32>(px / shape_u.info.y, py / shape_u.info.z);
    let kind = i32(shape_u.info.x + 0.5);

    var m = 0.0;
    if (kind == 0) {
        // Full
        m = 1.0;
    } else if (kind == 1) {
        // Linear gradient in oriented pixel space (matches Swift CILinearGradient;
        // iso-contours are strictly perpendicular to the pixel-space start->end axis).
        let start_px = shape_u.p0.xy * shape_u.info.yz;
        let end_px = shape_u.p0.zw * shape_u.info.yz;
        let d = end_px - start_px;
        let len2 = max(dot(d, d), 1e-6);
        let t = clamp(dot(vec2<f32>(px, py) - start_px, d) / len2, 0.0, 1.0);
        m = 1.0 - t;
    } else if (kind == 2) {
        // Radial plain
        let d = vec2<f32>(px, py) - shape_u.p0.xy;
        let q = vec2<f32>(
            d.x * shape_u.p0.z + d.y * shape_u.p0.w,
            -d.x * shape_u.p0.w + d.y * shape_u.p0.z,
        ) * shape_u.p1.xy;
        let u = length(q);
        let inner = shape_u.p1.z;
        if (u <= inner) {
            m = 1.0;
        } else if (u >= 1.0) {
            m = 0.0;
        } else {
            m = clamp(1.0 - (u - inner) * shape_u.p1.w, 0.0, 1.0);
        }
    } else if (kind == 3) {
        // Radial Bell (Control Point)
        let d = vec2<f32>(px, py) - shape_u.p0.xy;
        let q = vec2<f32>(
            d.x * shape_u.p0.z + d.y * shape_u.p0.w,
            -d.x * shape_u.p0.w + d.y * shape_u.p0.z,
        ) * shape_u.p1.xy;
        let u = length(q);
        m = 1.0 / (1.0 + pow(max(u / shape_u.p1.z, 1e-6), shape_u.p1.w));
    } else if (kind == 4) {
        // ColorRange (OKLCh hue wedge)
        let rgb = textureLoad(picture_tex, coord, 0).rgb;
        let lab = to_oklab(rgb);
        let chroma = length(lab.yz);
        let h_deg = ok_hue_deg(lab);
        let diff_raw = (h_deg - shape_u.p0.x + 540.0) % 360.0 - 180.0;
        let d_ang = abs(diff_raw);
        let core = max(shape_u.p0.y, 1.0) * 0.5;
        let feather = max(shape_u.p0.y * shape_u.p0.z / 100.0, 0.5);
        var w_hue = 0.0;
        if (d_ang <= core) {
            w_hue = 1.0;
        } else if (d_ang < core + feather) {
            w_hue = 0.5 * (1.0 + cos(PI * (d_ang - core) / feather));
        }
        m = w_hue * sstep(0.01, 0.05, chroma);
    } else if (kind == 5) {
        // LuminanceRange
        let rgb = textureLoad(picture_tex, coord, 0).rgb;
        let y = encode_display_scalar(max(dot(rgb, LUMA), 0.0));
        let soft = max(shape_u.p0.z, 1e-3);
        m = sstep(shape_u.p0.x - soft, shape_u.p0.x, y) * (1.0 - sstep(shape_u.p0.y, shape_u.p0.y + soft, y));
    }

    if (shape_u.info.w > 0.5) {
        let orig_rgb = textureLoad(original_tex, coord, 0).rgb;
        m = m * similarity_weight(orig_rgb, shape_u.sel_ref.rgb, shape_u.sel_params, shape_u.sel_blend);
    }

    textureStore(mask_out, coord, vec4<f32>(clamp(m, 0.0, 1.0), 0.0, 0.0, 1.0));
}

// ---- External mask bilinear resampling -------------------------------------------

@group(0) @binding(0) var ext_src: texture_2d<f32>;
@group(0) @binding(1) var ext_dst: texture_storage_2d<r32float, write>;

@compute @workgroup_size(16, 16)
fn sample_external(@builtin(global_invocation_id) id: vec3<u32>) {
    let dst_size = textureDimensions(ext_dst);
    if (id.x >= dst_size.x || id.y >= dst_size.y) {
        return;
    }
    let src_size = textureDimensions(ext_src);
    let fx = (f32(id.x) + 0.5) * f32(src_size.x) / f32(dst_size.x) - 0.5;
    let fy = (f32(id.y) + 0.5) * f32(src_size.y) / f32(dst_size.y) - 0.5;
    let x0 = i32(floor(fx));
    let y0 = i32(floor(fy));
    let tx = fx - f32(x0);
    let ty = fy - f32(y0);
    let hi = vec2<i32>(i32(src_size.x) - 1, i32(src_size.y) - 1);
    let c00 = textureLoad(ext_src, clamp(vec2<i32>(x0, y0), vec2<i32>(0), hi), 0).r;
    let c10 = textureLoad(ext_src, clamp(vec2<i32>(x0 + 1, y0), vec2<i32>(0), hi), 0).r;
    let c01 = textureLoad(ext_src, clamp(vec2<i32>(x0, y0 + 1), vec2<i32>(0), hi), 0).r;
    let c11 = textureLoad(ext_src, clamp(vec2<i32>(x0 + 1, y0 + 1), vec2<i32>(0), hi), 0).r;
    let v = mix(mix(c00, c10, tx), mix(c01, c11, tx), ty);
    textureStore(ext_dst, vec2<i32>(i32(id.x), i32(id.y)), vec4<f32>(clamp(v, 0.0, 1.0), 0.0, 0.0, 1.0));
}

// ---- Boolean component composition -----------------------------------------------

@group(0) @binding(0) var<uniform> comp_u: ComposeUniforms;
@group(0) @binding(1) var acc_in: texture_2d<f32>;
@group(0) @binding(2) var comp_in: texture_2d<f32>;
@group(0) @binding(3) var acc_out: texture_storage_2d<r32float, write>;

@compute @workgroup_size(16, 16)
fn compose_component(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= comp_u.cfg.w || id.y >= comp_u.extra.x) {
        return;
    }
    let coord = vec2<i32>(i32(id.x), i32(id.y));
    var m = textureLoad(comp_in, coord, 0).r;
    if (comp_u.cfg.z != 0u) {
        m = 1.0 - m;
    }
    var out_v = 0.0;
    if (comp_u.cfg.y != 0u) {
        // First component: Add starts from m; Subtract/Intersect start from 0.
        out_v = select(0.0, m, comp_u.cfg.x == 0u);
    } else {
        let cur = textureLoad(acc_in, coord, 0).r;
        if (comp_u.cfg.x == 0u) {
            out_v = max(cur, m);
        } else if (comp_u.cfg.x == 1u) {
            out_v = cur * (1.0 - m);
        } else {
            out_v = cur * m;
        }
    }
    if (comp_u.extra.y != 0u) {
        out_v = 1.0 - out_v;
    }
    textureStore(acc_out, coord, vec4<f32>(clamp(out_v, 0.0, 1.0), 0.0, 0.0, 1.0));
}

// ---- Separable 1D FIR Gaussian feather -------------------------------------------

@group(0) @binding(0) var<uniform> gauss_u: GaussUniforms;
@group(0) @binding(1) var gauss_src: texture_2d<f32>;
@group(0) @binding(2) var gauss_dst: texture_storage_2d<r32float, write>;

fn gauss_weight(idx: u32) -> f32 {
    let v = gauss_u.weights[idx >> 2u];
    let lane = idx & 3u;
    if (lane == 0u) { return v.x; }
    if (lane == 1u) { return v.y; }
    if (lane == 2u) { return v.z; }
    return v.w;
}

@compute @workgroup_size(16, 16)
fn gauss_h(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = i32(gauss_u.info.x);
    let h = i32(gauss_u.info.y);
    if (i32(id.x) >= w || i32(id.y) >= h) {
        return;
    }
    let rad = i32(gauss_u.info.z);
    let y = i32(id.y);
    var sum = textureLoad(gauss_src, vec2<i32>(i32(id.x), y), 0).r * gauss_weight(0u);
    for (var k = 1; k <= rad; k = k + 1) {
        let wt = gauss_weight(u32(k));
        let xl = clamp(i32(id.x) - k, 0, w - 1);
        let xr = clamp(i32(id.x) + k, 0, w - 1);
        sum = sum + (textureLoad(gauss_src, vec2<i32>(xl, y), 0).r + textureLoad(gauss_src, vec2<i32>(xr, y), 0).r) * wt;
    }
    textureStore(gauss_dst, vec2<i32>(i32(id.x), y), vec4<f32>(clamp(sum, 0.0, 1.0), 0.0, 0.0, 1.0));
}

@compute @workgroup_size(16, 16)
fn gauss_v(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = i32(gauss_u.info.x);
    let h = i32(gauss_u.info.y);
    if (i32(id.x) >= w || i32(id.y) >= h) {
        return;
    }
    let rad = i32(gauss_u.info.z);
    let x = i32(id.x);
    var sum = textureLoad(gauss_src, vec2<i32>(x, i32(id.y)), 0).r * gauss_weight(0u);
    for (var k = 1; k <= rad; k = k + 1) {
        let wt = gauss_weight(u32(k));
        let yu = clamp(i32(id.y) - k, 0, h - 1);
        let yd = clamp(i32(id.y) + k, 0, h - 1);
        sum = sum + (textureLoad(gauss_src, vec2<i32>(x, yu), 0).r + textureLoad(gauss_src, vec2<i32>(x, yd), 0).r) * wt;
    }
    textureStore(gauss_dst, vec2<i32>(x, i32(id.y)), vec4<f32>(clamp(sum, 0.0, 1.0), 0.0, 0.0, 1.0));
}

// ---- Joint Self-Guided Mask Upsampling -------------------------------------------

@group(0) @binding(0) var<uniform> gu: GuidedUpsampleUniforms;
@group(0) @binding(1) var gu_tex_a: texture_2d<f32>;
@group(0) @binding(2) var gu_tex_b: texture_2d<f32>;
@group(0) @binding(3) var gu_out: texture_storage_2d<rgba32float, write>;

// Step 1: Downsample full-res RGB guide (`gu_tex_a`) to proxy size and pack
// (I, p, I*p, I*I) using proxy mask (`gu_tex_b`).
@compute @workgroup_size(16, 16)
fn guided_prep(@builtin(global_invocation_id) id: vec3<u32>) {
    let pw = gu.sizes.x;
    let ph = gu.sizes.y;
    if (id.x >= pw || id.y >= ph) {
        return;
    }
    let fw = gu.sizes.z;
    let fh = gu.sizes.w;
    let fx = (f32(id.x) + 0.5) * f32(fw) / f32(pw) - 0.5;
    let fy = (f32(id.y) + 0.5) * f32(fh) / f32(ph) - 0.5;
    let x0 = i32(floor(fx));
    let y0 = i32(floor(fy));
    let tx = fx - f32(x0);
    let ty = fy - f32(y0);
    let hi = vec2<i32>(i32(fw) - 1, i32(fh) - 1);
    let rgb00 = textureLoad(gu_tex_a, clamp(vec2<i32>(x0, y0), vec2<i32>(0), hi), 0).rgb;
    let rgb10 = textureLoad(gu_tex_a, clamp(vec2<i32>(x0 + 1, y0), vec2<i32>(0), hi), 0).rgb;
    let rgb01 = textureLoad(gu_tex_a, clamp(vec2<i32>(x0, y0 + 1), vec2<i32>(0), hi), 0).rgb;
    let rgb11 = textureLoad(gu_tex_a, clamp(vec2<i32>(x0 + 1, y0 + 1), vec2<i32>(0), hi), 0).rgb;
    let rgb = mix(mix(rgb00, rgb10, tx), mix(rgb01, rgb11, tx), ty);
    let I = encode_display_scalar(max(dot(rgb, LUMA), 0.0));
    let p = textureLoad(gu_tex_b, vec2<i32>(i32(id.x), i32(id.y)), 0).r;
    textureStore(gu_out, vec2<i32>(i32(id.x), i32(id.y)), vec4<f32>(I, p, I * p, I * I));
}

// Step 2a/2b: Separable box filter on RGBA32F (gu_tex_a -> gu_out).
@compute @workgroup_size(16, 16)
fn guided_box_h(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = i32(gu.sizes.x);
    let h = i32(gu.sizes.y);
    if (i32(id.x) >= w || i32(id.y) >= h) {
        return;
    }
    let rad = max(i32(gu.params.x + 0.5), 1);
    let x = i32(id.x);
    let y = i32(id.y);
    let x0 = max(x - rad, 0);
    let x1 = min(x + rad, w - 1);
    var sum = vec4<f32>(0.0);
    for (var ix = x0; ix <= x1; ix = ix + 1) {
        sum = sum + textureLoad(gu_tex_a, vec2<i32>(ix, y), 0);
    }
    textureStore(gu_out, vec2<i32>(x, y), sum / f32(x1 - x0 + 1));
}

@compute @workgroup_size(16, 16)
fn guided_box_v(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = i32(gu.sizes.x);
    let h = i32(gu.sizes.y);
    if (i32(id.x) >= w || i32(id.y) >= h) {
        return;
    }
    let rad = max(i32(gu.params.x + 0.5), 1);
    let x = i32(id.x);
    let y = i32(id.y);
    let y0 = max(y - rad, 0);
    let y1 = min(y + rad, h - 1);
    var sum = vec4<f32>(0.0);
    for (var iy = y0; iy <= y1; iy = iy + 1) {
        sum = sum + textureLoad(gu_tex_a, vec2<i32>(x, iy), 0);
    }
    textureStore(gu_out, vec2<i32>(x, y), sum / f32(y1 - y0 + 1));
}

// Step 3: Solve linear coefficients (a, b) from box-averaged moments (`gu_tex_a`).
@compute @workgroup_size(16, 16)
fn guided_solve(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = gu.sizes.x;
    let h = gu.sizes.y;
    if (id.x >= w || id.y >= h) {
        return;
    }
    let m = textureLoad(gu_tex_a, vec2<i32>(i32(id.x), i32(id.y)), 0);
    let mean_i = m.x;
    let mean_p = m.y;
    let corr_ip = m.z;
    let corr_ii = m.w;
    let var_i = max(corr_ii - mean_i * mean_i, 0.0);
    let cov_ip = corr_ip - mean_i * mean_p;
    let a = cov_ip / (var_i + gu.params.y);
    let b = mean_p - a * mean_i;
    textureStore(gu_out, vec2<i32>(i32(id.x), i32(id.y)), vec4<f32>(a, b, 0.0, 0.0));
}

// Step 4: Bilinearly upsample smoothed (mean_a, mean_b) (`gu_tex_b`) and apply to
// full-resolution RGB guide (`gu_tex_a`), writing R32F output (`gu_r32_out`).
@group(0) @binding(3) var gu_r32_out: texture_storage_2d<r32float, write>;

@compute @workgroup_size(16, 16)
fn guided_apply(@builtin(global_invocation_id) id: vec3<u32>) {
    let fw = gu.sizes.z;
    let fh = gu.sizes.w;
    if (id.x >= fw || id.y >= fh) {
        return;
    }
    let pw = gu.sizes.x;
    let ph = gu.sizes.y;
    let fx = (f32(id.x) + 0.5) * f32(pw) / f32(fw) - 0.5;
    let fy = (f32(id.y) + 0.5) * f32(ph) / f32(fh) - 0.5;
    let x0 = i32(floor(fx));
    let y0 = i32(floor(fy));
    let tx = fx - f32(x0);
    let ty = fy - f32(y0);
    let hi = vec2<i32>(i32(pw) - 1, i32(ph) - 1);
    let c00 = textureLoad(gu_tex_b, clamp(vec2<i32>(x0, y0), vec2<i32>(0), hi), 0).xy;
    let c10 = textureLoad(gu_tex_b, clamp(vec2<i32>(x0 + 1, y0), vec2<i32>(0), hi), 0).xy;
    let c01 = textureLoad(gu_tex_b, clamp(vec2<i32>(x0, y0 + 1), vec2<i32>(0), hi), 0).xy;
    let c11 = textureLoad(gu_tex_b, clamp(vec2<i32>(x0 + 1, y0 + 1), vec2<i32>(0), hi), 0).xy;
    let ab = mix(mix(c00, c10, tx), mix(c01, c11, tx), ty);
    let rgb = textureLoad(gu_tex_a, vec2<i32>(i32(id.x), i32(id.y)), 0).rgb;
    let I = encode_display_scalar(max(dot(rgb, LUMA), 0.0));
    let q = clamp(ab.x * I + ab.y, 0.0, 1.0);
    textureStore(gu_r32_out, vec2<i32>(i32(id.x), i32(id.y)), vec4<f32>(q, 0.0, 0.0, 1.0));
}

// ---- GPU 1-Workgroup Selective Reference Patch Reduction -------------------------
// Computes the exact mean positive linear RGB over `[x0..x0+pw, y0..y0+ph)` into a
// 16-byte storage buffer that is copied directly into `ShapeUniforms.sel_ref` on GPU
// (zero CPU readbacks / zero `device.poll(Wait)` stalls!).

struct RefPatchUniforms {
    // [x0, y0, pw, ph]
    rect: vec4<u32>,
};

@group(0) @binding(0) var<uniform> rp_u: RefPatchUniforms;
@group(0) @binding(1) var rp_tex: texture_2d<f32>;
@group(0) @binding(2) var<storage, read_write> rp_out: array<vec4<f32>, 1>;

var<workgroup> rp_sum: array<vec3<f32>, 256>;

@compute @workgroup_size(256, 1, 1)
fn sample_ref_patch(@builtin(local_invocation_index) lid: u32) {
    let x0 = rp_u.rect.x;
    let y0 = rp_u.rect.y;
    let pw = rp_u.rect.z;
    let ph = rp_u.rect.w;
    let total = pw * ph;

    var acc = vec3<f32>(0.0);
    for (var idx = lid; idx < total; idx = idx + 256u) {
        let lx = idx % pw;
        let ly = idx / pw;
        let p = textureLoad(rp_tex, vec2<i32>(i32(x0 + lx), i32(y0 + ly)), 0).rgb;
        acc = acc + max(p, vec3<f32>(0.0));
    }

    rp_sum[lid] = acc;
    workgroupBarrier();

    var stride: u32 = 128u;
    loop {
        if (stride == 0u) {
            break;
        }
        if (lid < stride) {
            rp_sum[lid] = rp_sum[lid] + rp_sum[lid + stride];
        }
        workgroupBarrier();
        stride = stride >> 1u;
    }

    if (lid == 0u) {
        let inv = 1.0 / f32(max(total, 1u));
        rp_out[0] = vec4<f32>(rp_sum[0] * inv, 0.0);
    }
}
