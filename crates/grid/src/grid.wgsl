// One instanced quad per tile, placeholder, header band or selection ring.
// Output is linear light, premultiplied; the surface is extended-range linear
// sRGB (or 8-bit sRGB, which encodes on store).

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
    @location(7) @interpolate(flat) param: f32,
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
    @location(6) param: f32,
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
    out.param = param;
    return out;
}

// Signed distance to a rounded rectangle centred at the origin.
fn rounded(p: vec2<f32>, half_size: vec2<f32>, radius: f32) -> f32 {
    let q = abs(p) - half_size + vec2<f32>(radius);
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - radius;
}

// Per-corner rounded rectangle: `mask` bits are 1=TL, 2=TR, 4=BR, 8=BL.
fn rounded_masked(p: vec2<f32>, half_size: vec2<f32>, radius: f32, mask: u32) -> f32 {
    let bit = select(
        select(8u, 4u, p.x >= 0.0),
        select(1u, 2u, p.x >= 0.0),
        p.y < 0.0,
    );
    let r = select(0.0, radius, (mask & bit) != 0u);
    return rounded(p, half_size, r);
}

@fragment
fn fs(in: Out) -> @location(0) vec4<f32> {
    // Coverage with one pixel of anti-aliasing.
    let d = select(
        rounded(in.local, in.half_size, in.radius),
        rounded_masked(in.local, in.half_size, in.radius, in.layer),
        in.kind == 3u,
    );
    var a = clamp(0.5 - d, 0.0, 1.0);
    if (in.kind == 2u) {
        // A ring `param` pixels wide just inside the edge.
        a = a - clamp(0.5 - (d + in.param), 0.0, 1.0);
    }
    var c = in.color;
    if (in.kind == 0u) {
        c = textureSampleLevel(thumbs, samp, in.uv, in.layer, 0.0);
    }
    // `color` is premultiplied already; texels are opaque.
    return c * a;
}
