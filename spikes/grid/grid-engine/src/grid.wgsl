// One instanced quad per tile, placeholder or section header.
// Output is linear light; the surface is extended-range linear sRGB.

struct Uniforms {
    size: vec2<f32>,
    _pad: vec2<f32>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var thumbs: texture_2d_array<f32>;
@group(0) @binding(2) var samp: sampler;

struct Out {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) local: vec2<f32>,
    @location(2) @interpolate(flat) half_size: vec2<f32>,
    @location(3) color: vec4<f32>,
    @location(4) @interpolate(flat) layer: u32,
    @location(5) @interpolate(flat) kind: u32,
    @location(6) @interpolate(flat) radius: f32,
};

@vertex
fn vs(
    @builtin(vertex_index) vi: u32,
    @location(0) rect: vec4<f32>,
    @location(1) uv: vec4<f32>,
    @location(2) color: vec4<f32>,
    @location(3) layer: u32,
    @location(4) kind: u32,
    @location(5) radius: f32,
) -> Out {
    let corner = vec2<f32>(f32(vi & 1u), f32(vi >> 1u));
    let p = rect.xy + corner * rect.zw;
    var out: Out;
    out.pos = vec4<f32>(p.x / u.size.x * 2.0 - 1.0, 1.0 - p.y / u.size.y * 2.0, 0.0, 1.0);
    out.uv = mix(uv.xy, uv.zw, corner);
    out.local = (corner - vec2<f32>(0.5)) * rect.zw;
    out.half_size = rect.zw * 0.5;
    out.color = color;
    out.layer = layer;
    out.kind = kind;
    out.radius = radius;
    return out;
}

@fragment
fn fs(in: Out) -> @location(0) vec4<f32> {
    // Rounded-rectangle coverage, one pixel of anti-aliasing.
    let q = abs(in.local) - in.half_size + vec2<f32>(in.radius);
    let d = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - in.radius;
    let a = clamp(0.5 - d, 0.0, 1.0);
    var c = in.color;
    if (in.kind == 0u) {
        c = textureSampleLevel(thumbs, samp, in.uv, in.layer, 0.0);
    }
    return vec4<f32>(c.rgb * a, a);
}
