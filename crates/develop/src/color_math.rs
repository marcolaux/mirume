//! Shared color-space conversion helpers (linear ↔ sRGB / BT.709 transfer,
//! Rec.709 luminance weights, and OKLab / OKLCh transforms) used across
//! `mirume-develop` CPU kernels and parameter baking.
//!
//! All functions preserve the exact numerical behaviour of their original
//! call-sites so GPU/CPU parity (`≤ 1 LSB`) is unchanged.

/// Rec.709 / linear sRGB luminance weights `[R, G, B]`.
pub const LUMA: [f32; 3] = [0.2126, 0.7152, 0.0722];

/// Computes Rec.709 / linear sRGB luminance `dot(rgb, LUMA)`.
#[inline]
pub fn luma(rgb: [f32; 3]) -> f32 {
    rgb[0] * LUMA[0] + rgb[1] * LUMA[1] + rgb[2] * LUMA[2]
}

/// Converts display sRGB to scene-linear sRGB (IEC 61966-2-1).
///
/// Negative values follow the linear segment `v / 12.92` without clamping.
#[inline]
pub fn srgb_to_linear(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

/// Converts display sRGB to scene-linear sRGB, clamping negative inputs to `0.0`.
#[inline]
pub fn srgb_to_linear_nonneg(v: f32) -> f32 {
    let x = v.max(0.0);
    if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
}

/// Converts display sRGB to scene-linear sRGB, clamping inputs to `[0.0, 1.0]`.
#[inline]
pub fn srgb_decode(c: f32) -> f32 {
    let x = c.clamp(0.0, 1.0);
    if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
}

/// Converts scene-linear sRGB to display sRGB, clamping negative inputs to `0.0`.
#[inline]
pub fn linear_to_srgb(v: f32) -> f32 {
    let v = v.max(0.0);
    if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

/// Converts scene-linear sRGB to display sRGB, clamping inputs to `[0.0, 1.0]`.
#[inline]
pub fn srgb_encode(c: f32) -> f32 {
    let x = c.clamp(0.0, 1.0);
    if x <= 0.0031308 { 12.92 * x } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 }
}

/// Converts BT.709 OETF code values to linear, clamping negative inputs to `0.0`.
#[inline]
pub fn bt709_to_linear(v: f32) -> f32 {
    let x = v.max(0.0);
    if x < 0.081 { x / 4.5 } else { ((x + 0.099) / 1.099).powf(1.0 / 0.45) }
}

/// Converts linear values to BT.709 OETF code values, clamping negative inputs to `0.0`.
#[inline]
pub fn linear_to_bt709(v: f32) -> f32 {
    let x = v.max(0.0);
    if x < 0.018 { 4.5 * x } else { 1.099 * x.powf(0.45) - 0.099 }
}

#[inline]
fn signed_cbrt_guarded(v: f32) -> f32 {
    let a = v.abs();
    if a < 1e-12 {
        return 0.0;
    }
    let s = if v >= 0.0 { 1.0 } else { -1.0 };
    s * a.powf(1.0 / 3.0)
}

#[inline]
fn signed_cbrt(x: f32) -> f32 {
    let mag = x.abs().powf(1.0 / 3.0);
    if x >= 0.0 { mag } else { -mag }
}

/// Converts scene-linear sRGB to OKLab (Björn Ottosson) with `< 1e-12` zero guard,
/// matching `pointwise.wgsl::to_oklab`.
#[inline]
#[allow(clippy::excessive_precision)]
pub fn to_oklab(c: [f32; 3]) -> [f32; 3] {
    let l = signed_cbrt_guarded(0.4122214708 * c[0] + 0.5363325363 * c[1] + 0.0514459929 * c[2]);
    let m = signed_cbrt_guarded(0.2119034982 * c[0] + 0.6806995451 * c[1] + 0.1073969566 * c[2]);
    let s = signed_cbrt_guarded(0.0883024619 * c[0] + 0.2817188376 * c[1] + 0.6299787005 * c[2]);
    [
        0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
        1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
        0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
    ]
}

/// Converts scene-linear sRGB to OKLab (Björn Ottosson), matching `KernelLibrary.toOKLab`.
#[inline]
pub fn linear_rgb_to_oklab(c: [f32; 3]) -> [f32; 3] {
    let l = signed_cbrt(0.412_221_47 * c[0] + 0.536_332_55 * c[1] + 0.051_445_99 * c[2]);
    let m = signed_cbrt(0.211_903_5 * c[0] + 0.680_699_5 * c[1] + 0.107_396_96 * c[2]);
    let s = signed_cbrt(0.088_302_46 * c[0] + 0.281_718_84 * c[1] + 0.629_978_7 * c[2]);
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

/// Converts OKLab back to scene-linear sRGB (Björn Ottosson).
#[inline]
#[allow(clippy::excessive_precision)]
pub fn from_oklab(lab: [f32; 3]) -> [f32; 3] {
    let l = lab[0] + 0.3963377774 * lab[1] + 0.2158037573 * lab[2];
    let m = lab[0] - 0.1055613458 * lab[1] - 0.0638541728 * lab[2];
    let s = lab[0] - 0.0894841775 * lab[1] - 1.2914855480 * lab[2];
    let l3 = l * l * l;
    let m3 = m * m * m;
    let s3 = s * s * s;
    [
        4.0767416621 * l3 - 3.3077115913 * m3 + 0.2309699292 * s3,
        -1.2684380046 * l3 + 2.6097574011 * m3 - 0.3413193965 * s3,
        -0.0041960863 * l3 - 0.7034186147 * m3 + 1.7076147010 * s3,
    ]
}

/// Alias for [`from_oklab`] matching `masks::oklab_to_linear_rgb`.
#[inline]
pub fn oklab_to_linear_rgb(lab: [f32; 3]) -> [f32; 3] {
    from_oklab(lab)
}

/// Converts display sRGB `[0, 1]` to OKLab (exact mirror of `LookMatchColor.swift`).
#[inline]
pub fn srgb_to_oklab(srgb: [f32; 3]) -> [f32; 3] {
    let r = srgb_decode(srgb[0]);
    let g = srgb_decode(srgb[1]);
    let b = srgb_decode(srgb[2]);
    let l = (0.412_221_47 * r + 0.536_332_55 * g + 0.051_445_99 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_84 * g + 0.629_978_7 * b).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

/// Converts OKLab to clamped display sRGB `[0, 1]` (exact mirror of `LookMatchColor.swift`).
#[inline]
pub fn oklab_to_srgb(lab: [f32; 3]) -> [f32; 3] {
    let lin = from_oklab(lab);
    [srgb_encode(lin[0]), srgb_encode(lin[1]), srgb_encode(lin[2])]
}

/// Returns OKLab chroma `sqrt(a² + b²)`.
#[inline]
pub fn oklab_chroma(lab: [f32; 3]) -> f32 {
    (lab[1] * lab[1] + lab[2] * lab[2]).sqrt()
}

/// Returns OKLab hue angle in radians `(-π, π]`, or `0.0` for near-achromatic colours.
#[inline]
pub fn ok_hue(lab: [f32; 3]) -> f32 {
    if lab[1].hypot(lab[2]) > 1e-6 { lab[2].atan2(lab[1]) } else { 0.0 }
}

/// Returns OKLab hue angle in degrees `[0, 360)`, or `0.0` for near-achromatic colours.
#[inline]
pub fn oklab_hue_deg(lab: [f32; 3]) -> f32 {
    let c = oklab_chroma(lab);
    if c <= 1e-6 {
        return 0.0;
    }
    let mut deg = lab[2].atan2(lab[1]) * 57.295_78;
    if deg < 0.0 {
        deg += 360.0;
    }
    deg
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srgb_transfer_roundtrip() {
        for i in 0..=255 {
            let s = i as f32 / 255.0;
            let lin = srgb_to_linear(s);
            let back = linear_to_srgb(lin);
            assert!((back - s).abs() < 1e-6, "srgb roundtrip mismatch at {s}: {back}");
            assert_eq!(srgb_to_linear_nonneg(s), lin);
            assert_eq!(srgb_decode(s), lin);
            assert!((srgb_encode(lin) - back).abs() < 1e-6);
        }
    }

    #[test]
    fn oklab_linear_and_srgb_roundtrip() {
        let samples = [[0.0, 0.0, 0.0], [1.0, 1.0, 1.0], [0.8, 0.25, 0.1], [0.1, 0.6, 0.9]];
        for c in samples {
            let lab = to_oklab(c);
            let back = from_oklab(lab);
            for k in 0..3 {
                assert!((back[k] - c[k]).abs() < 1e-5, "oklab roundtrip failed for {c:?}: {back:?}");
            }
            let lab_srgb = srgb_to_oklab(c);
            let back_srgb = oklab_to_srgb(lab_srgb);
            for k in 0..3 {
                assert!((back_srgb[k] - c[k]).abs() < 1e-4, "srgb oklab roundtrip failed for {c:?}: {back_srgb:?}");
            }
        }
    }

    #[test]
    fn luma_weights_sum_to_one() {
        assert!((luma([1.0, 1.0, 1.0]) - 1.0).abs() < 1e-6);
    }
}
