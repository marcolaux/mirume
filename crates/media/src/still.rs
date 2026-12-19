//! Finished stills (TIFF, PNG, JPEG, WebP, …) decoded from the file as a
//! stream, with their colour profile honoured.
//!
//! Two things the whole-file reader in `decode.rs` could not do:
//!
//! - **Large files.** A layered 16-bit TIFF out of Photoshop is easily a
//!   gigabyte, nearly all of it layer data in a private tag the picture does
//!   not need. Decoding from the open file reads the directory and the pixel
//!   strips and nothing else, so no size cap on the file is needed; only the
//!   decoded picture is bounded ([`MAX_STILL_ALLOC`]).
//! - **Colour.** An embedded ICC profile (ProPhoto, Adobe RGB, Display P3 …)
//!   is converted rather than ignored. Without it a wide-gamut picture shows
//!   flat and wrong, because its numbers are read as sRGB.
//!
//! [`decode_raster_stream`] feeds the 8-bit preview path; [`load_linear_still`]
//! is the full-precision source for develop and export: scene-linear sRGB
//! floats, wide-gamut colours kept as values outside 0…1 instead of clipped.

use std::cell::Cell;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::rc::Rc;

use image::{DynamicImage, ImageDecoder};
use mirume_core::MediaKind;
use mirume_fsio::SourceFs;
use mirume_ingest::CancelToken;
use moxcms::{ColorProfile, DataColorSpace, Layout, ToneReprCurve, TransformOptions};

use crate::decode::MediaError;
use crate::preview::{self, Container, ReadCost};

/// Largest side a decoded still may have.
pub(crate) const MAX_STILL_DIM: u32 = 30_000;
/// Bytes the decoder may allocate for one picture: a 150 MP 16-bit RGB frame.
pub(crate) const MAX_STILL_ALLOC: u64 = 1024 * 1024 * 1024;
/// Read-ahead on the source file; one NAS round trip fetches a useful amount.
const READ_BUFFER: usize = 256 * 1024;

/// A still as the decoder returned it, before orientation and colour.
pub(crate) struct DecodedRaster {
    pub image: DynamicImage,
    /// The embedded ICC profile, if any.
    pub icc: Option<Vec<u8>>,
    /// EXIF orientation 1…8 from the container; 1 when it has none.
    pub orientation: u16,
    pub cost: ReadCost,
}

/// Counts what is read and stops reading once `cancel` fires.
struct Metered<'a, R> {
    inner: R,
    bytes: Rc<Cell<u64>>,
    reads: Rc<Cell<u32>>,
    cancel: Option<&'a CancelToken>,
}

impl<R: Read> Read for Metered<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancel.is_some_and(CancelToken::is_cancelled) {
            return Err(io::Error::other("cancelled"));
        }
        let n = self.inner.read(buf)?;
        self.bytes.set(self.bytes.get() + n as u64);
        self.reads.set(self.reads.get().saturating_add(1));
        Ok(n)
    }
}

impl<R: Seek> Seek for Metered<'_, R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.inner.seek(pos)
    }
}

/// Decodes a raster still from `reader` (positioned anywhere; it is rewound).
pub(crate) fn decode_raster_stream<R: Read + Seek>(
    mut reader: R,
    cancel: Option<&CancelToken>,
) -> Result<DecodedRaster, MediaError> {
    let cancelled = || cancel.is_some_and(CancelToken::is_cancelled);
    if cancelled() {
        return Err(MediaError::Cancelled);
    }
    reader.seek(SeekFrom::Start(0))?;
    let (bytes, reads) = (Rc::new(Cell::new(0u64)), Rc::new(Cell::new(0u32)));
    let metered = Metered { inner: reader, bytes: Rc::clone(&bytes), reads: Rc::clone(&reads), cancel };
    let fail = |e: image::ImageError| {
        if cancelled() { MediaError::Cancelled } else { MediaError::DecodeFailed(e.to_string()) }
    };

    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_STILL_DIM);
    limits.max_image_height = Some(MAX_STILL_DIM);
    limits.max_alloc = Some(MAX_STILL_ALLOC);

    let mut source = image::ImageReader::new(BufReader::with_capacity(READ_BUFFER, metered))
        .with_guessed_format()
        .map_err(|e| if cancelled() { MediaError::Cancelled } else { MediaError::DecodeFailed(e.to_string()) })?;
    source.limits(limits);
    let mut decoder = source.into_decoder().map_err(fail)?;
    // Metadata first: both are best effort, a picture without them still shows.
    let icc = decoder.icc_profile().ok().flatten().filter(|p| !p.is_empty());
    let orientation = decoder.orientation().map_or(1, |o| u16::from(o.to_exif()));
    let image = DynamicImage::from_decoder(decoder).map_err(fail)?;
    if cancelled() {
        return Err(MediaError::Cancelled);
    }
    Ok(DecodedRaster {
        image,
        icc,
        orientation: if (1..=8).contains(&orientation) { orientation } else { 1 },
        cost: ReadCost { bytes: bytes.get(), reads: reads.get() },
    })
}

/// The embedded profile as something we can convert from: an RGB profile that parses.
fn rgb_profile(icc: Option<&[u8]>) -> Option<ColorProfile> {
    let profile = ColorProfile::new_from_slice(icc?).ok()?;
    (profile.color_space == DataColorSpace::Rgb).then_some(profile)
}

/// Pixels processed per chunk during in-place ICC profile transforms (64–128 KiB scratch).
const ICC_CHUNK_PIXELS: usize = 16 * 1024;

/// Converts 8-bit RGBA from the embedded profile to sRGB in place using a bounded
/// row-chunk scratch buffer so large stills never allocate a full-frame copy.
pub(crate) fn convert_rgba8_to_srgb(rgba: &mut [u8], icc: Option<&[u8]>) {
    let Some(profile) = rgb_profile(icc) else { return };
    let Ok(transform) =
        profile.create_transform_8bit(Layout::Rgba, &ColorProfile::new_srgb(), Layout::Rgba, TransformOptions::default())
    else {
        return;
    };
    let chunk_len = ICC_CHUNK_PIXELS * 4;
    let mut scratch = vec![0u8; rgba.len().min(chunk_len)];
    for chunk in rgba.chunks_mut(chunk_len) {
        let dst = &mut scratch[..chunk.len()];
        if transform.transform(chunk, dst).is_err() {
            return;
        }
        chunk.copy_from_slice(dst);
    }
}

/// Converts 16-bit samples (`channels` 3 or 4 per pixel) to sRGB in place per chunk, so
/// a wide-gamut 16-bit picture is not quantised to 8 bits in its own space
/// first (ProPhoto's 256 steps band in a sky) and never duplicates the full image in RAM.
/// True if it converted.
pub(crate) fn convert_rgb16_to_srgb(samples: &mut [u16], channels: usize, icc: Option<&[u8]>) -> bool {
    let Some(profile) = rgb_profile(icc) else { return false };
    let layout = if channels == 4 { Layout::Rgba } else { Layout::Rgb };
    let Ok(transform) = profile.create_transform_16bit(layout, &ColorProfile::new_srgb(), layout, TransformOptions::default())
    else {
        return false;
    };
    let chunk_len = ICC_CHUNK_PIXELS * channels;
    let mut scratch = vec![0u16; samples.len().min(chunk_len)];
    for chunk in samples.chunks_mut(chunk_len) {
        let dst = &mut scratch[..chunk.len()];
        if transform.transform(chunk, dst).is_err() {
            return false;
        }
        chunk.copy_from_slice(dst);
    }
    true
}

// ---- Full precision ---------------------------------------------------------------

/// How a [`LinearStill`]'s colour was arrived at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StillColour {
    /// No usable profile: the samples were taken as sRGB (linear for float files).
    AssumedSrgb,
    /// A matrix profile, converted exactly; colours outside sRGB are kept as
    /// values below 0 or above 1.
    Profile,
    /// A table-based profile, converted through the colour engine and limited to sRGB.
    ProfileClamped,
}

/// A still at full precision for develop and export.
#[derive(Clone, Debug)]
pub struct LinearStill {
    pub width: u32,
    pub height: u32,
    /// Row-major scene-linear sRGB (extended range) with straight alpha, not yet oriented.
    pub rgba: Vec<[f32; 4]>,
    /// EXIF orientation 1…8 still to be applied.
    pub orientation: u16,
    /// Bits per sample in the file (8, 16 or 32).
    pub source_bits: u8,
    pub colour: StillColour,
}

/// Loads a still at full size and precision. `Unsupported` for containers this
/// reader does not decode itself (HEIF, RAW, video): callers fall back to the
/// 8-bit preview path for those.
pub fn load_linear_still(
    fs: &dyn SourceFs,
    path: &Path,
    orientation_hint: Option<u16>,
    cancel: Option<&CancelToken>,
) -> Result<(LinearStill, ReadCost), MediaError> {
    let mut file = fs.open(path)?;
    if file.len()? == 0 {
        return Err(MediaError::NoPreview);
    }
    let mut peek = [0u8; 32];
    let mut have = 0;
    while have < peek.len() {
        match file.read(&mut peek[have..]) {
            Ok(0) => break,
            Ok(n) => have += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    if !matches!(preview::detect_container(&peek[..have], MediaKind::Image), Container::Raster | Container::Jpeg) {
        return Err(MediaError::Unsupported);
    }
    let raster = decode_raster_stream(&mut file, cancel)?;
    let orientation = if raster.orientation != 1 {
        raster.orientation
    } else {
        orientation_hint.filter(|o| (1..=8).contains(o)).unwrap_or(1)
    };
    let cost = raster.cost;
    Ok((linearise(raster.image, raster.icc.as_deref(), orientation), cost))
}

/// Converts a `DynamicImage` directly into packed `Vec<[f32; 4]>` in one allocation
/// (or zero copies for `ImageRgba32F`), eliminating the intermediate `into_rgba32f()`
/// + `.to_vec()` full-frame duplication on large stills.
fn dynamic_image_to_rgba_f32(image: DynamicImage) -> Vec<[f32; 4]> {
    use image::DynamicImage as D;
    const INV_U8: f32 = 1.0 / 255.0;
    const INV_U16: f32 = 1.0 / 65_535.0;

    let pixel_count = (image.width() as usize).saturating_mul(image.height() as usize);
    match image {
        D::ImageRgb8(buf) => {
            let raw = buf.into_raw();
            let mut out = Vec::with_capacity(pixel_count);
            for &[r, g, b] in raw.as_chunks::<3>().0 {
                out.push([f32::from(r) * INV_U8, f32::from(g) * INV_U8, f32::from(b) * INV_U8, 1.0]);
            }
            out
        }
        D::ImageRgba8(buf) => {
            let raw = buf.into_raw();
            let mut out = Vec::with_capacity(pixel_count);
            for &[r, g, b, a] in raw.as_chunks::<4>().0 {
                out.push([
                    f32::from(r) * INV_U8,
                    f32::from(g) * INV_U8,
                    f32::from(b) * INV_U8,
                    f32::from(a) * INV_U8,
                ]);
            }
            out
        }
        D::ImageRgb16(buf) => {
            let raw = buf.into_raw();
            let mut out = Vec::with_capacity(pixel_count);
            for &[r, g, b] in raw.as_chunks::<3>().0 {
                out.push([f32::from(r) * INV_U16, f32::from(g) * INV_U16, f32::from(b) * INV_U16, 1.0]);
            }
            out
        }
        D::ImageRgba16(buf) => {
            let raw = buf.into_raw();
            let mut out = Vec::with_capacity(pixel_count);
            for &[r, g, b, a] in raw.as_chunks::<4>().0 {
                out.push([
                    f32::from(r) * INV_U16,
                    f32::from(g) * INV_U16,
                    f32::from(b) * INV_U16,
                    f32::from(a) * INV_U16,
                ]);
            }
            out
        }
        D::ImageLuma8(buf) => {
            let raw = buf.into_raw();
            let mut out = Vec::with_capacity(pixel_count);
            for y in raw {
                let v = f32::from(y) * INV_U8;
                out.push([v, v, v, 1.0]);
            }
            out
        }
        D::ImageLumaA8(buf) => {
            let raw = buf.into_raw();
            let mut out = Vec::with_capacity(pixel_count);
            for &[y, a] in raw.as_chunks::<2>().0 {
                let v = f32::from(y) * INV_U8;
                out.push([v, v, v, f32::from(a) * INV_U8]);
            }
            out
        }
        D::ImageLuma16(buf) => {
            let raw = buf.into_raw();
            let mut out = Vec::with_capacity(pixel_count);
            for y in raw {
                let v = f32::from(y) * INV_U16;
                out.push([v, v, v, 1.0]);
            }
            out
        }
        D::ImageLumaA16(buf) => {
            let raw = buf.into_raw();
            let mut out = Vec::with_capacity(pixel_count);
            for &[y, a] in raw.as_chunks::<2>().0 {
                let v = f32::from(y) * INV_U16;
                out.push([v, v, v, f32::from(a) * INV_U16]);
            }
            out
        }
        D::ImageRgb32F(buf) => {
            let raw = buf.into_raw();
            let mut out = Vec::with_capacity(pixel_count);
            for &[r, g, b] in raw.as_chunks::<3>().0 {
                out.push([r, g, b, 1.0]);
            }
            out
        }
        D::ImageRgba32F(buf) => {
            let raw = buf.into_raw();
            if raw.len().is_multiple_of(4) && raw.capacity().is_multiple_of(4) {
                let (ptr, len, cap) = raw.into_raw_parts();
                // SAFETY: `[f32; 4]` has the same alignment as `f32` and exactly 4× its size;
                // both `len` and `cap` are multiples of 4 so the allocation layout is identical.
                unsafe { Vec::from_raw_parts(ptr.cast::<[f32; 4]>(), len / 4, cap / 4) }
            } else {
                raw.as_chunks::<4>().0.to_vec()
            }
        }
        other => {
            let raw = other.into_rgba32f().into_raw();
            raw.as_chunks::<4>().0.to_vec()
        }
    }
}

/// Turns decoded samples into scene-linear sRGB floats.
pub(crate) fn linearise(image: DynamicImage, icc: Option<&[u8]>, orientation: u16) -> LinearStill {
    use image::DynamicImage as D;
    let source_bits = match &image {
        D::ImageRgb32F(_) | D::ImageRgba32F(_) => 32,
        D::ImageLuma16(_) | D::ImageLumaA16(_) | D::ImageRgb16(_) | D::ImageRgba16(_) => 16,
        _ => 8,
    };
    let (width, height) = (image.width(), image.height());
    let mut rgba = dynamic_image_to_rgba_f32(image);

    let profile = rgb_profile(icc);
    let colour = match &profile {
        Some(p) if p.is_matrix_shaper() && curves_of(p).is_some() => {
            if let Some(curves) = curves_of(p) {
                let m = p.transform_matrix(&ColorProfile::new_srgb()).v.map(|row| row.map(|v| v as f32));
                for px in &mut rgba {
                    let lin = [curves[0].eval(px[0]), curves[1].eval(px[1]), curves[2].eval(px[2])];
                    px[0] = m[0][0] * lin[0] + m[0][1] * lin[1] + m[0][2] * lin[2];
                    px[1] = m[1][0] * lin[0] + m[1][1] * lin[1] + m[1][2] * lin[2];
                    px[2] = m[2][0] * lin[0] + m[2][1] * lin[1] + m[2][2] * lin[2];
                }
            }
            StillColour::Profile
        }
        Some(p) if through_engine(p, &mut rgba) => StillColour::ProfileClamped,
        _ => {
            if source_bits != 32 {
                let lut = Curve::srgb();
                for px in &mut rgba {
                    px[0] = lut.eval(px[0]);
                    px[1] = lut.eval(px[1]);
                    px[2] = lut.eval(px[2]);
                }
            }
            StillColour::AssumedSrgb
        }
    };
    LinearStill { width, height, rgba, orientation, source_bits, colour }
}

/// Table profiles: to sRGB through the colour engine, then our own sRGB decoding.
fn through_engine(profile: &ColorProfile, rgba: &mut [[f32; 4]]) -> bool {
    let options = TransformOptions { prefer_fixed_point: false, ..TransformOptions::default() };
    let Ok(transform) = profile.create_transform_f32(Layout::Rgba, &ColorProfile::new_srgb(), Layout::Rgba, options) else {
        return false;
    };
    let lut = Curve::srgb();
    let mut ok = true;
    // Reuse row-sized scratch buffers across chunks so large images never allocate per chunk.
    let cap = rgba.len().min(ICC_CHUNK_PIXELS) * 4;
    let mut src = Vec::with_capacity(cap);
    let mut dst = vec![0.0f32; cap];
    for piece in rgba.chunks_mut(ICC_CHUNK_PIXELS) {
        src.clear();
        for p in piece.iter() {
            src.extend_from_slice(&[p[0].clamp(0.0, 1.0), p[1].clamp(0.0, 1.0), p[2].clamp(0.0, 1.0), p[3]]);
        }
        let dst_slice = &mut dst[..src.len()];
        if transform.transform(&src, dst_slice).is_err() {
            ok = false;
            break;
        }
        for (px, out) in piece.iter_mut().zip(dst_slice.as_chunks::<4>().0) {
            *px = [lut.eval(out[0]), lut.eval(out[1]), lut.eval(out[2]), px[3]];
        }
    }
    ok
}

/// A profile's three tone curves as lookup tables, if it has all of them.
fn curves_of(profile: &ColorProfile) -> Option<[Curve; 3]> {
    Some([
        Curve::from_trc(profile.red_trc.as_ref()?)?,
        Curve::from_trc(profile.green_trc.as_ref()?)?,
        Curve::from_trc(profile.blue_trc.as_ref()?)?,
    ])
}

/// An encoded-to-linear tone curve sampled at 16-bit steps.
struct Curve {
    table: Vec<f32>,
}

impl Curve {
    const STEPS: usize = 65_536;

    fn from_fn(f: impl Fn(f32) -> f32) -> Self {
        Self { table: (0..Self::STEPS).map(|i| f(i as f32 / (Self::STEPS - 1) as f32)).collect() }
    }

    fn srgb() -> Self {
        Self::from_fn(|x| if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) })
    }

    /// ICC `curv` and `para` curves (ICC.1:2022, 10.6 and 10.18).
    fn from_trc(trc: &ToneReprCurve) -> Option<Self> {
        match trc {
            ToneReprCurve::Lut(lut) => match lut.len() {
                0 => Some(Self::from_fn(|x| x)),
                1 => {
                    let gamma = f32::from(lut[0]) / 256.0;
                    Some(Self::from_fn(move |x| x.powf(gamma)))
                }
                n => Some(Self::from_fn(|x| {
                    let pos = x * (n - 1) as f32;
                    let lo = (pos.floor() as usize).min(n - 1);
                    let hi = (lo + 1).min(n - 1);
                    let t = pos - lo as f32;
                    (f32::from(lut[lo]) + (f32::from(lut[hi]) - f32::from(lut[lo])) * t) / 65_535.0
                })),
            },
            ToneReprCurve::Parametric(p) => {
                let at = |i: usize| p.get(i).copied().unwrap_or(0.0);
                let (g, a, b, c, d, e, f) = (at(0), at(1), at(2), at(3), at(4), at(5), at(6));
                match p.len() {
                    1 => Some(Self::from_fn(move |x| x.powf(g))),
                    3 => Some(Self::from_fn(move |x| if x >= -b / a { (a * x + b).max(0.0).powf(g) } else { 0.0 })),
                    4 => Some(Self::from_fn(move |x| if x >= -b / a { (a * x + b).max(0.0).powf(g) + c } else { c })),
                    5 => Some(Self::from_fn(move |x| if x >= d { (a * x + b).max(0.0).powf(g) } else { c * x })),
                    7 => Some(Self::from_fn(move |x| if x >= d { (a * x + b).max(0.0).powf(g) + e } else { c * x + f })),
                    _ => None,
                }
            }
        }
    }

    /// Linear value of an encoded sample; samples outside 0…1 (float files) continue linearly.
    #[inline]
    fn eval(&self, x: f32) -> f32 {
        if !(0.0..=1.0).contains(&x) {
            return if x.is_nan() { 0.0 } else { x };
        }
        let pos = x * (Self::STEPS - 1) as f32;
        let lo = pos as usize;
        let hi = (lo + 1).min(Self::STEPS - 1);
        self.table[lo] + (self.table[hi] - self.table[lo]) * (pos - lo as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgb};
    use std::io::Cursor;

    fn tiff16(pixels: &[[u16; 3]], width: u32, height: u32) -> Vec<u8> {
        let img: ImageBuffer<Rgb<u16>, Vec<u16>> =
            ImageBuffer::from_raw(width, height, pixels.iter().flatten().copied().collect()).expect("buffer");
        let mut out = Cursor::new(Vec::new());
        DynamicImage::ImageRgb16(img).write_to(&mut out, image::ImageFormat::Tiff).expect("encode tiff");
        out.into_inner()
    }

    #[test]
    fn a_16_bit_tiff_decodes_from_a_stream_at_full_precision() {
        let bytes = tiff16(&[[0, 0, 0], [65_535, 65_535, 65_535], [32_768, 16_384, 8_192], [300, 200, 100]], 2, 2);
        let raster = decode_raster_stream(Cursor::new(bytes), None).expect("decode");
        assert_eq!(raster.orientation, 1);
        assert!(raster.cost.bytes > 0);
        let still = linearise(raster.image, None, 1);
        assert_eq!((still.width, still.height, still.source_bits), (2, 2, 16));
        assert_eq!(still.colour, StillColour::AssumedSrgb);
        assert_eq!(still.rgba[0], [0.0, 0.0, 0.0, 1.0]);
        assert!((still.rgba[1][0] - 1.0).abs() < 1e-6);
        // 16-bit steps survive: 300/65535 decodes to its own value, not to an 8-bit neighbour's.
        let expect = (300.0f32 / 65_535.0) / 12.92;
        assert!((still.rgba[3][0] - expect).abs() < 1e-7, "{} vs {expect}", still.rgba[3][0]);
    }

    #[test]
    fn a_cancelled_decode_stops() {
        let bytes = tiff16(&[[1, 2, 3]; 4], 2, 2);
        let cancel = CancelToken::new();
        cancel.cancel();
        assert!(matches!(decode_raster_stream(Cursor::new(bytes), Some(&cancel)), Err(MediaError::Cancelled)));
    }

    #[test]
    fn an_srgb_profile_changes_nothing_and_a_wide_gamut_one_keeps_its_colours() {
        let srgb_icc = ColorProfile::new_srgb().encode().expect("encode sRGB");
        let grey = DynamicImage::ImageRgb16(ImageBuffer::from_pixel(1, 1, Rgb([30_000u16, 30_000, 30_000])));
        let plain = linearise(grey.clone(), None, 1);
        let managed = linearise(grey.clone(), Some(&srgb_icc), 1);
        assert_eq!(managed.colour, StillColour::Profile);
        for c in 0..3 {
            assert!((plain.rgba[0][c] - managed.rgba[0][c]).abs() < 2e-4, "{:?} vs {:?}", plain.rgba[0], managed.rgba[0]);
        }

        // Display P3's pure red lies outside sRGB: red above 1, green and blue below 0.
        let p3_icc = ColorProfile::new_display_p3().encode().expect("encode P3");
        let red = DynamicImage::ImageRgb16(ImageBuffer::from_pixel(1, 1, Rgb([65_535u16, 0, 0])));
        let wide = linearise(red, Some(&p3_icc), 1);
        assert_eq!(wide.colour, StillColour::Profile);
        assert!(wide.rgba[0][0] > 1.05 && wide.rgba[0][1] < -0.01 && wide.rgba[0][2] < -0.005, "{:?}", wide.rgba[0]);
        // White stays white in any profile.
        let white = DynamicImage::ImageRgb16(ImageBuffer::from_pixel(1, 1, Rgb([65_535u16; 3])));
        let w = linearise(white, Some(&p3_icc), 1);
        for c in 0..3 {
            assert!((w.rgba[0][c] - 1.0).abs() < 2e-3, "{:?}", w.rgba[0]);
        }

        // The 8-bit preview path converts too: P3 red becomes the most saturated sRGB red.
        let mut px = [200u8, 40, 40, 255];
        let before = px;
        convert_rgba8_to_srgb(&mut px, Some(&p3_icc));
        assert!(px[0] > before[0] && px[1] < before[1], "{px:?}");
        let mut untouched = before;
        convert_rgba8_to_srgb(&mut untouched, None);
        assert_eq!(untouched, before);

        // Multi-chunk in-place ICC conversion (> ICC_CHUNK_PIXELS) converts every chunk uniformly.
        let n_pixels = ICC_CHUNK_PIXELS + 37;
        let mut big8 = vec![0u8; n_pixels * 4];
        for chunk in big8.as_chunks_mut::<4>().0 {
            *chunk = before;
        }
        convert_rgba8_to_srgb(&mut big8, Some(&p3_icc));
        assert_eq!(&big8[..4], &px);
        assert_eq!(&big8[(n_pixels - 1) * 4..], &px);

        let mut big16 = vec![0u16; n_pixels * 3];
        for chunk in big16.as_chunks_mut::<3>().0 {
            *chunk = [50_000, 10_000, 10_000];
        }
        assert!(convert_rgb16_to_srgb(&mut big16, 3, Some(&p3_icc)));
        assert_eq!(&big16[..3], &big16[(n_pixels - 1) * 3..]);
        assert!(big16[0] > 50_000 && big16[1] < 10_000);

        // Zero-copy ImageRgba32F path in linearise preserves linear floats exactly.
        let f32_img = DynamicImage::ImageRgba32F(
            ImageBuffer::from_raw(2, 1, vec![0.25, 0.5, 0.75, 1.0, 1.2, -0.1, 0.0, 0.5]).unwrap(),
        );
        let lin32 = linearise(f32_img, None, 1);
        assert_eq!(lin32.source_bits, 32);
        assert_eq!(lin32.rgba[0], [0.25, 0.5, 0.75, 1.0]);
        assert_eq!(lin32.rgba[1], [1.2, -0.1, 0.0, 0.5]);
    }
}
