//! Cross-platform GPU video frame representation, CPU frame uploader, and
//! 3D LOG LUT texture upload (`Rgba16Float`, hardware trilinear filtered).

use mirume_gpu::wgpu;
use mirume_media::log_color::CubeLut;

use crate::color::{f32_to_f16, BitAlignment, ColorDesc, PlaneLayout};

/// A GPU-resident video frame (either zero-copy imported from VideoToolbox/IOSurface
/// on macOS or uploaded from CPU planes).
pub struct GpuVideoFrame {
    pub tex_y: wgpu::Texture,
    pub tex_u: Option<wgpu::Texture>,
    pub tex_v: Option<wgpu::Texture>,
    pub color: ColorDesc,
    pub iosurface_backed: bool,
    pub pixel_format_fourcc: String,
}

impl GpuVideoFrame {
    /// Upright presentation dimensions `(width, height)` after applying EXIF orientation.
    pub fn display_dimensions(&self) -> (u32, u32) {
        self.color.display_dimensions()
    }

    /// Alias for [`Self::display_dimensions`].
    pub fn dimensions(&self) -> (u32, u32) {
        self.display_dimensions()
    }
}

/// CPU-side planar or semi-planar video frame for software decoders and tests.
#[derive(Clone, Debug)]
pub struct CpuVideoFrame {
    pub color: ColorDesc,
    /// Plane 0 bytes (Y for YCbCr, or RGBA8 for `SingleRgba`).
    pub plane_y: Vec<u8>,
    pub stride_y: u32,
    /// Plane 1 bytes (interleaved CbCr for `SemiPlanar2`, or Cb for `Planar3`).
    pub plane_u: Option<Vec<u8>>,
    pub stride_u: u32,
    pub chroma_size: (u32, u32),
    /// Plane 2 bytes (Cr for `Planar3`).
    pub plane_v: Option<Vec<u8>>,
    pub stride_v: u32,
}

impl CpuVideoFrame {
    /// Upright presentation dimensions `(width, height)` after applying EXIF orientation.
    pub fn display_dimensions(&self) -> (u32, u32) {
        self.color.display_dimensions()
    }
}

impl CpuVideoFrame {
    /// Uploads `self` into GPU textures compatible with `VideoRenderer`.
    pub fn upload(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> Result<GpuVideoFrame, String> {
        let w = self.color.width.max(1);
        let h = self.color.height.max(1);
        let is_16 = !matches!(self.color.alignment, BitAlignment::Unorm8);
        if is_16 && !device.features().contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM) {
            return Err("device does not support TEXTURE_FORMAT_16BIT_NORM for 10-bit video".into());
        }

        match self.color.layout {
            PlaneLayout::SingleRgba => {
                let tex_y = upload_plane(
                    device,
                    queue,
                    "video-rgba",
                    w,
                    h,
                    wgpu::TextureFormat::Rgba8Unorm,
                    &self.plane_y,
                    self.stride_y,
                );
                Ok(GpuVideoFrame {
                    tex_y,
                    tex_u: None,
                    tex_v: None,
                    color: self.color,
                    iosurface_backed: false,
                    pixel_format_fourcc: "RGBA".into(),
                })
            }
            PlaneLayout::SemiPlanar2 => {
                let u_bytes = self
                    .plane_u
                    .as_ref()
                    .ok_or_else(|| "SemiPlanar2 frame missing CbCr plane".to_string())?;
                let (cw, ch) = self.chroma_size;
                let (y_fmt, uv_fmt) = if is_16 {
                    (wgpu::TextureFormat::R16Unorm, wgpu::TextureFormat::Rg16Unorm)
                } else {
                    (wgpu::TextureFormat::R8Unorm, wgpu::TextureFormat::Rg8Unorm)
                };
                let tex_y = upload_plane(device, queue, "video-y", w, h, y_fmt, &self.plane_y, self.stride_y);
                let tex_u = upload_plane(device, queue, "video-uv", cw.max(1), ch.max(1), uv_fmt, u_bytes, self.stride_u);
                Ok(GpuVideoFrame {
                    tex_y,
                    tex_u: Some(tex_u),
                    tex_v: None,
                    color: self.color,
                    iosurface_backed: false,
                    pixel_format_fourcc: if is_16 { "P010" } else { "NV12" }.into(),
                })
            }
            PlaneLayout::Planar3 => {
                let u_bytes = self
                    .plane_u
                    .as_ref()
                    .ok_or_else(|| "Planar3 frame missing Cb plane".to_string())?;
                let v_bytes = self
                    .plane_v
                    .as_ref()
                    .ok_or_else(|| "Planar3 frame missing Cr plane".to_string())?;
                let (cw, ch) = self.chroma_size;
                let fmt = if is_16 { wgpu::TextureFormat::R16Unorm } else { wgpu::TextureFormat::R8Unorm };
                let tex_y = upload_plane(device, queue, "video-y", w, h, fmt, &self.plane_y, self.stride_y);
                let tex_u = upload_plane(device, queue, "video-u", cw.max(1), ch.max(1), fmt, u_bytes, self.stride_u);
                let tex_v = upload_plane(device, queue, "video-v", cw.max(1), ch.max(1), fmt, v_bytes, self.stride_v);
                Ok(GpuVideoFrame {
                    tex_y,
                    tex_u: Some(tex_u),
                    tex_v: Some(tex_v),
                    color: self.color,
                    iosurface_backed: false,
                    pixel_format_fourcc: if is_16 { "Y10P" } else { "I420" }.into(),
                })
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn upload_plane(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
    data: &[u8],
    stride: u32,
) -> wgpu::Texture {
    let size = wgpu::Extent3d { width, height, depth_or_array_layers: 1 };
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(stride),
            rows_per_image: Some(height),
        },
        size,
    );
    tex
}

/// GPU 3D texture holding a display-only LOG -> display-linear Rec.709 LUT in
/// `Rgba16Float` (filterable with hardware trilinear interpolation on every GPU).
pub struct LogLutTexture {
    pub size: u32,
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
}

impl LogLutTexture {
    /// Uploads `lut` (`size³ × RGBA32F`) as a 3D `Rgba16Float` texture.
    pub fn from_cube_lut(device: &wgpu::Device, queue: &wgpu::Queue, lut: &CubeLut) -> Self {
        let n = lut.size.max(2);
        let texel_count = (n as usize) * (n as usize) * (n as usize);
        let mut f16_bytes = Vec::with_capacity(texel_count * 8);
        for rgba in lut.rgba_f32.as_chunks::<4>().0.iter().take(texel_count) {
            for &ch in rgba {
                f16_bytes.extend_from_slice(&f32_to_f16(ch).to_le_bytes());
            }
        }
        // Pad if truncated.
        f16_bytes.resize(texel_count * 8, 0);

        let extent = wgpu::Extent3d { width: n, height: n, depth_or_array_layers: n };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("video log 3d lut"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &f16_bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(n * 8),
                rows_per_image: Some(n),
            },
            extent,
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        Self { size: n, texture, view }
    }

    /// Minimal 2×2×2 identity 3D LUT used as a placeholder binding when LOG
    /// correction is disabled (`u.color.w == 0`).
    pub fn dummy(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let mut rgba_f32 = Vec::with_capacity(8 * 4);
        for b in 0..2 {
            for g in 0..2 {
                for r in 0..2 {
                    rgba_f32.extend_from_slice(&[r as f32, g as f32, b as f32, 1.0]);
                }
            }
        }
        Self::from_cube_lut(
            device,
            queue,
            &CubeLut { size: 2, domain_min: [0.0; 3], domain_max: [1.0; 3], rgba_f32 },
        )
    }
}
