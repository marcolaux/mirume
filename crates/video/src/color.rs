//! Video colour metadata, display-only hook parameters, and shader uniforms.

use mirume_media::log_color::LogProfile;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorMatrix {
    Bt601,
    Bt709,
    Bt2020Ncl,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorRange {
    Limited,
    Full,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorTransfer {
    Bt709,
    Pq,
    Hlg,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorPrimaries {
    Bt709,
    Bt2020,
    DisplayP3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaneLayout {
    /// Two-plane Y + interleaved CbCr (NV12, P010, P210, VideoToolbox x420/x422/420v).
    SemiPlanar2,
    /// Three-plane Y + Cb + Cr (yuv420p, yuv420p10le, yuv422p10le).
    Planar3,
    /// Single-plane RGBA/BGRA.
    SingleRgba,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BitAlignment {
    /// 8-bit in 8-bit unorm (`R8Unorm` / `Rg8Unorm`).
    Unorm8,
    /// 10-bit stored in upper 10 bits of 16-bit word (`val << 6`, e.g. P010 / VideoToolbox x420).
    Bits10Msb,
    /// 10-bit stored in lower 10 bits of 16-bit word (`val`, e.g. yuv420p10le).
    Bits10Lsb,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColorDesc {
    pub matrix: ColorMatrix,
    pub range: ColorRange,
    pub transfer: ColorTransfer,
    pub primaries: ColorPrimaries,
    pub layout: PlaneLayout,
    pub alignment: BitAlignment,
    pub width: u32,
    pub height: u32,
    /// EXIF orientation `1..=8` derived from the track's `preferredTransform`.
    pub orientation: u16,
}

impl Default for ColorDesc {
    fn default() -> Self {
        Self {
            matrix: ColorMatrix::Bt709,
            range: ColorRange::Limited,
            transfer: ColorTransfer::Bt709,
            primaries: ColorPrimaries::Bt709,
            layout: PlaneLayout::SemiPlanar2,
            alignment: BitAlignment::Bits10Msb,
            width: 1920,
            height: 1080,
            orientation: 1,
        }
    }
}

impl ColorDesc {
    /// Returns `(w, h)` swapped when `self.orientation` is in `5..=8`
    /// (90°/270° rotated or transposed).
    pub fn oriented_dimensions(&self, w: u32, h: u32) -> (u32, u32) {
        if (5..=8).contains(&self.orientation) {
            (h, w)
        } else {
            (w, h)
        }
    }

    /// Returns this frame's upright presentation dimensions `(width, height)`.
    pub fn display_dimensions(&self) -> (u32, u32) {
        self.oriented_dimensions(self.width, self.height)
    }
}

/// Maps a QuickTime / CoreGraphics `CGAffineTransform` linear 2×2 matrix
/// (`x' = a*x + c*y + tx`, `y' = b*x + d*y + ty` in top-left-origin pixel
/// coordinates) to standard EXIF orientation `1..=8`.
///
/// - `1`: 0° (identity)
/// - `2`: horizontal flip
/// - `3`: 180° rotation
/// - `4`: vertical flip
/// - `5`: transpose (90° CW + horizontal flip)
/// - `6`: 90° CW rotation (typical upright portrait phone recording)
/// - `7`: transverse (270° CW + horizontal flip)
/// - `8`: 270° CW / 90° CCW rotation
pub fn orientation_from_affine(a: f64, b: f64, c: f64, d: f64) -> u16 {
    if a.abs() + d.abs() >= b.abs() + c.abs() {
        match (a >= 0.0, d >= 0.0) {
            (true, true) => 1,
            (false, true) => 2,
            (false, false) => 3,
            (true, false) => 4,
        }
    } else {
        match (b >= 0.0, c >= 0.0) {
            (true, true) => 5,
            (true, false) => 6,
            (false, false) => 7,
            (false, true) => 8,
        }
    }
}

/// Per-frame display-only colour hook applied on the GPU (invariant 2: source
/// video files are never modified or transcoded).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorHookParams {
    pub exposure_ev: f32,
    pub contrast: f32,
    pub saturation: f32,
    /// Optional display-only LOG -> display-linear Rec.709 conversion.
    pub log_profile: Option<LogProfile>,
    /// When true, applies a simple Reinhard shoulder for SDR screenshots of HDR/PQ frames.
    pub tone_map_sdr: bool,
}

impl Default for ColorHookParams {
    fn default() -> Self {
        Self {
            exposure_ev: 0.0,
            contrast: 1.0,
            saturation: 1.0,
            log_profile: None,
            tone_map_sdr: false,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct ShaderUniforms {
    /// [scale_x, scale_y, offset_x, offset_y] mapping viewport UV to video UV.
    pub fit: [f32; 4],
    /// [layout (0=semi2,1=planar3,2=rgba), matrix (0=601,1=709,2=2020), range (0=lim,1=full), alignment (0=8b,1=10msb,2=10lsb)]
    pub format: [u32; 4],
    /// [transfer (0=709,1=pq,2=hlg), primaries (0=709,1=2020,2=display_p3), tone_map_sdr (0/1), lut_size (0=off, else N)]
    pub color: [u32; 4],
    /// [exposure_gain, contrast, saturation, pad]
    pub hook: [f32; 4],
    /// Letterbox background colour in linear sRGB.
    pub background: [f32; 4],
    /// [orientation (EXIF 1..=8), 0, 0, 0]
    pub transform: [u32; 4],
}

impl ShaderUniforms {
    /// Computes aspect-fit mapping for `desc`'s upright oriented dimensions inside `viewport`.
    pub fn fit_for_viewport(desc: &ColorDesc, viewport: (u32, u32)) -> [f32; 4] {
        let vw = viewport.0.max(1) as f32;
        let vh = viewport.1.max(1) as f32;
        let (dw, dh) = desc.display_dimensions();
        let vid_w = dw.max(1) as f32;
        let vid_h = dh.max(1) as f32;
        let view_aspect = vw / vh;
        let vid_aspect = vid_w / vid_h;

        let (scale_x, scale_y) = if view_aspect > vid_aspect {
            (view_aspect / vid_aspect, 1.0)
        } else {
            (1.0, vid_aspect / view_aspect)
        };
        [scale_x, scale_y, 0.5 * (1.0 - scale_x), 0.5 * (1.0 - scale_y)]
    }

    /// Computes UV mapping from an explicit pixel destination rect `[x, y, w, h]`
    /// inside `viewport` (used by `ViewerLayer` for zoom/pan parity with stills).
    pub fn fit_for_rect(rect: [f32; 4], viewport: (f32, f32)) -> [f32; 4] {
        let vw = viewport.0.max(1.0);
        let vh = viewport.1.max(1.0);
        let rw = rect[2].max(1.0);
        let rh = rect[3].max(1.0);
        let scale_x = vw / rw;
        let scale_y = vh / rh;
        let offset_x = -rect[0] / rw;
        let offset_y = -rect[1] / rh;
        [scale_x, scale_y, offset_x, offset_y]
    }

    pub fn build(
        desc: &ColorDesc,
        hook: &ColorHookParams,
        fit: [f32; 4],
        lut_size: u32,
        background: [f32; 4],
    ) -> Self {
        let layout = match desc.layout {
            PlaneLayout::SemiPlanar2 => 0,
            PlaneLayout::Planar3 => 1,
            PlaneLayout::SingleRgba => 2,
        };
        let matrix = match desc.matrix {
            ColorMatrix::Bt601 => 0,
            ColorMatrix::Bt709 => 1,
            ColorMatrix::Bt2020Ncl => 2,
        };
        let range = match desc.range {
            ColorRange::Limited => 0,
            ColorRange::Full => 1,
        };
        let alignment = match desc.alignment {
            BitAlignment::Unorm8 => 0,
            BitAlignment::Bits10Msb => 1,
            BitAlignment::Bits10Lsb => 2,
        };
        let transfer = match desc.transfer {
            ColorTransfer::Bt709 => 0,
            ColorTransfer::Pq => 1,
            ColorTransfer::Hlg => 2,
        };
        let primaries = match desc.primaries {
            ColorPrimaries::Bt709 => 0,
            ColorPrimaries::Bt2020 => 1,
            ColorPrimaries::DisplayP3 => 2,
        };
        let orientation = u32::from(desc.orientation.clamp(1, 8));

        Self {
            fit,
            format: [layout, matrix, range, alignment],
            color: [transfer, primaries, u32::from(hook.tone_map_sdr), lut_size],
            hook: [hook.exposure_ev.exp2(), hook.contrast, hook.saturation, 0.0],
            background,
            transform: [orientation, 0, 0, 0],
        }
    }
}

/// Converts IEEE-754 binary16 (`f16`) bits back to `f32`.
pub fn f16_to_f32(bits: u16) -> f32 {
    let sign = u32::from(bits >> 15) << 31;
    let exp = u32::from((bits >> 10) & 0x1f);
    let mant = u32::from(bits & 0x03ff);
    let f32_bits = if exp == 0 {
        if mant == 0 {
            sign
        } else {
            let mut m = mant;
            let mut e = 127 - 14;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x03ff;
            sign | (e << 23) | (m << 13)
        }
    } else if exp == 31 {
        sign | (0xff << 23) | (mant << 13)
    } else {
        sign | ((exp + (127 - 15)) << 23) | (mant << 13)
    };
    f32::from_bits(f32_bits)
}

/// Converts a finite `f32` to IEEE-754 binary16 (`f16`) bits for uploading
/// filterable `Rgba16Float` 3D LUT textures across every WebGPU backend.
pub fn f32_to_f16(v: f32) -> u16 {
    let bits = v.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32;
    let mant = bits & 0x007f_ffff;

    if exp == 255 {
        return sign | 0x7c00 | if mant != 0 { 0x0200 } else { 0 };
    }
    let half_exp = exp - 127 + 15;
    if half_exp >= 31 {
        return sign | 0x7c00;
    }
    if half_exp <= 0 {
        if half_exp < -10 {
            return sign;
        }
        let m = (mant | 0x0080_0000) >> (1 - half_exp);
        return sign | ((m + 0x1000) >> 13) as u16;
    }
    let rounded = mant + 0x1000;
    if rounded >= 0x0080_0000 {
        sign | (((half_exp + 1) as u16) << 10)
    } else {
        sign | ((half_exp as u16) << 10) | ((rounded >> 13) as u16)
    }
}
