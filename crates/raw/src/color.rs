//! DNG colour matrices, illuminant interpolation, and Bradford D50 -> D65
//! chromatic adaptation into scene-linear sRGB / Rec.709 (D65).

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
/// `ColorMatrix` (`XYZ_D50 -> Camera_raw`) and optional `ForwardMatrix`
/// (`Camera_WB -> XYZ_D50`).
///
/// When `forward_matrix` is present (modern DNG profiles / Adobe DCP), it maps
/// white-balanced camera RGB directly to CIE XYZ D50, which is then adapted to
/// linear sRGB D65. Otherwise `ColorMatrix` maps `XYZ_D50` to **un-balanced**
/// camera RGB, so the native camera neutral `n = ColorMatrix * D50_WHITE` must
/// be folded in (`ColorMatrix^-1 * diag(n)`) before multiplying by
/// `xyz_d50_to_srgb()` — otherwise white-balanced camera RGB gets distorted by
/// the un-balanced green gain ratio.
pub fn cam_to_srgb_from_dng(
    color_matrix_xyz_to_cam: [[f64; 3]; 3],
    forward_matrix_cam_to_xyz_d50: Option<[[f64; 3]; 3]>,
) -> [[f32; 3]; 3] {
    let cam_to_xyz_d50 = match forward_matrix_cam_to_xyz_d50 {
        Some(fm) => Mat3(fm),
        None => {
            let cm = Mat3(color_matrix_xyz_to_cam);
            match cm.inverse() {
                Some(inv) => {
                    let neutral = cm.mul_vec(D50_WHITE);
                    inv.mul_mat(diag(neutral))
                }
                None => Mat3::IDENTITY,
            }
        }
    };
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dng_matrix_preserves_neutral_white() {
        // Representative Ricoh GR III DNG ColorMatrix2 (D65).
        let cm = [[0.6003, -0.1387, -0.0760], [-0.4614, 1.2728, 0.2065], [-0.0655, 0.1463, 0.5823]];
        let m = cam_to_srgb_from_dng(cm, None);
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
    fn bradford_d50_white_maps_to_srgb_unit_white() {
        // D50 illuminant XYZ = (0.96422, 1.0, 0.82521) -> sRGB (1, 1, 1).
        let srgb = xyz_d50_to_srgb().mul_vec([0.96422, 1.0, 0.82521]);
        for c in srgb {
            assert!((c - 1.0).abs() < 1e-3, "D50 white mapped to {srgb:?}");
        }
    }
}
