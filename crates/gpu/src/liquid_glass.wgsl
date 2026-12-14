// 120 Hz Liquid Glass & 3-mip Dual-Kawase blur pyramid shader.
//
// Outputs premultiplied extended linear sRGB into the Rgba16Float (or 8-bit sRGB)
// swapchain before `Compose` composites crisp egui icons and labels on top.

struct GlassUniforms {
    viewport_px: vec2<f32>,
    scale_factor: f32,
    active_blur: u32,
};

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var<uniform> u: GlassUniforms;
@group(0) @binding(3) var blur_mid_tex: texture_2d<f32>;
@group(0) @binding(4) var blur_far_tex: texture_2d<f32>;

struct FullscreenOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_fullscreen(@builtin(vertex_index) i: u32) -> FullscreenOut {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var out: FullscreenOut;
    out.pos = vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
    out.uv = vec2<f32>(p.x, 1.0 - p.y);
    return out;
}

// Dual-Kawase 5-tap downsample (center 4x + 4 diagonal corners 1x).
@fragment
fn fs_kawase_down(in: FullscreenOut) -> @location(0) vec4<f32> {
    let dims = max(vec2<f32>(textureDimensions(src_tex)), vec2<f32>(1.0));
    let o = vec2<f32>(1.0) / dims;
    var sum = textureSampleLevel(src_tex, samp, in.uv, 0.0) * 4.0;
    sum += textureSampleLevel(src_tex, samp, in.uv + vec2<f32>(-o.x, -o.y), 0.0);
    sum += textureSampleLevel(src_tex, samp, in.uv + vec2<f32>( o.x, -o.y), 0.0);
    sum += textureSampleLevel(src_tex, samp, in.uv + vec2<f32>(-o.x,  o.y), 0.0);
    sum += textureSampleLevel(src_tex, samp, in.uv + vec2<f32>( o.x,  o.y), 0.0);
    return sum * 0.125;
}

// Dual-Kawase 8-tap tent upsample (4 cardinal 1x + 4 diagonal 2x).
@fragment
fn fs_kawase_up(in: FullscreenOut) -> @location(0) vec4<f32> {
    let dims = max(vec2<f32>(textureDimensions(src_tex)), vec2<f32>(1.0));
    let o = vec2<f32>(1.0) / dims;
    var sum = textureSampleLevel(src_tex, samp, in.uv + vec2<f32>(-o.x * 2.0, 0.0), 0.0);
    sum += textureSampleLevel(src_tex, samp, in.uv + vec2<f32>( o.x * 2.0, 0.0), 0.0);
    sum += textureSampleLevel(src_tex, samp, in.uv + vec2<f32>(0.0, -o.y * 2.0), 0.0);
    sum += textureSampleLevel(src_tex, samp, in.uv + vec2<f32>(0.0,  o.y * 2.0), 0.0);
    sum += textureSampleLevel(src_tex, samp, in.uv + vec2<f32>(-o.x, -o.y), 0.0) * 2.0;
    sum += textureSampleLevel(src_tex, samp, in.uv + vec2<f32>( o.x, -o.y), 0.0) * 2.0;
    sum += textureSampleLevel(src_tex, samp, in.uv + vec2<f32>(-o.x,  o.y), 0.0) * 2.0;
    sum += textureSampleLevel(src_tex, samp, in.uv + vec2<f32>( o.x,  o.y), 0.0) * 2.0;
    return sum / 12.0;
}

// Fullscreen copy from offscreen Rgba16Float scene texture to swapchain.
@fragment
fn fs_blit(in: FullscreenOut) -> @location(0) vec4<f32> {
    return textureSampleLevel(src_tex, samp, in.uv, 0.0);
}

struct GlassVsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) px: vec2<f32>,
    @location(1) local: vec2<f32>,
    @location(2) @interpolate(flat) half_size: vec2<f32>,
    @location(3) @interpolate(flat) params: vec4<f32>,
    @location(4) @interpolate(flat) tint_rgba: vec4<f32>,
    @location(5) @interpolate(flat) extra: vec4<f32>,
};

@vertex
fn vs_glass(
    @builtin(vertex_index) vi: u32,
    @location(0) rect_px: vec4<f32>,
    @location(1) params: vec4<f32>,
    @location(2) tint_rgba: vec4<f32>,
    @location(3) extra: vec4<f32>,
) -> GlassVsOut {
    let corner = vec2<f32>(f32(vi & 1u), f32(vi >> 1u));
    let scale = max(u.scale_factor, 0.5);
    let pad = ceil(14.0 * scale);
    let exp_origin = rect_px.xy - vec2<f32>(pad);
    let exp_size = rect_px.zw + vec2<f32>(pad * 2.0);
    let px = exp_origin + corner * exp_size;
    let vp = max(u.viewport_px, vec2<f32>(1.0));
    let center = rect_px.xy + rect_px.zw * 0.5;

    var out: GlassVsOut;
    out.pos = vec4<f32>(px.x / vp.x * 2.0 - 1.0, 1.0 - px.y / vp.y * 2.0, 0.0, 1.0);
    out.px = px;
    out.local = px - center;
    out.half_size = max(rect_px.zw * 0.5, vec2<f32>(0.5));
    out.params = params;
    out.tint_rgba = tint_rgba;
    out.extra = extra;
    return out;
}

fn sdf_glass(p: vec2<f32>, half_size: vec2<f32>, radius_px: f32, is_capsule: f32) -> f32 {
    let min_half = min(half_size.x, half_size.y);
    if (is_capsule > 0.5) {
        let r = min_half;
        let q = abs(p) - half_size + vec2<f32>(r);
        return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
    }
    let r = clamp(radius_px, 1.0, min_half);
    let q = abs(p) - half_size + vec2<f32>(r);
    let qp = max(q, vec2<f32>(0.0));
    // Continuous-curvature superellipse corner (p = 3.2), NaN-safe at zero.
    let has_corner = qp.x > 0.0 || qp.y > 0.0;
    let cx = pow(max(qp.x, 1e-6), 3.2);
    let cy = pow(max(qp.y, 1e-6), 3.2);
    let corner_d = select(0.0, pow(cx + cy, 1.0 / 3.2), has_corner);
    return corner_d + min(max(q.x, q.y), 0.0) - r;
}

fn sdf_normal(p: vec2<f32>, half_size: vec2<f32>, radius_px: f32, is_capsule: f32) -> vec2<f32> {
    let eps = 0.25;
    let gx = sdf_glass(p + vec2<f32>(eps, 0.0), half_size, radius_px, is_capsule)
        - sdf_glass(p - vec2<f32>(eps, 0.0), half_size, radius_px, is_capsule);
    let gy = sdf_glass(p + vec2<f32>(0.0, eps), half_size, radius_px, is_capsule)
        - sdf_glass(p - vec2<f32>(0.0, eps), half_size, radius_px, is_capsule);
    let g = vec2<f32>(gx, gy);
    let gl = length(g);
    return select(vec2<f32>(0.0, -1.0), g / gl, gl > 1e-5);
}

fn lift_saturation(rgb: vec3<f32>, factor: f32) -> vec3<f32> {
    let luma = dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
    return max(vec3<f32>(0.0), mix(vec3<f32>(luma), rgb, factor));
}

@fragment
fn fs_glass(in: GlassVsOut) -> @location(0) vec4<f32> {
    let opacity = clamp(in.extra.x, 0.0, 1.0);
    if (opacity <= 0.001) {
        discard;
    }

    let scale = max(u.scale_factor, 0.5);
    let radius_px = in.params.x;
    let is_light = in.params.y > 0.5;
    let press = clamp(in.params.z, 0.0, 1.0);
    let hover = clamp(in.params.w, 0.0, 1.0);
    let is_capsule = in.extra.y;

    // Slight compression on interactive press (0..=1).
    let press_scale = 1.0 - 0.02 * press;
    let hs = max(in.half_size * press_scale, vec2<f32>(0.5));
    let d = sdf_glass(in.local, hs, radius_px * press_scale, is_capsule);
    let body_cov = clamp(0.5 - d, 0.0, 1.0);

    // Tight exterior contact shadow outside d > 0.
    let shadow_p = in.local - vec2<f32>(0.0, 1.2 * scale);
    let d_shadow = sdf_glass(shadow_p, hs, radius_px * press_scale, is_capsule);
    let shadow_sigma = 3.2 * scale;
    let shadow_dist = max(d_shadow, 0.0);
    let shadow_strength = select(0.14, 0.08, is_light);
    let shadow_a = exp(-(shadow_dist * shadow_dist) / (2.0 * shadow_sigma * shadow_sigma)) * shadow_strength * (1.0 - body_cov);

    if (body_cov <= 0.0005 && shadow_a <= 0.0005) {
        discard;
    }

    // Accessibility Reduce Transparency / disabled path: solid high-contrast fill + crisp 1 px border.
    if (u.active_blur == 0u) {
        var fill = select(vec3<f32>(0.048, 0.050, 0.056), vec3<f32>(0.76, 0.77, 0.79), is_light);
        let border_col = select(vec3<f32>(0.18, 0.19, 0.22), vec3<f32>(0.42, 0.43, 0.46), is_light);
        fill = mix(fill, in.tint_rgba.rgb, clamp(in.tint_rgba.a, 0.0, 1.0));
        let hover_shift = select(0.02, -0.04, is_light) * hover + select(0.03, -0.06, is_light) * press;
        fill = clamp(fill + vec3<f32>(hover_shift), vec3<f32>(0.0), vec3<f32>(1.0));
        let border_w = max(1.0, 0.75 * scale);
        let border_mask = smoothstep(border_w + 0.5, border_w - 0.5, max(-d, 0.0)) * body_cov;
        let col = mix(fill, border_col, border_mask * 0.85);
        let out_a = clamp(body_cov + shadow_a, 0.0, 1.0) * opacity;
        let out_rgb = col * body_cov * opacity;
        return vec4<f32>(out_rgb, out_a);
    }

    let vp = max(u.viewport_px, vec2<f32>(1.0));
    let uv = clamp(in.px / vp, vec2<f32>(0.0), vec2<f32>(1.0));
    let local_norm = in.local / max(hs, vec2<f32>(1.0));

    // Uniform frosted Kawase blur pyramid right to the superellipse/capsule edge
    // (calm macOS `.glassEffect(.regular)` without plastic lens warp, dispersion, or crisp rim bleed).
    let blur_mid = textureSampleLevel(blur_mid_tex, samp, uv, 0.0).rgb;
    let blur_far = textureSampleLevel(blur_far_tex, samp, uv, 0.0).rgb;
    var backdrop = max(mix(blur_mid, blur_far, 0.65), vec3<f32>(0.0));
    // Soft-compress EDR/HDR values > 1.0 so bright speculars under floating glass
    // pills never blow out frost readability.
    backdrop = backdrop / (vec3<f32>(1.0) + max(backdrop - vec3<f32>(0.85), vec3<f32>(0.0)) * 0.65);
    backdrop = min(backdrop, vec3<f32>(1.25));

    // Subtle vibrancy saturation lift (1.08x in linear light).
    backdrop = lift_saturation(backdrop, 1.08);

    // SurroundScheme tinting: smoky dark frost vs luminous light frost.
    var glass: vec3<f32>;
    if (is_light) {
        glass = mix(backdrop * 0.62 + vec3<f32>(0.24), vec3<f32>(0.76, 0.77, 0.79), 0.48);
        glass += vec3<f32>(0.025 * hover + 0.035 * press);
    } else {
        glass = mix(backdrop * 0.56, vec3<f32>(0.036, 0.039, 0.048), 0.46);
        glass += vec3<f32>(0.012 * hover + 0.020 * press);
    }

    // Optional caller tint.
    glass = mix(glass, in.tint_rgba.rgb, clamp(in.tint_rgba.a, 0.0, 1.0));

    // Whisper-subtle top inner sheen in linear light (<= 0.006 dark / 0.015 light).
    let top_sheen = smoothstep(0.4, -0.8, local_norm.y) * select(0.005, 0.014, is_light);
    glass += vec3<f32>(top_sheen);

    // Subtle crisp 1 px directional top-left (-0.6, -0.8) Fresnel hairline (~0.08 dark / 0.14 light max).
    let normal = sdf_normal(in.local, hs, radius_px * press_scale, is_capsule);
    let light_dir = normalize(vec2<f32>(-0.6, -0.8));
    let ndotl = max(dot(normal, light_dir), 0.0);
    let bounce = max(dot(normal, -light_dir), 0.0);
    let hairline_w = max(1.0, 0.65 * scale);
    let rim_band = clamp(1.0 - abs(d + 0.35) / hairline_w, 0.0, 1.0);
    let rim_base = select(0.012, 0.020, is_light);
    let rim_dir = select(0.062, 0.110, is_light);
    let rim_bounce = select(0.006, 0.010, is_light);
    let fresnel_spec = rim_band * (rim_base + rim_dir * pow(ndotl, 1.5) + rim_bounce * bounce);
    glass += vec3<f32>(fresnel_spec * (1.0 + 0.15 * hover + 0.20 * press));

    // Premultiplied output: alpha = 1.0 inside glass body, smooth contact shadow outside.
    let out_rgb = glass * body_cov * opacity;
    let out_a = clamp(body_cov + shadow_a, 0.0, 1.0) * opacity;
    return vec4<f32>(out_rgb, out_a);
}
