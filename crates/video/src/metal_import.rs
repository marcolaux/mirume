//! macOS zero-copy `CVPixelBuffer` -> `CVMetalTextureCache` -> `wgpu` Metal HAL import.
//!
//! Never calls `CVPixelBufferLockBaseAddress` and performs zero CPU copies.
//! Both the `CVMetalTexture` wrappers and the originating `CVPixelBuffer` are
//! retained inside wgpu's `DropCallback` until the GPU finishes sampling.

#![cfg(target_os = "macos")]

use std::ptr::NonNull;
use std::sync::Arc;

use mirume_gpu::wgpu;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_core_foundation::CFRetained;
use objc2_core_video::{
    kCVReturnSuccess, CVMetalTexture, CVMetalTextureCache, CVMetalTextureGetTexture, CVPixelBuffer,
    CVPixelBufferGetHeight, CVPixelBufferGetHeightOfPlane, CVPixelBufferGetIOSurface,
    CVPixelBufferGetPixelFormatType, CVPixelBufferGetPlaneCount, CVPixelBufferGetWidth,
    CVPixelBufferGetWidthOfPlane,
};
use objc2_metal::{MTLPixelFormat, MTLTexture, MTLTextureType};

use crate::color::{BitAlignment, ColorDesc, ColorRange, PlaneLayout};
use crate::upload::GpuVideoFrame;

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

/// Formats a CoreVideo `OSType` (fourcc) into a readable 4-character string.
pub fn fourcc_string(code: u32) -> String {
    let bytes = code.to_be_bytes();
    if bytes.iter().all(|b| b.is_ascii_graphic() || *b == b' ') {
        String::from_utf8_lossy(&bytes).into_owned()
    } else {
        format!("0x{code:08x}")
    }
}

/// Retains the `CVPixelBuffer` and its `CVMetalTexture` plane wrappers until
/// wgpu drops every imported HAL texture.
struct ImportedRetainer {
    _pixel_buffer: CFRetained<CVPixelBuffer>,
    _cv_textures: Vec<CFRetained<CVMetalTexture>>,
}

// SAFETY: `CVPixelBuffer` and `CVMetalTexture` are immutable CoreFoundation
// handles whose `CFRelease` is thread-safe.
unsafe impl Send for ImportedRetainer {}
unsafe impl Sync for ImportedRetainer {}

/// Zero-copy importer from CoreVideo `CVPixelBuffer` into `wgpu::Texture` on Metal.
pub struct MetalZeroCopyImporter {
    cache: CFRetained<CVMetalTextureCache>,
    pub imported_frames: u64,
    pub iosurface_frames: u64,
}

// SAFETY: `CVMetalTextureCache` has no thread affinity and is accessed solely
// through `&mut self` on the owning render thread.
unsafe impl Send for MetalZeroCopyImporter {}

impl MetalZeroCopyImporter {
    pub fn new(device: &wgpu::Device) -> Result<Self, String> {
        // SAFETY: `as_hal::<Metal>` borrows the underlying Metal device while
        // `device` is alive; cloning the `Retained<MTLDevice>` retains it safely.
        let mtl_device = unsafe {
            device
                .as_hal::<wgpu::hal::api::Metal>()
                .ok_or_else(|| "wgpu device is not running on the Metal backend".to_string())?
                .raw_device()
                .clone()
        };

        let mut cache_ptr: *mut CVMetalTextureCache = std::ptr::null_mut();
        // SAFETY: `cache_ptr` is a valid out-pointer and `mtl_device` is a live `MTLDevice`.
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
        // SAFETY: `CVMetalTextureCache::create` follows the Create Rule (+1 retained).
        let cache = unsafe { CFRetained::from_raw(NonNull::new_unchecked(cache_ptr)) };
        Ok(Self { cache, imported_frames: 0, iosurface_frames: 0 })
    }

    /// Imports `pb` zero-copy into `wgpu::Texture` planes without locking CPU memory.
    pub fn import_pixel_buffer(
        &mut self,
        device: &wgpu::Device,
        pb: CFRetained<CVPixelBuffer>,
        mut color: ColorDesc,
    ) -> Result<GpuVideoFrame, String> {
        let iosurface_backed = CVPixelBufferGetIOSurface(Some(&pb)).is_some();
        let pix_fmt = CVPixelBufferGetPixelFormatType(&pb);
        let fourcc = fourcc_string(pix_fmt);
        let plane_count = CVPixelBufferGetPlaneCount(&pb);
        color.width = CVPixelBufferGetWidth(&pb) as u32;
        color.height = CVPixelBufferGetHeight(&pb) as u32;

        // Reclaim unused wrappers from completed frames promptly.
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
                if !device.features().contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM) {
                    return Err("device missing TEXTURE_FORMAT_16BIT_NORM for 10-bit video".into());
                }
                color.layout = PlaneLayout::SemiPlanar2;
                color.alignment = BitAlignment::Bits10Msb;
                if matches!(pix_fmt, FOURCC_XF20 | FOURCC_XF22 | FOURCC_XF44) {
                    color.range = ColorRange::Full;
                }
                if plane_count < 2 {
                    return Err(format!("expected >=2 planes for {fourcc}, got {plane_count}"));
                }
                vec![
                    PlaneSpec {
                        plane_index: 0,
                        width: CVPixelBufferGetWidthOfPlane(&pb, 0) as u32,
                        height: CVPixelBufferGetHeightOfPlane(&pb, 0) as u32,
                        mtl_fmt: MTLPixelFormat::R16Unorm,
                        wgpu_fmt: wgpu::TextureFormat::R16Unorm,
                    },
                    PlaneSpec {
                        plane_index: 1,
                        width: CVPixelBufferGetWidthOfPlane(&pb, 1) as u32,
                        height: CVPixelBufferGetHeightOfPlane(&pb, 1) as u32,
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
                    return Err(format!("expected >=2 planes for {fourcc}, got {plane_count}"));
                }
                vec![
                    PlaneSpec {
                        plane_index: 0,
                        width: CVPixelBufferGetWidthOfPlane(&pb, 0) as u32,
                        height: CVPixelBufferGetHeightOfPlane(&pb, 0) as u32,
                        mtl_fmt: MTLPixelFormat::R8Unorm,
                        wgpu_fmt: wgpu::TextureFormat::R8Unorm,
                    },
                    PlaneSpec {
                        plane_index: 1,
                        width: CVPixelBufferGetWidthOfPlane(&pb, 1) as u32,
                        height: CVPixelBufferGetHeightOfPlane(&pb, 1) as u32,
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
                    width: color.width,
                    height: color.height,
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

        let mut cv_textures: Vec<CFRetained<CVMetalTexture>> = Vec::with_capacity(specs.len());
        let mut mtl_textures: Vec<Retained<ProtocolObject<dyn MTLTexture>>> =
            Vec::with_capacity(specs.len());

        for spec in &specs {
            let mut cv_tex_ptr: *mut CVMetalTexture = std::ptr::null_mut();
            // SAFETY: `self.cache` and `pb` are valid CoreFoundation objects; `cv_tex_ptr` is an out-pointer.
            let status = unsafe {
                CVMetalTextureCache::create_texture_from_image(
                    None,
                    &self.cache,
                    &pb,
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
            // SAFETY: Create Rule (+1 retained).
            let cv_tex = unsafe { CFRetained::from_raw(NonNull::new_unchecked(cv_tex_ptr)) };
            let mtl_tex = CVMetalTextureGetTexture(&cv_tex).ok_or_else(|| {
                format!("CVMetalTextureGetTexture returned nil for plane {}", spec.plane_index)
            })?;
            cv_textures.push(cv_tex);
            mtl_textures.push(mtl_tex);
        }

        let retainer = Arc::new(ImportedRetainer { _pixel_buffer: pb, _cv_textures: cv_textures });

        let mut wgpu_textures: Vec<wgpu::Texture> = Vec::with_capacity(specs.len());
        for (spec, mtl_tex) in specs.iter().zip(mtl_textures) {
            let guard = Arc::clone(&retainer);
            let drop_cb: wgpu::hal::DropCallback = Box::new(move || {
                drop(guard);
            });
            // SAFETY: `mtl_tex` is a valid 2D Metal texture backed by `pb`'s IOSurface
            // and kept alive by `drop_cb` until wgpu finishes all GPU work on it.
            let hal_tex = unsafe {
                wgpu::hal::metal::Device::texture_from_raw(
                    mtl_tex,
                    spec.wgpu_fmt,
                    MTLTextureType::Type2D,
                    1,
                    1,
                    wgpu::hal::CopyExtent { width: spec.width, height: spec.height, depth: 1 },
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
            };
            // SAFETY: `hal_tex` matches `desc` and is in read-only shader resource state.
            let tex = unsafe {
                device.create_texture_from_hal::<wgpu::hal::api::Metal>(
                    hal_tex,
                    &desc,
                    wgpu::wgt::TextureUses::RESOURCE,
                )
            };
            wgpu_textures.push(tex);
        }

        self.imported_frames += 1;
        if iosurface_backed {
            self.iosurface_frames += 1;
        }

        let mut iter = wgpu_textures.into_iter();
        let tex_y = iter.next().ok_or_else(|| "missing Y plane".to_string())?;
        let tex_u = iter.next();
        let tex_v = iter.next();

        Ok(GpuVideoFrame {
            tex_y,
            tex_u,
            tex_v,
            color,
            iosurface_backed,
            pixel_format_fourcc: fourcc,
        })
    }
}
