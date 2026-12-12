// Compares the base from the proxy (upsampled) with a base computed directly
// at a finer level, per pixel of that level, in stops.

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var level: texture_2d<f32>;
@group(0) @binding(3) var ab: texture_2d<f32>;
@group(0) @binding(5) var ab_ref: texture_2d<f32>;
@group(0) @binding(4) var out_tex: texture_storage_2d<rgba32float, write>;

@compute @workgroup_size(16, 16)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(out_tex);
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    let rgb = textureLoad(level, vec2<i32>(id.xy), 0).rgb * p.wb.rgb;
    let i = log2(max(dot(rgb, LUMA3), 1e-6));
    // Position in source pixels of this level pixel's centre.
    let scale = p.sizes.xy / vec2<f32>(size);
    let src_px = (vec2<f32>(id.xy) + vec2<f32>(0.5)) * scale;
    let c = coefficients(ab, src_px, p);
    let r = textureLoad(ab_ref, vec2<i32>(id.xy), 0).xy;
    let base = c.x * i + c.y;
    let base_ref = r.x * i + r.y;
    textureStore(out_tex, vec2<i32>(id.xy), vec4<f32>(base - base_ref, base, base_ref, i));
}
