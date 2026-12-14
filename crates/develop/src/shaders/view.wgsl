// Live viewer render pass: evaluates `develop()` on display pixels only,
// with Fit/Zoom trilinear sampling or 100% level-0 `textureLoad` and EXIF orientation.
// When `u.dest.z > 1.5`, `src` is an already-developed extended-pipeline Rgba32Float texture.
// Output is extended-range linear RGBA16Float.

@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
@group(0) @binding(3) var ab: texture_2d<f32>;
@group(0) @binding(4) var llap: texture_2d<f32>;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) vi: u32) -> VsOut {
    let x = f32((vi << 1u) & 2u);
    let y = f32(vi & 2u);
    var out: VsOut;
    out.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    out.uv = vec2<f32>(x, y);
    return out;
}

// Inverse EXIF orientation mapping from display UV [0, 1]² to raw sensor UV [0, 1]².
fn orient_uv(uv: vec2<f32>, orient: u32) -> vec2<f32> {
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

fn sample_rgba32_bilin(tex: texture_2d<f32>, px: vec2<f32>, size: vec2<f32>) -> vec4<f32> {
    let clamped = clamp(px, vec2<f32>(0.5), size - vec2<f32>(0.5));
    let f = clamped - vec2<f32>(0.5);
    let i = vec2<i32>(floor(f));
    let t = f - floor(f);
    let hi = vec2<i32>(size) - vec2<i32>(1);
    let c00 = textureLoad(tex, clamp(i, vec2<i32>(0), hi), 0);
    let c10 = textureLoad(tex, clamp(i + vec2<i32>(1, 0), vec2<i32>(0), hi), 0);
    let c01 = textureLoad(tex, clamp(i + vec2<i32>(0, 1), vec2<i32>(0), hi), 0);
    let c11 = textureLoad(tex, clamp(i + vec2<i32>(1, 1), vec2<i32>(0), hi), 0);
    return mix(mix(c00, c10, t.x), mix(c01, c11, t.x), t.y);
}

@fragment
fn fs(in: VsOut) -> @location(0) vec4<f32> {
    let local_px = in.uv * u.dest.xy;
    let disp_px = u.view.xy + local_px * u.view.z;

    // Mode 2: `src` is a pre-developed extended-pipeline mipmapped Rgba16Float texture (already oriented & cropped).
    if (u.dest.z > 1.5) {
        let disp_size = u.sizes.xy;
        if (any(disp_px < vec2<f32>(0.0)) || any(disp_px >= disp_size)) {
            return vec4<f32>(0.008, 0.008, 0.009, 1.0);
        }
        let rgb = textureSampleLevel(src, samp, disp_px / disp_size, u.view.w).rgb;
        return vec4<f32>(rgb, 1.0);
    }

    let orient = u32(u.dest.w + 0.5);
    let swapped = orient >= 5u && orient <= 8u;
    let disp_size = select(u.sizes.xy, u.sizes.yx, swapped);
    if (any(disp_px < vec2<f32>(0.0)) || any(disp_px >= disp_size)) {
        return vec4<f32>(0.008, 0.008, 0.009, 1.0);
    }
    let src_uv = orient_uv(disp_px / disp_size, orient);
    let src_px = src_uv * u.sizes.xy;
    var rgb: vec3<f32>;
    if (u.dest.z < 0.5) {
        rgb = textureSampleLevel(src, samp, src_uv, u.view.w).rgb;
    } else {
        let hi = vec2<i32>(u.sizes.xy) - vec2<i32>(1);
        rgb = textureLoad(src, clamp(vec2<i32>(floor(src_px)), vec2<i32>(0), hi), 0).rgb;
    }
    let ab_v = coefficients(ab, src_px);
    let llap_v = select(0.0, sample_llap(llap, src_px), abs(u.tone1.z) > 1e-5);
    return vec4<f32>(develop(rgb, ab_v, llap_v, src_px), 1.0);
}
