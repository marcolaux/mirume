// Full-resolution apply, one tile at a time (what an export runs).

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(3) var ab: texture_2d<f32>;
@group(0) @binding(4) var tile: texture_storage_2d<rgba16float, write>;

@compute @workgroup_size(16, 16)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(tile);
    let src_px = p.view.xy + vec2<f32>(id.xy);
    if (id.x >= size.x || id.y >= size.y || any(src_px >= p.sizes.xy)) {
        return;
    }
    let rgb = textureLoad(src, vec2<i32>(src_px), 0).rgb;
    let c = develop(rgb, coefficients(ab, src_px + vec2<f32>(0.5), p), p);
    textureStore(tile, vec2<i32>(id.xy), vec4<f32>(c, 1.0));
}
