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
}

impl std::fmt::Display for ExportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Write(e) => write!(f, "{e}"),
            Self::Encode(m) => write!(f, "export encode failed: {m}"),
        }
    }
}

impl std::error::Error for ExportError {}

impl From<WriteError> for ExportError {
    fn from(e: WriteError) -> Self {
        Self::Write(e)
    }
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
    // Check write gate BEFORE spending time rendering!
    let checked = gate.check(dest)?;

    let (developed, used_gpu) = if let Some(ctx) = gpu
        && source.width() <= ctx.device.limits().max_texture_dimension_2d
        && source.height() <= ctx.device.limits().max_texture_dimension_2d
    {
        let mut engine = DevelopEngine::new(ctx.device.clone(), ctx.queue.clone());
        let flat = source.to_rgba_f32();
        engine.load_rgba_f32(source.width(), source.height(), &flat, 1);
        match engine.export_tiled(recipe) {
            Some((tiles, _)) => (tiles, true),
            None => (render_cpu_tiled(source, recipe, MomentsQuality::Full), false),
        }
    } else {
        (render_cpu_tiled(source, recipe, MomentsQuality::Full), false)
    };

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
