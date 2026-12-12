// Stand-in for the viewer: a large float "photo" sampled with pan and zoom,
// plus two test bands that make 10-bit and HDR output visible.

struct Uniforms {
    // xy: pan offset in texture UV, z: zoom, w: time in seconds
    view: vec4<f32>,
    // x: surface aspect, y: 1.0 when the surface is extended range, zw: unused
    surface: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var photo: texture_2d<f32>;
@group(0) @binding(2) var photo_sampler: sampler;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_fullscreen(@builtin(vertex_index) i: u32) -> VsOut {
    var out: VsOut;
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    out.pos = vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
    out.uv = vec2<f32>(p.x, 1.0 - p.y);
    return out;
}

fn hash(p: vec2<f32>) -> f32 {
    return fract(sin(dot(p, vec2<f32>(127.1, 311.7))) * 43758.5453);
}

// Fills the photo texture once: soft colour fields with fine detail, linear light.
@fragment
fn fs_generate(in: VsOut) -> @location(0) vec4<f32> {
    let uv = in.uv;
    let cell = floor(uv * vec2<f32>(96.0, 64.0));
    let tile = hash(cell);
    let base = vec3<f32>(
        0.18 + 0.5 * uv.x,
        0.12 + 0.45 * uv.y,
        0.35 + 0.3 * sin(uv.x * 9.0) * cos(uv.y * 7.0),
    );
    let detail = 0.06 * sin(uv.x * 4000.0) * sin(uv.y * 2700.0);
    // A few tiles are specular highlights well above SDR white.
    let highlight = step(0.985, tile) * 6.0;
    return vec4<f32>(max(base * (0.6 + 0.4 * tile) + detail + highlight, vec3<f32>(0.0)), 1.0);
}

@fragment
fn fs_view(in: VsOut) -> @location(0) vec4<f32> {
    let aspect = u.surface.x;
    let centred = (in.uv - 0.5) * vec2<f32>(aspect / 1.5, 1.0);
    let uv = centred / u.view.z + 0.5 + u.view.xy;
    var colour = textureSample(photo, photo_sampler, uv).rgb;

    // Bottom band: a very shallow grey ramp. It bands visibly on an 8-bit path.
    if (in.uv.y > 0.86 && in.uv.y <= 0.93) {
        let v = 0.02 + in.uv.x * 0.04;
        colour = vec3<f32>(v);
    }
    // Lowest band: linear ramp from 0 to 4x SDR white. Everything right of the
    // first quarter is brighter than white and clips unless EDR is active.
    if (in.uv.y > 0.93) {
        let v = in.uv.x * 4.0;
        colour = vec3<f32>(v);
    }
    if (u.surface.y < 0.5) {
        colour = min(colour, vec3<f32>(1.0));
    }
    return vec4<f32>(colour, 1.0);
}
