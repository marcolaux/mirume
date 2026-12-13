// Full-resolution tiled apply compute shader (256² or larger export tiles).
// Evaluates the exact same `develop()` function as `view.wgsl` and `cpu.rs`.

@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(2) var ab: texture_2d<f32>;
@group(0) @binding(3) var llap: texture_2d<f32>;
@group(0) @binding(4) var out_tile: texture_storage_2d<rgba32float, write>;

@compute @workgroup_size(16, 16)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(out_tile);
    let src_px = u.view.xy + vec2<f32>(id.xy);
    if (id.x >= size.x || id.y >= size.y || any(src_px >= u.sizes.xy)) {
        return;
    }
    let p = vec2<i32>(src_px);
    let px = textureLoad(src, p, 0);
    let center = src_px + vec2<f32>(0.5);
    let ab_v = coefficients(ab, center);
    let llap_v = select(0.0, sample_llap(llap, center), abs(u.tone1.z) > 1e-5);
    let c = develop(px.rgb, ab_v, llap_v, center);
    textureStore(out_tile, vec2<i32>(id.xy), vec4<f32>(c, px.a));
}
