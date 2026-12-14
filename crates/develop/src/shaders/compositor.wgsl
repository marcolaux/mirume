// Unlimited-layer GPU compositor & Red Mask Overlay (M) compute shader
// (Design Rule 5: exact mirror of `compositor.rs` CPU).
//
// Reads per-layer parameters from a dynamically sized storage buffer (`layers[]`)
// and per-layer masks from a `texture_2d_array<f32>` (`mask_atlas`), scissored
// strictly to each layer's tight `MaskBounds` rectangle.

struct LayerDispatchUniforms {
    // [x0, y0, x1, y1] exclusive scissor bounds
    scissor: vec4<u32>,
    // [width, height, layer_index, has_spatial_bases (0/1)]
    info: vec4<u32>,
    // [overlay_r, overlay_g, overlay_b, overlay_a]
    overlay_color: vec4<f32>,
};

struct GpuLayerAdjust {
    // [wb_r, wb_g, wb_b, opacity (0..1)]
    wb: vec4<f32>,
    // [exposure_stops, contrast (-1..1), brightness (-1..1), saturation (-1..1)]
    tone0: vec4<f32>,
    // [highlights (-1..1), shadows (-1..1), whites (-1..1), blacks (-1..1)]
    hdr: vec4<f32>,
    // [clarity (-1..1), structure (-1..1), clarity_method (0/1/2), dehaze (-1..1)]
    detail: vec4<f32>,
    // [dynamic_brightness (-1..1), amplify_whites (0..1), amplify_blacks (0..1), soft_contrast (-1..1)]
    adaptive: vec4<f32>,
    // [mono_structure, mono_shadows, mono_midtones, mono_highlights]
    mono_struct: vec4<f32>,
    // [mono_fine_structure, tone_lut_rgb_on, tone_lut_luma_on, has_color_editor]
    flags0: vec4<f32>,
    // [has_color_balance, has_skin_tone, skin_hue_rad, skin_u_hue]
    flags1: vec4<f32>,
    // [skin_u_sat, skin_u_light, skin_target_c, skin_target_l]
    skin_params: vec4<f32>,
    // [skin_center_deg, skin_half_core_deg, skin_feather_deg, ce_range_count]
    skin_range: vec4<f32>,
    // Color balance zones: [da, db, sat (-1..1), light (-1..1)]
    cb_master: vec4<f32>,
    cb_shadows: vec4<f32>,
    cb_midtones: vec4<f32>,
    cb_highlights: vec4<f32>,
    // 8 ColorEditor bands: [hue_shift_deg, sat (-1..1), light (-1..1), centre_deg]
    ce_bands: array<vec4<f32>, 8>,
    // Up to 8 custom ColorEditor ranges:
    // ce_range_geom[i] = [centre_deg (0..360), half_core_deg, feather_deg, active (0/1)]
    // ce_range_adj[i]  = [hue_shift_deg, sat (-1..1), light (-1..1), 0.0]
    ce_range_geom: array<vec4<f32>, 8>,
    ce_range_adj: array<vec4<f32>, 8>,
    // 256-entry 1D tone LUT [R, G, B, Luma]
    tone_lut: array<vec4<f32>, 256>,
};

const LUMA: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);
const PI: f32 = 3.14159265359;

fn sstep(e0: f32, e1: f32, x: f32) -> f32 {
    let d = e1 - e0;
    if (abs(d) < 1e-7) {
        return select(0.0, 1.0, x >= e1);
    }
    let t = clamp((x - e0) / d, 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

fn encode_display_scalar(c: f32) -> f32 {
    let a = abs(c);
    let lo = a * 12.92;
    let hi = 1.055 * pow(max(a, 1e-12), 1.0 / 2.4) - 0.055;
    let mag = select(hi, lo, a <= 0.0031308);
    return select(-mag, mag, c >= 0.0);
}

fn decode_display_scalar(c: f32) -> f32 {
    let a = abs(c);
    let lo = a / 12.92;
    let hi = pow((a + 0.055) / 1.055, 2.4);
    let mag = select(hi, lo, a <= 0.04045);
    return select(-mag, mag, c >= 0.0);
}

fn encode_display(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        encode_display_scalar(c.x),
        encode_display_scalar(c.y),
        encode_display_scalar(c.z),
    );
}

fn decode_display(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        decode_display_scalar(c.x),
        decode_display_scalar(c.y),
        decode_display_scalar(c.z),
    );
}

fn cbrt_signed(x: f32) -> f32 {
    let mag = pow(abs(x), 1.0 / 3.0);
    return select(-mag, mag, x >= 0.0);
}

fn to_oklab(c: vec3<f32>) -> vec3<f32> {
    let l = cbrt_signed(0.4122214708 * c.r + 0.5363325363 * c.g + 0.0514459929 * c.b);
    let m = cbrt_signed(0.2119034982 * c.r + 0.6806995451 * c.g + 0.1073969566 * c.b);
    let s = cbrt_signed(0.0883024619 * c.r + 0.2817188376 * c.g + 0.6299787005 * c.b);
    return vec3<f32>(
        0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
        1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
        0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
    );
}

fn from_oklab(lab: vec3<f32>) -> vec3<f32> {
    let l_ = lab.x + 0.3963377774 * lab.y + 0.2158037573 * lab.z;
    let m_ = lab.x - 0.1055613458 * lab.y - 0.0638541728 * lab.z;
    let s_ = lab.x - 0.0894841775 * lab.y - 1.2914855480 * lab.z;
    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;
    return vec3<f32>(
        4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
        -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
        -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s,
    );
}

fn sample_layer_lut(layer_idx: u32, x: f32) -> vec4<f32> {
    let t = clamp(x, 0.0, 1.0) * 255.0;
    let i0 = min(u32(floor(t)), 255u);
    let i1 = min(i0 + 1u, 255u);
    let frac = t - f32(i0);
    return mix(layers[layer_idx].tone_lut[i0], layers[layer_idx].tone_lut[i1], frac);
}

fn lut_eval_channel(layer_idx: u32, x: f32, ch: u32) -> f32 {
    let t = clamp(x, 0.0, 1.0);
    let v = sample_layer_lut(layer_idx, t);
    var y = v.x;
    if (ch == 1u) { y = v.y; }
    else if (ch == 2u) { y = v.z; }
    else if (ch == 3u) { y = v.w; }
    return y + (x - t);
}

fn wrap_pos_deg(deg: f32) -> f32 {
    return ((deg % 360.0) + 360.0) % 360.0;
}

fn ce_band_weight(hue_deg: f32, bi: u32) -> f32 {
    var centres = array<f32, 8>(29.0, 62.0, 110.0, 142.0, 195.0, 264.0, 300.0, 340.0);
    let i = bi & 7u;
    let centre = centres[i];
    let prev_centre = centres[(i + 7u) & 7u];
    let next_centre = centres[(i + 1u) & 7u];
    let diff = wrap_pos_deg(hue_deg - centre + 180.0) - 180.0;
    let span = select(wrap_pos_deg(centre - prev_centre), wrap_pos_deg(next_centre - centre), diff >= 0.0);
    let d_abs = abs(diff);
    if (span <= 0.0 || d_abs >= span) {
        return 0.0;
    }
    return 0.5 * (1.0 + cos(PI * d_abs / span));
}

@group(0) @binding(0) var<uniform> du: LayerDispatchUniforms;
@group(0) @binding(1) var<storage, read> layers: array<GpuLayerAdjust>;
@group(0) @binding(2) var base_tex: texture_2d<f32>;
@group(0) @binding(3) var content_tex: texture_2d<f32>;
@group(0) @binding(4) var coarse_tex: texture_2d<f32>;
@group(0) @binding(5) var fine_tex: texture_2d<f32>;
@group(0) @binding(6) var mask_atlas: texture_2d_array<f32>;
@group(0) @binding(7) var out_tex: texture_storage_2d<rgba32float, write>;

@compute @workgroup_size(16, 16)
fn composite_layer(@builtin(global_invocation_id) id: vec3<u32>) {
    let px = du.scissor.x + id.x;
    let py = du.scissor.y + id.y;
    if (px >= du.scissor.z || py >= du.scissor.w || px >= du.info.x || py >= du.info.y) {
        return;
    }

    let coord = vec2<i32>(i32(px), i32(py));
    let layer_idx = du.info.z;
    let base_px = textureLoad(base_tex, coord, 0);
    let mask_val = clamp(textureLoad(mask_atlas, coord, i32(layer_idx), 0).r, 0.0, 1.0);
    let alpha = clamp(mask_val * layers[layer_idx].wb.w, 0.0, 1.0);
    if (alpha <= 1e-6) {
        textureStore(out_tex, coord, base_px);
        return;
    }

    let content_px = textureLoad(content_tex, coord, 0);
    var c = max(content_px.rgb * layers[layer_idx].wb.rgb, vec3<f32>(0.0));

    // Spatial tools (HDR, Dehaze, Clarity/Structure, AdaptiveTone, Monochrome structure)
    if (du.info.w != 0u) {
        let coarse_rgb = max(textureLoad(coarse_tex, coord, 0).rgb * layers[layer_idx].wb.rgb, vec3<f32>(0.0));
        let fine_rgb = max(textureLoad(fine_tex, coord, 0).rgb * layers[layer_idx].wb.rgb, vec3<f32>(0.0));

        // 1. HDR Tone (base-relative highlights/shadows + global whites/blacks)
        let hdr = layers[layer_idx].hdr;
        if (abs(hdr.x) > 1e-5 || abs(hdr.y) > 1e-5 || abs(hdr.z) > 1e-5 || abs(hdr.w) > 1e-5) {
            let b = max(dot(coarse_rgb, LUMA), 1e-5);
            let lb = log2(b / 0.18);
            let sh_w = 1.0 - sstep(-4.25, -0.25, lb);
            let hl_w = sstep(0.25, 3.75, lb);
            let l_cur = max(dot(c, LUMA), 1e-5);
            let ll = log2(l_cur / 0.18);
            var stops = 2.5 * hdr.y * sh_w - 2.0 * hdr.x * hl_w;
            stops = stops + hdr.z * sstep(-0.5, 2.5, ll);
            stops = stops + 1.5 * hdr.w * (1.0 - sstep(-6.0, -2.0, ll));
            c = c * exp2(stops);
        }

        // 2. Dehaze (display-domain dark-channel transmission)
        let dh = layers[layer_idx].detail.w;
        if (abs(dh) > 1e-5) {
            let i_disp = encode_display(max(c, vec3<f32>(0.0)));
            let c_disp = encode_display(max(coarse_rgb, vec3<f32>(0.0)));
            let dark = min(min(c_disp.r, c_disp.g), c_disp.b);
            let a_light = vec3<f32>(0.92, 0.92, 0.92);
            var j_disp = i_disp;
            if (dh >= 0.0) {
                let d_norm = dark / 0.92;
                let t = clamp(1.0 - 0.85 * dh * d_norm, 0.25, 1.0);
                j_disp = (i_disp - a_light) / t + a_light;
            } else {
                let t = 1.0 + 0.6 * dh;
                j_disp = i_disp * t + a_light * (1.0 - t);
            }
            c = decode_display(max(j_disp, vec3<f32>(0.0)));
        }

        // 3. Clarity & Structure (exact KernelLibrary.localContrast)
        let det = layers[layer_idx].detail;
        if (abs(det.x) > 1e-5 || abs(det.y) > 1e-5) {
            let l_cur = max(dot(c, LUMA), 1e-5);
            let ll = log2(l_cur);
            let d_large = ll - log2(max(dot(coarse_rgb, LUMA), 1e-5));
            let d_small = ll - log2(max(dot(fine_rgb, LUMA), 1e-5));
            let mid = log2(l_cur / 0.18);
            let mid_w = exp(-(mid * mid) / 12.5);
            var stops = (det.x * d_large + det.y * d_small) * 0.9 * mid_w;
            if (det.z > 1.5) {
                let edge = max(abs(d_large), abs(d_small));
                stops = stops / (1.0 + (edge * edge) / 2.25);
            }
            if (det.z > 0.5 && det.z < 1.5) {
                stops = stops * 1.3;
            }
            stops = clamp(stops, -2.0, 2.0);
            let f = exp2(stops);
            c = c * f;
            if (det.z > 0.5 && det.z < 1.5) {
                let lo = l_cur * f;
                c = vec3<f32>(lo) + (c - vec3<f32>(lo)) * (1.0 + 0.5 * clamp(stops, -1.0, 1.0));
            }
        }

        // 4. Adaptive Tone (Dynamic Brightness, Amplify Whites/Blacks, Soft Contrast)
        let ad = layers[layer_idx].adaptive;
        if (abs(ad.x) > 1e-5 || ad.y > 1e-5 || ad.z > 1e-5 || abs(ad.w) > 1e-5) {
            let l_cur = max(dot(c, LUMA), 1e-5);
            let y_cur = clamp(encode_display_scalar(l_cur), 0.0, 1.0);
            let y_base = clamp(encode_display_scalar(max(dot(coarse_rgb, LUMA), 1e-5)), 0.0, 1.0);
            var ny = y_cur;
            ny = ny + ad.x * 0.25 * (1.0 - abs(2.0 * y_base - 1.0));
            ny = ny + ad.y * 0.20 * sstep(0.55, 0.98, y_cur);
            ny = ny - ad.z * 0.20 * (1.0 - sstep(0.02, 0.45, y_cur));
            ny = ny + ad.w * 0.35 * (y_cur - y_base) * 4.0 * y_cur * (1.0 - y_cur);
            let nl = decode_display_scalar(clamp(ny, 0.0, 1.0));
            c = c * clamp(nl / l_cur, 0.0, 8.0);
        }

        // 5. Monochrome 5-band structure (master, shadows, midtones, highlights, fine)
        let ms = layers[layer_idx].mono_struct;
        let mf = layers[layer_idx].flags0.x;
        if (abs(ms.x) > 1e-5 || abs(ms.y) > 1e-5 || abs(ms.z) > 1e-5 || abs(ms.w) > 1e-5 || abs(mf) > 1e-5) {
            let l_cur = max(dot(c, LUMA), 1e-5);
            let y_cur = clamp(encode_display_scalar(l_cur), 0.0, 1.0);
            let y_coarse = clamp(encode_display_scalar(max(dot(coarse_rgb, LUMA), 1e-5)), 0.0, 1.0);
            let y_fine = clamp(encode_display_scalar(max(dot(fine_rgb, LUMA), 1e-5)), 0.0, 1.0);
            let ws = (1.0 - y_coarse) * (1.0 - y_coarse);
            let wh = y_coarse * y_coarse;
            let wm = 2.0 * y_coarse * (1.0 - y_coarse);
            let gain = ms.x + ms.y * ws + ms.z * wm + ms.w * wh;
            let ny = clamp(y_cur + 0.65 * gain * (y_cur - y_coarse) + 0.55 * mf * (y_cur - y_fine), 0.0, 1.0);
            let nl = decode_display_scalar(ny);
            c = c * clamp(nl / l_cur, 0.0, 8.0);
        }
    }

    // 6. Pointwise Tone (Exposure, Saturation, Contrast, Brightness, Levels & Curves 1D LUT)
    let t0 = layers[layer_idx].tone0;
    let lut_rgb_on = layers[layer_idx].flags0.y > 0.5;
    let lut_luma_on = layers[layer_idx].flags0.z > 0.5;
    if (abs(t0.x) > 1e-5 || abs(t0.y) > 1e-5 || abs(t0.z) > 1e-5 || abs(t0.w) > 1e-5 || lut_rgb_on || lut_luma_on) {
        c = c * exp2(t0.x);
        let l = dot(c, LUMA);
        c = vec3<f32>(l) + (c - vec3<f32>(l)) * (1.0 + t0.w);
        if (abs(t0.y) > 1e-5 && l > 1e-6) {
            let y = encode_display_scalar(l);
            let t = clamp(y, 0.0, 1.0);
            let k = 0.5 * t0.y;
            let ny = y + k * (t - 0.5) * 4.0 * t * (1.0 - t);
            c = c * (decode_display_scalar(ny) / l);
        }
        var d = encode_display(c);
        if (abs(t0.z) > 1e-5) {
            let g = exp2(-t0.z);
            let a = clamp(abs(d), vec3<f32>(0.0), vec3<f32>(1.0));
            let sg = sign(d);
            let p = vec3<f32>(pow(max(a.x, 1e-12), g), pow(max(a.y, 1e-12), g), pow(max(a.z, 1e-12), g));
            d = sg * (select(vec3<f32>(0.0), p, a > vec3<f32>(0.0)) + (abs(d) - a));
        }
        if (lut_rgb_on) {
            d = vec3<f32>(
                lut_eval_channel(layer_idx, d.r, 0u),
                lut_eval_channel(layer_idx, d.g, 1u),
                lut_eval_channel(layer_idx, d.b, 2u),
            );
        }
        if (lut_luma_on) {
            let yd = dot(d, LUMA);
            if (yd > 1e-5) {
                d = d * (lut_eval_channel(layer_idx, yd, 3u) / yd);
            }
        }
        c = decode_display(d);
    }

    // 7. OKLab Colour (Color Editor 8 bands + SkinTone uniformity + Color Balance 4 zones)
    let has_ce = layers[layer_idx].flags0.w > 0.5;
    let has_cb = layers[layer_idx].flags1.x > 0.5;
    let has_skin = layers[layer_idx].flags1.y > 0.5;
    if (has_ce || has_cb || has_skin) {
        let lab = to_oklab(c);
        var L = lab.x;
        var C = length(lab.yz);
        var h = select(0.0, atan2(lab.z, lab.y), C > 1e-6);
        var h_deg = h * 57.29577951;
        if (h_deg < 0.0) { h_deg = h_deg + 360.0; }
        let cw = sstep(0.008, 0.05, C);

        if (has_ce) {
            var dh_deg = 0.0;
            var ds = 0.0;
            var dl = 0.0;
            for (var bi = 0u; bi < 8u; bi = bi + 1u) {
                let b = layers[layer_idx].ce_bands[bi];
                if (abs(b.x) < 1e-5 && abs(b.y) < 1e-5 && abs(b.z) < 1e-5) {
                    continue;
                }
                let w = ce_band_weight(h_deg, bi);
                if (w > 0.0) {
                    dh_deg = dh_deg + w * b.x;
                    ds = ds + w * b.y;
                    dl = dl + w * b.z;
                }
            }
            let range_count = min(u32(layers[layer_idx].skin_range.w + 0.5), 8u);
            for (var ri = 0u; ri < range_count; ri = ri + 1u) {
                let rg = layers[layer_idx].ce_range_geom[ri];
                if (rg.w < 0.5) {
                    continue;
                }
                let ra = layers[layer_idx].ce_range_adj[ri];
                let d_ang = abs(((h_deg - rg.x + 540.0) % 360.0) - 180.0);
                var w = 0.0;
                if (d_ang <= rg.y) {
                    w = 1.0;
                } else if (d_ang < rg.y + rg.z) {
                    w = 0.5 * (1.0 + cos(PI * (d_ang - rg.y) / rg.z));
                }
                if (w > 0.0) {
                    dh_deg = dh_deg + w * ra.x;
                    ds = ds + w * ra.y;
                    dl = dl + w * ra.z;
                }
            }
            dh_deg = clamp(dh_deg, -60.0, 60.0);
            ds = clamp(ds, -1.0, 1.0);
            dl = clamp(dl, -1.0, 1.0);
            h = h + dh_deg * (PI / 180.0) * cw;
            C = C * max(1.0 + ds * cw, 0.0);
            L = L * (1.0 + 0.35 * dl * cw);
        }

        if (has_skin) {
            let sr = layers[layer_idx].skin_range;
            let d_ang = abs(((h_deg - sr.x + 540.0) % 360.0) - 180.0);
            var w_skin = 0.0;
            if (d_ang <= sr.y) {
                w_skin = 1.0;
            } else if (d_ang < sr.y + sr.z) {
                w_skin = 0.5 * (1.0 + cos(PI * (d_ang - sr.y) / sr.z));
            }
            w_skin = w_skin * cw;
            let skin_h = layers[layer_idx].flags1.z;
            let dh = atan2(sin(skin_h - h), cos(skin_h - h));
            h = h + dh * w_skin * layers[layer_idx].flags1.w;
            let sp = layers[layer_idx].skin_params;
            C = mix(C, sp.z, w_skin * sp.x);
            L = mix(L, sp.w, w_skin * sp.y * 0.5);
        }

        var ab = C * vec2<f32>(cos(h), sin(h));

        if (has_cb) {
            let l_c = clamp(L, 0.0, 1.0);
            let ws = (1.0 - l_c) * (1.0 - l_c);
            let wh = l_c * l_c;
            let wm = 2.0 * l_c * (1.0 - l_c);
            let m = layers[layer_idx].cb_master;
            let sh = layers[layer_idx].cb_shadows;
            let md = layers[layer_idx].cb_midtones;
            let hi = layers[layer_idx].cb_highlights;
            let total = m + sh * ws + md * wm + hi * wh;
            let sat = (1.0 + m.z) * (1.0 + sh.z * ws) * (1.0 + md.z * wm) * (1.0 + hi.z * wh);
            ab = ab * max(sat, 0.0) + total.xy;
            L = L * exp2(0.6 * (m.w + sh.w * ws + md.w * wm + hi.w * wh));
        }

        c = from_oklab(vec3<f32>(L, ab.x, ab.y));
    }

    let blended = mix(base_px.rgb, c, alpha);
    textureStore(out_tex, coord, vec4<f32>(blended, base_px.a));
}

// ---- On-GPU Mask Overlay (`M`: Tint or Black & White Matte) ----------------------

@compute @workgroup_size(16, 16)
fn apply_mask_overlay(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = du.info.x;
    let h = du.info.y;
    if (id.x >= w || id.y >= h) {
        return;
    }
    let coord = vec2<i32>(i32(id.x), i32(id.y));
    let px = textureLoad(base_tex, coord, 0);
    let m = clamp(textureLoad(mask_atlas, coord, i32(du.info.z), 0).r, 0.0, 1.0);
    if (du.info.w == 1u) {
        // Black & White grayscale matte scaled by layer opacity (`du.overlay_color.a`).
        let v = clamp(m * du.overlay_color.a, 0.0, 1.0);
        let lin = decode_display(vec3<f32>(v, v, v));
        textureStore(out_tex, coord, vec4<f32>(lin, px.a));
        return;
    }
    let a = clamp(m * du.overlay_color.a, 0.0, 1.0);
    if (a <= 1e-6) {
        textureStore(out_tex, coord, px);
        return;
    }
    let disp = encode_display(max(px.rgb, vec3<f32>(0.0)));
    let mixed = mix(disp, du.overlay_color.rgb, a);
    textureStore(out_tex, coord, vec4<f32>(decode_display(mixed), px.a));
}
