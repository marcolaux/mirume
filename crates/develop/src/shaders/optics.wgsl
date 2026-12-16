// Stage 1 Optics & Geometry compute shaders (`lens_correct` and `geometry_warp`).
// Exact GPU mirror of `optics.rs` (`apply_lens_cpu` and `apply_geometry_cpu`).

struct OpticsUniforms {
    // Lens section
    // [src_w, src_h, enable_dng_warp (0/1), enable_dng_vig (0/1)]
    lens_dims: vec4<f32>,
    // [manual_k, ca_r_scale, ca_b_scale, manual_falloff_ev]
    manual: vec4<f32>,
    // [dng_warp_cx, dng_warp_cy, dng_vig_cx, dng_vig_cy] (normalised 0..1)
    centers: vec4<f32>,
    // DNG FixVignetteRadial [k0, k1, k2, k3]
    vig0: vec4<f32>,
    // DNG FixVignetteRadial [k4, 0, 0, 0]
    vig1: vec4<f32>,
    // DNG WarpRectilinear per-channel radial [kr0, kr1, kr2, kr3] for R, G, B
    warp_rad_r: vec4<f32>,
    warp_rad_g: vec4<f32>,
    warp_rad_b: vec4<f32>,
    // DNG WarpRectilinear tangential: [kt0_r, kt1_r, kt0_g, kt1_g]
    warp_tan_rg: vec4<f32>,
    // DNG WarpRectilinear tangential: [kt0_b, kt1_b, manual_active (0/1), 0]
    warp_tan_b: vec4<f32>,

    // Geometry section
    // [src_w, src_h, out_w, out_h]
    geom_dims: vec4<f32>,
    // [exif_orient (1..8), quarter_turns (0..3), flip_h (0/1), flip_v (0/1)]
    orient: vec4<f32>,
    // [crop_x, crop_y, crop_w, crop_h] in oriented-turned normalised space
    crop: vec4<f32>,
    // [cos_neg_angle, sin_neg_angle, oriented_w, oriented_h]
    rot: vec4<f32>,
    // Keystone inverse homography (corrected -> uncorrected) rows 0, 1, 2
    // Row 0: [m0, m1, m2, has_keystone (0/1)]
    h0: vec4<f32>,
    // Row 1: [m3, m4, m5, 0]
    h1: vec4<f32>,
    // Row 2: [m6, m7, m8, 0]
    h2: vec4<f32>,
};

@group(0) @binding(0) var<uniform> ou: OpticsUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var dst_tex: texture_storage_2d<rgba32float, write>;

// Cubic convolution weights (Keys 1981, a = -0.5, the "Catmull-Rom" cubic) for
// the four texels around a point `t` of the way from the second to the third.
fn cubic_weights(t: f32) -> vec4<f32> {
    let t2 = t * t;
    let t3 = t2 * t;
    return vec4<f32>(
        -0.5 * t3 + t2 - 0.5 * t,
        1.5 * t3 - 2.5 * t2 + 1.0,
        -1.5 * t3 + 2.0 * t2 + 0.5 * t,
        0.5 * t3 - 0.5 * t2,
    );
}

fn cubic_row(tex: texture_2d<f32>, i: vec2<i32>, dy: i32, hi: vec2<i32>, w: vec4<f32>) -> vec4<f32> {
    let c0 = textureLoad(tex, clamp(i + vec2<i32>(-1, dy), vec2<i32>(0), hi), 0);
    let c1 = textureLoad(tex, clamp(i + vec2<i32>(0, dy), vec2<i32>(0), hi), 0);
    let c2 = textureLoad(tex, clamp(i + vec2<i32>(1, dy), vec2<i32>(0), hi), 0);
    let c3 = textureLoad(tex, clamp(i + vec2<i32>(2, dy), vec2<i32>(0), hi), 0);
    return c0 * w.x + c1 * w.y + c2 * w.z + c3 * w.w;
}

// What a warp reads at `px`: bicubic over 4×4 texels, kept within the range of
// the four nearest so an edge gets no over- or undershoot (in scene-linear
// light a highlight's undershoot would be a black rim). A point on a texel's
// centre returns that texel untouched. Mirrors `sample_rgba_cubic_cpu`.
fn sample_rgba_cubic(tex: texture_2d<f32>, px: vec2<f32>, size: vec2<f32>) -> vec4<f32> {
    let clamped = clamp(px, vec2<f32>(0.5), size - vec2<f32>(0.5));
    let f = clamped - vec2<f32>(0.5);
    let i = vec2<i32>(floor(f));
    let t = f - floor(f);
    let hi = vec2<i32>(size) - vec2<i32>(1);
    let c00 = textureLoad(tex, clamp(i, vec2<i32>(0), hi), 0);
    if (t.x == 0.0 && t.y == 0.0) {
        return c00;
    }
    let c10 = textureLoad(tex, clamp(i + vec2<i32>(1, 0), vec2<i32>(0), hi), 0);
    let c01 = textureLoad(tex, clamp(i + vec2<i32>(0, 1), vec2<i32>(0), hi), 0);
    let c11 = textureLoad(tex, clamp(i + vec2<i32>(1, 1), vec2<i32>(0), hi), 0);
    let lo = min(min(c00, c10), min(c01, c11));
    let up = max(max(c00, c10), max(c01, c11));
    let wx = cubic_weights(t.x);
    let wy = cubic_weights(t.y);
    let v = cubic_row(tex, i, -1, hi, wx) * wy.x
        + cubic_row(tex, i, 0, hi, wx) * wy.y
        + cubic_row(tex, i, 1, hi, wx) * wy.z
        + cubic_row(tex, i, 2, hi, wx) * wy.w;
    return clamp(v, lo, up);
}

fn dng_warp_coord(p: vec2<f32>, size: vec2<f32>, center_norm: vec2<f32>, rad: vec4<f32>, tan: vec2<f32>) -> vec2<f32> {
    let c = center_norm * size;
    let mx = max(c.x, size.x - c.x);
    let my = max(c.y, size.y - c.y);
    let m = max(length(vec2<f32>(mx, my)), 1e-6);
    let d = (p - c) / m;
    let r2 = dot(d, d);
    let r4 = r2 * r2;
    let r6 = r4 * r2;
    let f = rad.x + rad.y * r2 + rad.z * r4 + rad.w * r6;
    let dx_r = f * d.x;
    let dy_r = f * d.y;
    let dx_t = tan.x * (2.0 * d.x * d.y) + tan.y * (r2 + 2.0 * d.x * d.x);
    let dy_t = tan.y * (2.0 * d.x * d.y) + tan.x * (r2 + 2.0 * d.y * d.y);
    return c + m * vec2<f32>(dx_r + dx_t, dy_r + dy_t);
}

fn manual_warp_coord(p: vec2<f32>, size: vec2<f32>, k: f32, ch_scale: f32) -> vec2<f32> {
    let c = size * 0.5;
    let half_diag = max(length(c), 1.0);
    let d = p - c;
    let r2 = dot(d, d) / (half_diag * half_diag);
    return c + d * ((1.0 - k * r2) * ch_scale);
}

fn dng_vignette_gain(p: vec2<f32>, size: vec2<f32>) -> f32 {
    if (ou.lens_dims.w < 0.5) {
        return 1.0;
    }
    let c = ou.centers.zw * size;
    let mx = max(c.x, size.x - c.x);
    let my = max(c.y, size.y - c.y);
    let m2 = max(mx * mx + my * my, 1e-6);
    let d = p - c;
    let r2 = dot(d, d) / m2;
    let r4 = r2 * r2;
    let r6 = r4 * r2;
    let r8 = r4 * r4;
    let r10 = r8 * r2;
    let g = 1.0 + ou.vig0.x * r2 + ou.vig0.y * r4 + ou.vig0.z * r6 + ou.vig0.w * r8 + ou.vig1.x * r10;
    return max(g, 0.0);
}

@compute @workgroup_size(16, 16)
fn lens_correct(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = ou.lens_dims.xy;
    if (f32(id.x) >= size.x || f32(id.y) >= size.y) {
        return;
    }
    let p = vec2<f32>(f32(id.x) + 0.5, f32(id.y) + 0.5);

    var pr = p;
    var pg = p;
    var pb = p;

    if (ou.warp_tan_b.z > 0.5) {
        pr = manual_warp_coord(pr, size, ou.manual.x, ou.manual.y);
        pg = manual_warp_coord(pg, size, ou.manual.x, 1.0);
        pb = manual_warp_coord(pb, size, ou.manual.x, ou.manual.z);
    }

    if (ou.lens_dims.z > 0.5) {
        pr = dng_warp_coord(pr, size, ou.centers.xy, ou.warp_rad_r, ou.warp_tan_rg.xy);
        pg = dng_warp_coord(pg, size, ou.centers.xy, ou.warp_rad_g, ou.warp_tan_rg.zw);
        pb = dng_warp_coord(pb, size, ou.centers.xy, ou.warp_rad_b, ou.warp_tan_b.xy);
    }

    // One read serves all three colours unless they are moved apart
    // (lateral colour correction).
    let sg = sample_rgba_cubic(src_tex, pg, size);
    var rgb = sg.rgb;
    if (any(pr != pg)) {
        rgb.r = sample_rgba_cubic(src_tex, pr, size).r;
    }
    if (any(pb != pg)) {
        rgb.b = sample_rgba_cubic(src_tex, pb, size).b;
    }

    rgb = rgb * dng_vignette_gain(pg, size);

    if (abs(ou.manual.w) > 1e-6) {
        let c = size * 0.5;
        let half_diag = max(length(c), 1.0);
        let d = p - c;
        let r2 = dot(d, d) / (half_diag * half_diag);
        rgb = rgb * exp2(ou.manual.w * r2 * r2);
    }

    textureStore(dst_tex, vec2<i32>(id.xy), vec4<f32>(rgb, sg.a));
}

fn exif_inv_uv(uv: vec2<f32>, orient: u32) -> vec2<f32> {
    switch orient {
        case 2u: { return vec2<f32>(1.0 - uv.x, uv.y); }
        case 3u: { return vec2<f32>(1.0 - uv.x, 1.0 - uv.y); }
        case 4u: { return vec2<f32>(uv.x, 1.0 - uv.y); }
        case 5u: { return vec2<f32>(uv.y, uv.x); }
        case 6u: { return vec2<f32>(uv.y, 1.0 - uv.x); }
        case 7u: { return vec2<f32>(1.0 - uv.y, 1.0 - uv.x); }
        case 8u: { return vec2<f32>(1.0 - uv.y, uv.x); }
        default: { return uv; }
    }
}

fn unorient_geom(p: vec2<f32>, turns: u32, flip_h: f32, flip_v: f32) -> vec2<f32> {
    var q = p;
    for (var i = 0u; i < turns; i = i + 1u) {
        q = vec2<f32>(q.y, 1.0 - q.x);
    }
    if (flip_v > 0.5) {
        q.y = 1.0 - q.y;
    }
    if (flip_h > 0.5) {
        q.x = 1.0 - q.x;
    }
    return q;
}

@compute @workgroup_size(16, 16)
fn geometry_warp(@builtin(global_invocation_id) id: vec3<u32>) {
    let out_size = ou.geom_dims.zw;
    if (f32(id.x) >= out_size.x || f32(id.y) >= out_size.y) {
        return;
    }
    let out_uv = (vec2<f32>(f32(id.x) + 0.5, f32(id.y) + 0.5)) / max(out_size, vec2<f32>(1.0));

    let turned_size = ou.rot.zw;
    let r = (out_uv * ou.crop.zw + ou.crop.xy) * turned_size;

    let c = turned_size * 0.5;
    let d = r - c;
    let cos_t = ou.rot.x;
    let sin_t = ou.rot.y;
    var q = vec2<f32>(
        (d.x * cos_t - d.y * sin_t + c.x) / max(turned_size.x, 1.0),
        (d.x * sin_t + d.y * cos_t + c.y) / max(turned_size.y, 1.0),
    );

    if (q.x < 0.0 || q.x > 1.0 || q.y < 0.0 || q.y > 1.0) {
        textureStore(dst_tex, vec2<i32>(id.xy), vec4<f32>(0.0, 0.0, 0.0, 0.0));
        return;
    }

    if (ou.h0.w > 0.5) {
        let w = ou.h2.x * q.x + ou.h2.y * q.y + ou.h2.z;
        let denom = select(1e-9, w, abs(w) > 1e-9);
        q = vec2<f32>(
            (ou.h0.x * q.x + ou.h0.y * q.y + ou.h0.z) / denom,
            (ou.h1.x * q.x + ou.h1.y * q.y + ou.h1.z) / denom,
        );
    }

    let turns = u32(ou.orient.y + 0.5) & 3u;
    let oriented_uv = unorient_geom(q, turns, ou.orient.z, ou.orient.w);

    let exif = u32(ou.orient.x + 0.5);
    let src_uv = exif_inv_uv(oriented_uv, exif);
    let src_px = src_uv * ou.geom_dims.xy;

    let px = sample_rgba_cubic(src_tex, src_px, ou.geom_dims.xy);
    textureStore(dst_tex, vec2<i32>(id.xy), px);
}
