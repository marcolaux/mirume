//! CPU-to-GPU upload path (`Queue::write_texture`) for `CpuTransfer` and `Software`
//! decode modes, reusing preallocated textures of matching format and size.

use ffmpeg_sys_next as ff;

use crate::color::{BitAlignment, ColorDesc, PlaneLayout};
use crate::decoder::AvFrame;

struct PlaneTextures {
    pix_fmt: ff::AVPixelFormat,
    width: u32,
    height: u32,
    tex_y: wgpu::Texture,
    tex_u: wgpu::Texture,
    tex_v: Option<wgpu::Texture>,
}

pub struct CpuUploader {
    cached: Option<PlaneTextures>,
    pub uploaded_frames: u64,
    pub uploaded_bytes: u64,
}

impl CpuUploader {
    pub fn new() -> Self {
        Self {
            cached: None,
            uploaded_frames: 0,
            uploaded_bytes: 0,
        }
    }

    pub fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame: &AvFrame,
        mut color: ColorDesc,
    ) -> Result<(&wgpu::Texture, &wgpu::Texture, Option<&wgpu::Texture>, ColorDesc), String> {
        let fmt = frame.format();
        let w = frame.width();
        let h = frame.height();

        let (layout, alignment, y_fmt, u_fmt, v_fmt, uv_w, uv_h, y_bpp, u_bpp, v_bpp) = match fmt {
            ff::AVPixelFormat::AV_PIX_FMT_P010LE => (
                PlaneLayout::SemiPlanar2,
                BitAlignment::Bits10Msb,
                wgpu::TextureFormat::R16Unorm,
                wgpu::TextureFormat::Rg16Unorm,
                None,
                w.div_ceil(2),
                h.div_ceil(2),
                2u32,
                4u32,
                0u32,
            ),
            ff::AVPixelFormat::AV_PIX_FMT_P210LE => (
                PlaneLayout::SemiPlanar2,
                BitAlignment::Bits10Msb,
                wgpu::TextureFormat::R16Unorm,
                wgpu::TextureFormat::Rg16Unorm,
                None,
                w.div_ceil(2),
                h,
                2u32,
                4u32,
                0u32,
            ),
            ff::AVPixelFormat::AV_PIX_FMT_NV12 => (
                PlaneLayout::SemiPlanar2,
                BitAlignment::Unorm8,
                wgpu::TextureFormat::R8Unorm,
                wgpu::TextureFormat::Rg8Unorm,
                None,
                w.div_ceil(2),
                h.div_ceil(2),
                1u32,
                2u32,
                0u32,
            ),
            ff::AVPixelFormat::AV_PIX_FMT_YUV420P10LE => (
                PlaneLayout::Planar3,
                BitAlignment::Bits10Lsb,
                wgpu::TextureFormat::R16Unorm,
                wgpu::TextureFormat::R16Unorm,
                Some(wgpu::TextureFormat::R16Unorm),
                w.div_ceil(2),
                h.div_ceil(2),
                2u32,
                2u32,
                2u32,
            ),
            ff::AVPixelFormat::AV_PIX_FMT_YUV422P10LE => (
                PlaneLayout::Planar3,
                BitAlignment::Bits10Lsb,
                wgpu::TextureFormat::R16Unorm,
                wgpu::TextureFormat::R16Unorm,
                Some(wgpu::TextureFormat::R16Unorm),
                w.div_ceil(2),
                h,
                2u32,
                2u32,
                2u32,
            ),
            ff::AVPixelFormat::AV_PIX_FMT_YUV420P => (
                PlaneLayout::Planar3,
                BitAlignment::Unorm8,
                wgpu::TextureFormat::R8Unorm,
                wgpu::TextureFormat::R8Unorm,
                Some(wgpu::TextureFormat::R8Unorm),
                w.div_ceil(2),
                h.div_ceil(2),
                1u32,
                1u32,
                1u32,
            ),
            other => {
                return Err(format!("unsupported CPU AVPixelFormat: {other:?}"));
            }
        };

        color.layout = layout;
        color.alignment = alignment;

        let needs_alloc = match &self.cached {
            Some(c) => c.pix_fmt != fmt || c.width != w || c.height != h,
            None => true,
        };
        if needs_alloc {
            let make = |label, tw, th, tf| {
                device.create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width: tw,
                        height: th,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: tf,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                })
            };
            self.cached = Some(PlaneTextures {
                pix_fmt: fmt,
                width: w,
                height: h,
                tex_y: make("upload-y", w, h, y_fmt),
                tex_u: make("upload-u", uv_w, uv_h, u_fmt),
                tex_v: v_fmt.map(|vf| make("upload-v", uv_w, uv_h, vf)),
            });
        }

        let cached = self.cached.as_ref().unwrap();
        let f = unsafe { &*frame.as_ptr() };

        let upload_plane = |tex: &wgpu::Texture, plane_idx: usize, pw: u32, ph: u32, bpp: u32| -> Result<u64, String> {
            let stride = f.linesize[plane_idx];
            if stride <= 0 {
                return Err(format!("non-positive linesize {stride} on plane {plane_idx}"));
            }
            let data_ptr = f.data[plane_idx];
            if data_ptr.is_null() {
                return Err(format!("null data pointer on plane {plane_idx}"));
            }
            let stride_u = stride as u32;
            let row_bytes = pw * bpp;
            if stride_u < row_bytes {
                return Err(format!("linesize {stride_u} < row_bytes {row_bytes}"));
            }
            let total = (stride_u as usize) * (ph as usize);
            let slice = unsafe { std::slice::from_raw_parts(data_ptr, total) };
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                slice,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride_u),
                    rows_per_image: Some(ph),
                },
                wgpu::Extent3d {
                    width: pw,
                    height: ph,
                    depth_or_array_layers: 1,
                },
            );
            Ok((row_bytes as u64) * (ph as u64))
        };

        let mut bytes = upload_plane(&cached.tex_y, 0, w, h, y_bpp)?;
        bytes += upload_plane(&cached.tex_u, 1, uv_w, uv_h, u_bpp)?;
        if let Some(tex_v) = &cached.tex_v {
            bytes += upload_plane(tex_v, 2, uv_w, uv_h, v_bpp)?;
        }

        self.uploaded_frames += 1;
        self.uploaded_bytes += bytes;

        Ok((&cached.tex_y, &cached.tex_u, cached.tex_v.as_ref(), color))
    }
}

impl Default for CpuUploader {
    fn default() -> Self {
        Self::new()
    }
}
