// The view: one fragment per display pixel, fit (trilinear from the source
// mips) or actual pixels (level 0). Output is extended-range linear.

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
@group(0) @binding(3) var ab: texture_2d<f32>;

@vertex
fn vs(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    let x = f32((vi << 1u) & 2u);
    let y = f32(vi & 2u);
    return vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

@fragment
fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let src_px = p.view.xy + pos.xy * p.view.z;
    if (any(src_px < vec2<f32>(0.0)) || any(src_px >= p.sizes.xy)) {
        return vec4<f32>(0.012, 0.012, 0.013, 1.0);
    }
    var rgb: vec3<f32>;
    if (p.dest.z < 0.5) {
        rgb = textureSampleLevel(src, samp, src_px / p.sizes.xy, p.view.w).rgb;
    } else {
        rgb = textureLoad(src, vec2<i32>(src_px), 0).rgb;
    }
    return vec4<f32>(develop(rgb, coefficients(ab, src_px, p), p), 1.0);
}
