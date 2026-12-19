//! Image decoding, SIMD resizing, and sRGB JPEG thumbnail encoding.
//!
//! - Uses `zune-jpeg` by default (pure Rust, zero C dependencies) and
//!   `turbojpeg` (DCT-scaled decode + fast encode) when the `turbojpeg`
//!   feature is enabled.
//! - Uses the `image` crate for PNG, TIFF, WebP, GIF and BMP, decoded from the
//!   open file as a stream and converted from their embedded colour profile
//!   (`still.rs`); the decoded picture is capped, the file size is not.
//! - Uses `fast_image_resize` for SIMD downscaling.
//! - Downscales to the target box before applying EXIF orientation (`orient::apply_rgba`)
//!   to avoid allocating a full-resolution rotated buffer on large stills.

use std::io::{self, Read};
use std::path::Path;

use fast_image_resize::images::Image;
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use mirume_core::MediaKind;
use mirume_fsio::{SourceFile, SourceFs};
use mirume_ingest::CancelToken;

use crate::orient;
use crate::preview::{self, Container, PreviewPurpose, ReadCost};

/// Default long edge (in pixels) for grid thumbnails stored in `thumbs.sqlite`.
pub const GRID_MAX_EDGE: u32 = 512;
/// Default JPEG quality (0–100) for grid thumbnails (matches Swift's 0.80).
pub const GRID_JPEG_QUALITY: u8 = 80;
/// Default long edge for fast embedded previews in the viewer.
pub const VIEWER_MAX_EDGE: u32 = 3200;
/// Safety cap when reading a standalone JPEG or HEIC into memory. TIFF, PNG and
/// the other rasters are decoded from the file as a stream and have no such cap.
const MAX_STILL_FILE_BYTES: u64 = 128 * 1024 * 1024;
/// Safety cap on decoded image dimensions (prevents decompression bombs).
const MAX_DECODED_DIM: u32 = 20_000;

/// A decoded, EXIF-oriented sRGB RGBA8 image ready for resizing, encoding, or
/// GPU texture upload.
#[derive(Clone, Debug)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl DecodedImage {
    /// The most two channels of one pixel may differ, in levels of 255, for
    /// the picture still to count as having no colour: a grey JPEG's chroma
    /// can come back a rounding step off neutral.
    pub const MONOCHROME_TOLERANCE: u8 = 2;

    /// True when the picture carries no colour: red, green and blue agree in
    /// every pixel (within [`Self::MONOCHROME_TOLERANCE`]). Read from the
    /// pixels, so it holds for a scan, a grey TIFF and a black-and-white
    /// export alike, whatever camera the file names. A toned picture (sepia)
    /// has colour and is not one.
    ///
    /// Read in blocks of 1024 pixels with no branch inside a block, which the
    /// compiler turns into vector code: about 1 ms for a 7 MP viewer preview
    /// without colour (8 times the speed of testing pixel by pixel, measured
    /// 2026-12-16). It stops at the first block holding a coloured pixel, so
    /// only a picture without colour is read to the end.
    pub fn is_monochrome(&self) -> bool {
        !self.rgba.is_empty()
            && self.rgba.as_chunks::<4>().0.chunks(1024).all(|block| {
                let mut widest = 0u8;
                for p in block {
                    let hi = p[0].max(p[1]).max(p[2]);
                    let lo = p[0].min(p[1]).min(p[2]);
                    widest = widest.max(hi - lo);
                }
                widest <= Self::MONOCHROME_TOLERANCE
            })
    }
}

/// An encoded JPEG thumbnail ready to store in `thumbs.sqlite`.
#[derive(Clone, Debug)]
pub struct EncodedThumbnail {
    pub data: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub read_cost: ReadCost,
}

#[derive(Debug)]
pub enum MediaError {
    Io(io::Error),
    NoPreview,
    DecodeFailed(String),
    EncodeFailed(String),
    Unsupported,
    Cancelled,
}

impl std::fmt::Display for MediaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::NoPreview => write!(f, "no embedded preview found"),
            Self::DecodeFailed(m) => write!(f, "decode failed: {m}"),
            Self::EncodeFailed(m) => write!(f, "encode failed: {m}"),
            Self::Unsupported => write!(f, "unsupported media format on this platform"),
            Self::Cancelled => write!(f, "cancelled"),
        }
    }
}

impl std::error::Error for MediaError {}

impl From<io::Error> for MediaError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Reusable per-worker buffers and resizer so thumbnail threads avoid
/// per-file setup cost.
pub struct DecoderScratch {
    resizer: Resizer,
    #[cfg(feature = "turbojpeg")]
    turbo_dec: Option<turbojpeg::Decompressor>,
    #[cfg(feature = "turbojpeg")]
    turbo_enc: Option<turbojpeg::Compressor>,
}

impl Default for DecoderScratch {
    fn default() -> Self {
        Self::new()
    }
}

impl DecoderScratch {
    pub fn new() -> Self {
        Self {
            resizer: Resizer::new(),
            #[cfg(feature = "turbojpeg")]
            turbo_dec: turbojpeg::Decompressor::new().ok(),
            #[cfg(feature = "turbojpeg")]
            turbo_enc: turbojpeg::Compressor::new().ok(),
        }
    }

    /// Loads an oriented preview image from `path` (strictly read-only via `fs`),
    /// capped at `max_edge` on the long edge.
    ///
    /// Used by both thumbnail generation (`PreviewPurpose::Grid`, `max_edge = 512`)
    /// and `mirume-viewer` (`PreviewPurpose::Viewer`, `max_edge = 3200`).
    pub fn load_preview(
        &mut self,
        fs: &dyn SourceFs,
        path: &Path,
        kind: MediaKind,
        purpose: PreviewPurpose,
        max_edge: u32,
        orientation_hint: Option<u16>,
    ) -> Result<(DecodedImage, ReadCost), MediaError> {
        self.load_preview_cancellable(fs, path, kind, purpose, max_edge, orientation_hint, None)
    }

    /// Like [`Self::load_preview`], checking `cancel` before opening the file,
    /// between chunked file reads, and before CPU decoding/resizing so scrolled-away
    /// thumbnail jobs stop reading and decoding immediately.
    #[allow(clippy::too_many_arguments)]
    pub fn load_preview_cancellable(
        &mut self,
        fs: &dyn SourceFs,
        path: &Path,
        kind: MediaKind,
        purpose: PreviewPurpose,
        max_edge: u32,
        orientation_hint: Option<u16>,
        cancel: Option<&CancelToken>,
    ) -> Result<(DecodedImage, ReadCost), MediaError> {
        if is_cancelled(cancel) {
            return Err(MediaError::Cancelled);
        }
        if kind == MediaKind::Sidecar {
            return Err(MediaError::Unsupported);
        }

        if kind == MediaKind::Video {
            return self.load_video_poster(fs, path, max_edge);
        }

        let mut file = fs.open(path)?;
        let file_len = file.len()?;
        if file_len == 0 {
            return Err(MediaError::NoPreview);
        }

        // Peek header bytes to classify the real container.
        let mut peek = [0u8; 32];
        let peek_n = read_up_to(&mut file, &mut peek)?;
        if is_cancelled(cancel) {
            return Err(MediaError::Cancelled);
        }
        let container = preview::detect_container(&peek[..peek_n], kind);

        match container {
            Container::TiffRaw | Container::Raf | Container::Cr3 => {
                if let Some(embedded) = preview::extract_raw_preview(&mut file, purpose)? {
                    if is_cancelled(cancel) {
                        return Err(MediaError::Cancelled);
                    }
                    let orient = orientation_hint.filter(|&o| (1..=8).contains(&o)).unwrap_or(embedded.orientation);
                    if let Ok(img) = self.decode_jpeg_scaled(&embedded.bytes, max_edge, orient) {
                        return Ok((img, embedded.cost));
                    }
                }
                if is_cancelled(cancel) {
                    return Err(MediaError::Cancelled);
                }
                #[cfg(target_os = "macos")]
                {
                    drop(file);
                    if let Some(img) = crate::mac::decode_imageio_file(path, max_edge) {
                        return Ok((img, ReadCost { bytes: 0, reads: 1 }));
                    }
                }
                Err(MediaError::NoPreview)
            }
            Container::Jpeg => {
                let (bytes, cost) = read_whole_bounded(&mut file, file_len, cancel)?;
                if is_cancelled(cancel) {
                    return Err(MediaError::Cancelled);
                }
                let orient = preview::jpeg_orientation(&bytes)
                    .or(orientation_hint)
                    .filter(|&o| (1..=8).contains(&o))
                    .unwrap_or(1);
                let img = self.decode_jpeg_scaled(&bytes, max_edge, orient)?;
                Ok((img, cost))
            }
            Container::Heif => {
                let (bytes, cost) = read_whole_bounded(&mut file, file_len, cancel)?;
                if is_cancelled(cancel) {
                    return Err(MediaError::Cancelled);
                }
                #[cfg(target_os = "macos")]
                {
                    let img = crate::mac::decode_heif_bytes(&bytes, max_edge)
                        .ok_or_else(|| MediaError::DecodeFailed("ImageIO could not decode HEIF".into()))?;
                    Ok((img, cost))
                }
                #[cfg(not(target_os = "macos"))]
                {
                    let _ = (bytes, cost);
                    Err(MediaError::Unsupported)
                }
            }
            Container::Raster => {
                // Straight from the file: a layered TIFF can be a gigabyte of
                // which the picture is a fraction, so there is no size cap here
                // and nothing but the directory and the pixel strips is read.
                let raster = crate::still::decode_raster_stream(&mut file, cancel)?;
                let cost = raster.cost;
                let orient = if raster.orientation != 1 {
                    raster.orientation
                } else {
                    orientation_hint.filter(|&o| (1..=8).contains(&o)).unwrap_or(1)
                };
                let img = self.finish_raster(raster, max_edge, orient)?;
                Ok((img, cost))
            }
            Container::Video => self.load_video_poster(fs, path, max_edge),
            Container::Unknown => Err(MediaError::Unsupported),
        }
    }

    /// Generates an encoded JPEG thumbnail (≤ `max_edge` px, quality `quality`)
    /// from `path`, strictly read-only via `fs`.
    pub fn make_thumbnail(
        &mut self,
        fs: &dyn SourceFs,
        path: &Path,
        kind: MediaKind,
        max_edge: u32,
        quality: u8,
        orientation_hint: Option<u16>,
    ) -> Result<EncodedThumbnail, MediaError> {
        self.make_thumbnail_cancellable(fs, path, kind, max_edge, quality, orientation_hint, None)
    }

    /// Like [`Self::make_thumbnail`], aborting with [`MediaError::Cancelled`] as
    /// soon as `cancel` is triggered (before open, between read chunks, before
    /// decode/resize, or before JPEG encode).
    #[allow(clippy::too_many_arguments)]
    pub fn make_thumbnail_cancellable(
        &mut self,
        fs: &dyn SourceFs,
        path: &Path,
        kind: MediaKind,
        max_edge: u32,
        quality: u8,
        orientation_hint: Option<u16>,
        cancel: Option<&CancelToken>,
    ) -> Result<EncodedThumbnail, MediaError> {
        let (img, read_cost) =
            self.load_preview_cancellable(fs, path, kind, PreviewPurpose::Grid, max_edge, orientation_hint, cancel)?;
        if is_cancelled(cancel) {
            return Err(MediaError::Cancelled);
        }
        let data = self.encode_jpeg(&img, quality)?;
        Ok(EncodedThumbnail { data, width: img.width, height: img.height, read_cost })
    }

    fn load_video_poster(
        &mut self,
        fs: &dyn SourceFs,
        path: &Path,
        max_edge: u32,
    ) -> Result<(DecodedImage, ReadCost), MediaError> {
        // Verify readability through SourceFs first so missing files return Io errors uniformly.
        let file = fs.open(path)?;
        let _ = file.len()?;
        drop(file);
        #[cfg(target_os = "macos")]
        {
            let img = crate::mac::decode_video_poster(path, max_edge)
                .ok_or_else(|| MediaError::DecodeFailed("AVAssetImageGenerator produced no frame".into()))?;
            Ok((img, ReadCost { bytes: 0, reads: 1 }))
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = max_edge;
            Err(MediaError::Unsupported)
        }
    }

    /// Decodes a JPEG, applies EXIF orientation, and downscales to `max_edge`.
    pub fn decode_jpeg_scaled(
        &mut self,
        jpeg: &[u8],
        max_edge: u32,
        orientation: u16,
    ) -> Result<DecodedImage, MediaError> {
        #[cfg(feature = "turbojpeg")]
        let decoded = if let Some(turbo) = self.turbo_dec.as_mut() {
            decode_jpeg_turbo(turbo, jpeg, max_edge).or_else(|| decode_jpeg_zune(jpeg))
        } else {
            decode_jpeg_zune(jpeg)
        };
        #[cfg(not(feature = "turbojpeg"))]
        let decoded = decode_jpeg_zune(jpeg);

        let Some((w, h, rgba)) = decoded else {
            #[cfg(target_os = "macos")]
            if let Some(img) = crate::mac::decode_heif_bytes(jpeg, max_edge) {
                if preview::jpeg_orientation(jpeg).is_some() || orientation == 1 {
                    return Ok(img);
                }
                return self.resize_fit_then_orient(img.width, img.height, img.rgba, max_edge, orientation);
            }
            return Err(MediaError::DecodeFailed("invalid JPEG".into()));
        };
        self.resize_fit_then_orient(w, h, rgba, max_edge, orientation)
    }

    fn decode_raster_scaled(
        &mut self,
        bytes: &[u8],
        max_edge: u32,
        orientation: u16,
    ) -> Result<DecodedImage, MediaError> {
        let raster = crate::still::decode_raster_stream(io::Cursor::new(bytes), None)?;
        self.finish_raster(raster, max_edge, orientation)
    }

    /// A decoded still to oriented sRGB RGBA8 no larger than `max_edge`,
    /// converted from its embedded colour profile.
    fn finish_raster(
        &mut self,
        raster: crate::still::DecodedRaster,
        max_edge: u32,
        orientation: u16,
    ) -> Result<DecodedImage, MediaError> {
        use image::DynamicImage as D;
        let icc = raster.icc.as_deref();
        // 16-bit colour is converted before it is cut to 8 bits: a wide-gamut
        // space quantised to 256 steps first bands in smooth areas.
        let (rgba, converted) = match raster.image {
            D::ImageRgb16(mut img) if icc.is_some() => {
                let done = crate::still::convert_rgb16_to_srgb(&mut img, 3, icc);
                (D::ImageRgb16(img).into_rgba8(), done)
            }
            D::ImageRgba16(mut img) if icc.is_some() => {
                let done = crate::still::convert_rgb16_to_srgb(&mut img, 4, icc);
                (D::ImageRgba16(img).into_rgba8(), done)
            }
            other => (other.into_rgba8(), false),
        };
        let (w, h) = rgba.dimensions();
        let mut img = self.resize_fit_then_orient(w, h, rgba.into_raw(), max_edge, orientation)?;
        if !converted {
            crate::still::convert_rgba8_to_srgb(&mut img.rgba, icc);
        }
        Ok(img)
    }

    /// Downscales `rgba` to fit within `max_edge` BEFORE applying EXIF orientation,
    /// avoiding a second full-resolution allocation for rotation/flipping on large stills.
    ///
    /// Because `max(w, h)` is invariant under 90°/270° axis swaps (EXIF orientations 5–8),
    /// scaling `(w, h)` to fit `max_edge` and then applying `orient::apply_rgba` produces
    /// the exact same oriented dimensions `(nw, nh)` as orienting first and scaling after.
    fn resize_fit_then_orient(
        &mut self,
        w: u32,
        h: u32,
        rgba: Vec<u8>,
        max_edge: u32,
        orientation: u16,
    ) -> Result<DecodedImage, MediaError> {
        let resized = self.resize_fit(w, h, rgba, max_edge)?;
        let (ow, oh, pixels) = orient::apply_rgba(resized.width, resized.height, resized.rgba, orientation);
        Ok(DecodedImage { width: ow, height: oh, rgba: pixels })
    }

    /// Decodes an already-oriented JPEG thumbnail blob into RGBA8 (capped at `max_edge`).
    pub fn decode_jpeg_bytes(&mut self, bytes: &[u8], max_edge: u32) -> Result<DecodedImage, MediaError> {
        self.decode_jpeg_scaled(bytes, max_edge, 1)
    }

    /// Decodes pre-rendered preview bytes (JPEG, WebP, PNG, etc., e.g. from Immich
    /// `thumbs/` or `GET /assets/{id}/thumbnail?size=preview`), scales to `max_edge`,
    /// and encodes a valid JPEG thumbnail for `thumbs.sqlite`.
    pub fn thumbnail_from_encoded_bytes(
        &mut self,
        bytes: &[u8],
        max_edge: u32,
        quality: u8,
    ) -> Result<EncodedThumbnail, MediaError> {
        if bytes.is_empty() {
            return Err(MediaError::NoPreview);
        }
        let img = if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
            let orient = preview::jpeg_orientation(bytes).filter(|&o| (1..=8).contains(&o)).unwrap_or(1);
            self.decode_jpeg_scaled(bytes, max_edge, orient)?
        } else {
            self.decode_raster_scaled(bytes, max_edge, 1)?
        };
        let data = self.encode_jpeg(&img, quality)?;
        Ok(EncodedThumbnail {
            data,
            width: img.width,
            height: img.height,
            read_cost: ReadCost { bytes: bytes.len() as u64, reads: 1 },
        })
    }

    /// Downscales `rgba` so `max(w, h) <= max_edge`, preserving aspect ratio.
    /// Never upscales smaller images.
    pub fn resize_fit(&mut self, w: u32, h: u32, rgba: Vec<u8>, max_edge: u32) -> Result<DecodedImage, MediaError> {
        if w == 0 || h == 0 {
            return Err(MediaError::DecodeFailed("empty image dimensions".into()));
        }
        let long = w.max(h);
        if max_edge == 0 || long <= max_edge {
            return Ok(DecodedImage { width: w, height: h, rgba });
        }
        let scale = f64::from(max_edge) / f64::from(long);
        let nw = ((f64::from(w) * scale).round() as u32).clamp(1, max_edge);
        let nh = ((f64::from(h) * scale).round() as u32).clamp(1, max_edge);
        self.resize_exact(w, h, rgba, nw, nh)
    }

    /// Resizes `rgba` to exact `(nw, nh)` dimensions using Catmull-Rom convolution.
    pub fn resize_exact(
        &mut self,
        w: u32,
        h: u32,
        rgba: Vec<u8>,
        nw: u32,
        nh: u32,
    ) -> Result<DecodedImage, MediaError> {
        if w == 0 || h == 0 || nw == 0 || nh == 0 {
            return Err(MediaError::DecodeFailed("empty image dimensions".into()));
        }
        if w == nw && h == nh {
            return Ok(DecodedImage { width: w, height: h, rgba });
        }
        let src = Image::from_vec_u8(w, h, rgba, PixelType::U8x4)
            .map_err(|e| MediaError::DecodeFailed(e.to_string()))?;
        let mut dst = Image::new(nw, nh, PixelType::U8x4);
        let opts = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::CatmullRom));
        self.resizer.resize(&src, &mut dst, &opts).map_err(|e| MediaError::DecodeFailed(e.to_string()))?;
        Ok(DecodedImage { width: nw, height: nh, rgba: dst.into_vec() })
    }

    /// Encodes an RGBA8 image into baseline sRGB JPEG bytes.
    pub fn encode_jpeg(&mut self, img: &DecodedImage, quality: u8) -> Result<Vec<u8>, MediaError> {
        let quality = quality.clamp(1, 100);
        #[cfg(feature = "turbojpeg")]
        if let Some(turbo) = self.turbo_enc.as_mut()
            && turbo.set_quality(i32::from(quality)).is_ok()
            && turbo.set_subsamp(turbojpeg::Subsamp::Sub2x2).is_ok()
        {
            let view = turbojpeg::Image {
                pixels: img.rgba.as_slice(),
                width: img.width as usize,
                pitch: (img.width as usize) * 4,
                height: img.height as usize,
                format: turbojpeg::PixelFormat::RGBA,
            };
            if let Ok(buf) = turbo.compress_to_vec(view) {
                return Ok(buf);
            }
        }

        // Convert RGBA8 -> RGB8 for pure-Rust JPEG encoding.
        let mut rgb = Vec::with_capacity((img.width as usize) * (img.height as usize) * 3);
        for px in img.rgba.as_chunks::<4>().0 {
            rgb.extend_from_slice(&px[..3]);
        }
        let mut out = Vec::with_capacity(16 * 1024);
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
        encoder
            .encode(&rgb, img.width, img.height, image::ExtendedColorType::Rgb8)
            .map_err(|e| MediaError::EncodeFailed(e.to_string()))?;
        Ok(out)
    }
}

/// Convenience one-shot preview load (creates a fresh [`DecoderScratch`]).
pub fn load_preview(
    fs: &dyn SourceFs,
    path: &Path,
    kind: MediaKind,
    purpose: PreviewPurpose,
    max_edge: u32,
    orientation_hint: Option<u16>,
) -> Result<(DecodedImage, ReadCost), MediaError> {
    DecoderScratch::new().load_preview(fs, path, kind, purpose, max_edge, orientation_hint)
}

/// Convenience one-shot thumbnail generation (creates a fresh [`DecoderScratch`]).
pub fn make_thumbnail(
    fs: &dyn SourceFs,
    path: &Path,
    kind: MediaKind,
    max_edge: u32,
    quality: u8,
    orientation_hint: Option<u16>,
) -> Result<EncodedThumbnail, MediaError> {
    DecoderScratch::new().make_thumbnail(fs, path, kind, max_edge, quality, orientation_hint)
}

fn decode_jpeg_zune(jpeg: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    use zune_core::bytestream::ZCursor;
    use zune_core::colorspace::ColorSpace;
    use zune_core::options::DecoderOptions;
    let options = DecoderOptions::default()
        .jpeg_set_out_colorspace(ColorSpace::RGBA)
        .set_max_width(MAX_DECODED_DIM as usize)
        .set_max_height(MAX_DECODED_DIM as usize);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(jpeg), options);
    let pixels = decoder.decode().ok()?;
    let info = decoder.info()?;
    let (w, h) = (u32::from(info.width), u32::from(info.height));
    (w > 0 && h > 0 && pixels.len() == (w as usize) * (h as usize) * 4).then_some((w, h, pixels))
}

#[cfg(feature = "turbojpeg")]
fn decode_jpeg_turbo(t: &mut turbojpeg::Decompressor, jpeg: &[u8], max_edge: u32) -> Option<(u32, u32, Vec<u8>)> {
    let header = t.read_header(jpeg).ok()?;
    if header.width == 0 || header.height == 0 || header.width > MAX_DECODED_DIM as usize || header.height > MAX_DECODED_DIM as usize {
        return None;
    }
    let long = header.width.max(header.height);
    let factor = if max_edge > 0 {
        [
            turbojpeg::ScalingFactor::ONE_EIGHTH,
            turbojpeg::ScalingFactor::ONE_QUARTER,
            turbojpeg::ScalingFactor::ONE_HALF,
            turbojpeg::ScalingFactor::ONE,
        ]
        .into_iter()
        .find(|f| f.scale(long) >= max_edge as usize)
        .unwrap_or(turbojpeg::ScalingFactor::ONE)
    } else {
        turbojpeg::ScalingFactor::ONE
    };
    t.set_scaling_factor(factor).ok()?;
    let (w, h) = (factor.scale(header.width), factor.scale(header.height));
    let mut pixels = vec![0u8; w * h * 4];
    let image = turbojpeg::Image {
        pixels: &mut pixels[..],
        width: w,
        pitch: w * 4,
        height: h,
        format: turbojpeg::PixelFormat::RGBA,
    };
    t.decompress(jpeg, image).ok()?;
    Some((w as u32, h as u32, pixels))
}

fn read_up_to(file: &mut SourceFile, buf: &mut [u8]) -> io::Result<usize> {
    let mut total = 0;
    while total < buf.len() {
        match file.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(total)
}

fn is_cancelled(cancel: Option<&CancelToken>) -> bool {
    cancel.is_some_and(CancelToken::is_cancelled)
}

const CANCEL_READ_CHUNK: usize = 256 * 1024;

fn read_whole_bounded(
    file: &mut SourceFile,
    file_len: u64,
    cancel: Option<&CancelToken>,
) -> Result<(Vec<u8>, ReadCost), MediaError> {
    if file_len > MAX_STILL_FILE_BYTES {
        return Err(MediaError::DecodeFailed(format!("still file exceeds {} MB cap", MAX_STILL_FILE_BYTES / (1024 * 1024))));
    }
    if is_cancelled(cancel) {
        return Err(MediaError::Cancelled);
    }
    use std::io::{Seek, SeekFrom};
    file.seek(SeekFrom::Start(0))?;
    let total_len = file_len as usize;
    let mut buf = vec![0u8; total_len];
    let mut offset = 0usize;
    let mut reads = 0u32;
    while offset < total_len {
        if is_cancelled(cancel) {
            return Err(MediaError::Cancelled);
        }
        let end = (offset + CANCEL_READ_CHUNK).min(total_len);
        let want = end - offset;
        let n = read_up_to(file, &mut buf[offset..end])?;
        reads = reads.saturating_add(1);
        offset += n;
        if n < want {
            break;
        }
    }
    buf.truncate(offset);
    Ok((buf, ReadCost { bytes: offset as u64, reads: reads.max(1) }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mirume_fsio::LocalFs;

    #[test]
    fn a_picture_without_colour_is_told_from_its_pixels() {
        let img = |pixels: &[[u8; 3]]| DecodedImage {
            width: pixels.len() as u32,
            height: 1,
            rgba: pixels.iter().flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        };
        // Grey in every pixel, also when a JPEG's chroma comes back a step or two off neutral.
        assert!(img(&[[0, 0, 0], [128, 128, 128], [255, 255, 255]]).is_monochrome());
        assert!(img(&[[100, 101, 99], [40, 42, 40]]).is_monochrome());
        // One coloured pixel is enough, and so is a tone over the whole picture (sepia).
        assert!(!img(&[[128, 128, 128], [128, 128, 131], [128, 128, 128]]).is_monochrome());
        assert!(!img(&[[120, 110, 95], [60, 55, 47]]).is_monochrome());
        // A single coloured pixel anywhere in a picture of several blocks is found.
        let mut big = vec![[77u8, 77, 77]; 5000];
        assert!(img(&big).is_monochrome());
        big[4999] = [77, 77, 90];
        assert!(!img(&big).is_monochrome());
        big[4999] = [77, 77, 77];
        big[1024] = [90, 77, 77];
        assert!(!img(&big).is_monochrome());
        // Nothing decoded says nothing.
        assert!(!DecodedImage { width: 0, height: 0, rgba: Vec::new() }.is_monochrome());
    }

    fn solid_jpeg(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
        let img = DecodedImage { width: w, height: h, rgba };
        DecoderScratch::new().encode_jpeg(&img, 90).unwrap()
    }

    /// A layered TIFF out of Photoshop is mostly layer data the picture does
    /// not need: a gigabyte file around a 150 MB picture. It must open, and
    /// without reading the rest.
    #[test]
    fn a_tiff_far_larger_than_its_picture_opens_and_reads_only_the_picture() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("layered.tif");
        let pixels: Vec<u16> = (0..64u32 * 48).flat_map(|i| [(i * 21) as u16, 40_000, 12_000]).collect();
        let img = image::ImageBuffer::<image::Rgb<u16>, _>::from_raw(64, 48, pixels).unwrap();
        image::DynamicImage::ImageRgb16(img).save_with_format(&path, image::ImageFormat::Tiff).unwrap();
        // Everything after the picture stands in for the layers (sparse: no disk is used).
        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(MAX_STILL_FILE_BYTES + 64 * 1024).unwrap();
        drop(file);

        let (decoded, cost) = DecoderScratch::new()
            .load_preview(&LocalFs, &path, MediaKind::Image, PreviewPurpose::Viewer, VIEWER_MAX_EDGE, None)
            .unwrap();
        assert_eq!((decoded.width, decoded.height), (64, 48));
        let px = &decoded.rgba[..4];
        assert!(px[1] > 150 && px[2] < 60 && px[3] == 255, "{px:?}");
        assert!(cost.bytes < 4 * 1024 * 1024, "read {} bytes of a {} byte file", cost.bytes, MAX_STILL_FILE_BYTES);
    }

    #[test]
    fn jpeg_thumbnail_downscales_and_decodes_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.jpg");
        std::fs::write(&path, solid_jpeg(1200, 800, [180, 90, 40])).unwrap();

        let thumb = make_thumbnail(&LocalFs, &path, MediaKind::Image, 512, 80, None).unwrap();
        assert_eq!((thumb.width, thumb.height), (512, 341));
        assert!(thumb.data.starts_with(&[0xFF, 0xD8]));

        // Decode the thumbnail back and verify the color is preserved.
        let decoded = DecoderScratch::new().decode_jpeg_scaled(&thumb.data, 0, 1).unwrap();
        assert_eq!((decoded.width, decoded.height), (512, 341));
        let mid = ((170 * 512 + 256) * 4) as usize;
        assert!((decoded.rgba[mid] as i32 - 180).abs() <= 8);
        assert!((decoded.rgba[mid + 1] as i32 - 90).abs() <= 8);
        assert!((decoded.rgba[mid + 2] as i32 - 40).abs() <= 8);
    }

    #[test]
    fn png_thumbnail_works_and_applies_orientation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("graphic.png");
        let mut img = image::RgbaImage::new(800, 400);
        for p in img.pixels_mut() {
            *p = image::Rgba([40, 160, 220, 255]);
        }
        img.save(&path).unwrap();

        // Rotate 90 CW via orientation hint 6 -> 400×800 -> scaled to 256×512.
        let thumb = make_thumbnail(&LocalFs, &path, MediaKind::Image, 512, 80, Some(6)).unwrap();
        assert_eq!((thumb.width, thumb.height), (256, 512));
    }

    #[test]
    fn thumbnail_from_encoded_bytes_transcodes_png_and_jpeg_to_valid_jpeg() {
        let mut scratch = DecoderScratch::new();
        // PNG bytes (non-JPEG path, exercising the same `decode_raster_scaled` path as WebP)
        let mut png_buf = Vec::new();
        let img = image::RgbaImage::from_pixel(640, 320, image::Rgba([60, 140, 200, 255]));
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut io::Cursor::new(&mut png_buf), image::ImageFormat::Png)
            .unwrap();
        let t_png = scratch.thumbnail_from_encoded_bytes(&png_buf, 256, 80).unwrap();
        assert!(t_png.data.starts_with(&[0xFF, 0xD8]));
        assert_eq!((t_png.width, t_png.height), (256, 128));
        let dec = scratch.decode_jpeg_bytes(&t_png.data, 0).unwrap();
        assert_eq!((dec.width, dec.height), (256, 128));

        // JPEG bytes
        let jpg_buf = solid_jpeg(900, 600, [200, 100, 50]);
        let t_jpg = scratch.thumbnail_from_encoded_bytes(&jpg_buf, 300, 80).unwrap();
        assert!(t_jpg.data.starts_with(&[0xFF, 0xD8]));
        assert_eq!((t_jpg.width, t_jpg.height), (300, 200));
    }

    #[test]
    fn resize_before_orient_matches_orient_before_resize_for_all_eight_exif_orientations() {
        // Non-square asymmetric gradient with distinct corners so every reflection/rotation is distinguishable.
        let (w, h) = (240u32, 160u32);
        let max_edge = 60u32;
        let mut src = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let r = ((x * 255) / (w - 1)) as u8;
                let g = ((y * 255) / (h - 1)) as u8;
                let b = if x < w / 3 && y < h / 2 { 220 } else { 30 };
                src.extend_from_slice(&[r, g, b, 255]);
            }
        }

        let mut scratch = DecoderScratch::new();
        for orientation in 1..=8u16 {
            let fast = scratch
                .resize_fit_then_orient(w, h, src.clone(), max_edge, orientation)
                .expect("resize_fit_then_orient");

            let (ow, oh, oriented) = orient::apply_rgba(w, h, src.clone(), orientation);
            let reference = scratch.resize_fit(ow, oh, oriented, max_edge).expect("orient_then_resize");

            assert_eq!(
                (fast.width, fast.height),
                (reference.width, reference.height),
                "dimension mismatch for orientation {orientation}"
            );
            let expected_dims = if orientation >= 5 { (40, 60) } else { (60, 40) };
            assert_eq!((fast.width, fast.height), expected_dims, "orientation {orientation}");

            let max_diff = fast
                .rgba
                .iter()
                .zip(reference.rgba.iter())
                .map(|(&a, &b)| a.abs_diff(b))
                .max()
                .unwrap_or(0);
            assert!(
                max_diff <= 1,
                "pixel drift {max_diff} > 1 LSB for orientation {orientation}"
            );
        }
    }
}
