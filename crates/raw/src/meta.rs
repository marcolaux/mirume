//! RAW CFA metadata, unpacked sensor mosaic, and shared GPU/CPU render params.

use serde::{Deserialize, Serialize};

/// Channel indices inside CFA patterns.
pub const CH_R: u8 = 0;
pub const CH_G: u8 = 1;
pub const CH_B: u8 = 2;

/// Colour filter array layout of the sensor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CfaPattern {
    /// 2×2 Bayer mosaic in row-major order: `[top_left, top_right, bot_left, bot_right]`
    /// using [`CH_R`], [`CH_G`], [`CH_B`].
    Bayer([u8; 4]),
    /// 6×6 Fujifilm X-Trans mosaic in row-major order (36 entries of `CH_R`/`CH_G`/`CH_B`).
    XTrans(Vec<u8>),
    /// Monochrome sensor (Leica M Monochrom, Ricoh GR IV Monochrome, Pentax K-3 III Monochrome).
    /// Direct 1:1 passthrough with zero demosaic smoothing.
    Monochrome,
    /// Pre-demosaiced 3-channel interleaved linear RGB (Apple ProRAW, Lightroom
    /// Enhance/Denoise DNGs, PhotometricInterpretation = 34892 with 3 samples/pixel).
    /// `RawFrame::pixels` stores `width * height * 3` interleaved `[R, G, B]` `u16` values.
    LinearRgb,
}

impl CfaPattern {
    pub const RGGB: Self = Self::Bayer([CH_R, CH_G, CH_G, CH_B]);
    pub const BGGR: Self = Self::Bayer([CH_B, CH_G, CH_G, CH_R]);
    pub const GRBG: Self = Self::Bayer([CH_G, CH_R, CH_B, CH_G]);
    pub const GBRG: Self = Self::Bayer([CH_G, CH_B, CH_R, CH_G]);

    /// Number of `u16` samples stored per pixel in `RawFrame::pixels`.
    #[inline]
    pub fn samples_per_pixel(&self) -> usize {
        match self {
            Self::LinearRgb => 3,
            Self::Bayer(_) | Self::XTrans(_) | Self::Monochrome => 1,
        }
    }

    /// Returns the channel (`CH_R`/`CH_G`/`CH_B`) at sensor coordinate `(x, y)`.
    #[inline]
    pub fn channel_at(&self, x: u32, y: u32) -> u8 {
        match self {
            Self::Bayer(p) => p[((y & 1) * 2 + (x & 1)) as usize],
            Self::XTrans(p) if p.len() == 36 => p[((y % 6) * 6 + (x % 6)) as usize],
            Self::XTrans(_) | Self::Monochrome | Self::LinearRgb => CH_G,
        }
    }

    /// Returns the 2×2 black/white level slot `0..4` for `(x, y)`.
    #[inline]
    pub fn quad_index(x: u32, y: u32) -> usize {
        (((y & 1) << 1) | (x & 1)) as usize
    }
}

/// Per-plane radial (`kr0..kr3`) and tangential (`kt0, kt1`) polynomial
/// coefficients from a DNG `WarpRectilinear` opcode (ID 1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DngWarpPlane {
    /// Radial polynomial `[kr0, kr1, kr2, kr3]`: `f(r) = kr0 + kr1*r^2 + kr2*r^4 + kr3*r^6`.
    pub radial: [f64; 4],
    /// Tangential decentering coefficients `[kt0, kt1]`.
    pub tangential: [f64; 2],
}

/// DNG `WarpRectilinear` (opcode ID 1) lens distortion + lateral CA model.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DngWarpRectilinear {
    /// Per-plane polynomials (`1` = shared across RGB; `3` = separate R, G, B planes).
    pub planes: Vec<DngWarpPlane>,
    /// Normalised optical centre `[cx, cy]` in `[0.0, 1.0]` (typically `[0.5, 0.5]`).
    pub center: [f64; 2],
}

/// DNG `FixVignetteRadial` (opcode ID 3) radial light-falloff correction model.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DngFixVignetteRadial {
    /// Radial polynomial `[k0, k1, k2, k3, k4]`:
    /// `gain(r) = 1 + k0*r^2 + k1*r^4 + k2*r^6 + k3*r^8 + k4*r^10`.
    pub coeffs: [f64; 5],
    /// Normalised optical centre `[cx, cy]` in `[0.0, 1.0]` (typically `[0.5, 0.5]`).
    pub center: [f64; 2],
}

/// Camera and sensor metadata extracted during unpack (LibRaw `unpack()` or DNG).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RawMeta {
    pub width: u32,
    pub height: u32,
    /// Active image crop `[left, top, width, height]` inside `(width, height)`.
    pub active_rect: [u32; 4],
    pub cfa: CfaPattern,
    /// Per-2×2-phase black levels (in sensor ADU), or `[R, G, B, 0]` for `LinearRgb`.
    pub black_level: [f32; 4],
    /// Per-2×2-phase saturation / white levels (in sensor ADU), or `[R, G, B, G]` for `LinearRgb`.
    pub white_level: [f32; 4],
    /// As-shot white balance multipliers `[R, G, B]`, normalised to `G = 1.0`.
    /// Applied **before** the colour matrix.
    pub as_shot_wb: [f32; 3],
    /// 3×3 row-major matrix converting WB-balanced camera RGB to scene-linear
    /// sRGB / Rec.709 (D65), normalised so `[1, 1, 1]` maps to `[1, 1, 1]`.
    pub cam_to_srgb: [[f32; 3]; 3],
    /// DNG `BaselineExposure` or vendor DR offset in EV stops.
    pub baseline_exposure_ev: f32,
    /// EXIF orientation (`1..=8`).
    pub orientation: u16,
    pub make: String,
    pub model: String,
    /// Estimated as-shot correlated colour temperature in Kelvin (when derivable).
    #[serde(default)]
    pub as_shot_kelvin: Option<f32>,
    /// Estimated as-shot green–magenta tint (negative = green, positive = magenta).
    #[serde(default)]
    pub as_shot_tint: Option<f32>,
    /// The file's own lens distortion and lateral colour model: a DNG's
    /// `WarpRectilinear` opcode (ID 1), or what a Sony or Panasonic camera
    /// wrote for its own JPEGs, brought into the same form (`vendor_lens`).
    #[serde(default)]
    pub dng_warp: Option<DngWarpRectilinear>,
    /// Embedded DNG `FixVignetteRadial` (opcode ID 3) radial vignetting model.
    #[serde(default)]
    pub dng_vignette: Option<DngFixVignetteRadial>,
    /// DNG `ProfileToneCurve` of the embedded camera profile: `[input, output]`
    /// points from `[0, 0]` to `[1, 1]`, to be joined by a spline. The curve
    /// the camera's maker means the picture to be shown with, in place of the
    /// default one. `None` when the file has none, when it is not valid, or
    /// when the profile also carries a `ProfileGainTableMap`: such a curve is
    /// made for a picture the gain map has already brightened area by area,
    /// and on its own renders far too dark.
    #[serde(default)]
    pub profile_tone_curve: Option<Vec<[f32; 2]>>,
}

impl RawMeta {
    /// Active crop dimensions `(width, height)`, clamped to the sensor dimensions.
    pub fn output_size(&self) -> (u32, u32) {
        let left = self.active_rect[0].min(self.width.saturating_sub(1));
        let top = self.active_rect[1].min(self.height.saturating_sub(1));
        let w = self.active_rect[2].min(self.width - left).max(1);
        let h = self.active_rect[3].min(self.height - top).max(1);
        (w, h)
    }

    /// Clamped active origin `(left, top)`.
    pub fn active_origin(&self) -> (u32, u32) {
        (
            self.active_rect[0].min(self.width.saturating_sub(1)),
            self.active_rect[1].min(self.height.saturating_sub(1)),
        )
    }

    /// Returns the camera's as-shot `(kelvin, tint)` white balance, deriving it from
    /// `as_shot_wb` when EXIF/DNG did not provide explicit CCT/tint values.
    pub fn as_shot_kelvin_tint(&self) -> Option<(f64, f64)> {
        if let Some(k) = self.as_shot_kelvin {
            let t = self.as_shot_tint.unwrap_or(0.0);
            return Some((f64::from(k), f64::from(t)));
        }
        if matches!(self.cfa, CfaPattern::Monochrome) {
            return None;
        }
        crate::color::cct_tint_from_matrix(self.as_shot_wb, crate::color::XYZ_D65_TO_SRGB.0)
            .map(|(k, t)| (f64::from(k), f64::from(t)))
    }
}

/// Unpacked raw sensor mosaic (`width * height` `u16` ADU samples).
#[derive(Clone, Debug)]
pub struct RawFrame {
    pub meta: RawMeta,
    pub pixels: Vec<u16>,
}

/// Highlight handling when one or more sensor channels saturate before WB.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum HighlightMode {
    /// Hard clip at the minimum WB-scaled ceiling (always neutral, loses highlight detail).
    Clip,
    /// The first reconstruction, kept for comparison: keeps a luminance
    /// rolloff from the unclipped channels but turns everything near the
    /// smallest ceiling neutral, including bright colours that never clipped.
    NeutralReconstruct,
    /// Colour-preserving reconstruction (`highlights.rs`): clipped channels are
    /// rebuilt from the unclipped ones and the colour around the clipped
    /// area; unclipped pixels are untouched.
    #[default]
    Reconstruct,
}

/// One parameter struct shared by GPU and CPU RAW paths (plan, design rule 5).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RawRenderParams {
    /// Pre-matrix white balance multipliers `[R, G, B]` (normalised to `G = 1.0`).
    pub wb: [f32; 3],
    /// Exposure adjustment in EV stops (added on top of `baseline_exposure_ev`).
    pub exposure_ev: f32,
    pub highlights: HighlightMode,
}

impl RawRenderParams {
    pub fn from_meta(meta: &RawMeta) -> Self {
        Self { wb: meta.as_shot_wb, exposure_ev: 0.0, highlights: HighlightMode::default() }
    }
}
