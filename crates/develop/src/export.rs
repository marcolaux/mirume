//! Tiled non-destructive export gated strictly through [`WriteGate`].
//!
//! - Never writes into a protected source root (invariant 1).
//! - Never overwrites an existing file (`WriteGate::create_new`).
//! - Uses the GPU [`DevelopEngine`] when available, with automatic fallback to
//!   the CPU tiled oracle (`cpu::render_cpu_tiled`) for headless environments.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use mirume_fsio::write::{WriteError, WriteGate};
use mirume_gpu::GpuContext;
use mirume_raw::{DngFixVignetteRadial, DngWarpRectilinear};

use crate::base_curve::BaseLut;
use crate::cpu::{DevelopContext, MomentsQuality, render_cpu_tiled_with_context};
use crate::gpu::DevelopEngine;
use crate::lut::{FilmLutRegistry, LutResolver, bundled_film_luts};
use crate::masks::ExternalMaskProvider;
use crate::optics::{DngOptics, GeometryMath};
use crate::params::StageFlags;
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
    Cancelled,
}

impl std::fmt::Display for ExportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Write(e) => write!(f, "{e}"),
            Self::Encode(m) => write!(f, "export encode failed: {m}"),
            Self::UnsupportedFormat(m) => write!(f, "unsupported export format: {m}"),
            Self::Cancelled => write!(f, "export cancelled"),
        }
    }
}

/// Optional per-asset develop context for still export (custom/bundled 3D `.cube` LUTs,
/// external AI/Face masks, embedded DNG lens opcodes, RAW base characteristics, and
/// as-shot white-balance baseline).
#[derive(Clone, Default)]
pub struct ExportDevelopContext {
    pub lut_resolver: Option<Arc<dyn LutResolver>>,
    pub external_masks: Option<Arc<ExternalMaskProvider>>,
    pub dng_warp: Option<DngWarpRectilinear>,
    pub dng_vignette: Option<DngFixVignetteRadial>,
    pub is_raw: bool,
    /// The source is a monochrome sensor's RAW: no default noise reduction.
    pub monochrome_sensor: bool,
    pub as_shot_wb: Option<(f64, f64)>,
    /// The source's own base curve (a DNG profile's `ProfileToneCurve`); `None` for the default one.
    pub base_curve: Option<BaseLut>,
}

impl std::fmt::Debug for ExportDevelopContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExportDevelopContext")
            .field("has_lut_resolver", &self.lut_resolver.is_some())
            .field("has_external_masks", &self.external_masks.is_some())
            .field("has_dng_warp", &self.dng_warp.is_some())
            .field("has_dng_vignette", &self.dng_vignette.is_some())
            .field("is_raw", &self.is_raw)
            .field("monochrome_sensor", &self.monochrome_sensor)
            .field("as_shot_wb", &self.as_shot_wb)
            .field("has_base_curve", &self.base_curve.is_some())
            .finish()
    }
}

impl ExportDevelopContext {
    pub fn with_lut_resolver(mut self, resolver: Option<Arc<dyn LutResolver>>) -> Self {
        self.lut_resolver = resolver;
        self
    }

    pub fn with_external_masks(mut self, masks: Option<Arc<ExternalMaskProvider>>) -> Self {
        self.external_masks = masks;
        self
    }

    pub fn with_dng_opcodes(
        mut self,
        warp: Option<DngWarpRectilinear>,
        vignette: Option<DngFixVignetteRadial>,
    ) -> Self {
        self.dng_warp = warp;
        self.dng_vignette = vignette;
        self
    }

    pub fn with_is_raw(mut self, is_raw: bool) -> Self {
        self.is_raw = is_raw;
        self
    }

    pub fn with_monochrome_sensor(mut self, monochrome_sensor: bool) -> Self {
        self.monochrome_sensor = monochrome_sensor;
        self
    }

    pub fn with_as_shot_wb(mut self, wb: Option<(f64, f64)>) -> Self {
        self.as_shot_wb = wb;
        self
    }

    pub fn with_base_curve(mut self, curve: Option<BaseLut>) -> Self {
        self.base_curve = curve;
        self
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
    develop_upright_tiles_with_context(source, orientation, recipe, gpu, &ExportDevelopContext::default())
}

/// Like [`develop_upright_tiles`], binding [`ExportDevelopContext`] (`lut_resolver` with
/// automatic bundled `spektrafilm` fallback, `external_masks`, `dng_warp`/`dng_vignette`,
/// `is_raw`, and `as_shot_wb`) on both GPU and CPU fallback paths.
pub fn develop_upright_tiles_with_context(
    source: &TileImage,
    orientation: u16,
    recipe: &EditRecipe,
    gpu: Option<&GpuContext>,
    dev_ctx: &ExportDevelopContext,
) -> (TileImage, bool) {
    let fallback_bundled: Option<Arc<dyn LutResolver>> = if dev_ctx.lut_resolver.is_none() && bundled_film_luts().is_none()
    {
        FilmLutRegistry::load_bundled().ok().map(|r| Arc::new(r) as Arc<dyn LutResolver>)
    } else {
        None
    };
    let effective_lut_resolver = dev_ctx.lut_resolver.clone().or(fallback_bundled);

    let dng = if dev_ctx.dng_warp.is_none() && dev_ctx.dng_vignette.is_none() {
        None
    } else {
        Some(DngOptics {
            warp: dev_ctx.dng_warp.clone(),
            vignette: dev_ctx.dng_vignette.clone(),
        })
    };
    let has_dng = dng.as_ref().is_some_and(|d| !d.is_empty());
    let flags = StageFlags::from_recipe_with_source(recipe, has_dng, dev_ctx.is_raw, dev_ctx.monochrome_sensor);

    // When extended stages (DNG lens opcodes in sensor space, Stage 3 LUTs/base curve, or
    // upright LayerCompositor) are active, keep sensor pixels un-rotated on input and pass
    // `orientation` to the engine so Stage 1 DNG opcodes run in sensor space and Stage 4b
    // layers/masks run in upright EXIF-oriented space! On the M4 fast path, pre-orient upright.
    let (work_tiles, engine_orient) = if flags.uses_extended_pipeline() {
        (std::borrow::Cow::Borrowed(source), orientation.clamp(1, 8))
    } else {
        (std::borrow::Cow::Owned(orient_tile_image(source, orientation)), 1u16)
    };

    let (upright_w, upright_h) = GeometryMath::exif_oriented_size(work_tiles.width(), work_tiles.height(), engine_orient);

    let cpu_fallback = || {
        let cpu_ctx = DevelopContext {
            orientation: engine_orient,
            dng: dng.as_ref(),
            lut_resolver: effective_lut_resolver.as_deref(),
            external_masks: dev_ctx.external_masks.as_deref(),
            mask_overlay: Default::default(),
            is_raw: dev_ctx.is_raw,
            monochrome_sensor: dev_ctx.monochrome_sensor,
            as_shot_wb: dev_ctx.as_shot_wb,
            base_curve: dev_ctx.base_curve.as_ref(),
            render_scale: 1.0,
        };
        render_cpu_tiled_with_context(&work_tiles, recipe, MomentsQuality::Full, cpu_ctx)
    };

    if let Some(ctx) = gpu {
        let max_dim = ctx.device.limits().max_texture_dimension_2d;
        if work_tiles.width() <= max_dim
            && work_tiles.height() <= max_dim
            && upright_w <= max_dim
            && upright_h <= max_dim
        {
            let mut engine = DevelopEngine::new(ctx.device.clone(), ctx.queue.clone());
            engine.set_is_raw(dev_ctx.is_raw);
            engine.set_monochrome_sensor(dev_ctx.monochrome_sensor);
            engine.set_as_shot_wb(dev_ctx.as_shot_wb);
            engine.set_base_curve(dev_ctx.base_curve.clone());
            engine.set_dng_opcodes(dev_ctx.dng_warp.clone(), dev_ctx.dng_vignette.clone());
            engine.set_lut_resolver(effective_lut_resolver.clone());
            engine.set_external_masks(dev_ctx.external_masks.clone());
            let flat = work_tiles.to_rgba_f32();
            engine.load_rgba_f32(work_tiles.width(), work_tiles.height(), &flat, engine_orient);
            if let Some((tiles, _)) = engine.export_tiled(recipe) {
                return (tiles, true);
            }
        }
    }
    (cpu_fallback(), false)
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
    export_tiled_image_with_context(
        source,
        orientation,
        recipe,
        dest,
        options,
        gate,
        gpu,
        &ExportDevelopContext::default(),
    )
}

/// Full-context tiled still export binding [`ExportDevelopContext`] (`lut_resolver`,
/// `external_masks`, `dng_warp`, `dng_vignette`, `is_raw`, `as_shot_wb`).
#[allow(clippy::too_many_arguments)]
pub fn export_tiled_image_with_context(
    source: &TileImage,
    orientation: u16,
    recipe: &EditRecipe,
    dest: &Path,
    options: &ExportOptions,
    gate: &WriteGate,
    gpu: Option<&GpuContext>,
    dev_ctx: &ExportDevelopContext,
) -> Result<ExportOutcome, ExportError> {
    // Check write gate BEFORE spending time rendering!
    let checked = gate.check(dest)?;

    let (developed, used_gpu) = develop_upright_tiles_with_context(source, orientation, recipe, gpu, dev_ctx);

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
