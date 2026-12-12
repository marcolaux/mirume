//! macOS zero-copy `CVPixelBuffer` -> `CVMetalTextureCache` -> `wgpu` Metal HAL import.
//!
//! Never calls `CVPixelBufferLockBaseAddress` and performs zero CPU copies.
//! Both the `CVMetalTexture` wrappers and the originating `AVFrame` (which owns
//! the `CVPixelBuffer` reference) are retained inside wgpu's `DropCallback` until
//! the GPU finishes reading the wrapped Metal textures.

#![cfg(target_os = "macos")]

use std::ptr::NonNull;
use std::sync::Arc;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_core_foundation::CFRetained;
use objc2_core_video::{
    CVMetalTexture, CVMetalTextureCache, CVMetalTextureGetTexture, CVPixelBuffer,
    CVPixelBufferGetHeight, CVPixelBufferGetHeightOfPlane, CVPixelBufferGetIOSurface,
    CVPixelBufferGetPixelFormatType, CVPixelBufferGetPlaneCount, CVPixelBufferGetWidth,
    CVPixelBufferGetWidthOfPlane, kCVReturnSuccess,
};
use objc2_metal::{MTLPixelFormat, MTLTexture, MTLTextureType};

use crate::color::{BitAlignment, ColorDesc, ColorRange, PlaneLayout};
use crate::decoder::AvFrame;

/// Formats a CoreVideo `OSType` (fourcc) into a readable 4-character string.
pub fn fourcc_string(code: u32) -> String {
    let bytes = code.to_be_bytes();
    if bytes.iter().all(|b| b.is_ascii_graphic() || *b == b' ') {
        String::from_utf8_lossy(&bytes).into_owned()
    } else {
        format!("0x{code:08x}")
    }
}

const FOURCC_420V: u32 = u32::from_be_bytes(*b"420v");
const FOURCC_420F: u32 = u32::from_be_bytes(*b"420f");
const FOURCC_422V: u32 = u32::from_be_bytes(*b"422v");
const FOURCC_422F: u32 = u32::from_be_bytes(*b"422f");
const FOURCC_X420: u32 = u32::from_be_bytes(*b"x420");
const FOURCC_XF20: u32 = u32::from_be_bytes(*b"xf20");
const FOURCC_X422: u32 = u32::from_be_bytes(*b"x422");
const FOURCC_XF22: u32 = u32::from_be_bytes(*b"xf22");
const FOURCC_X444: u32 = u32::from_be_bytes(*b"x444");
const FOURCC_XF44: u32 = u32::from_be_bytes(*b"xf44");
const FOURCC_BGRA: u32 = u32::from_be_bytes(*b"BGRA");

/// Holds the `AVFrame` (keeping its `CVPixelBuffer` alive in VideoToolbox's pool)
/// and the `CVMetalTexture` wrapper(s) until wgpu drops the imported hal texture.
struct ImportedRetainer {
    _frame: AvFrame,
    _cv_textures: Vec<CFRetained<CVMetalTexture>>,
}

// SAFETY: `AvFrame` is Send+Sync (atomic refcount). `CVMetalTexture` is a CoreFoundation
// immutable wrapper object whose release via `CFRelease` is thread-safe.
unsafe impl Send for ImportedRetainer {}
unsafe impl Sync for ImportedRetainer {}

pub struct ImportedGpuFrame {
    pub tex_y: wgpu::Texture,
    pub tex_u: Option<wgpu::Texture>,
    pub tex_v: Option<wgpu::Texture>,
    pub color: ColorDesc,
    pub pixel_format_fourcc: String,
    pub iosurface_backed: bool,
    pub plane_count: usize,
}

pub struct MetalZeroCopyImporter {
    cache: CFRetained<CVMetalTextureCache>,
    pub imported_frames: u64,
    pub iosurface_frames: u64,
}

impl MetalZeroCopyImporter {
    pub fn new(device: &wgpu::Device) -> Result<Self, String> {
        let mtl_device = unsafe {
            device
                .as_hal::<wgpu::hal::api::Metal>()
                .ok_or_else(|| "wgpu device is not running on the Metal backend".to_string())?
                .raw_device()
                .clone()
        };

        let mut cache_ptr: *mut CVMetalTextureCache = std::ptr::null_mut();
        let status = unsafe {
            CVMetalTextureCache::create(
                None,
                None,
                &mtl_device,
                None,
                NonNull::from(&mut cache_ptr),
            )
        };
        if status != kCVReturnSuccess || cache_ptr.is_null() {
            return Err(format!("CVMetalTextureCacheCreate failed: status={status}"));
        }
        let cache = unsafe { CFRetained::from_raw(NonNull::new_unchecked(cache_ptr)) };
        Ok(Self {
            cache,
            imported_frames: 0,
            iosurface_frames: 0,
        })
    }

    pub fn import_frame(
        &mut self,
        device: &wgpu::Device,
        frame: &AvFrame,
        mut color: ColorDesc,
    ) -> Result<ImportedGpuFrame, String> {
        let pb_ptr = frame
            .cv_pixel_buffer_ptr()
            .ok_or_else(|| "AVFrame is not AV_PIX_FMT_VIDEOTOOLBOX".to_string())?;
        let pb: &CVPixelBuffer = unsafe { &*(pb_ptr as *const CVPixelBuffer) };

        let iosurface_backed = CVPixelBufferGetIOSurface(Some(pb)).is_some();
        let pix_fmt = CVPixelBufferGetPixelFormatType(pb);
        let fourcc = fourcc_string(pix_fmt);
        let plane_count = CVPixelBufferGetPlaneCount(pb);

        // Flush recycled entries from previous frames so CoreVideo reclaims wrappers promptly.
        self.cache.flush(0);

        struct PlaneSpec {
            plane_index: usize,
            width: u32,
            height: u32,
            mtl_fmt: MTLPixelFormat,
            wgpu_fmt: wgpu::TextureFormat,
        }

        let specs: Vec<PlaneSpec> = match pix_fmt {
            FOURCC_X420 | FOURCC_XF20 | FOURCC_X422 | FOURCC_XF22 | FOURCC_X444 | FOURCC_XF44 => {
                color.layout = PlaneLayout::SemiPlanar2;
                color.alignment = BitAlignment::Bits10Msb;
                if matches!(pix_fmt, FOURCC_XF20 | FOURCC_XF22 | FOURCC_XF44) {
                    color.range = ColorRange::Full;
                }
                if plane_count < 2 {
                    return Err(format!(
                        "expected >=2 planes for {fourcc}, got {plane_count}"
                    ));
                }
                vec![
                    PlaneSpec {
                        plane_index: 0,
                        width: CVPixelBufferGetWidthOfPlane(pb, 0) as u32,
                        height: CVPixelBufferGetHeightOfPlane(pb, 0) as u32,
                        mtl_fmt: MTLPixelFormat::R16Unorm,
                        wgpu_fmt: wgpu::TextureFormat::R16Unorm,
                    },
                    PlaneSpec {
                        plane_index: 1,
                        width: CVPixelBufferGetWidthOfPlane(pb, 1) as u32,
                        height: CVPixelBufferGetHeightOfPlane(pb, 1) as u32,
                        mtl_fmt: MTLPixelFormat::RG16Unorm,
                        wgpu_fmt: wgpu::TextureFormat::Rg16Unorm,
                    },
                ]
            }
            FOURCC_420V | FOURCC_420F | FOURCC_422V | FOURCC_422F => {
                color.layout = PlaneLayout::SemiPlanar2;
                color.alignment = BitAlignment::Unorm8;
                if matches!(pix_fmt, FOURCC_420F | FOURCC_422F) {
                    color.range = ColorRange::Full;
                }
                if plane_count < 2 {
                    return Err(format!(
                        "expected >=2 planes for {fourcc}, got {plane_count}"
                    ));
                }
                vec![
                    PlaneSpec {
                        plane_index: 0,
                        width: CVPixelBufferGetWidthOfPlane(pb, 0) as u32,
                        height: CVPixelBufferGetHeightOfPlane(pb, 0) as u32,
                        mtl_fmt: MTLPixelFormat::R8Unorm,
                        wgpu_fmt: wgpu::TextureFormat::R8Unorm,
                    },
                    PlaneSpec {
                        plane_index: 1,
                        width: CVPixelBufferGetWidthOfPlane(pb, 1) as u32,
                        height: CVPixelBufferGetHeightOfPlane(pb, 1) as u32,
                        mtl_fmt: MTLPixelFormat::RG8Unorm,
                        wgpu_fmt: wgpu::TextureFormat::Rg8Unorm,
                    },
                ]
            }
            FOURCC_BGRA => {
                color.layout = PlaneLayout::SingleRgba;
                color.alignment = BitAlignment::Unorm8;
                vec![PlaneSpec {
                    plane_index: 0,
                    width: CVPixelBufferGetWidth(pb) as u32,
                    height: CVPixelBufferGetHeight(pb) as u32,
                    mtl_fmt: MTLPixelFormat::BGRA8Unorm,
                    wgpu_fmt: wgpu::TextureFormat::Bgra8Unorm,
                }]
            }
            _ => {
                return Err(format!(
                    "unsupported CVPixelBuffer format {fourcc} (0x{pix_fmt:08x}), planes={plane_count}"
                ));
            }
        };

        // Create CVMetalTextures and extract their MTLTextures.
        let mut cv_textures: Vec<CFRetained<CVMetalTexture>> = Vec::with_capacity(specs.len());
        let mut mtl_textures: Vec<Retained<ProtocolObject<dyn MTLTexture>>> =
            Vec::with_capacity(specs.len());

        for spec in &specs {
            let mut cv_tex_ptr: *mut CVMetalTexture = std::ptr::null_mut();
            let status = unsafe {
                CVMetalTextureCache::create_texture_from_image(
                    None,
                    &self.cache,
                    pb,
                    None,
                    spec.mtl_fmt,
                    spec.width as usize,
                    spec.height as usize,
                    spec.plane_index,
                    NonNull::from(&mut cv_tex_ptr),
                )
            };
            if status != kCVReturnSuccess || cv_tex_ptr.is_null() {
                return Err(format!(
                    "CVMetalTextureCacheCreateTextureFromImage failed for {fourcc} plane {}: status={status}",
                    spec.plane_index
                ));
            }
            let cv_tex = unsafe { CFRetained::from_raw(NonNull::new_unchecked(cv_tex_ptr)) };
            let mtl_tex = CVMetalTextureGetTexture(&cv_tex).ok_or_else(|| {
                format!("CVMetalTextureGetTexture returned nil for plane {}", spec.plane_index)
            })?;
            cv_textures.push(cv_tex);
            mtl_textures.push(mtl_tex);
        }

        // Retain the AVFrame + CVMetalTextures inside an Arc shared by every plane's
        // wgpu drop callback so neither is released until the GPU finishes reading all planes.
        let retainer = Arc::new(ImportedRetainer {
            _frame: frame.clone_ref()?,
            _cv_textures: cv_textures,
        });

        let mut wgpu_textures: Vec<wgpu::Texture> = Vec::with_capacity(specs.len());
        for (spec, mtl_tex) in specs.iter().zip(mtl_textures.into_iter()) {
            let guard = Arc::clone(&retainer);
            let drop_cb: wgpu::hal::DropCallback = Box::new(move || {
                drop(guard);
            });
            let hal_tex = unsafe {
                wgpu::hal::metal::Device::texture_from_raw(
                    mtl_tex,
                    spec.wgpu_fmt,
                    MTLTextureType::Type2D,
                    1,
                    1,
                    wgpu::hal::CopyExtent {
                        width: spec.width,
                        height: spec.height,
                        depth: 1,
                    },
                    Some(drop_cb),
                )
            };
            let desc = wgpu::TextureDescriptor {
                label: Some("videotoolbox-plane"),
                size: wgpu::Extent3d {
                    width: spec.width,
                    height: spec.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: spec.wgpu_fmt,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            };
            let tex = unsafe {
                device.create_texture_from_hal::<wgpu::hal::api::Metal>(
                    hal_tex,
                    &desc,
                    wgpu::wgt::TextureUses::RESOURCE,
                    true,
                )
            };
            wgpu_textures.push(tex);
        }

        self.imported_frames += 1;
        if iosurface_backed {
            self.iosurface_frames += 1;
        }

        let mut iter = wgpu_textures.into_iter();
        let tex_y = iter.next().expect("at least one plane");
        let tex_u = iter.next();
        let tex_v = iter.next();

        Ok(ImportedGpuFrame {
            tex_y,
            tex_u,
            tex_v,
            color,
            pixel_format_fourcc: fourcc,
            iosurface_backed,
            plane_count,
        })
    }
}
