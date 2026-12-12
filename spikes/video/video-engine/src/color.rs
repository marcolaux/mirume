//! Colour metadata and per-frame shader hook parameters.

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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaneLayout {
    /// Two-plane Y + interleaved CbCr (NV12, P010, P210, VideoToolbox x420/x422/420v).
    SemiPlanar2,
    /// Three-plane Y + Cb + Cr (yuv420p, yuv420p10le, yuv422p10le).
    Planar3,
    /// Single-plane RGB/BGRA.
    SingleRgba,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BitAlignment {
    /// 8-bit in 8-bit unorm (`R8Unorm` / `Rg8Unorm`).
    Unorm8,
    /// 10-bit stored in upper 10 bits of 16-bit word (`val << 6`, e.g. P010, P210, VideoToolbox x420/x422).
    Bits10Msb,
    /// 10-bit stored in lower 10 bits of 16-bit word (`val`, e.g. FFmpeg software `yuv420p10le`, `yuv422p10le`).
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
            width: 3840,
            height: 2160,
        }
    }
}

/// Per-frame display-only colour hook applied in scene-linear float space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorHookParams {
    pub exposure_ev: f32,
    pub contrast: f32,
    pub saturation: f32,
    /// When true, applies a simple shoulder tone-map to PQ/HDR content for SDR output.
    pub tone_map_sdr: bool,
}

impl Default for ColorHookParams {
    fn default() -> Self {
        Self {
            exposure_ev: 0.0,
            contrast: 1.0,
            saturation: 1.0,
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
    /// [transfer (0=709,1=pq,2=hlg), primaries (0=709,1=2020), tone_map_sdr (0/1), pad]
    pub color: [u32; 4],
    /// [exposure_gain, contrast, saturation, pad]
    pub hook: [f32; 4],
}

impl ShaderUniforms {
    pub fn build(
        desc: &ColorDesc,
        hook: &ColorHookParams,
        viewport: (u32, u32),
    ) -> Self {
        let vw = viewport.0.max(1) as f32;
        let vh = viewport.1.max(1) as f32;
        let vid_w = desc.width.max(1) as f32;
        let vid_h = desc.height.max(1) as f32;
        let view_aspect = vw / vh;
        let vid_aspect = vid_w / vid_h;

        let (scale_x, scale_y) = if view_aspect > vid_aspect {
            (view_aspect / vid_aspect, 1.0)
        } else {
            (1.0, vid_aspect / view_aspect)
        };
        let offset_x = 0.5 * (1.0 - scale_x);
        let offset_y = 0.5 * (1.0 - scale_y);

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
        };

        Self {
            fit: [scale_x, scale_y, offset_x, offset_y],
            format: [layout, matrix, range, alignment],
            color: [transfer, primaries, u32::from(hook.tone_map_sdr), 0],
            hook: [hook.exposure_ev.exp2(), hook.contrast, hook.saturation, 0.0],
        }
    }
}
