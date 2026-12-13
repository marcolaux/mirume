// Single-image viewer shader.
// Samples an Rgba8UnormSrgb preview texture (hardware sRGB -> linear decode)
// into the Rgba16Float ExtendedSrgbLinear swapchain (or 8-bit sRGB fallback).

struct Uniforms {
    // [x, y, w, h] of the image (or placeholder) in physical viewport pixels.
    rect: vec4<f32>,
    // [viewport_w, viewport_h, mode (0 = empty, 1 = placeholder, 2 = image), 0]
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
    // Fullscreen triangle covering the content viewport.
    let x = select(-1.0, 3.0, vi == 1u);
    let y = select(-1.0, 3.0, vi == 2u);
    var out: VsOut;
    out.pos = vec4<f32>(x, y, 0.0, 1.0);
    // Physical pixel coordinates with top-left origin.
    out.px = vec2<f32>((x * 0.5 + 0.5) * u.viewport_mode.x, (0.5 - y * 0.5) * u.viewport_mode.y);
    return out;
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
    let sample = textureSampleLevel(preview_tex, preview_samp, uv, 0.0);
    return vec4<f32>(sample.rgb, 1.0);
}
