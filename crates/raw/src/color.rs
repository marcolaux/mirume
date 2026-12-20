//! DNG colour matrices, illuminant interpolation, Bradford D50 -> D65
//! chromatic adaptation into scene-linear sRGB / Rec.709 (D65), and auto WB.

use crate::meta::{CfaPattern, RawFrame, CH_B, CH_G, CH_R};

/// Row-major 3×3 matrix in `f64` for colour-space derivations.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mat3(pub [[f64; 3]; 3]);

impl Mat3 {
    pub const IDENTITY: Self = Self([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);

    pub fn mul_vec(self, v: [f64; 3]) -> [f64; 3] {
        let m = self.0;
        [
            m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
            m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
            m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
        ]
    }

    pub fn mul_mat(self, rhs: Self) -> Self {
        let a = self.0;
        let b = rhs.0;
        let mut out = [[0.0; 3]; 3];
        for r in 0..3 {
            for c in 0..3 {
                out[r][c] = a[r][0] * b[0][c] + a[r][1] * b[1][c] + a[r][2] * b[2][c];
            }
        }
        Self(out)
    }

    pub fn inverse(self) -> Option<Self> {
        let m = self.0;
        let c00 = m[1][1] * m[2][2] - m[1][2] * m[2][1];
        let c01 = -(m[1][0] * m[2][2] - m[1][2] * m[2][0]);
        let c02 = m[1][0] * m[2][1] - m[1][1] * m[2][0];
        let c10 = -(m[0][1] * m[2][2] - m[0][2] * m[2][1]);
        let c11 = m[0][0] * m[2][2] - m[0][2] * m[2][0];
        let c12 = -(m[0][0] * m[2][1] - m[0][1] * m[2][0]);
        let c20 = m[0][1] * m[1][2] - m[0][2] * m[1][1];
        let c21 = -(m[0][0] * m[1][2] - m[0][2] * m[1][0]);
        let c22 = m[0][0] * m[1][1] - m[0][1] * m[1][0];
        let det = m[0][0] * c00 + m[0][1] * c01 + m[0][2] * c02;
        if det.abs() < 1e-12 || !det.is_finite() {
            return None;
        }
        let inv = 1.0 / det;
        Some(Self([
            [c00 * inv, c10 * inv, c20 * inv],
            [c01 * inv, c11 * inv, c21 * inv],
            [c02 * inv, c12 * inv, c22 * inv],
        ]))
    }

    pub fn to_f32(self) -> [[f32; 3]; 3] {
        let m = self.0;
        [
            [m[0][0] as f32, m[0][1] as f32, m[0][2] as f32],
            [m[1][0] as f32, m[1][1] as f32, m[1][2] as f32],
            [m[2][0] as f32, m[2][1] as f32, m[2][2] as f32],
        ]
    }
}

/// CIE XYZ (D65) -> linear sRGB / Rec.709 (D65).
pub const XYZ_D65_TO_SRGB: Mat3 = Mat3([
    [3.2404542, -1.5371385, -0.4985314],
    [-0.9692660, 1.8760108, 0.0415560],
    [0.0556434, -0.2040259, 1.0572252],
]);

/// Bradford cone-response matrix (`M_BFD`: CIE XYZ -> LMS cone responses),
/// matching the DNG SDK (`MapWhiteMatrix`).
pub const BRADFORD_CONE: Mat3 = Mat3([
    [0.8951, 0.2664, -0.1614],
    [-0.7502, 1.7135, 0.0367],
    [0.0389, -0.0685, 1.0296],
]);

/// Bradford chromatic adaptation matrix from D50 (DNG PCS) to D65 (sRGB / Rec.709).
pub const BRADFORD_D50_TO_D65: Mat3 = Mat3([
    [0.9555766, -0.0230393, 0.0631636],
    [-0.0282895, 1.0099416, 0.0210077],
    [0.0122982, -0.0204830, 1.3299098],
]);

/// CIE D50 reference white tristimulus values (DNG PCS white point).
pub const D50_WHITE: [f64; 3] = [0.96422, 1.0, 0.82521];

/// CIE D65 reference white tristimulus values (sRGB / Rec.709 white point).
pub const D65_WHITE: [f64; 3] = [0.95047, 1.0, 1.08883];

/// CIE XYZ (D50) -> linear sRGB (D65), with Bradford adaptation folded in.
pub fn xyz_d50_to_srgb() -> Mat3 {
    XYZ_D65_TO_SRGB.mul_mat(BRADFORD_D50_TO_D65)
}

/// Computes the Bradford chromatic adaptation matrix mapping CIE XYZ under
/// `src_white` to CIE XYZ under `dst_white`. Returns `None` if either white
/// point has non-finite or non-positive cone responses.
pub fn bradford_adapt(src_white: [f64; 3], dst_white: [f64; 3]) -> Option<Mat3> {
    let src_cone = BRADFORD_CONE.mul_vec(src_white);
    let dst_cone = BRADFORD_CONE.mul_vec(dst_white);
    if src_cone.iter().any(|&v| !v.is_finite() || v <= 1e-6)
        || dst_cone.iter().any(|&v| !v.is_finite() || v <= 1e-6)
    {
        return None;
    }
    let inv = BRADFORD_CONE.inverse()?;
    let scale = [dst_cone[0] / src_cone[0], dst_cone[1] / src_cone[1], dst_cone[2] / src_cone[2]];
    Some(inv.mul_mat(diag(scale)).mul_mat(BRADFORD_CONE))
}

fn diag(v: [f64; 3]) -> Mat3 {
    Mat3([[v[0], 0.0, 0.0], [0.0, v[1], 0.0], [0.0, 0.0, v[2]]])
}

/// Normalises each row of `cam_to_srgb` so neutral `[1, 1, 1]` maps to `[1, 1, 1]`.
pub fn normalise_white_balance(m: Mat3) -> Mat3 {
    let mut out = m.0;
    for row in &mut out {
        let sum = row[0] + row[1] + row[2];
        if sum.abs() > 1e-6 {
            row[0] /= sum;
            row[1] /= sum;
            row[2] /= sum;
        }
    }
    Mat3(out)
}

/// Derives a normalised WB-balanced `cam_to_srgb` (D65) matrix from a DNG
/// `ColorMatrix` (`XYZ -> Camera_raw`), optional `ForwardMatrix`
/// (`Camera_WB -> XYZ_D50`), and optional `as_shot_wb` multipliers (`[R, G, B]`).
///
/// Per the DNG specification (Chapter 6):
/// - When `forward_matrix` is present, it already maps white-balanced camera RGB
///   directly to CIE XYZ D50 (PCS), which is then Bradford-adapted to sRGB D65.
/// - Otherwise `ColorMatrix` maps scene-illuminant CIE XYZ to **un-balanced**
///   camera RGB. Given `as_shot_wb`, `CameraNeutral = [1/wb_r, 1/wb_g, 1/wb_b]`
///   gives the scene white point `XYZ_scene_white = ColorMatrix^-1 * CameraNeutral`,
///   so `cam_to_srgb = XYZ_D65_TO_SRGB * Bradford(XYZ_scene_white -> D65) * ColorMatrix^-1 * diag(CameraNeutral)`.
///   (Adapting `XYZ_scene_white -> D50 -> D65` collapses algebraically to a single
///   Bradford adaptation `XYZ_scene_white -> D65`.)
/// - When `as_shot_wb` is absent or yields a degenerate white point, falls back
///   to assuming a D50 neutral (`ColorMatrix * D50_WHITE`).
pub fn cam_to_srgb_from_dng(
    color_matrix_xyz_to_cam: [[f64; 3]; 3],
    forward_matrix_cam_to_xyz_d50: Option<[[f64; 3]; 3]>,
    as_shot_wb: Option<[f32; 3]>,
) -> [[f32; 3]; 3] {
    if let Some(fm) = forward_matrix_cam_to_xyz_d50 {
        let cam_to_srgb = xyz_d50_to_srgb().mul_mat(Mat3(fm));
        return normalise_white_balance(cam_to_srgb).to_f32();
    }

    let cm = Mat3(color_matrix_xyz_to_cam);
    let Some(inv) = cm.inverse() else {
        return Mat3::IDENTITY.to_f32();
    };

    if let Some(wb) = as_shot_wb
        && wb.iter().all(|&v| v.is_finite() && v > 1e-6)
    {
        let neutral = [
            1.0 / f64::from(wb[0]),
            1.0 / f64::from(wb[1]),
            1.0 / f64::from(wb[2]),
        ];
        let scene_white_xyz = inv.mul_vec(neutral);
        if let Some(adapt) = bradford_adapt(scene_white_xyz, D65_WHITE) {
            let cam_to_xyz_d65 = adapt.mul_mat(inv.mul_mat(diag(neutral)));
            let cam_to_srgb = XYZ_D65_TO_SRGB.mul_mat(cam_to_xyz_d65);
            return normalise_white_balance(cam_to_srgb).to_f32();
        }
    }

    // Fallback when no usable as-shot WB is available: assume D50 neutral.
    let neutral_d50 = cm.mul_vec(D50_WHITE);
    let cam_to_xyz_d50 = inv.mul_mat(diag(neutral_d50));
    let cam_to_srgb = xyz_d50_to_srgb().mul_mat(cam_to_xyz_d50);
    normalise_white_balance(cam_to_srgb).to_f32()
}

/// Derives a normalised WB-balanced `cam_to_srgb` (D65) matrix from a
/// `XYZ_D65 -> Camera_raw` matrix (such as LibRaw's `cam_xyz` fallback).
pub fn cam_to_srgb_from_xyz_d65(xyz_d65_to_cam: [[f64; 3]; 3]) -> [[f32; 3]; 3] {
    let cm = Mat3(xyz_d65_to_cam);
    let Some(inv) = cm.inverse() else {
        return Mat3::IDENTITY.to_f32();
    };
    let neutral = cm.mul_vec(D65_WHITE);
    let cam_to_srgb = XYZ_D65_TO_SRGB.mul_mat(inv.mul_mat(diag(neutral)));
    normalise_white_balance(cam_to_srgb).to_f32()
}

/// Interpolates two DNG calibration matrices by `weight` (`0.0` = illuminant 1,
/// `1.0` = illuminant 2).
pub fn lerp_matrix(a: [[f64; 3]; 3], b: [[f64; 3]; 3], weight: f64) -> [[f64; 3]; 3] {
    let t = weight.clamp(0.0, 1.0);
    let mut out = [[0.0; 3]; 3];
    for r in 0..3 {
        for c in 0..3 {
            out[r][c] = a[r][c] * (1.0 - t) + b[r][c] * t;
        }
    }
    out
}

/// Converts LibRaw's `rgb_cam` (`[3][4]`, already Camera -> sRGB) into a
/// normalised 3×3 `cam_to_srgb` matrix.
pub fn cam_to_srgb_from_libraw_rgb_cam(rgb_cam: [[f32; 4]; 3]) -> [[f32; 3]; 3] {
    let m = Mat3([
        [f64::from(rgb_cam[0][0]), f64::from(rgb_cam[0][1]), f64::from(rgb_cam[0][2])],
        [f64::from(rgb_cam[1][0]), f64::from(rgb_cam[1][1]), f64::from(rgb_cam[1][2])],
        [f64::from(rgb_cam[2][0]), f64::from(rgb_cam[2][1]), f64::from(rgb_cam[2][2])],
    ]);
    // Check for degenerate / monochrome identity matrix.
    if m.inverse().is_none() {
        return Mat3::IDENTITY.to_f32();
    }
    normalise_white_balance(m).to_f32()
}

/// Maps an EXIF `LightSource` / DNG `CalibrationIlluminant` tag value to its
/// correlated colour temperature in Kelvin.
pub fn exif_illuminant_kelvin(light_source: u16) -> Option<f64> {
    match light_source {
        1 => Some(5500.0),  // Daylight
        2 => Some(4200.0),  // Fluorescent
        3 => Some(2856.0),  // Tungsten (incandescent)
        4 => Some(5500.0),  // Flash
        9 => Some(5500.0),  // Fine weather
        10 => Some(6500.0), // Cloudy weather
        11 => Some(7500.0), // Shade
        12 => Some(6430.0), // Daylight fluorescent
        13 => Some(5000.0), // Day white fluorescent
        14 => Some(4230.0), // Cool white fluorescent
        15 => Some(3450.0), // White fluorescent
        17 => Some(2856.0), // Standard light A
        18 => Some(4874.0), // Standard light B
        19 => Some(6774.0), // Standard light C
        20 => Some(5503.0), // D55
        21 => Some(6504.0), // D65
        22 => Some(7504.0), // D75
        23 => Some(5003.0), // D50
        24 => Some(3200.0), // ISO studio tungsten
        _ => None,
    }
}

/// Computes McCamy correlated colour temperature (Kelvin) and green–magenta
/// tint (derived from CIE 1960 UCS `Duv` against the Krystek Planckian locus;
/// negative = green, positive = magenta) from CIE XYZ tristimulus values.
pub fn xyz_to_cct_tint(xyz: [f64; 3]) -> Option<(f64, f64)> {
    let sum = xyz[0] + xyz[1] + xyz[2];
    if !sum.is_finite() || sum <= 1e-12 {
        return None;
    }
    let x = xyz[0] / sum;
    let y = xyz[1] / sum;
    if !x.is_finite() || !y.is_finite() || (0.1858 - y).abs() < 1e-6 {
        return None;
    }
    // McCamy (1992) cubic CCT approximation.
    let n = (x - 0.3320) / (0.1858 - y);
    let cct = (449.0 * n * n * n + 3525.0 * n * n + 6823.3 * n + 5520.33).clamp(1500.0, 50000.0);
    if !cct.is_finite() {
        return None;
    }

    // CIE 1960 UCS chromaticity (u, v) vs Krystek (1985) Planckian locus (u0, v0).
    let denom = -2.0 * x + 12.0 * y + 3.0;
    let tint = if denom.abs() > 1e-9 {
        let u = 4.0 * x / denom;
        let v = 6.0 * y / denom;
        let t = cct;
        let t2 = t * t;
        let u0 = (0.860117757 + 1.54118254e-4 * t + 1.28641212e-7 * t2)
            / (1.0 + 8.42420235e-4 * t + 7.08145163e-7 * t2);
        let v0 = (0.317398726 + 4.22806245e-5 * t + 4.20481691e-8 * t2)
            / (1.0 - 2.89741816e-5 * t + 1.61456053e-7 * t2);
        let du = u - u0;
        let dv = v - v0;
        let duv = du.hypot(dv).copysign(dv);
        (-duv * 3000.0).clamp(-150.0, 150.0)
    } else {
        0.0
    };
    Some((cct, tint))
}

/// Estimates `(kelvin, tint)` from `as_shot_wb` and a single `XYZ -> Camera`
/// matrix (`ColorMatrix` or LibRaw `cam_xyz`).
pub fn cct_tint_from_matrix(
    as_shot_wb: [f32; 3],
    xyz_to_cam: [[f64; 3]; 3],
) -> Option<(f32, f32)> {
    let inv = Mat3(xyz_to_cam).inverse()?;
    let n = [
        1.0 / f64::from(as_shot_wb[0].max(1e-6)),
        1.0 / f64::from(as_shot_wb[1].max(1e-6)),
        1.0 / f64::from(as_shot_wb[2].max(1e-6)),
    ];
    let xyz = inv.mul_vec(n);
    let (k, t) = xyz_to_cct_tint(xyz)?;
    Some((k as f32, t as f32))
}

/// Output of dual-illuminant mired CCT matrix interpolation.
#[derive(Clone, Copy, Debug)]
pub struct DualIlluminantResult {
    pub color_matrix: [[f64; 3]; 3],
    pub forward_matrix: Option<[[f64; 3]; 3]>,
    pub weight: f64,
    pub kelvin: Option<f32>,
    pub tint: Option<f32>,
}

/// Interpolates dual-illuminant DNG `ColorMatrix1/2` (and optional
/// `ForwardMatrix1/2`) at the scene's actual white balance using 4 fixed-point
/// mired (`1e6 / T`) iterations against `as_shot_wb`.
pub fn interpolate_dual_illuminant(
    as_shot_wb: [f32; 3],
    cm1: [[f64; 3]; 3],
    illum1: u16,
    cm2: [[f64; 3]; 3],
    illum2: u16,
    fm1: Option<[[f64; 3]; 3]>,
    fm2: Option<[[f64; 3]; 3]>,
) -> DualIlluminantResult {
    let n = [
        1.0 / f64::from(as_shot_wb[0].max(1e-6)),
        1.0 / f64::from(as_shot_wb[1].max(1e-6)),
        1.0 / f64::from(as_shot_wb[2].max(1e-6)),
    ];

    let mut weight = 0.5f64;
    if let (Some(t1), Some(t2)) = (exif_illuminant_kelvin(illum1), exif_illuminant_kelvin(illum2)) {
        let m1 = 1e6 / t1;
        let m2 = 1e6 / t2;
        if (m2 - m1).abs() > 1e-6 {
            for _ in 0..4 {
                let cm = Mat3(lerp_matrix(cm1, cm2, weight));
                let Some(inv) = cm.inverse() else {
                    break;
                };
                let xyz = inv.mul_vec(n);
                let Some((cct, _)) = xyz_to_cct_tint(xyz) else {
                    break;
                };
                let m = 1e6 / cct;
                weight = ((m - m1) / (m2 - m1)).clamp(0.0, 1.0);
            }
        }
    }

    let color_matrix = lerp_matrix(cm1, cm2, weight);
    let forward_matrix = match (fm1, fm2) {
        (Some(a), Some(b)) => Some(lerp_matrix(a, b, weight)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };
    let (kelvin, tint) = match cct_tint_from_matrix(as_shot_wb, color_matrix) {
        Some((k, tn)) => (Some(k), Some(tn)),
        None => (None, None),
    };
    DualIlluminantResult { color_matrix, forward_matrix, weight, kelvin, tint }
}

/// Estimates automatic white-balance multipliers `[R, 1.0, B]` for `frame`
/// using a Gray-Edge / Minkowski `p = 6` illuminant estimator (with a
/// Shades-of-Gray `p = 6` fallback for edge-free flat scenes), excluding
/// clipped pixels, the brightest 2%, and the darkest 5% sensor pixels.
pub fn estimate_auto_wb(frame: &RawFrame) -> [f32; 3] {
    let meta = &frame.meta;
    if matches!(meta.cfa, CfaPattern::Monochrome) {
        return [1.0, 1.0, 1.0];
    }
    let w = meta.width as usize;
    let h = meta.height as usize;
    let spp = meta.cfa.samples_per_pixel();
    let Some(needed) = w.checked_mul(h).and_then(|n| n.checked_mul(spp)) else {
        return [1.0, 1.0, 1.0];
    };
    if frame.pixels.len() < needed || w == 0 || h == 0 {
        return [1.0, 1.0, 1.0];
    }

    let (ax, ay) = meta.active_origin();
    let (aw, ah) = meta.output_size();

    // Superpixel cell size so each sample has complete (R, G, B) without full demosaic.
    let cell = match &meta.cfa {
        CfaPattern::Bayer(_) => 2u32,
        CfaPattern::XTrans(_) => 3u32,
        CfaPattern::LinearRgb => 1u32,
        CfaPattern::Monochrome => return [1.0, 1.0, 1.0],
    };
    let cells_x = aw / cell;
    let cells_y = ah / cell;
    if cells_x == 0 || cells_y == 0 {
        return [1.0, 1.0, 1.0];
    }

    // Subsample large sensors to at most ~256×256 superpixels for sub-millisecond runtime.
    let stride = (cells_x.max(cells_y) / 256).max(1);
    let gw = cells_x.div_ceil(stride) as usize;
    let gh = cells_y.div_ceil(stride) as usize;

    let mut grid = vec![([0.0f32; 3], false); gw * gh];
    let mut lumas = Vec::with_capacity(gw * gh);

    for gy in 0..gh {
        let sy0 = ay + (gy as u32 * stride) * cell;
        for gx in 0..gw {
            let sx0 = ax + (gx as u32 * stride) * cell;
            let (rgb, clipped) = match &meta.cfa {
                CfaPattern::LinearRgb => {
                    let base = (sy0 as usize * w + sx0 as usize) * 3;
                    let mut rgb = [0.0f32; 3];
                    let mut clip = false;
                    for c in 0..3 {
                        let raw = f32::from(frame.pixels[base + c]);
                        let blk = meta.black_level[c];
                        let wht = meta.white_level[c];
                        let span = (wht - blk).max(1.0);
                        if raw >= wht - 2.0 {
                            clip = true;
                        }
                        rgb[c] = ((raw - blk) / span).max(0.0);
                    }
                    (rgb, clip)
                }
                CfaPattern::Bayer(_) | CfaPattern::XTrans(_) => {
                    let mut sum = [0.0f32; 3];
                    let mut cnt = [0u32; 3];
                    let mut clip = false;
                    for dy in 0..cell {
                        let sy = sy0 + dy;
                        for dx in 0..cell {
                            let sx = sx0 + dx;
                            let raw = f32::from(frame.pixels[sy as usize * w + sx as usize]);
                            let q = CfaPattern::quad_index(sx, sy);
                            let blk = meta.black_level[q];
                            let wht = meta.white_level[q];
                            let span = (wht - blk).max(1.0);
                            if raw >= wht - 2.0 {
                                clip = true;
                            }
                            let ch = match meta.cfa.channel_at(sx, sy) {
                                CH_R => 0,
                                CH_G => 1,
                                CH_B => 2,
                                _ => 1,
                            };
                            sum[ch] += ((raw - blk) / span).max(0.0);
                            cnt[ch] += 1;
                        }
                    }
                    if cnt[0] == 0 || cnt[1] == 0 || cnt[2] == 0 {
                        ([0.0; 3], true)
                    } else {
                        (
                            [sum[0] / cnt[0] as f32, sum[1] / cnt[1] as f32, sum[2] / cnt[2] as f32],
                            clip,
                        )
                    }
                }
                CfaPattern::Monochrome => unreachable!(),
            };

            let positive = rgb[0] > 1e-5 && rgb[1] > 1e-5 && rgb[2] > 1e-5;
            let valid = !clipped && positive;
            if valid {
                let luma = 0.25 * rgb[0] + 0.5 * rgb[1] + 0.25 * rgb[2];
                lumas.push(luma);
            }
            grid[gy * gw + gx] = (rgb, valid);
        }
    }

    if lumas.is_empty() {
        return [1.0, 1.0, 1.0];
    }

    lumas.sort_unstable_by(|a, b| a.total_cmp(b));
    let n = lumas.len();
    let lo_idx = ((n as f64) * 0.05).floor() as usize;
    let hi_idx = (((n as f64) * 0.98).ceil() as usize).saturating_sub(1).min(n - 1);
    let lo_thresh = lumas[lo_idx.min(hi_idx)];
    let hi_thresh = lumas[hi_idx];

    for (rgb, valid) in &mut grid {
        if *valid {
            let luma = 0.25 * rgb[0] + 0.5 * rgb[1] + 0.25 * rgb[2];
            if luma < lo_thresh || luma > hi_thresh {
                *valid = false;
            }
        }
    }

    // Accumulate both Gray-Edge (1st-order gradient, p = 6) and Shades-of-Gray (0th-order, p = 6).
    let mut edge_p6 = [0.0f64; 3];
    let mut edge_count = 0u64;
    let mut sog_p6 = [0.0f64; 3];
    let mut sog_count = 0u64;

    for gy in 0..gh {
        for gx in 0..gw {
            let (c, ok) = grid[gy * gw + gx];
            if !ok {
                continue;
            }
            for ch in 0..3 {
                let v = f64::from(c[ch]);
                sog_p6[ch] += v.powi(6);
            }
            sog_count += 1;

            if gx + 1 < gw && gy + 1 < gh {
                let (rx, ok_x) = grid[gy * gw + (gx + 1)];
                let (dy, ok_y) = grid[(gy + 1) * gw + gx];
                if ok_x && ok_y {
                    for ch in 0..3 {
                        let gx_d = f64::from(rx[ch] - c[ch]);
                        let gy_d = f64::from(dy[ch] - c[ch]);
                        let gmag = gx_d.hypot(gy_d);
                        edge_p6[ch] += gmag.powi(6);
                    }
                    edge_count += 1;
                }
            }
        }
    }

    let est = if edge_count > 0 {
        let e = [
            (edge_p6[0] / edge_count as f64).powf(1.0 / 6.0),
            (edge_p6[1] / edge_count as f64).powf(1.0 / 6.0),
            (edge_p6[2] / edge_count as f64).powf(1.0 / 6.0),
        ];
        if e[0] > 1e-4 && e[1] > 1e-4 && e[2] > 1e-4 {
            e
        } else if sog_count > 0 {
            [
                (sog_p6[0] / sog_count as f64).powf(1.0 / 6.0),
                (sog_p6[1] / sog_count as f64).powf(1.0 / 6.0),
                (sog_p6[2] / sog_count as f64).powf(1.0 / 6.0),
            ]
        } else {
            return [1.0, 1.0, 1.0];
        }
    } else if sog_count > 0 {
        [
            (sog_p6[0] / sog_count as f64).powf(1.0 / 6.0),
            (sog_p6[1] / sog_count as f64).powf(1.0 / 6.0),
            (sog_p6[2] / sog_count as f64).powf(1.0 / 6.0),
        ]
    } else {
        return [1.0, 1.0, 1.0];
    };

    if est[0] <= 1e-6 || est[1] <= 1e-6 || est[2] <= 1e-6 {
        return [1.0, 1.0, 1.0];
    }
    [
        ((est[1] / est[0]) as f32).clamp(0.25, 8.0),
        1.0,
        ((est[1] / est[2]) as f32).clamp(0.25, 8.0),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meta::RawMeta;

    #[test]
    fn dng_matrix_preserves_neutral_white() {
        // Representative Ricoh GR III DNG ColorMatrix2 (D65).
        let cm = [[0.6003, -0.1387, -0.0760], [-0.4614, 1.2728, 0.2065], [-0.0655, 0.1463, 0.5823]];
        let m = cam_to_srgb_from_dng(cm, None, None);
        for row in m {
            let sum = row[0] + row[1] + row[2];
            assert!((sum - 1.0).abs() < 1e-5, "neutral white drifted: {row:?}");
        }
        // Diagonal entries must be well-conditioned (~1.4..1.8), not blown up by
        // missing un-balanced neutral scaling.
        assert!((m[0][0] - 1.75).abs() < 0.1, "red diag off: {m:?}");
        assert!((m[1][1] - 1.51).abs() < 0.1, "green diag off: {m:?}");
        assert!((m[2][2] - 1.46).abs() < 0.1, "blue diag off: {m:?}");
    }

    #[test]
    fn bradford_adapt_matches_d50_to_d65_constant() {
        let adapted = bradford_adapt(D50_WHITE, D65_WHITE).expect("valid D50->D65");
        for r in 0..3 {
            for c in 0..3 {
                assert!(
                    (adapted.0[r][c] - BRADFORD_D50_TO_D65.0[r][c]).abs() < 1e-6,
                    "mismatch at [{r}][{c}]: {} vs {}",
                    adapted.0[r][c],
                    BRADFORD_D50_TO_D65.0[r][c]
                );
            }
        }
    }

    #[test]
    fn dng_matrix_uses_scene_white_bradford_adaptation() {
        // Sigma fp ColorMatrix2 (D65) with no ForwardMatrix.
        let cm_d65 = [
            [0.8252, -0.2044, -0.1744],
            [-0.4961, 1.1648, 0.0631],
            [-0.1156, 0.1607, 0.3607],
        ];

        // 1. At exact D50 WB, scene-white adaptation matches the D50 fallback.
        let n_d50 = Mat3(cm_d65).mul_vec(D50_WHITE);
        let wb_d50 = [(n_d50[1] / n_d50[0]) as f32, 1.0, (n_d50[1] / n_d50[2]) as f32];
        let m_d50 = cam_to_srgb_from_dng(cm_d65, None, Some(wb_d50));
        let m_fallback = cam_to_srgb_from_dng(cm_d65, None, None);
        for r in 0..3 {
            for c in 0..3 {
                assert!(
                    (m_d50[r][c] - m_fallback[r][c]).abs() < 1e-5,
                    "D50 WB drifted from fallback at [{r}][{c}]: {} vs {}",
                    m_d50[r][c],
                    m_fallback[r][c]
                );
            }
        }

        // 2. At exact D65 WB, Bradford(D65->D65) is identity, matching cam_to_srgb_from_xyz_d65.
        let n_d65 = Mat3(cm_d65).mul_vec(D65_WHITE);
        let wb_d65 = [(n_d65[1] / n_d65[0]) as f32, 1.0, (n_d65[1] / n_d65[2]) as f32];
        let m_d65 = cam_to_srgb_from_dng(cm_d65, None, Some(wb_d65));
        let m_xyz_d65 = cam_to_srgb_from_xyz_d65(cm_d65);
        for r in 0..3 {
            for c in 0..3 {
                assert!(
                    (m_d65[r][c] - m_xyz_d65[r][c]).abs() < 1e-5,
                    "D65 WB drifted from xyz_d65 at [{r}][{c}]: {} vs {}",
                    m_d65[r][c],
                    m_xyz_d65[r][c]
                );
            }
        }

        // 3. On the Sigma fp D65 as-shot WB, red->blue crosstalk drops from ~0.103 to ~0.058.
        let wb_sigma = [1.0 / 0.50693_f32, 1.0, 1.0 / 0.59813_f32];
        let m_sigma = cam_to_srgb_from_dng(cm_d65, None, Some(wb_sigma));
        for row in m_sigma {
            assert!((row[0] + row[1] + row[2] - 1.0).abs() < 1e-5);
        }
        assert!(
            (m_sigma[2][0] - 0.0576).abs() < 0.005,
            "expected DNG-spec red->blue ~0.058, got {}",
            m_sigma[2][0]
        );

        // 4. At Std A (2856 K), a chromatic sample adapted to D65 recovers exact linear sRGB.
        let cm_a = [
            [1.4643, -0.7511, -0.5102],
            [-0.3330, 1.1711, -0.0604],
            [-0.0760, 0.1661, 0.5962],
        ];
        let xyz_a = [0.44757 / 0.40745, 1.0, (1.0 - 0.44757 - 0.40745) / 0.40745];
        let n_a = Mat3(cm_a).mul_vec(xyz_a);
        let wb_a = [(n_a[1] / n_a[0]) as f32, 1.0, (n_a[1] / n_a[2]) as f32];
        let m_a = cam_to_srgb_from_dng(cm_a, None, Some(wb_a));
        // Synthesise a camera pixel from a known scene XYZ under Std A.
        let sample_xyz_a = [0.40, 0.25, 0.08];
        let cam_raw = Mat3(cm_a).mul_vec(sample_xyz_a);
        let cam_wb = [
            cam_raw[0] * f64::from(wb_a[0]),
            cam_raw[1] * f64::from(wb_a[1]),
            cam_raw[2] * f64::from(wb_a[2]),
        ];
        let got_srgb = [
            m_a[0][0] as f64 * cam_wb[0] + m_a[0][1] as f64 * cam_wb[1] + m_a[0][2] as f64 * cam_wb[2],
            m_a[1][0] as f64 * cam_wb[0] + m_a[1][1] as f64 * cam_wb[1] + m_a[1][2] as f64 * cam_wb[2],
            m_a[2][0] as f64 * cam_wb[0] + m_a[2][1] as f64 * cam_wb[1] + m_a[2][2] as f64 * cam_wb[2],
        ];
        let expected_xyz_d65 = bradford_adapt(xyz_a, D65_WHITE).unwrap().mul_vec(sample_xyz_a);
        let expected_srgb = XYZ_D65_TO_SRGB.mul_vec(expected_xyz_d65);
        // White-balanced scaling divides by n_a[1] (green channel of Std A white), so ratios match.
        let scale = n_a[1];
        for c in 0..3 {
            assert!(
                (got_srgb[c] / scale - expected_srgb[c]).abs() < 1e-4,
                "Std A channel {c} mismatch: got {} vs expected {}",
                got_srgb[c] / scale,
                expected_srgb[c]
            );
        }

        // 5. Invalid/degenerate WB falls back safely without NaN/Inf.
        let m_bad = cam_to_srgb_from_dng(cm_d65, None, Some([0.0, 1.0, f32::NAN]));
        assert_eq!(m_bad, m_fallback);
    }

    #[test]
    fn bradford_d50_white_maps_to_srgb_unit_white() {
        // D50 illuminant XYZ = (0.96422, 1.0, 0.82521) -> sRGB (1, 1, 1).
        let srgb = xyz_d50_to_srgb().mul_vec([0.96422, 1.0, 0.82521]);
        for c in srgb {
            assert!((c - 1.0).abs() < 1e-3, "D50 white mapped to {srgb:?}");
        }
    }

    #[test]
    fn dual_illuminant_mired_interpolation_converges_at_2856k_and_6504k() {
        // Distinct Std A (17 = 2856 K) and D65 (21 = 6504 K) ColorMatrices + ForwardMatrices.
        let cm_a = [
            [0.8500, -0.2500, -0.0900],
            [-0.4100, 1.2100, 0.1900],
            [-0.0800, 0.1800, 0.4900],
        ];
        let cm_d65 = [
            [0.6003, -0.1387, -0.0760],
            [-0.4614, 1.2728, 0.2065],
            [-0.0655, 0.1463, 0.5823],
        ];
        let fm_a = [[0.62, 0.22, 0.12], [0.28, 0.65, 0.07], [0.05, 0.15, 0.62]];
        let fm_d65 = [[0.44, 0.38, 0.14], [0.22, 0.72, 0.06], [0.02, 0.09, 0.71]];

        // CIE Std A white point (x=0.44757, y=0.40745, Y=1.0)
        let xyz_a = [0.44757 / 0.40745, 1.0, (1.0 - 0.44757 - 0.40745) / 0.40745];
        let n_a = Mat3(cm_a).mul_vec(xyz_a);
        let wb_a = [(n_a[1] / n_a[0]) as f32, 1.0, (n_a[1] / n_a[2]) as f32];

        let res_a = interpolate_dual_illuminant(wb_a, cm_a, 17, cm_d65, 21, Some(fm_a), Some(fm_d65));
        assert!(res_a.weight < 0.02, "expected weight ~0.0 at Std A, got {}", res_a.weight);
        let k_a = res_a.kelvin.expect("kelvin at Std A");
        assert!((k_a - 2856.0).abs() < 30.0, "expected ~2856 K, got {k_a}");
        assert!((res_a.color_matrix[0][0] - cm_a[0][0]).abs() < 1e-2);
        assert!((res_a.forward_matrix.unwrap()[0][0] - fm_a[0][0]).abs() < 1e-2);

        // CIE D65 white point
        let n_d65 = Mat3(cm_d65).mul_vec(D65_WHITE);
        let wb_d65 = [(n_d65[1] / n_d65[0]) as f32, 1.0, (n_d65[1] / n_d65[2]) as f32];

        let res_d65 =
            interpolate_dual_illuminant(wb_d65, cm_a, 17, cm_d65, 21, Some(fm_a), Some(fm_d65));
        assert!(res_d65.weight > 0.98, "expected weight ~1.0 at D65, got {}", res_d65.weight);
        let k_d65 = res_d65.kelvin.expect("kelvin at D65");
        assert!((k_d65 - 6504.0).abs() < 30.0, "expected ~6504 K, got {k_d65}");
        assert!((res_d65.color_matrix[0][0] - cm_d65[0][0]).abs() < 1e-2);
        assert!((res_d65.forward_matrix.unwrap()[0][0] - fm_d65[0][0]).abs() < 1e-2);

        // Mid-point (D50 ~5003 K) should sit cleanly between Std A and D65 in mired space.
        let cm_mid = lerp_matrix(cm_a, cm_d65, 0.76);
        let n_d50 = Mat3(cm_mid).mul_vec(D50_WHITE);
        let wb_d50 = [(n_d50[1] / n_d50[0]) as f32, 1.0, (n_d50[1] / n_d50[2]) as f32];
        let res_d50 =
            interpolate_dual_illuminant(wb_d50, cm_a, 17, cm_d65, 21, Some(fm_a), Some(fm_d65));
        assert!(
            res_d50.weight > 0.65 && res_d50.weight < 0.88,
            "expected mired weight ~0.76 for D50, got {}",
            res_d50.weight
        );
    }

    #[test]
    fn estimate_auto_wb_recovers_illuminant_ignoring_clipped_and_dark_outliers() {
        // Synthetic Bayer image with sharp neutral blocks lit by a warm illuminant
        // requiring WB = [2.2, 1.0, 1.5], plus clipped specular highlights and dark shadows.
        let w = 64u32;
        let h = 64u32;
        let black = 512.0f32;
        let white = 16383.0f32;
        let span = white - black;
        let true_wb = [2.2f32, 1.0, 1.5];
        let mut pixels = vec![0u16; (w * h) as usize];

        for y in 0..h {
            for x in 0..w {
                let raw_frac = if x < 4 && y < 12 {
                    // Clipped white specular outlier (all channels pegged at 1.0).
                    [1.0, 1.0, 1.0]
                } else if x >= w - 6 && y < 24 {
                    // Very dark noisy shadow outlier.
                    [0.002, 0.001, 0.004]
                } else {
                    // Neutral checker blocks of varying brightness lit by illuminant 1 / true_wb.
                    let luma = if ((x / 8) + (y / 8)) % 2 == 0 { 0.65 } else { 0.25 };
                    [luma / true_wb[0], luma / true_wb[1], luma / true_wb[2]]
                };
                let ch = CfaPattern::RGGB.channel_at(x, y) as usize;
                pixels[(y * w + x) as usize] = (black + raw_frac[ch].clamp(0.0, 1.0) * span).round() as u16;
            }
        }
        let frame = RawFrame {
            meta: RawMeta {
                width: w,
                height: h,
                active_rect: [0, 0, w, h],
                cfa: CfaPattern::RGGB,
                black_level: [black; 4],
                white_level: [white; 4],
                as_shot_wb: [1.0, 1.0, 1.0],
                cam_to_srgb: Mat3::IDENTITY.to_f32(),
                baseline_exposure_ev: 0.0,
                orientation: 1,
                make: "Test".into(),
                model: "AutoWB".into(),
                as_shot_kelvin: None,
                as_shot_tint: None,
                dng_warp: None,
                dng_vignette: None,
                profile_tone_curve: None,
            },
            pixels,
        };

        let est = estimate_auto_wb(&frame);
        assert!((est[0] - true_wb[0]).abs() < 0.05, "red WB off: got {est:?}, expected {true_wb:?}");
        assert!((est[1] - 1.0).abs() < 1e-6);
        assert!((est[2] - true_wb[2]).abs() < 0.05, "blue WB off: got {est:?}, expected {true_wb:?}");
    }
}
