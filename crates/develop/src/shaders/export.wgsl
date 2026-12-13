// Full-resolution tiled apply compute shader (256² or larger export tiles).
// Evaluates the exact same `develop()` function and EXIF orientation (`u.dest.w` 1..=8)
// as `view.wgsl` and `cpu.rs`.

@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(2) var ab: texture_2d<f32>;
@group(0) @binding(3) var llap: texture_2d<f32>;
@group(0) @binding(4) var out_tile: texture_storage_2d<rgba32float, write>;

fn export_orient_uv(uv: vec2<f32>, orient: u32) -> vec2<f32> {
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

@compute @workgroup_size(16, 16)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(out_tile);
    let orient = u32(u.dest.w + 0.5);
    let swapped = orient >= 5u && orient <= 8u;
    let disp_size = select(u.sizes.xy, u.sizes.yx, swapped);
    let disp_px = u.view.xy + vec2<f32>(id.xy);
    if (id.x >= size.x || id.y >= size.y || any(disp_px >= disp_size)) {
        return;
    }

    var center: vec2<f32>;
    var p: vec2<i32>;
    if (orient <= 1u || orient > 8u) {
        p = vec2<i32>(disp_px);
        center = disp_px + vec2<f32>(0.5);
    } else {
        let disp_uv = (disp_px + vec2<f32>(0.5)) / disp_size;
        let src_uv = export_orient_uv(disp_uv, orient);
        center = src_uv * u.sizes.xy;
        let hi = vec2<i32>(u.sizes.xy) - vec2<i32>(1);
        p = clamp(vec2<i32>(floor(center)), vec2<i32>(0), hi);
    }

    let px = textureLoad(src, p, 0);
    let ab_v = coefficients(ab, center);
    let llap_v = select(0.0, sample_llap(llap, center), abs(u.tone1.z) > 1e-5);
    let c = develop(px.rgb, ab_v, llap_v, center);
    textureStore(out_tile, vec2<i32>(id.xy), vec4<f32>(c, px.a));
}
