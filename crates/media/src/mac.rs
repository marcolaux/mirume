//! macOS OS decoders for HEIC/HEIF stills (`ImageIO`) and video poster frames
//! (`AVAssetImageGenerator`).
//!
//! - HEIC/HEIF decodes strictly from in-memory bytes (`CFData`), never opening
//!   a path itself, so all file I/O remains behind `SourceFs`.
//! - Video poster frames use `AVAssetImageGenerator` with infinite time
//!   tolerance (nearest sync frame) and `appliesPreferredTrackTransform = true`,
//!   matching `Sources/MirumeMedia/VideoThumbnailer.swift`.

use std::ffi::c_void;
use std::path::Path;

use objc2::rc::autoreleasepool;
use objc2_av_foundation::{AVAsset, AVAssetImageGenerator, AVURLAsset};
use objc2_core_foundation::{CFBoolean, CFData, CFDictionary, CFNumber, CFString, CFType, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo, CGImageByteOrderInfo, kCGColorSpaceSRGB,
};
use objc2_core_media::{CMTime, kCMTimePositiveInfinity};
use objc2_foundation::{NSString, NSURL};
use objc2_image_io::{
    CGImageSource, kCGImageSourceCreateThumbnailFromImageAlways, kCGImageSourceCreateThumbnailWithTransform,
    kCGImageSourceShouldCache, kCGImageSourceShouldCacheImmediately, kCGImageSourceThumbnailMaxPixelSize,
};

use crate::DecodedImage;

/// Decodes a HEIC/HEIF/AVIF (or any ImageIO-supported still) from in-memory
/// bytes, applying EXIF orientation and capping the long edge at `max_edge`.
pub(crate) fn decode_heif_bytes(bytes: &[u8], max_edge: u32) -> Option<DecodedImage> {
    if bytes.is_empty() || max_edge == 0 {
        return None;
    }
    autoreleasepool(|_| {
        let data = CFData::from_bytes(bytes);
        // SAFETY: `data` is a valid CFData and `options` is None.
        let source = unsafe { CGImageSource::with_data(&data, None) }?;
        let index = unsafe { source.primary_image_index() };

        let max_px = CFNumber::new_i32(max_edge.min(i32::MAX as u32) as i32);
        let cf_true = CFBoolean::new(true);
        let cf_false = CFBoolean::new(false);

        let keys: [&CFString; 5] = unsafe {
            [
                kCGImageSourceCreateThumbnailFromImageAlways,
                kCGImageSourceCreateThumbnailWithTransform,
                kCGImageSourceThumbnailMaxPixelSize,
                kCGImageSourceShouldCache,
                kCGImageSourceShouldCacheImmediately,
            ]
        };
        let values: [&CFType; 5] = [
            cf_true.as_ref(),
            cf_true.as_ref(),
            max_px.as_ref(),
            cf_false.as_ref(),
            cf_true.as_ref(),
        ];
        let options = CFDictionary::from_slices(&keys, &values);

        // SAFETY: `source` and `options` are valid CF objects.
        let image = unsafe { source.thumbnail_at_index(index, Some(options.as_opaque())) }?;
        cgimage_to_rgba8(&image)
    })
}

/// Decodes a read-only preview/thumbnail from `path` via macOS `ImageIO`
/// (`CGImageSource`), honoring EXIF orientation and capping the long edge at
/// `max_edge`. Used as a fallback for RAW containers (such as newer Panasonic
/// RW2 variants) when our bounded TIFF walker finds no displayable JPEG.
pub(crate) fn decode_imageio_file(path: &Path, max_edge: u32) -> Option<DecodedImage> {
    if max_edge == 0 {
        return None;
    }
    let path_str = path.to_str()?;
    autoreleasepool(|_| {
        let ns_path = NSString::from_str(path_str);
        let url = NSURL::fileURLWithPath(&ns_path);
        // SAFETY: `NSURL` is toll-free bridged to `CFURL`; `CGImageSource::with_url` opens read-only.
        let cf_url: &objc2_core_foundation::CFURL =
            unsafe { &*(std::ptr::from_ref::<NSURL>(&*url).cast::<objc2_core_foundation::CFURL>()) };
        let source = unsafe { CGImageSource::with_url(cf_url, None) }?;
        let index = unsafe { source.primary_image_index() };

        let max_px = CFNumber::new_i32(max_edge.min(i32::MAX as u32) as i32);
        let cf_true = CFBoolean::new(true);
        let cf_false = CFBoolean::new(false);

        let keys: [&CFString; 5] = unsafe {
            [
                kCGImageSourceCreateThumbnailFromImageAlways,
                kCGImageSourceCreateThumbnailWithTransform,
                kCGImageSourceThumbnailMaxPixelSize,
                kCGImageSourceShouldCache,
                kCGImageSourceShouldCacheImmediately,
            ]
        };
        let values: [&CFType; 5] = [
            cf_true.as_ref(),
            cf_true.as_ref(),
            max_px.as_ref(),
            cf_false.as_ref(),
            cf_true.as_ref(),
        ];
        let options = CFDictionary::from_slices(&keys, &values);

        // SAFETY: `source` and `options` are valid CF objects.
        let image = unsafe { source.thumbnail_at_index(index, Some(options.as_opaque())) }?;
        cgimage_to_rgba8(&image)
    })
}

/// Computes the poster frame timestamp for a video of `duration_secs` seconds
/// (same rule as `VideoThumbnailer.swift`: 10% in, clamped to `[0.5s, 3.0s]`,
/// never past `duration - 0.05s`).
pub(crate) fn poster_time_seconds(duration_secs: f64) -> f64 {
    if !duration_secs.is_finite() || duration_secs <= 0.0 {
        return 1.0;
    }
    let target = (duration_secs * 0.1).clamp(0.5, 3.0);
    target.min((duration_secs - 0.05).max(0.0))
}

/// Extracts one oriented SDR poster frame from a video file at `path`,
/// capped at `max_edge` on the long edge.
pub(crate) fn decode_video_poster(path: &Path, max_edge: u32) -> Option<DecodedImage> {
    if max_edge == 0 {
        return None;
    }
    let path_str = path.to_str()?;
    autoreleasepool(|_| {
        let ns_path = NSString::from_str(path_str);
        let url = NSURL::fileURLWithPath(&ns_path);
        // SAFETY: `AVURLAsset::assetWithURL` opens read-only and never writes the media.
        let asset = unsafe { AVURLAsset::assetWithURL(&url) };
        let asset_ref: &AVAsset = &asset;
        #[allow(deprecated)]
        let duration: CMTime = unsafe { asset_ref.duration() };
        let duration_secs = unsafe { duration.seconds() };
        let target_secs = poster_time_seconds(duration_secs);
        let target = unsafe { CMTime::with_seconds(target_secs, 600) };

        let generator = unsafe { AVAssetImageGenerator::assetImageGeneratorWithAsset(asset_ref) };
        unsafe {
            generator.setAppliesPreferredTrackTransform(true);
            generator.setMaximumSize(CGSize::new(f64::from(max_edge), f64::from(max_edge)));
            generator.setRequestedTimeToleranceBefore(kCMTimePositiveInfinity);
            generator.setRequestedTimeToleranceAfter(kCMTimePositiveInfinity);
        }

        #[allow(deprecated)]
        let image = unsafe { generator.copyCGImageAtTime_actualTime_error(target, std::ptr::null_mut()) }.ok()?;
        cgimage_to_rgba8(&image)
    })
}

/// Renders a `CGImage` into a packed sRGB RGBA8 buffer.
fn cgimage_to_rgba8(image: &CGImage) -> Option<DecodedImage> {
    let w = CGImage::width(Some(image));
    let h = CGImage::height(Some(image));
    if w == 0 || h == 0 || w > 16_384 || h > 16_384 {
        return None;
    }
    let bytes_per_row = w.checked_mul(4)?;
    let total = bytes_per_row.checked_mul(h)?;
    let mut rgba = vec![0u8; total];

    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))
        .or_else(CGColorSpace::new_device_rgb)?;
    let bitmap_info = CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;

    // SAFETY: `rgba` lives for the duration of `ctx` and has `bytes_per_row * h` bytes.
    let ctx = unsafe {
        CGBitmapContextCreate(
            rgba.as_mut_ptr().cast::<c_void>(),
            w,
            h,
            8,
            bytes_per_row,
            Some(&space),
            bitmap_info,
        )
    }?;
    let rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w as f64, h as f64));
    CGContext::draw_image(Some(&ctx), rect, Some(image));
    drop(ctx);

    // Ensure opaque alpha for images drawn on the black bitmap background
    // (unpremultiply partially transparent pixels if any exist).
    for px in rgba.as_chunks_mut::<4>().0 {
        let a = px[3];
        if a > 0 && a < 255 {
            let af = u32::from(a);
            px[0] = ((u32::from(px[0]) * 255 + af / 2) / af).min(255) as u8;
            px[1] = ((u32::from(px[1]) * 255 + af / 2) / af).min(255) as u8;
            px[2] = ((u32::from(px[2]) * 255 + af / 2) / af).min(255) as u8;
        }
    }

    Some(DecodedImage { width: w as u32, height: h as u32, rgba })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poster_time_rules() {
        assert!((poster_time_seconds(0.0) - 1.0).abs() < 1e-6);
        assert!((poster_time_seconds(0.3) - 0.25).abs() < 1e-6);
        assert!((poster_time_seconds(2.0) - 0.5).abs() < 1e-6);
        assert!((poster_time_seconds(20.0) - 2.0).abs() < 1e-6);
        assert!((poster_time_seconds(120.0) - 3.0).abs() < 1e-6);
    }

    #[test]
    fn imageio_decodes_from_memory_without_touching_disk() {
        let mut img = image::RgbaImage::new(600, 400);
        for p in img.pixels_mut() {
            *p = image::Rgba([200, 100, 50, 255]);
        }
        let mut png = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let decoded = decode_heif_bytes(&png, 256).unwrap();
        assert_eq!(decoded.width.max(decoded.height), 256);
        assert_eq!(decoded.rgba.len(), (decoded.width * decoded.height * 4) as usize);
        let mid = ((decoded.height / 2 * decoded.width + decoded.width / 2) * 4) as usize;
        assert!((decoded.rgba[mid] as i32 - 200).abs() <= 6);
        assert!((decoded.rgba[mid + 1] as i32 - 100).abs() <= 6);
        assert!((decoded.rgba[mid + 2] as i32 - 50).abs() <= 6);
    }
}
