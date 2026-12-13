// Single-image viewer shader.
// Samples either an Rgba8UnormSrgb embedded preview (hardware sRGB -> linear)
// or an unclipped scene-linear Rgba16Float GPU-demosaiced RAW into the
// Rgba16Float ExtendedSrgbLinear swapchain, applying EXIF orientation in UV space.

struct Uniforms {
    // [x, y, w, h] of the image (or placeholder) in physical viewport pixels.
    rect: vec4<f32>,
    // [viewport_w, viewport_h, mode (0 = empty, 1 = placeholder, 2 = image), orientation (1..=8)]
    viewport_mode: vec4<f32>,
    // Background colour in linear light.
    background: vec4<f32>,
    // Placeholder colour in linear light.
    placeholder: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var preview_tex: texture_2d<f32>;
@group(0) @binding(2) var preview_samp: sampler;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) px: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) vi: u32) -> VsOut {
    let x = select(-1.0, 3.0, vi == 1u);
    let y = select(-1.0, 3.0, vi == 2u);
    var out: VsOut;
    out.pos = vec4<f32>(x, y, 0.0, 1.0);
    out.px = vec2<f32>((x * 0.5 + 0.5) * u.viewport_mode.x, (0.5 - y * 0.5) * u.viewport_mode.y);
    return out;
}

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

@fragment
fn fs(in: VsOut) -> @location(0) vec4<f32> {
    let mode = u.viewport_mode.z;
    if (mode < 0.5) {
        return u.background;
    }
    let rel = in.px - u.rect.xy;
    let size = max(u.rect.zw, vec2<f32>(1.0));
    let uv = rel / size;
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) {
        return u.background;
    }
    if (mode < 1.5) {
        return u.placeholder;
    }
    let sample_uv = orient_uv(uv, u32(round(u.viewport_mode.w)));
    let sample = textureSampleLevel(preview_tex, preview_samp, sample_uv, 0.0);
    return vec4<f32>(sample.rgb, 1.0);
}
