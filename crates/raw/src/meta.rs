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
}

impl CfaPattern {
    pub const RGGB: Self = Self::Bayer([CH_R, CH_G, CH_G, CH_B]);
    pub const BGGR: Self = Self::Bayer([CH_B, CH_G, CH_G, CH_R]);
    pub const GRBG: Self = Self::Bayer([CH_G, CH_R, CH_B, CH_G]);
    pub const GBRG: Self = Self::Bayer([CH_G, CH_B, CH_R, CH_G]);

    /// Returns the channel (`CH_R`/`CH_G`/`CH_B`) at sensor coordinate `(x, y)`.
    #[inline]
    pub fn channel_at(&self, x: u32, y: u32) -> u8 {
        match self {
            Self::Bayer(p) => p[((y & 1) * 2 + (x & 1)) as usize],
            Self::XTrans(p) if p.len() == 36 => p[((y % 6) * 6 + (x % 6)) as usize],
            Self::XTrans(_) | Self::Monochrome => CH_G,
        }
    }

    /// Returns the 2×2 black/white level slot `0..4` for `(x, y)`.
    #[inline]
    pub fn quad_index(x: u32, y: u32) -> usize {
        (((y & 1) << 1) | (x & 1)) as usize
    }
}

/// Camera and sensor metadata extracted during unpack (LibRaw `unpack()` or DNG).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RawMeta {
    pub width: u32,
    pub height: u32,
    /// Active image crop `[left, top, width, height]` inside `(width, height)`.
    pub active_rect: [u32; 4],
    pub cfa: CfaPattern,
    /// Per-2×2-phase black levels (in sensor ADU).
    pub black_level: [f32; 4],
    /// Per-2×2-phase saturation / white levels (in sensor ADU).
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
    /// Neutral highlight reconstruction: uses unclipped channels to preserve
    /// luminance rolloff while keeping saturated highlights strictly neutral
    /// (zero magenta cast).
    #[default]
    NeutralReconstruct,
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
        Self { wb: meta.as_shot_wb, exposure_ev: 0.0, highlights: HighlightMode::NeutralReconstruct }
    }
}
