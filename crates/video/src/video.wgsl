// YCbCr (2-plane semi-planar or 3-plane planar, 8-bit or 10-bit MSB/LSB) ->
// scene-linear Extended sRGB render shader with display-only 3D LOG LUT and
// per-frame exposure/contrast/saturation hook (invariant 2: display-only).

struct Uniforms {
    fit: vec4<f32>,
    format: vec4<u32>,     // x=layout, y=matrix, z=range, w=alignment
    color: vec4<u32>,      // x=transfer, y=primaries (0=709,1=2020,2=display_p3), z=tone_map_sdr, w=lut_size (0=off)
    hook: vec4<f32>,       // x=exposure_gain, y=contrast, z=saturation, w=pad
    background: vec4<f32>, // letterbox background in linear sRGB
    transform: vec4<u32>,  // x=orientation (EXIF 1..=8), yzw=reserved
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var tex_y: texture_2d<f32>;
@group(0) @binding(3) var tex_u: texture_2d<f32>;
@group(0) @binding(4) var tex_v: texture_2d<f32>;
@group(0) @binding(5) var log_lut: texture_3d<f32>;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VsOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    let p = positions[idx];
    var out: VsOut;
    out.pos = vec4<f32>(p, 0.0, 1.0);
    // Clip (-1, 1) -> UV (0, 0) top-left; (1, -1) -> (1, 1) bottom-right.
    out.uv = vec2<f32>((p.x + 1.0) * 0.5, (1.0 - p.y) * 0.5);
    return out;
}

fn decode_ycbcr(raw: vec3<f32>, range_mode: u32, alignment: u32) -> vec3<f32> {
    var y: f32;
    var cb: f32;
    var cr: f32;

    if alignment == 0u {
        let v = raw * 255.0;
        if range_mode == 0u {
            y = (v.x - 16.0) / 219.0;
            cb = (v.y - 128.0) / 224.0;
            cr = (v.z - 128.0) / 224.0;
        } else {
            y = v.x / 255.0;
            cb = (v.y - 128.0) / 255.0;
            cr = (v.z - 128.0) / 255.0;
        }
    } else {
        // 10-bit in 16-bit unorm:
        // alignment == 1u: MSB-aligned (P010 / P210 / VideoToolbox x420/x422): val10 = raw * (65535 / 64).
        // alignment == 2u: LSB-aligned (yuv420p10le / yuv422p10le):           val10 = raw * 65535.
        let scale = select(65535.0, 65535.0 / 64.0, alignment == 1u);
        let v = raw * scale;
        if range_mode == 0u {
            y = (v.x - 64.0) / 876.0;
            cb = (v.y - 512.0) / 896.0;
            cr = (v.z - 512.0) / 896.0;
        } else {
            y = v.x / 1023.0;
            cb = (v.y - 512.0) / 1023.0;
            cr = (v.z - 512.0) / 1023.0;
        }
    }
    return vec3<f32>(y, cb, cr);
}

fn ycbcr_to_rgb(ycc: vec3<f32>, matrix_mode: u32) -> vec3<f32> {
    let y = ycc.x;
    let cb = ycc.y;
    let cr = ycc.z;
    var kr: f32 = 0.2126;
    var kb: f32 = 0.0722;
    if matrix_mode == 0u {
        kr = 0.299;
        kb = 0.114;
    } else if matrix_mode == 2u {
        kr = 0.2627;
        kb = 0.0593;
    }
    let kg = 1.0 - kr - kb;
    let r = y + (2.0 * (1.0 - kr)) * cr;
    let b = y + (2.0 * (1.0 - kb)) * cb;
    let g = y - (2.0 * kb * (1.0 - kb) / kg) * cb - (2.0 * kr * (1.0 - kr) / kg) * cr;
    return vec3<f32>(r, g, b);
}

fn srgb_eotf_scalar(c: f32) -> f32 {
    let x = max(c, 0.0);
    if x <= 0.04045 {
        return x / 12.92;
    }
    return pow((x + 0.055) / 1.055, 2.4);
}

fn pq_eotf_scalar(c: f32) -> f32 {
    // SMPTE ST 2084 EOTF -> linear luminance normalised so diffuse white (203 nits) = 1.0.
    let m1 = 0.1593017578125;
    let m2 = 78.84375;
    let c1 = 0.8359375;
    let c2 = 18.8515625;
    let c3 = 18.6875;
    let x = clamp(c, 0.0, 1.0);
    let xp = pow(x, 1.0 / m2);
    let num = max(xp - c1, 0.0);
    let den = max(c2 - c3 * xp, 1e-6);
    let nits = 10000.0 * pow(num / den, 1.0 / m1);
    return nits / 203.0;
}

fn hlg_inv_oetf_scalar(c: f32) -> f32 {
    let a = 0.17883277;
    let b = 0.28466892;
    let k = 0.55991073;
    let x = clamp(c, 0.0, 1.0);
    if x <= 0.5 {
        return (x * x) / 3.0;
    }
    return (exp((x - k) / a) + b) / 12.0;
}

fn hlg_eotf_rgb(rgb: vec3<f32>) -> vec3<f32> {
    // ITU-R BT.2100 HLG inverse-OETF + OOTF (gamma = 1.2 for 1000-nit reference display),
    // normalized so SDR diffuse white (203 nits) = 1.0 (EDR headroom up to ~4.93).
    let e = vec3<f32>(hlg_inv_oetf_scalar(rgb.r), hlg_inv_oetf_scalar(rgb.g), hlg_inv_oetf_scalar(rgb.b));
    let ys = max(dot(e, vec3<f32>(0.2627, 0.6780, 0.0593)), 1e-6);
    let ootf_gain = pow(ys, 0.2); // gamma - 1 = 1.2 - 1.0 = 0.2
    let peak_scale = 1000.0 / 203.0;
    return e * (ootf_gain * peak_scale);
}

fn to_linear(rgb: vec3<f32>, transfer: u32) -> vec3<f32> {
    if transfer == 1u {
        return vec3<f32>(pq_eotf_scalar(rgb.r), pq_eotf_scalar(rgb.g), pq_eotf_scalar(rgb.b));
    }
    if transfer == 2u {
        return hlg_eotf_rgb(rgb);
    }
    return vec3<f32>(srgb_eotf_scalar(rgb.r), srgb_eotf_scalar(rgb.g), srgb_eotf_scalar(rgb.b));
}

fn bt2020_to_bt709(rgb: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        1.6604910 * rgb.r - 0.5876411 * rgb.g - 0.0728499 * rgb.b,
        -0.1245505 * rgb.r + 1.1328999 * rgb.g - 0.0083494 * rgb.b,
        -0.0181508 * rgb.r - 0.1005789 * rgb.g + 1.1187297 * rgb.b,
    );
}

fn display_p3_to_bt709(rgb: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        1.2249401 * rgb.r - 0.2249401 * rgb.g,
        -0.0420569 * rgb.r + 1.0420569 * rgb.g,
        -0.0196376 * rgb.r - 0.0786361 * rgb.g + 1.0982737 * rgb.b,
    );
}

// Inverse EXIF orientation mapping from upright display UV [0, 1]^2 to coded texture UV [0, 1]^2.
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
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let uv = in.uv * u.fit.xy + u.fit.zw;
    if uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0 {
        return u.background;
    }

    let sample_uv = orient_uv(uv, u.transform.x);
    let plane_layout = u.format.x;
    var rgb_prime: vec3<f32>;

    if plane_layout == 2u {
        rgb_prime = textureSampleLevel(tex_y, samp, sample_uv, 0.0).rgb;
    } else {
        let y_raw = textureSampleLevel(tex_y, samp, sample_uv, 0.0).r;
        var cb_raw: f32;
        var cr_raw: f32;
        if plane_layout == 0u {
            let cbcr = textureSampleLevel(tex_u, samp, sample_uv, 0.0).rg;
            cb_raw = cbcr.x;
            cr_raw = cbcr.y;
        } else {
            cb_raw = textureSampleLevel(tex_u, samp, sample_uv, 0.0).r;
            cr_raw = textureSampleLevel(tex_v, samp, sample_uv, 0.0).r;
        }
        let ycc = decode_ycbcr(vec3<f32>(y_raw, cb_raw, cr_raw), u.format.z, u.format.w);
        rgb_prime = ycbcr_to_rgb(ycc, u.format.y);
    }

    var lin: vec3<f32>;
    if u.color.w > 1u {
        // Display-only 3D LOG LUT (pre-baked to display-linear Rec.709).
        // Half-texel inset maps [0, 1] exactly to LUT lattice centres [0, N-1].
        let n = f32(u.color.w);
        let coord = (clamp(rgb_prime, vec3<f32>(0.0), vec3<f32>(1.0)) * (n - 1.0) + 0.5) / n;
        lin = textureSampleLevel(log_lut, samp, coord, 0.0).rgb;
    } else {
        lin = to_linear(rgb_prime, u.color.x);
        if u.color.y == 1u {
            lin = bt2020_to_bt709(lin);
        } else if u.color.y == 2u {
            lin = display_p3_to_bt709(lin);
        }
    }

    // Per-frame display-only colour hook in scene-linear float.
    lin = lin * u.hook.x;
    let contrast = u.hook.y;
    if abs(contrast - 1.0) > 1e-4 {
        let pivot = 0.18;
        lin = pivot * pow(max(lin / pivot, vec3<f32>(0.0)), vec3<f32>(contrast));
    }
    let sat = u.hook.z;
    if abs(sat - 1.0) > 1e-4 {
        let luma = dot(lin, vec3<f32>(0.2126, 0.7152, 0.0722));
        lin = mix(vec3<f32>(luma), lin, sat);
    }

    if u.color.z != 0u {
        let luma = max(dot(lin, vec3<f32>(0.2126, 0.7152, 0.0722)), 1e-6);
        let mapped = luma / (1.0 + luma);
        lin = lin * (mapped / luma);
    }

    return vec4<f32>(lin, 1.0);
}
