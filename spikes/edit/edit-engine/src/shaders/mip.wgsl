// One mip level from the one above: a 2 × 2 box, clamped at odd edges.
@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var dst: texture_storage_2d<rgba16float, write>;

@compute @workgroup_size(16, 16)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(dst);
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    let s = vec2<i32>(textureDimensions(src)) - vec2<i32>(1);
    let p = vec2<i32>(id.xy) * 2;
    let a = textureLoad(src, min(p, s), 0);
    let b = textureLoad(src, min(p + vec2<i32>(1, 0), s), 0);
    let c = textureLoad(src, min(p + vec2<i32>(0, 1), s), 0);
    let d = textureLoad(src, min(p + vec2<i32>(1, 1), s), 0);
    textureStore(dst, vec2<i32>(id.xy), (a + b + c + d) * 0.25);
}
