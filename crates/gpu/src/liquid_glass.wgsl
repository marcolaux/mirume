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
    let pad = ceil(18.0 * scale);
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
    let press_scale = 1.0 - 0.025 * press;
    let hs = max(in.half_size * press_scale, vec2<f32>(0.5));
    let d = sdf_glass(in.local, hs, radius_px * press_scale, is_capsule);
    let body_cov = clamp(0.5 - d, 0.0, 1.0);

    // Exterior soft contact/drop shadow outside d > 0.
    let shadow_p = in.local - vec2<f32>(0.0, 2.2 * scale);
    let d_shadow = sdf_glass(shadow_p, hs, radius_px * press_scale, is_capsule);
    let shadow_sigma = 6.5 * scale;
    let shadow_dist = max(d_shadow, 0.0);
    let shadow_strength = select(0.30, 0.18, is_light);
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

    let normal = sdf_normal(in.local, hs, radius_px * press_scale, is_capsule);
    let vp = max(u.viewport_px, vec2<f32>(1.0));
    let uv_base = clamp(in.px / vp, vec2<f32>(0.0), vec2<f32>(1.0));

    // Optical bevel refraction in the 3.5..=5.0 * scale px rim band inside the edge.
    let bevel_w = 4.25 * scale;
    let edge_dist = max(-d, 0.0);
    let t_rim = clamp(edge_dist / bevel_w, 0.0, 1.0);
    let bevel_profile = (1.0 - t_rim) * (1.0 - t_rim);
    let press_boost = 1.0 + 0.45 * press;
    let refract_px = 4.5 * scale * bevel_profile * press_boost;
    let local_norm = in.local / max(hs, vec2<f32>(1.0));
    let press_mag_uv = -local_norm * (press * 0.012);
    let uv_refract = clamp(uv_base - normal * (refract_px / vp) + press_mag_uv, vec2<f32>(0.0), vec2<f32>(1.0));

    // Subtle chromatic dispersion (<= 0.6 px R/B offset) in the bevel band.
    let disp_px = 0.55 * bevel_profile;
    let disp_uv = normal * (disp_px / vp);
    let uv_r = clamp(uv_refract + disp_uv, vec2<f32>(0.0), vec2<f32>(1.0));
    let uv_b = clamp(uv_refract - disp_uv, vec2<f32>(0.0), vec2<f32>(1.0));

    let crisp_r = textureSampleLevel(src_tex, samp, uv_r, 0.0).r;
    let crisp_g = textureSampleLevel(src_tex, samp, uv_refract, 0.0).g;
    let crisp_b = textureSampleLevel(src_tex, samp, uv_b, 0.0).b;
    let crisp_rgb = vec3<f32>(crisp_r, crisp_g, crisp_b);

    let mid_r = textureSampleLevel(blur_mid_tex, samp, uv_r, 0.0).r;
    let mid_g = textureSampleLevel(blur_mid_tex, samp, uv_refract, 0.0).g;
    let mid_b = textureSampleLevel(blur_mid_tex, samp, uv_b, 0.0).b;
    let blur_mid = vec3<f32>(mid_r, mid_g, mid_b);
    let blur_far = textureSampleLevel(blur_far_tex, samp, uv_refract, 0.0).rgb;
    let frosted_rgb = mix(blur_mid, blur_far, 0.55);

    // Crisp scene near outer rim blended into frosted Kawase mip 2/3 in the interior.
    let rim_crisp_mix = 1.0 - smoothstep(0.0, bevel_w, edge_dist);
    var backdrop = mix(frosted_rgb, crisp_rgb, rim_crisp_mix * 0.85);

    // Subtle vibrancy saturation lift (1.18x in linear light).
    backdrop = lift_saturation(backdrop, 1.18);

    // SurroundScheme tinting: smoky dark frost vs luminous light frost.
    var glass: vec3<f32>;
    if (is_light) {
        glass = mix(backdrop * 0.62 + vec3<f32>(0.24), vec3<f32>(0.76, 0.77, 0.79), 0.48);
        glass += vec3<f32>(0.04 * hover + 0.05 * press);
    } else {
        glass = mix(backdrop * 0.56, vec3<f32>(0.036, 0.039, 0.048), 0.46);
        glass += vec3<f32>(0.025 * hover + 0.04 * press);
    }

    // Optional caller tint.
    glass = mix(glass, in.tint_rgba.rgb, clamp(in.tint_rgba.a, 0.0, 1.0));

    // Subtle top inner sheen.
    let top_sheen = smoothstep(0.4, -0.8, local_norm.y) * select(0.045, 0.075, is_light);
    glass += vec3<f32>(top_sheen);

    // 1 px directional top-left (-0.6, -0.8) Fresnel specular highlight rim along abs(d) < 1.0.
    let light_dir = normalize(vec2<f32>(-0.6, -0.8));
    let ndotl = max(dot(normal, light_dir), 0.0);
    let bounce = max(dot(normal, -light_dir), 0.0);
    let rim_band = clamp(1.0 - abs(d) / max(1.0, 0.85 * scale), 0.0, 1.0);
    let fresnel_spec = rim_band * (0.06 + 0.58 * pow(ndotl, 1.35) + 0.05 * bounce);
    let spec_col = select(vec3<f32>(0.92, 0.95, 1.0), vec3<f32>(1.0, 1.0, 1.0), is_light);
    glass += spec_col * fresnel_spec * (1.0 + 0.25 * hover + 0.35 * press);

    // Premultiplied output: alpha = 1.0 inside glass body, smooth contact shadow outside.
    let out_rgb = glass * body_cov * opacity;
    let out_a = clamp(body_cov + shadow_a, 0.0, 1.0) * opacity;
    return vec4<f32>(out_rgb, out_a);
}
