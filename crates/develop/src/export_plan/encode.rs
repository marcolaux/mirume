//! Linear resampling, output sharpening, border framing, `moxcms` color-space
//! conversion, and JPEG / PNG / TIFF / macOS HEIC still encoding.

use fast_image_resize::images::{Image as FirImage, ImageRef as FirImageRef};
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::ImageEncoder;
use img_parts::jpeg::Jpeg;
use img_parts::{Bytes, ImageEXIF, ImageICC};
use moxcms::{
    CicpColorPrimaries, CicpProfile, ColorProfile, Layout as CmsLayout, MatrixCoefficients, RenderingIntent,
    TransferCharacteristics, TransformOptions,
};
use rayon::prelude::*;

use crate::export::ExportError;
use crate::tiles::{TileImage, srgb_to_linear};

#[cfg(target_os = "macos")]
use super::metadata::imageio_metadata_dicts_from_filtered_exif_macos;
use super::metadata::{filter_exif_tiff_bytes, inject_png_metadata, inject_tiff_metadata, strip_ifd0_tag};
use super::types::{
    ExportBorder, ExportColorSpace, ExportMetadataPolicy, ExportPreset, ExportRecipeFormat, OutputSharpening,
    ResampleKernel,
};

// ============================================================================
// Linear Resampling, Output Sharpening, Border, Color Space & Encoding
// ============================================================================

/// Resamples a scene-linear RGBA `f32` buffer (`src_w × src_h`) to `(dst_w × dst_h)`
/// in **scene-linear float** using `fast_image_resize` (`Lanczos3` or `CatmullRom`).
pub fn resample_linear_rgba(
    src: &[[f32; 4]],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    kernel: ResampleKernel,
) -> Result<Vec<[f32; 4]>, ExportError> {
    if src_w == dst_w && src_h == dst_h {
        return Ok(src.to_vec());
    }
    let src_bytes: &[u8] = bytemuck::cast_slice(src);
    let src_img = FirImageRef::new(src_w, src_h, src_bytes, PixelType::F32x4)
        .map_err(|e| ExportError::Encode(format!("resample src image error: {e}")))?;
    let mut dst_img = FirImage::new(dst_w, dst_h, PixelType::F32x4);
    let filter = match kernel {
        ResampleKernel::Lanczos3 => FilterType::Lanczos3,
        ResampleKernel::CatmullRom => FilterType::CatmullRom,
    };
    let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(filter));
    let mut resizer = Resizer::new();
    resizer
        .resize(&src_img, &mut dst_img, &options)
        .map_err(|e| ExportError::Encode(format!("resample failed: {e}")))?;
    let dst_pixels: &[[f32; 4]] = bytemuck::cast_slice(dst_img.buffer());
    Ok(dst_pixels.to_vec())
}

/// Applies optional linear-light output sharpening (unsharp mask) after resampling.
pub fn apply_output_sharpening(pixels: &mut [[f32; 4]], w: u32, h: u32, mode: OutputSharpening) {
    let amount = match mode {
        OutputSharpening::None => return,
        OutputSharpening::Screen => 0.25f32,
        OutputSharpening::MattePrint => 0.55f32,
        OutputSharpening::GlossyPrint => 0.40f32,
    };
    let (wu, hu) = (w as usize, h as usize);
    if w == 0 || h == 0 || wu < 3 || hu < 3 || pixels.len() < wu * hu {
        return;
    }
    let orig = pixels.to_vec();
    pixels[wu..(hu - 1) * wu]
        .par_chunks_mut(wu)
        .enumerate()
        .for_each(|(row_idx, dst_row)| {
            let y = row_idx + 1;
            let base = y * wu;
            for (x, dst_px) in dst_row.iter_mut().enumerate().take(wu - 1).skip(1) {
                let idx = base + x;
                let c = orig[idx];
                let l = orig[idx - 1];
                let r = orig[idx + 1];
                let t = orig[idx - wu];
                let b = orig[idx + wu];
                let mut out = c;
                for ch in 0..3 {
                    let blur = (c[ch] * 4.0 + l[ch] + r[ch] + t[ch] + b[ch]) * 0.125;
                    out[ch] = (c[ch] + amount * (c[ch] - blur)).max(0.0);
                }
                *dst_px = out;
            }
        });
}

/// Adds a solid border frame around a scene-linear RGBA buffer.
pub fn apply_border_linear(
    pixels: &[[f32; 4]],
    w: u32,
    h: u32,
    border: &ExportBorder,
) -> (u32, u32, Vec<[f32; 4]>) {
    let pad = border.border_pixels(w, h);
    if pad == 0 {
        return (w, h, pixels.to_vec());
    }
    let nw = w + 2 * pad;
    let nh = h + 2 * pad;
    let fill = [
        srgb_to_linear(f32::from(border.color_srgb[0]) / 255.0),
        srgb_to_linear(f32::from(border.color_srgb[1]) / 255.0),
        srgb_to_linear(f32::from(border.color_srgb[2]) / 255.0),
        1.0,
    ];
    let mut out = vec![fill; nw as usize * nh as usize];
    for y in 0..h as usize {
        let src_row = &pixels[y * w as usize..(y + 1) * w as usize];
        let dst_start = (y + pad as usize) * nw as usize + pad as usize;
        out[dst_start..dst_start + w as usize].copy_from_slice(src_row);
    }
    (nw, nh, out)
}

/// Transforms scene-linear sRGB RGBA floats into the target [`ExportColorSpace`]'s
/// encoded float RGB (`[0.0, 1.0]` for SDR or extended for HDR) using `moxcms`.
pub fn transform_linear_srgb_to_space(
    linear_rgba: &[[f32; 4]],
    target: ExportColorSpace,
    preserve_hdr: bool,
) -> Result<Vec<[f32; 3]>, ExportError> {
    if linear_rgba.is_empty() {
        return Ok(Vec::new());
    }
    let src_profile = ColorProfile::new_from_cicp(CicpProfile {
        color_primaries: CicpColorPrimaries::Bt709,
        transfer_characteristics: TransferCharacteristics::Linear,
        matrix_coefficients: MatrixCoefficients::Identity,
        full_range: true,
    });
    let dst_profile = target.moxcms_profile();
    let transform = src_profile
        .create_transform_f32(
            CmsLayout::Rgb,
            &dst_profile,
            CmsLayout::Rgb,
            TransformOptions {
                rendering_intent: RenderingIntent::RelativeColorimetric,
                ..TransformOptions::default()
            },
        )
        .map_err(|e| ExportError::Encode(format!("moxcms transform creation failed: {e:?}")))?;

    const CHUNK_PX: usize = 16_384;
    let mut out = vec![[0.0f32; 3]; linear_rgba.len()];
    out.par_chunks_mut(CHUNK_PX)
        .enumerate()
        .try_for_each(|(chunk_idx, dst_chunk)| -> Result<(), ExportError> {
            let start = chunk_idx * CHUNK_PX;
            let src_chunk = &linear_rgba[start..start + dst_chunk.len()];
            let mut src_rgb = Vec::with_capacity(src_chunk.len() * 3);
            for px in src_chunk {
                if preserve_hdr {
                    src_rgb.push(px[0].max(0.0));
                    src_rgb.push(px[1].max(0.0));
                    src_rgb.push(px[2].max(0.0));
                } else {
                    src_rgb.push(px[0].clamp(0.0, 1.0));
                    src_rgb.push(px[1].clamp(0.0, 1.0));
                    src_rgb.push(px[2].clamp(0.0, 1.0));
                }
            }
            let mut dst_rgb = vec![0.0f32; src_rgb.len()];
            transform
                .transform(&src_rgb, &mut dst_rgb)
                .map_err(|e| ExportError::Encode(format!("moxcms transform failed: {e:?}")))?;
            for (dst_px, c) in dst_chunk.iter_mut().zip(dst_rgb.as_chunks::<3>().0.iter()) {
                *dst_px = if preserve_hdr {
                    [c[0].max(0.0), c[1].max(0.0), c[2].max(0.0)]
                } else {
                    [c[0].clamp(0.0, 1.0), c[1].clamp(0.0, 1.0), c[2].clamp(0.0, 1.0)]
                };
            }
            Ok(())
        })?;
    Ok(out)
}

// ============================================================================
// Still Image Encoding (JPEG, PNG 8/16, TIFF 8/16, macOS HEIC 8/10/10-HDR)
// ============================================================================

/// Encoded still bytes and final pixel dimensions (after resizing & border).
#[derive(Clone, Debug)]
pub struct EncodedRecipeOutput {
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub icc_profile_bytes: Vec<u8>,
}

/// Resizes, sharpens, borders, color-manages via `moxcms`, embeds ICC & filtered EXIF,
/// and encodes a developed scene-linear [`TileImage`] according to `preset`.
pub fn encode_developed_for_preset(
    developed: &TileImage,
    preset: &ExportPreset,
    source_exif: Option<&[u8]>,
) -> Result<EncodedRecipeOutput, ExportError> {
    let src_w = developed.width();
    let src_h = developed.height();
    let (dst_w, dst_h) = preset.scale.target_dimensions(src_w, src_h, preset.never_enlarge);

    let flat = developed.to_rgba_f32();
    let mut resized = resample_linear_rgba(&flat, src_w, src_h, dst_w, dst_h, preset.kernel)?;
    apply_output_sharpening(&mut resized, dst_w, dst_h, preset.sharpening);
    let (final_w, final_h, framed) = apply_border_linear(&resized, dst_w, dst_h, &preset.border);

    let filtered_exif = source_exif.and_then(|raw| {
        filter_exif_tiff_bytes(raw, preset.metadata, final_w, final_h, preset.color_space)
    });
    let icc_bytes = preset.color_space.icc_profile_bytes()?;

    let encoded = match preset.format {
        ExportRecipeFormat::Jpeg { quality } => {
            let rgb_f = transform_linear_srgb_to_space(&framed, preset.color_space, false)?;
            let rgb8 = rgb_f32_to_u8(&rgb_f);
            let mut raw_buf = std::io::Cursor::new(Vec::new());
            let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut raw_buf, quality.clamp(1, 100));
            enc.encode(&rgb8, final_w, final_h, image::ExtendedColorType::Rgb8)
                .map_err(|e| ExportError::Encode(e.to_string()))?;
            let mut jpeg = Jpeg::from_bytes(Bytes::from(raw_buf.into_inner()))
                .map_err(|e| ExportError::Encode(format!("img-parts jpeg parse failed: {e}")))?;
            jpeg.set_icc_profile(Some(Bytes::from(icc_bytes.clone())));
            if let Some(exif) = filtered_exif {
                // Strip TIFF IPTC (0x83BB) from JPEG APP1 if present so APP1 remains pure EXIF/GPS.
                let clean_jpeg_exif = strip_ifd0_tag(&exif, 0x83BB).unwrap_or(exif);
                jpeg.set_exif(Some(Bytes::from(clean_jpeg_exif)));
            }
            let mut out = Vec::new();
            jpeg.encoder()
                .write_to(&mut out)
                .map_err(|e| ExportError::Encode(format!("img-parts jpeg write failed: {e}")))?;
            out
        }
        ExportRecipeFormat::Png8 => {
            let rgb_f = transform_linear_srgb_to_space(&framed, preset.color_space, false)?;
            let rgb8 = rgb_f32_to_u8(&rgb_f);
            let mut raw_buf = std::io::Cursor::new(Vec::new());
            let enc = image::codecs::png::PngEncoder::new(&mut raw_buf);
            enc.write_image(&rgb8, final_w, final_h, image::ExtendedColorType::Rgb8)
                .map_err(|e| ExportError::Encode(e.to_string()))?;
            inject_png_metadata(raw_buf.into_inner(), &icc_bytes, filtered_exif)?
        }
        ExportRecipeFormat::Png16 => {
            let rgb_f = transform_linear_srgb_to_space(&framed, preset.color_space, false)?;
            let rgb16 = rgb_f32_to_u16(&rgb_f);
            let raw_bytes: &[u8] = bytemuck::cast_slice(&rgb16);
            let mut raw_buf = std::io::Cursor::new(Vec::new());
            let enc = image::codecs::png::PngEncoder::new(&mut raw_buf);
            enc.write_image(raw_bytes, final_w, final_h, image::ExtendedColorType::Rgb16)
                .map_err(|e| ExportError::Encode(e.to_string()))?;
            inject_png_metadata(raw_buf.into_inner(), &icc_bytes, filtered_exif)?
        }
        ExportRecipeFormat::Tiff8 => {
            let rgb_f = transform_linear_srgb_to_space(&framed, preset.color_space, false)?;
            let rgb8 = rgb_f32_to_u8(&rgb_f);
            let mut raw_buf = std::io::Cursor::new(Vec::new());
            let mut enc = image::codecs::tiff::TiffEncoder::new(&mut raw_buf);
            enc.set_icc_profile(icc_bytes.clone())
                .map_err(|e| ExportError::Encode(format!("tiff icc profile error: {e}")))?;
            enc.write_image(&rgb8, final_w, final_h, image::ExtendedColorType::Rgb8)
                .map_err(|e| ExportError::Encode(e.to_string()))?;
            let tiff_bytes = raw_buf.into_inner();
            match filtered_exif.as_deref() {
                Some(exif) => inject_tiff_metadata(tiff_bytes, exif)?,
                None => tiff_bytes,
            }
        }
        ExportRecipeFormat::Tiff16 => {
            let rgb_f = transform_linear_srgb_to_space(&framed, preset.color_space, false)?;
            let rgb16 = rgb_f32_to_u16(&rgb_f);
            let raw_bytes: &[u8] = bytemuck::cast_slice(&rgb16);
            let mut raw_buf = std::io::Cursor::new(Vec::new());
            let mut enc = image::codecs::tiff::TiffEncoder::new(&mut raw_buf);
            enc.set_icc_profile(icc_bytes.clone())
                .map_err(|e| ExportError::Encode(format!("tiff icc profile error: {e}")))?;
            enc.write_image(raw_bytes, final_w, final_h, image::ExtendedColorType::Rgb16)
                .map_err(|e| ExportError::Encode(e.to_string()))?;
            let tiff_bytes = raw_buf.into_inner();
            match filtered_exif.as_deref() {
                Some(exif) => inject_tiff_metadata(tiff_bytes, exif)?,
                None => tiff_bytes,
            }
        }
        ExportRecipeFormat::Heic8 { quality } => encode_heic_dispatch(
            &framed,
            final_w,
            final_h,
            preset.color_space,
            &icc_bytes,
            HeicVariant::Sdr8(quality),
            filtered_exif.as_deref(),
            preset.metadata,
        )?,
        ExportRecipeFormat::Heic10 { quality } => encode_heic_dispatch(
            &framed,
            final_w,
            final_h,
            preset.color_space,
            &icc_bytes,
            HeicVariant::Sdr10(quality),
            filtered_exif.as_deref(),
            preset.metadata,
        )?,
        ExportRecipeFormat::Heic10Hdr { quality } => encode_heic_dispatch(
            &framed,
            final_w,
            final_h,
            preset.color_space,
            &icc_bytes,
            HeicVariant::Hdr10(quality),
            filtered_exif.as_deref(),
            preset.metadata,
        )?,
    };

    Ok(EncodedRecipeOutput {
        bytes: encoded,
        width: final_w,
        height: final_h,
        icc_profile_bytes: icc_bytes,
    })
}

/// Convenience helper used by `mirume-immich` to publish an 8-bit Display P3 HEIC `__edit` render on macOS.
pub fn encode_linear_heic_8bit(developed: &TileImage, quality: u8) -> Result<Vec<u8>, ExportError> {
    let flat = developed.to_rgba_f32();
    let icc = ExportColorSpace::DisplayP3.icc_profile_bytes()?;
    encode_heic_dispatch(
        &flat,
        developed.width(),
        developed.height(),
        ExportColorSpace::DisplayP3,
        &icc,
        HeicVariant::Sdr8(quality),
        None,
        ExportMetadataPolicy::None,
    )
}

fn rgb_f32_to_u8(rgb: &[[f32; 3]]) -> Vec<u8> {
    let mut out = vec![0u8; rgb.len() * 3];
    out.par_chunks_mut(16_384 * 3)
        .enumerate()
        .for_each(|(chunk_idx, dst_chunk)| {
            let start = chunk_idx * 16_384;
            let src_chunk = &rgb[start..start + dst_chunk.len() / 3];
            for (c, dst) in src_chunk.iter().zip(dst_chunk.as_chunks_mut::<3>().0.iter_mut()) {
                dst[0] = (c[0].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                dst[1] = (c[1].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                dst[2] = (c[2].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            }
        });
    out
}

fn rgb_f32_to_u16(rgb: &[[f32; 3]]) -> Vec<u16> {
    let mut out = vec![0u16; rgb.len() * 3];
    out.par_chunks_mut(16_384 * 3)
        .enumerate()
        .for_each(|(chunk_idx, dst_chunk)| {
            let start = chunk_idx * 16_384;
            let src_chunk = &rgb[start..start + dst_chunk.len() / 3];
            for (c, dst) in src_chunk.iter().zip(dst_chunk.as_chunks_mut::<3>().0.iter_mut()) {
                dst[0] = (c[0].clamp(0.0, 1.0) * 65535.0 + 0.5) as u16;
                dst[1] = (c[1].clamp(0.0, 1.0) * 65535.0 + 0.5) as u16;
                dst[2] = (c[2].clamp(0.0, 1.0) * 65535.0 + 0.5) as u16;
            }
        });
    out
}

#[derive(Clone, Copy, Debug)]
enum HeicVariant {
    Sdr8(u8),
    Sdr10(u8),
    Hdr10(u8),
}

#[cfg(not(target_os = "macos"))]
#[allow(clippy::too_many_arguments)]
fn encode_heic_dispatch(
    _linear_rgba: &[[f32; 4]],
    _width: u32,
    _height: u32,
    _color_space: ExportColorSpace,
    _icc_bytes: &[u8],
    variant: HeicVariant,
    _filtered_exif: Option<&[u8]>,
    _policy: ExportMetadataPolicy,
) -> Result<Vec<u8>, ExportError> {
    Err(ExportError::UnsupportedFormat(format!(
        "HEIC encoding ({variant:?}) requires macOS ImageIO (CGImageDestination)"
    )))
}

#[cfg(target_os = "macos")]
#[allow(clippy::too_many_arguments)]
fn encode_heic_dispatch(
    linear_rgba: &[[f32; 4]],
    width: u32,
    height: u32,
    color_space: ExportColorSpace,
    icc_bytes: &[u8],
    variant: HeicVariant,
    filtered_exif: Option<&[u8]>,
    policy: ExportMetadataPolicy,
) -> Result<Vec<u8>, ExportError> {
    use objc2_core_foundation::{CFData, CFDictionary, CFMutableData, CFNumber, CFString, CFType};
    use objc2_core_graphics::{
        CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo,
        CGImageByteOrderInfo, CGImageComponentInfo, kCGColorSpaceExtendedLinearDisplayP3,
        kCGColorSpaceExtendedLinearSRGB, kCGColorSpaceITUR_2100_PQ,
    };
    use objc2_image_io::{
        CGImageDestination, kCGImageDestinationEncodeRequest, kCGImageDestinationEncodeToISOHDR,
        kCGImageDestinationLossyCompressionQuality, kCGImageDestinationOrientation,
    };

    let (quality_u8, is_16_or_float, is_hdr) = match variant {
        HeicVariant::Sdr8(q) => (q, false, false),
        HeicVariant::Sdr10(q) => (q, true, false),
        HeicVariant::Hdr10(q) => (q, true, true),
    };

    let (pixel_bytes, bpc, bpp, bitmap_info, cg_space) = if is_hdr {
        // 16-bit half-float Extended Linear Display P3 / Rec.2020 -> 10-bit ISO HDR / PQ HEIC.
        let mut peak = 1.0f32;
        let mut f16_rgba = Vec::with_capacity(linear_rgba.len() * 4);
        let transformed = if color_space == ExportColorSpace::DisplayP3 {
            // Convert linear sRGB -> linear Display P3 matrix (preserve HDR values > 1.0).
            linear_rgba
                .iter()
                .map(|px| {
                    let r = px[0].max(0.0);
                    let g = px[1].max(0.0);
                    let b = px[2].max(0.0);
                    let p3_r = (0.822_462_1 * r + 0.177_538 * g).max(0.0);
                    let p3_g = (0.033_194_2 * r + 0.966_805_8 * g).max(0.0);
                    let p3_b = (0.017_082_6 * r + 0.072_397_4 * g + 0.910_519_9 * b).max(0.0);
                    [p3_r, p3_g, p3_b, 1.0]
                })
                .collect::<Vec<_>>()
        } else {
            linear_rgba.to_vec()
        };
        for px in &transformed {
            peak = peak.max(px[0]).max(px[1]).max(px[2]);
            f16_rgba.push(half::f16::from_f32(px[0]).to_bits());
            f16_rgba.push(half::f16::from_f32(px[1]).to_bits());
            f16_rgba.push(half::f16::from_f32(px[2]).to_bits());
            f16_rgba.push(half::f16::from_f32(1.0).to_bits());
        }
        let bytes: Vec<u8> = bytemuck::cast_slice(&f16_rgba).to_vec();
        let space_name = if color_space == ExportColorSpace::DisplayP3 {
            // SAFETY: Apple system CFString constant.
            unsafe { kCGColorSpaceExtendedLinearDisplayP3 }
        } else {
            // SAFETY: Apple system CFString constant.
            unsafe { kCGColorSpaceExtendedLinearSRGB }
        };
        let cg_space = CGColorSpace::with_name(Some(space_name))
            .or_else(|| {
                // SAFETY: Apple system CFString constant.
                CGColorSpace::with_name(Some(unsafe { kCGColorSpaceITUR_2100_PQ }))
            })
            .ok_or_else(|| ExportError::Encode("failed to create HDR CGColorSpace".into()))?;
        let bitmap_info = CGBitmapInfo(
            CGImageAlphaInfo::NoneSkipLast.0 | CGImageComponentInfo::Float.0 | CGImageByteOrderInfo::Order16Little.0,
        );
        let _ = peak;
        (bytes, 16usize, 64usize, bitmap_info, cg_space)
    } else if is_16_or_float {
        // 16-bit integer RGBX in target color space ICC -> ImageIO encodes 10-bit HEIC (`public.heic`).
        let rgb_f = transform_linear_srgb_to_space(linear_rgba, color_space, false)?;
        let mut rgba16 = Vec::with_capacity(rgb_f.len() * 4);
        for px in &rgb_f {
            rgba16.push((px[0].clamp(0.0, 1.0) * 65535.0 + 0.5) as u16);
            rgba16.push((px[1].clamp(0.0, 1.0) * 65535.0 + 0.5) as u16);
            rgba16.push((px[2].clamp(0.0, 1.0) * 65535.0 + 0.5) as u16);
            rgba16.push(65535u16);
        }
        let bytes: Vec<u8> = bytemuck::cast_slice(&rgba16).to_vec();
        let icc_cf = CFData::from_bytes(icc_bytes);
        // SAFETY: `icc_cf` is a valid CFData containing standard ICC profile bytes.
        let cg_space = unsafe { CGColorSpace::with_icc_data(Some(icc_cf.as_ref())) }
            .ok_or_else(|| ExportError::Encode("failed to create CGColorSpace from ICC profile".into()))?;
        let bitmap_info = CGBitmapInfo(CGImageAlphaInfo::NoneSkipLast.0 | CGImageByteOrderInfo::Order16Little.0);
        (bytes, 16usize, 64usize, bitmap_info, cg_space)
    } else {
        // 8-bit integer RGBX in target color space ICC -> 8-bit HEIC.
        let rgb_f = transform_linear_srgb_to_space(linear_rgba, color_space, false)?;
        let mut rgba8 = Vec::with_capacity(rgb_f.len() * 4);
        for px in &rgb_f {
            rgba8.push((px[0].clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
            rgba8.push((px[1].clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
            rgba8.push((px[2].clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
            rgba8.push(255u8);
        }
        let icc_cf = CFData::from_bytes(icc_bytes);
        // SAFETY: `icc_cf` is a valid CFData containing standard ICC profile bytes.
        let cg_space = unsafe { CGColorSpace::with_icc_data(Some(icc_cf.as_ref())) }
            .ok_or_else(|| ExportError::Encode("failed to create CGColorSpace from ICC profile".into()))?;
        let bitmap_info = CGBitmapInfo(CGImageAlphaInfo::NoneSkipLast.0);
        (rgba8, 8usize, 32usize, bitmap_info, cg_space)
    };

    let bytes_per_row = (width as usize) * (bpp / 8);
    let cf_pixels = CFData::from_bytes(&pixel_bytes);
    let provider = CGDataProvider::with_cf_data(Some(&cf_pixels))
        .ok_or_else(|| ExportError::Encode("CGDataProvider::with_cf_data failed".into()))?;

    // SAFETY: `cf_pixels` holds at least `bytes_per_row * height` valid bytes owned by `provider`.
    let cg_image = unsafe {
        CGImage::new(
            width as usize,
            height as usize,
            bpc,
            bpp,
            bytes_per_row,
            Some(&cg_space),
            bitmap_info,
            Some(&provider),
            std::ptr::null(),
            false,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }
    .ok_or_else(|| ExportError::Encode("CGImage::new failed for HEIC export".into()))?;

    let out_data = CFMutableData::new(None, 0)
        .ok_or_else(|| ExportError::Encode("CFMutableData::new failed".into()))?;
    let heic_uti = CFString::from_str("public.heic");
    // SAFETY: valid mutable data and UTI string.
    let dest = unsafe { CGImageDestination::with_data(&out_data, &heic_uti, 1, None) }
        .ok_or_else(|| ExportError::Encode("CGImageDestination::with_data(public.heic) failed".into()))?;

    let quality_f64 = f64::from(quality_u8.clamp(1, 100)) / 100.0;
    let cf_quality = CFNumber::new_f64(quality_f64);
    let cf_orient = CFNumber::new_i32(1);

    let meta_dicts = filtered_exif
        .map(|ex| imageio_metadata_dicts_from_filtered_exif_macos(ex, policy))
        .unwrap_or_default();

    // SAFETY: Apple ImageIO CFString constants.
    let (k_qual, k_orient, k_req, v_hdr) = unsafe {
        (
            kCGImageDestinationLossyCompressionQuality,
            kCGImageDestinationOrientation,
            kCGImageDestinationEncodeRequest,
            kCGImageDestinationEncodeToISOHDR,
        )
    };
    let mut keys: Vec<&CFString> = vec![k_qual, k_orient];
    let mut vals: Vec<&CFType> = vec![cf_quality.as_ref(), cf_orient.as_ref()];
    if is_hdr {
        keys.push(k_req);
        vals.push(v_hdr.as_ref());
    }
    for (mk, mv) in &meta_dicts {
        keys.push(*mk);
        vals.push(mv.as_ref());
    }
    let props = CFDictionary::<CFString, CFType>::from_slices(&keys, &vals);

    // SAFETY: `props` contains valid ImageIO key-value pairs; `cg_image` is valid.
    unsafe {
        dest.add_image(&cg_image, Some(props.as_opaque()));
        if !dest.finalize() {
            return Err(ExportError::Encode("CGImageDestination::finalize(public.heic) failed".into()));
        }
    }

    let bytes = out_data.to_vec();
    if bytes.is_empty() {
        return Err(ExportError::Encode("HEIC destination produced 0 bytes".into()));
    }
    Ok(bytes)
}
