//! Tiled non-destructive export gated strictly through [`WriteGate`].
//!
//! - Never writes into a protected source root (invariant 1).
//! - Never overwrites an existing file (`WriteGate::create_new`).
//! - Uses the GPU [`DevelopEngine`] when available, with automatic fallback to
//!   the CPU tiled oracle (`cpu::render_cpu_tiled`) for headless environments.

use std::io::Write;
use std::path::{Path, PathBuf};

use mirume_fsio::write::{WriteError, WriteGate};
use mirume_gpu::GpuContext;

use crate::cpu::{MomentsQuality, render_cpu_tiled};
use crate::gpu::DevelopEngine;
use crate::recipe::EditRecipe;
use crate::tiles::TileImage;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportFormat {
    Jpeg { quality: u8 },
    Png8,
    Png16,
    Tiff16,
}

impl ExportFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Jpeg { .. } => "jpg",
            Self::Png8 | Self::Png16 => "png",
            Self::Tiff16 => "tiff",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ExportOptions {
    pub format: ExportFormat,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self { format: ExportFormat::Jpeg { quality: 92 } }
    }
}

#[derive(Clone, Debug)]
pub struct ExportOutcome {
    pub output_path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub bytes_written: usize,
    pub tiles: usize,
    pub used_gpu: bool,
}

#[derive(Debug)]
pub enum ExportError {
    Write(WriteError),
    Encode(String),
    UnsupportedFormat(String),
}

impl std::fmt::Display for ExportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Write(e) => write!(f, "{e}"),
            Self::Encode(m) => write!(f, "export encode failed: {m}"),
            Self::UnsupportedFormat(m) => write!(f, "unsupported export format: {m}"),
        }
    }
}

impl std::error::Error for ExportError {}

impl From<WriteError> for ExportError {
    fn from(e: WriteError) -> Self {
        Self::Write(e)
    }
}

/// Applies EXIF orientation `1..=8` to a row-major linear `Rgba32Float` pixel buffer,
/// returning upright `(width, height, pixels)`. Values outside `2..=8` return the input unchanged.
pub fn orient_rgba_f32(w: u32, h: u32, pixels: Vec<[f32; 4]>, orientation: u16) -> (u32, u32, Vec<[f32; 4]>) {
    let expected = (w as usize).saturating_mul(h as usize);
    if pixels.len() != expected || w == 0 || h == 0 || !(2..=8).contains(&orientation) {
        return (w, h, pixels);
    }
    let (w_us, h_us) = (w as usize, h as usize);
    let (nw, nh) = if orientation >= 5 { (h_us, w_us) } else { (w_us, h_us) };
    let mut out = vec![[0.0f32; 4]; expected];
    for y in 0..h_us {
        for x in 0..w_us {
            let (dx, dy) = match orientation {
                2 => (w_us - 1 - x, y),
                3 => (w_us - 1 - x, h_us - 1 - y),
                4 => (x, h_us - 1 - y),
                5 => (y, x),
                6 => (h_us - 1 - y, x),
                7 => (h_us - 1 - y, w_us - 1 - x),
                8 => (y, w_us - 1 - x),
                _ => (x, y),
            };
            out[dy * nw + dx] = pixels[y * w_us + x];
        }
    }
    (nw as u32, nh as u32, out)
}

/// Returns an upright [`TileImage`] with EXIF orientation `1..=8` applied.
pub fn orient_tile_image(source: &TileImage, orientation: u16) -> TileImage {
    if !(2..=8).contains(&orientation) {
        return source.clone();
    }
    let flat = source.to_rgba_f32();
    let (nw, nh, oriented) = orient_rgba_f32(source.width(), source.height(), flat, orientation);
    TileImage::from_rgba_f32(nw, nh, &oriented)
}

/// Develops an upright scene-linear [`TileImage`] using GPU when available (and
/// within texture limits), falling back transparently to the CPU tiled oracle.
pub fn develop_upright_tiles(
    source: &TileImage,
    orientation: u16,
    recipe: &EditRecipe,
    gpu: Option<&GpuContext>,
) -> (TileImage, bool) {
    let upright = orient_tile_image(source, orientation);
    if let Some(ctx) = gpu
        && upright.width() <= ctx.device.limits().max_texture_dimension_2d
        && upright.height() <= ctx.device.limits().max_texture_dimension_2d
    {
        let mut engine = DevelopEngine::new(ctx.device.clone(), ctx.queue.clone());
        let flat = upright.to_rgba_f32();
        engine.load_rgba_f32(upright.width(), upright.height(), &flat, 1);
        match engine.export_tiled(recipe) {
            Some((tiles, _)) => return (tiles, true),
            None => return (render_cpu_tiled(&upright, recipe, MomentsQuality::Full), false),
        }
    }
    (render_cpu_tiled(&upright, recipe, MomentsQuality::Full), false)
}

/// Applies `recipe` to a scene-linear [`TileImage`] (GPU tiled when `gpu` is
/// supplied, CPU tiled fallback otherwise) and writes the encoded file strictly
/// through `gate.create_new(dest)`.
pub fn export_tiled_image(
    source: &TileImage,
    recipe: &EditRecipe,
    dest: &Path,
    options: &ExportOptions,
    gate: &WriteGate,
    gpu: Option<&GpuContext>,
) -> Result<ExportOutcome, ExportError> {
    export_tiled_image_oriented(source, 1, recipe, dest, options, gate, gpu)
}

/// Like [`export_tiled_image`], also applying EXIF `orientation` (`1..=8`) upright
/// on both GPU and CPU paths before developing.
pub fn export_tiled_image_oriented(
    source: &TileImage,
    orientation: u16,
    recipe: &EditRecipe,
    dest: &Path,
    options: &ExportOptions,
    gate: &WriteGate,
    gpu: Option<&GpuContext>,
) -> Result<ExportOutcome, ExportError> {
    // Check write gate BEFORE spending time rendering!
    let checked = gate.check(dest)?;

    let (developed, used_gpu) = develop_upright_tiles(source, orientation, recipe, gpu);

    let bytes = encode_tiles(&developed, options.format)?;
    let mut file = gate.create_new(&checked)?;
    file.write_all(&bytes).map_err(WriteError::Io)?;
    file.sync_all().map_err(WriteError::Io)?;

    Ok(ExportOutcome {
        output_path: checked,
        width: developed.width(),
        height: developed.height(),
        bytes_written: bytes.len(),
        tiles: developed.tile_count(),
        used_gpu,
    })
}

/// Encodes a developed [`TileImage`] into JPEG, 8/16-bit PNG, or 16-bit TIFF bytes.
pub fn encode_tiles(image: &TileImage, format: ExportFormat) -> Result<Vec<u8>, ExportError> {
    let w = image.width();
    let h = image.height();
    let mut buf = std::io::Cursor::new(Vec::new());
    match format {
        ExportFormat::Jpeg { quality } => {
            let rgba = image.to_rgba8_srgb();
            let mut rgb = Vec::with_capacity(w as usize * h as usize * 3);
            for px in rgba.as_chunks::<4>().0 {
                rgb.extend_from_slice(&px[..3]);
            }
            let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, quality.clamp(1, 100));
            enc.encode(&rgb, w, h, image::ExtendedColorType::Rgb8)
                .map_err(|e| ExportError::Encode(e.to_string()))?;
        }
        ExportFormat::Png8 => {
            let rgba = image.to_rgba8_srgb();
            let enc = image::codecs::png::PngEncoder::new(&mut buf);
            image::ImageEncoder::write_image(enc, &rgba, w, h, image::ExtendedColorType::Rgba8)
                .map_err(|e| ExportError::Encode(e.to_string()))?;
        }
        ExportFormat::Png16 => {
            let rgb16 = image.to_rgb16_srgb();
            let raw: Vec<u8> = rgb16.iter().flat_map(|v| v.to_be_bytes()).collect();
            let enc = image::codecs::png::PngEncoder::new(&mut buf);
            image::ImageEncoder::write_image(enc, &raw, w, h, image::ExtendedColorType::Rgb16)
                .map_err(|e| ExportError::Encode(e.to_string()))?;
        }
        ExportFormat::Tiff16 => {
            let rgb16 = image.to_rgb16_srgb();
            let raw: &[u8] = bytemuck::cast_slice(&rgb16);
            let enc = image::codecs::tiff::TiffEncoder::new(&mut buf);
            image::ImageEncoder::write_image(enc, raw, w, h, image::ExtendedColorType::Rgb16)
                .map_err(|e| ExportError::Encode(e.to_string()))?;
        }
    }
    Ok(buf.into_inner())
}
