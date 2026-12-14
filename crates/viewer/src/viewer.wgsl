// Single-image & live graded video viewer shader with display-only WGSL
// inspection & diagnostic overlays (never baked into exports or thumbnails):
// - Linear sampling <= 100% zoom; exact nearest-neighbor texel fetch > 100%
//   zoom + subtle 1 px hairline pixel grid (alpha = 0.35) when zoom >= 6.0.
// - Focus Peaking (P): multi-band high-frequency energy ratio on display
//   luminance (Swift DevelopEngine+Overlays parity), neon green (0.1, 1.0, 0.2, 0.9).
// - Highlight & Shadow Clipping (W): display-encoded SDR thresholds >= 0.998
//   red and <= 0.002 blue (measured against SDR 1.0 even on EDR).
// - Interactive 11-Zone Ansel Adams Hatching: 6 px-period 45° diagonal hatch.

struct Uniforms {
    // [x, y, w, h] of the image (or placeholder) in physical viewport pixels.
    rect: vec4<f32>,
    // [viewport_w, viewport_h, mode (0 = empty, 1 = placeholder, 2 = image), orientation (1..=8)]
    viewport_mode: vec4<f32>,
    // Background colour in linear light.
    background: vec4<f32>,
    // Placeholder colour in linear light.
    placeholder: vec4<f32>,
    // [zoom_scale, focus_peaking_strength (0..=1), pixel_grid_enabled (0/1), backdrop_alpha (0..=1)]
    diag_params: vec4<f32>,
    // [flags (bit 0 = focus_peaking, bit 1 = clipping), active_zones_mask (bits 0..=10), loupe_mode (0..=3), 0]
    diag_flags: vec4<u32>,
    // [mag_center_x, mag_center_y, mag_radius_px, mag_block_px]
    mag_circle: vec4<f32>,
    // [mag_norm_u, mag_norm_v, mag_uv_step_x, mag_uv_step_y]
    mag_sample: vec4<f32>,
    // Interactive crop / straighten silhouette preview:
    // [cos(-angle), sin(-angle), active (0/1), outside_crop_dim]
    crop_rot: vec4<f32>,
    // Effective crop bounds in unrotated image UV space: [x0, y0, x1, y1]
    crop_rect_uv: vec4<f32>,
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

fn linear_luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

// sRGB display transfer; preserves > 1.0 (EDR) monotonically above 1.0 for clipping checks.
fn encode_srgb_ch(x: f32) -> f32 {
    if (x <= 0.0) {
        return 0.0;
    }
    if (x <= 0.0031308) {
        return x * 12.92;
    }
    return 1.055 * pow(x, 1.0 / 2.4) - 0.055;
}

fn encode_srgb(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(encode_srgb_ch(c.r), encode_srgb_ch(c.g), encode_srgb_ch(c.b));
}

fn decode_srgb_ch(c: f32) -> f32 {
    let x = clamp(c, 0.0, 1.0);
    if (x <= 0.04045) {
        return x / 12.92;
    }
    return pow((x + 0.055) / 1.055, 2.4);
}

fn decode_srgb(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(decode_srgb_ch(c.r), decode_srgb_ch(c.g), decode_srgb_ch(c.b));
}

fn display_luma(c: vec3<f32>) -> f32 {
    return encode_srgb_ch(max(linear_luma(c), 0.0));
}

fn sample_disp_luma(uv: vec2<f32>, orient: u32) -> f32 {
    let suv = orient_uv(clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0)), orient);
    return display_luma(textureSampleLevel(preview_tex, preview_samp, suv, 0.0).rgb);
}

@fragment
fn fs(in: VsOut) -> @location(0) vec4<f32> {
    let backdrop_alpha = clamp(u.diag_params.w, 0.0, 1.0);
    let mode = u.viewport_mode.z;
    let loupe_mode = u.diag_flags.z;
    if (loupe_mode >= 2u) {
        let dist = length(in.px - u.mag_circle.xy);
        let r = max(u.mag_circle.z, 1.0);
        let edge_alpha = 1.0 - smoothstep(r - 0.5, r + 0.5, dist);
        if (edge_alpha <= 0.0) {
            discard;
        }
        if (mode < 1.5) {
            let fallback_rgb = select(u.background.rgb, u.placeholder.rgb, mode >= 0.5);
            return vec4<f32>(fallback_rgb * edge_alpha, edge_alpha);
        }

        let orient = u32(round(u.viewport_mode.w));
        let tex_dims_i = vec2<i32>(textureDimensions(preview_tex));
        let tex_dims = max(vec2<f32>(tex_dims_i), vec2<f32>(1.0));
        let oriented_dims = select(tex_dims, tex_dims.yx, orient >= 5u && orient <= 8u);

        var out_rgb: vec3<f32>;
        if (loupe_mode == 3u) {
            // Eyedropper: crisp nearest-neighbor pixel blocks with texel-center snapping
            // around `mag_sample.xy` and a subtle 1 px hairline pixel grid.
            let block_px = max(u.mag_circle.w, 1.0);
            let center_texel = clamp(
                floor(u.mag_sample.xy * oriented_dims),
                vec2<f32>(0.0),
                max(oriented_dims - vec2<f32>(1.0), vec2<f32>(0.0)),
            ) + vec2<f32>(0.5);
            let texel_coord_oriented = center_texel + (in.px - u.mag_circle.xy) / block_px;
            if (texel_coord_oriented.x < 0.0 || texel_coord_oriented.x >= oriented_dims.x
                || texel_coord_oriented.y < 0.0 || texel_coord_oriented.y >= oriented_dims.y) {
                return vec4<f32>(u.background.rgb * edge_alpha, edge_alpha);
            }
            let uv = texel_coord_oriented / oriented_dims;
            let sample_uv = orient_uv(uv, orient);
            let tc = clamp(
                vec2<i32>(floor(sample_uv * tex_dims)),
                vec2<i32>(0),
                max(tex_dims_i - vec2<i32>(1), vec2<i32>(0)),
            );
            out_rgb = textureLoad(preview_tex, tc, 0).rgb;

            let frac_t = fract(texel_coord_oriented);
            if (frac_t.x * block_px < 1.0 || frac_t.y * block_px < 1.0) {
                let grid_alpha = 0.28 * smoothstep(3.5, 5.0, block_px);
                let luma = display_luma(out_rgb);
                let grid_col = select(vec3<f32>(0.65), vec3<f32>(0.08), luma > 0.5);
                out_rgb = mix(out_rgb, grid_col, grid_alpha);
            }
        } else {
            // Keystone: smooth high-zoom bilinear sampling centered on `mag_sample.xy`.
            let uv = u.mag_sample.xy + (in.px - u.mag_circle.xy) * u.mag_sample.zw;
            if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) {
                return vec4<f32>(u.background.rgb * edge_alpha, edge_alpha);
            }
            let sample_uv = orient_uv(uv, orient);
            out_rgb = textureSampleLevel(preview_tex, preview_samp, sample_uv, 0.0).rgb;
        }
        return vec4<f32>(out_rgb * edge_alpha, edge_alpha);
    }

    if (mode < 0.5) {
        return vec4<f32>(u.background.rgb * backdrop_alpha, u.background.a * backdrop_alpha);
    }
    let rel = in.px - u.rect.xy;
    let size = max(u.rect.zw, vec2<f32>(1.0));
    let uv = rel / size;
    if (mode < 1.5) {
        if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) {
            return vec4<f32>(u.background.rgb * backdrop_alpha, u.background.a * backdrop_alpha);
        }
        return vec4<f32>(u.placeholder.rgb * backdrop_alpha, u.placeholder.a * backdrop_alpha);
    }

    var sample_coord = uv;
    var outside_crop = false;
    var edge_cov = 1.0;
    if (u.crop_rot.z > 0.5) {
        let c = size * 0.5;
        let d = rel - c;
        let cos_t = u.crop_rot.x;
        let sin_t = u.crop_rot.y;
        sample_coord = vec2<f32>(
            (d.x * cos_t - d.y * sin_t + c.x) / size.x,
            (d.x * sin_t + d.y * cos_t + c.y) / size.y,
        );
        let dist_px = min(
            min(sample_coord.x, 1.0 - sample_coord.x) * size.x,
            min(sample_coord.y, 1.0 - sample_coord.y) * size.y,
        );
        if (dist_px < -0.5) {
            return vec4<f32>(u.background.rgb * backdrop_alpha, u.background.a * backdrop_alpha);
        }
        edge_cov = smoothstep(-0.5, 0.5, dist_px);
        sample_coord = clamp(sample_coord, vec2<f32>(0.0), vec2<f32>(1.0));
        outside_crop = uv.x < u.crop_rect_uv.x || uv.x > u.crop_rect_uv.z
            || uv.y < u.crop_rect_uv.y || uv.y > u.crop_rect_uv.w;
    } else if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) {
        return vec4<f32>(u.background.rgb * backdrop_alpha, u.background.a * backdrop_alpha);
    }

    let orient = u32(round(u.viewport_mode.w));
    let sample_uv = orient_uv(sample_coord, orient);
    let tex_dims_i = vec2<i32>(textureDimensions(preview_tex));
    let tex_dims = max(vec2<f32>(tex_dims_i), vec2<f32>(1.0));
    let zoom_scale = u.diag_params.x;

    // Nearest-neighbor texel fetch at >= 100% zoom (including 1:1 Loupe); linear sampling below 100%.
    var base_rgb: vec3<f32>;
    if (zoom_scale >= 0.999) {
        let texel_f = sample_uv * tex_dims;
        let tc = clamp(vec2<i32>(floor(texel_f)), vec2<i32>(0), max(tex_dims_i - vec2<i32>(1), vec2<i32>(0)));
        base_rgb = textureLoad(preview_tex, tc, 0).rgb;
    } else {
        base_rgb = textureSampleLevel(preview_tex, preview_samp, sample_uv, 0.0).rgb;
    }

    var out_rgb = base_rgb;

    // Subtle 1 px hairline pixel grid when zoomed >= 600%.
    if (zoom_scale >= 6.0 && u.diag_params.z > 0.5) {
        let texel_f = sample_uv * tex_dims;
        let frac_t = fract(texel_f);
        let dist_px = min(frac_t, vec2<f32>(1.0) - frac_t) * zoom_scale;
        if (dist_px.x < 0.5 || dist_px.y < 0.5) {
            let grid_alpha = 0.35 * smoothstep(5.99, 6.5, zoom_scale);
            let luma = display_luma(out_rgb);
            let grid_col = select(vec3<f32>(0.65), vec3<f32>(0.08), luma > 0.5);
            out_rgb = mix(out_rgb, grid_col, grid_alpha);
        }
    }

    let flags = u.diag_flags.x;
    let zones_mask = u.diag_flags.y;

    // Interactive 11-Zone Ansel Adams 6 px-period 45° diagonal hatching.
    if (zones_mask != 0u) {
        let y_disp = clamp(display_luma(base_rgb), 0.0, 1.0);
        let zone = u32(clamp(floor(clamp(y_disp, 0.0, 0.9999) * 11.0), 0.0, 10.0));
        if (((zones_mask >> zone) & 1u) != 0u) {
            let phase = fract((in.pos.x + in.pos.y) / 6.0);
            if (phase < 0.5) {
                let h = fract(f32(zone) * 0.381966);
                let hue = clamp(
                    abs(fract(vec3<f32>(h) + vec3<f32>(0.0, 2.0 / 3.0, 1.0 / 3.0)) * 6.0 - 3.0) - 1.0,
                    vec3<f32>(0.0),
                    vec3<f32>(1.0),
                );
                let mark = mix(hue, vec3<f32>(select(0.0, 1.0, y_disp < 0.5)), 0.25);
                out_rgb = decode_srgb(mark);
            }
        }
    }

    // Focus Peaking (P): 9-fetch 3×3 Laplacian / local-variance high-frequency detector
    // (5× fewer texture fetches than the prior 45-fetch 5-point multi-band kernel).
    if ((flags & 1u) != 0u) {
        let s = clamp(u.diag_params.y, 0.0, 1.0);
        let oriented_dims = select(tex_dims, tex_dims.yx, orient >= 5u && orient <= 8u);
        let step_uv = max(vec2<f32>(1.0) / size, vec2<f32>(1.0) / oriented_dims);
        let c = display_luma(base_rgb);
        let l = sample_disp_luma(sample_coord + vec2<f32>(-step_uv.x, 0.0), orient);
        let r = sample_disp_luma(sample_coord + vec2<f32>( step_uv.x, 0.0), orient);
        let t = sample_disp_luma(sample_coord + vec2<f32>(0.0, -step_uv.y), orient);
        let b = sample_disp_luma(sample_coord + vec2<f32>(0.0,  step_uv.y), orient);
        let tl = sample_disp_luma(sample_coord + vec2<f32>(-step_uv.x, -step_uv.y), orient);
        let tr = sample_disp_luma(sample_coord + vec2<f32>( step_uv.x, -step_uv.y), orient);
        let bl = sample_disp_luma(sample_coord + vec2<f32>(-step_uv.x,  step_uv.y), orient);
        let br = sample_disp_luma(sample_coord + vec2<f32>( step_uv.x,  step_uv.y), orient);

        let mean_4 = (l + r + t + b) * 0.25;
        let mean_diag = (tl + tr + bl + br) * 0.25;
        let fine = abs(c - mean_4);
        let coarse = abs(mean_4 - mean_diag);
        let ratio = fine / (coarse + 0.01);
        let floor_th = 0.020 - 0.014 * s;
        let ratio_th = 0.70 - 0.40 * s;
        let level = smoothstep(floor_th, floor_th * 1.5, fine);
        let focus = smoothstep(ratio_th, ratio_th * 1.4, ratio);
        let m = level * focus * 0.9;
        out_rgb = mix(out_rgb, vec3<f32>(0.1, 1.0, 0.2), m);
    }

    // Highlight & Shadow Clipping Warning (W): display-encoded SDR thresholds.
    if ((flags & 2u) != 0u) {
        let d = encode_srgb(base_rgb);
        let hi = max(max(d.r, d.g), d.b);
        let lo = min(min(d.r, d.g), d.b);
        if (hi >= 0.998) {
            out_rgb = vec3<f32>(1.0, 0.0, 0.0);
        } else if (hi <= 0.002 && lo <= 0.002) {
            out_rgb = vec3<f32>(0.0, 0.0, 1.0);
        }
    }

    // Dimmed silhouette for rotated / out-of-crop regions while crop/straighten editing is active.
    if (outside_crop) {
        let dim = clamp(u.crop_rot.w, 0.0, 1.0);
        out_rgb = out_rgb * dim;
    }
    if (edge_cov < 1.0) {
        out_rgb = mix(u.background.rgb, out_rgb, edge_cov);
    }

    // Crisp 1 px hairline frame on picture-in-picture 100% Loupe inset (`diag_flags.z == 1u`).
    if (u.diag_flags.z == 1u) {
        let edge_x = min(in.px.x, u.viewport_mode.x - in.px.x);
        let edge_y = min(in.px.y, u.viewport_mode.y - in.px.y);
        let edge = min(edge_x, edge_y);
        if (edge < 1.0) {
            out_rgb = vec3<f32>(0.015, 0.015, 0.018);
        } else if (edge < 2.0) {
            out_rgb = vec3<f32>(0.85, 0.85, 0.85);
        }
    }

    return vec4<f32>(out_rgb, 1.0);
}
