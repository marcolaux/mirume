//! Multi-recipe batch orchestration (`ExportPlan::build`, `execute_with_resolvers`),
//! shared GPU develop/RAW pipeline reuse, `PreparedSource`, still loading, and video export bridge.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use mirume_fsio::write::{WriteError, WriteGate};
use mirume_gpu::GpuContext;
use mirume_raw::{RawFrame, RawGpuPipeline, RawRenderParams, render_cpu as render_raw_cpu};
use mirume_video::{Rgba16fReadbackScratch, export_video, readback_rgba16f_texture};
use rayon::prelude::*;

use crate::export::{
    ExportDevelopContext, ExportError, develop_rgba16f_texture_with_engine, develop_upright_tiles_with_context,
    develop_upright_tiles_with_engine, orient_rgba_f32,
};
use crate::gpu::DevelopEngine;
use crate::lut::{FilmLutRegistry, LutResolver, bundled_film_luts};
use crate::recipe::EditRecipe;
use crate::tiles::TileImage;

use super::encode::encode_developed_for_preset;
use super::metadata::extract_source_exif_bytes;
use super::template::{ExportTemplate, resolve_collision_safe_path};
use super::types::{
    ExportEntryOutcome, ExportLocationBase, ExportMetadataPolicy, ExportPlan, ExportPlanEntry, ExportPlanItem,
    ExportPlanReport, ExportPreset, ExportScale, ExportSource,
};

fn decode_raw_frame_unoriented_with_pipe(
    frame: &RawFrame,
    params: &RawRenderParams,
    gpu: Option<&GpuContext>,
    raw_pipe: Option<&RawGpuPipeline>,
) -> Result<(TileImage, bool), ExportError> {
    if let Some(ctx) = gpu {
        let owned_pipe;
        let pipe = match raw_pipe {
            Some(p) => p,
            None => {
                owned_pipe = RawGpuPipeline::new(&ctx.device);
                &owned_pipe
            }
        };
        if let Ok(tex) = pipe.render(ctx, frame, params)
            && let Ok(f16_vals) = readback_rgba16f_texture(&ctx.device, &ctx.queue, &tex)
        {
            let size = tex.size();
            let pixels: Vec<[f32; 4]> = f16_vals
                .as_chunks::<4>()
                .0
                .par_iter()
                .map(|q| {
                    [
                        half::f16::from_bits(q[0]).to_f32(),
                        half::f16::from_bits(q[1]).to_f32(),
                        half::f16::from_bits(q[2]).to_f32(),
                        half::f16::from_bits(q[3]).to_f32(),
                    ]
                })
                .collect();
            return Ok((TileImage::from_rgba_f32(size.width, size.height, &pixels), true));
        }
    }
    let linear = render_raw_cpu(frame, params)
        .map_err(|e| ExportError::Encode(format!("mirume-raw CPU render failed: {e}")))?;
    let pixels: Vec<[f32; 4]> = linear.rgba_f32.as_chunks::<4>().0.to_vec();
    Ok((TileImage::from_rgba_f32(linear.width, linear.height, &pixels), false))
}

fn decode_raw_frame_unoriented(
    frame: &RawFrame,
    params: &RawRenderParams,
    gpu: Option<&GpuContext>,
) -> Result<(TileImage, bool), ExportError> {
    decode_raw_frame_unoriented_with_pipe(frame, params, gpu, None)
}

/// Decodes a [`RawFrame`] into an upright full-resolution scene-linear [`TileImage`]
/// using `RawGpuPipeline` when `gpu` is available, falling back to `mirume_raw::render_cpu`.
pub fn decode_raw_frame_to_linear_tiles(
    frame: &RawFrame,
    params: &RawRenderParams,
    gpu: Option<&GpuContext>,
) -> Result<(TileImage, bool), ExportError> {
    let orientation = frame.meta.orientation;
    if let Some(ctx) = gpu {
        let pipe = RawGpuPipeline::new(&ctx.device);
        if let Ok(tex) = pipe.render(ctx, frame, params)
            && let Ok(f16_vals) = readback_rgba16f_texture(&ctx.device, &ctx.queue, &tex)
        {
            let size = tex.size();
            let pixels: Vec<[f32; 4]> = f16_vals
                .as_chunks::<4>()
                .0
                .par_iter()
                .map(|q| {
                    [
                        half::f16::from_bits(q[0]).to_f32(),
                        half::f16::from_bits(q[1]).to_f32(),
                        half::f16::from_bits(q[2]).to_f32(),
                        half::f16::from_bits(q[3]).to_f32(),
                    ]
                })
                .collect();
            let (ow, oh, oriented) = orient_rgba_f32(size.width, size.height, pixels, orientation);
            return Ok((TileImage::from_rgba_f32(ow, oh, &oriented), true));
        }
    }
    let linear = render_raw_cpu(frame, params)
        .map_err(|e| ExportError::Encode(format!("mirume-raw CPU render failed: {e}")))?;
    let pixels: Vec<[f32; 4]> = linear.rgba_f32.as_chunks::<4>().0.to_vec();
    let (ow, oh, oriented) = orient_rgba_f32(linear.width, linear.height, pixels, orientation);
    Ok((TileImage::from_rgba_f32(ow, oh, &oriented), false))
}

impl ExportPlan {
    /// Builds a collision-safe multi-recipe plan for all `items × presets`.
    pub fn build(
        items: Vec<ExportPlanItem>,
        presets: Vec<ExportPreset>,
        chosen_folder: Option<&Path>,
    ) -> Result<Self, ExportError> {
        let mut entries = Vec::with_capacity(items.len() * presets.len());
        let mut reserved: HashSet<PathBuf> = HashSet::new();

        for (item_idx, item) in items.iter().enumerate() {
            let is_video = matches!(item.source, ExportSource::VideoFile { .. });
            for preset in &presets {
                let base_dir: PathBuf = match &preset.location.base {
                    ExportLocationBase::ChosenWhenExporting => chosen_folder
                        .ok_or_else(|| ExportError::Encode("no destination folder chosen for export".into()))?
                        .to_path_buf(),
                    ExportLocationBase::NextToOriginal => {
                        if preset.location.subfolder.trim().is_empty() {
                            return Err(ExportError::Encode(
                                "NextToOriginal export requires a non-empty subfolder".into(),
                            ));
                        }
                        item.source_path
                            .as_ref()
                            .and_then(|p| p.parent())
                            .map(Path::to_path_buf)
                            .or_else(|| chosen_folder.map(Path::to_path_buf))
                            .ok_or_else(|| ExportError::Encode("NextToOriginal item missing source_path".into()))?
                    }
                    ExportLocationBase::Folder { path } => {
                        if path.trim().is_empty() {
                            return Err(ExportError::Encode("preset folder path is empty".into()));
                        }
                        PathBuf::from(path)
                    }
                };

                let mut vals = item.template_values.clone();
                vals.preset = preset.file_tag.clone();
                if vals.counter == 0 {
                    vals.counter = item_idx + 1;
                }

                let sub_parts = ExportTemplate::expand_folder(&preset.location.subfolder, &vals)
                    .map_err(|p| ExportError::Encode(format!("invalid subfolder template: {p:?}")))?;
                let mut folder = base_dir;
                for part in sub_parts {
                    folder.push(part);
                }

                let stem = ExportTemplate::expand_name(&preset.naming_template, &vals);
                let ext = if is_video { "mov" } else { preset.format.extension() };
                let destination_path = resolve_collision_safe_path(&folder, &stem, ext, &mut reserved)?;

                entries.push(ExportPlanEntry {
                    item_index: item_idx,
                    preset_id: preset.id,
                    preset_name: preset.name.clone(),
                    destination_path,
                    is_video,
                });
            }
        }

        Ok(Self { items, presets, entries })
    }

    /// Executes the entire multi-recipe batch strictly through `gate`:
    /// - Validates EVERY destination against `gate` BEFORE rendering any pixels!
    /// - Develops each still image ONCE and encodes it for all checked presets.
    /// - Decodes RAW sources at full 16-bit linear float resolution via `mirume-raw`.
    /// - Dispatches video clips through `mirume-video::export_video`.
    pub fn execute(
        &self,
        gate: &WriteGate,
        gpu: Option<&GpuContext>,
    ) -> Result<ExportPlanReport, ExportError> {
        self.execute_with_resolvers(gate, gpu, None, None, |_, _| None)
    }

    /// Executes the batch plan with an optional global `lut_resolver` (defaulting to bundled
    /// `spektrafilm` [`FilmLutRegistry`]), a per-item [`ExportDevelopContext`] sidecar map,
    /// and a cooperative `cancel` token checked between items and presets.
    pub fn execute_with_contexts(
        &self,
        gate: &WriteGate,
        gpu: Option<&GpuContext>,
        lut_resolver: Option<Arc<dyn LutResolver>>,
        item_contexts: &HashMap<usize, ExportDevelopContext>,
        cancel: Option<&AtomicBool>,
    ) -> Result<ExportPlanReport, ExportError> {
        self.execute_with_resolvers(gate, gpu, lut_resolver, cancel, |idx, _| {
            item_contexts.get(&idx).cloned()
        })
    }

    /// Full streaming multi-recipe batch executor supporting custom/bundled 3D `.cube` LUTs,
    /// lazy per-item [`ExportDevelopContext`] resolution (`external_masks`, DNG opcodes,
    /// `is_raw`, `as_shot_wb`), lazy RAW/image sources, and cooperative cancellation.
    pub fn execute_with_resolvers<F>(
        &self,
        gate: &WriteGate,
        gpu: Option<&GpuContext>,
        lut_resolver: Option<Arc<dyn LutResolver>>,
        cancel: Option<&AtomicBool>,
        item_context: F,
    ) -> Result<ExportPlanReport, ExportError>
    where
        F: Fn(usize, &ExportPlanItem) -> Option<ExportDevelopContext>,
    {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Err(ExportError::Cancelled);
        }

        // Pre-validate every output path against WriteGate before spending compute!
        for entry in &self.entries {
            check_export_write_allowed(gate, &entry.destination_path)?;
        }

        let default_lut_resolver: Option<Arc<dyn LutResolver>> = lut_resolver.or_else(|| {
            if bundled_film_luts().is_none() {
                FilmLutRegistry::load_bundled().ok().map(|r| Arc::new(r) as Arc<dyn LutResolver>)
            } else {
                None
            }
        });

        let fallback_cancel = AtomicBool::new(false);
        let cancel_ref: &AtomicBool = cancel.unwrap_or(&fallback_cancel);

        // Reuse ONE `RawGpuPipeline`, ONE `DevelopEngine` (~65 WGSL pipelines), and ONE
        // video readback staging scratch across all items in the batch!
        let mut shared_raw_pipe: Option<RawGpuPipeline> = None;
        let mut shared_engine: Option<DevelopEngine> = None;
        let mut video_readback = Rgba16fReadbackScratch::new();

        let mut report = ExportPlanReport::default();

        for (item_idx, item) in self.items.iter().enumerate() {
            if cancel_ref.load(Ordering::Relaxed) {
                return Err(ExportError::Cancelled);
            }

            let item_entries: Vec<&ExportPlanEntry> = self
                .entries
                .iter()
                .filter(|e| e.item_index == item_idx)
                .collect();
            if item_entries.is_empty() {
                continue;
            }

            // Video export path: grade every frame through the full 28-tool DevelopEngine
            // (reusing the batch DevelopEngine + in-place texture reload across all frames)
            // and apply preset sizing & metadata policy.
            if let ExportSource::VideoFile { path, video_config } = &item.source {
                let ctx = gpu.ok_or_else(|| {
                    ExportError::Encode("GPU context required to execute hardware video export".into())
                })?;
                let mut video_recipe = item.recipe.normalized();
                video_recipe.base = None;
                let has_develop_grade = !video_recipe.is_identity();
                let item_dev_ctx = item_context(item_idx, item);
                if has_develop_grade {
                    let eng = shared_engine
                        .get_or_insert_with(|| DevelopEngine::new(ctx.device.clone(), ctx.queue.clone()));
                    eng.set_is_raw(false);
                    eng.set_monochrome_sensor(false);
                    eng.set_as_shot_wb(None);
                    eng.set_base_curve(None);
                    eng.set_dng_opcodes(None, None);
                    eng.set_active_layer_index(None);
                    eng.set_mask_overlay(Default::default());
                    if let Some(dctx) = item_dev_ctx.as_ref() {
                        eng.set_lut_resolver(dctx.lut_resolver.clone().or_else(|| default_lut_resolver.clone()));
                        eng.set_external_masks(dctx.external_masks.clone());
                    } else {
                        eng.set_lut_resolver(default_lut_resolver.clone());
                        eng.set_external_masks(None);
                    }
                }

                for entry in item_entries {
                    if cancel_ref.load(Ordering::Relaxed) {
                        return Err(ExportError::Cancelled);
                    }
                    ensure_parent_dir(gate, &entry.destination_path)?;
                    let preset_cfg = self.presets.iter().find(|p| p.id == entry.preset_id);
                    let mut effective_cfg = *video_config;
                    if let Some(preset) = preset_cfg {
                        effective_cfg.max_long_edge = match preset.scale {
                            ExportScale::Original => effective_cfg.max_long_edge,
                            ExportScale::LongEdge(px) | ExportScale::ShortEdge(px) | ExportScale::Width(px) | ExportScale::Height(px) => px.max(2),
                            ExportScale::Dimensions { width, height } => width.max(height).max(2),
                            ExportScale::Percentage(pct) => {
                                ((f64::from(effective_cfg.max_long_edge) * f64::from(pct.clamp(1.0, 100.0)) / 100.0)
                                    .round() as u32)
                                    .max(2)
                            }
                        };
                        effective_cfg.metadata = match preset.metadata {
                            ExportMetadataPolicy::All => mirume_video::VideoExportMetadata::All,
                            ExportMetadataPolicy::StripGps => mirume_video::VideoExportMetadata::NoGps,
                            ExportMetadataPolicy::CopyrightAndCameraOnly | ExportMetadataPolicy::None => {
                                mirume_video::VideoExportMetadata::None
                            }
                        };
                    }
                    if has_develop_grade {
                        // Full DevelopEngine applies exposure/contrast/saturation + all 28 tools;
                        // keep VideoRenderer's pre-hook neutral so edits are never applied twice.
                        effective_cfg.color_hook.exposure_ev = 0.0;
                        effective_cfg.color_hook.contrast = 1.0;
                        effective_cfg.color_hook.saturation = 1.0;
                    }
                    let v_cancel = Arc::new(AtomicBool::new(cancel_ref.load(Ordering::Relaxed)));
                    let v_cancel_cb = Arc::clone(&v_cancel);
                    let mut develop_cb = |_dev: &mirume_gpu::wgpu::Device,
                                          _q: &mirume_gpu::wgpu::Queue,
                                          linear_tex: &mirume_gpu::wgpu::Texture,
                                          _pts: f64|
                     -> Result<Vec<u16>, String> {
                        if let Some(eng) = shared_engine.as_mut() {
                            let sz = linear_tex.size();
                            eng.reload_rgba16f_texture_in_place(linear_tex, sz.width, sz.height, 1);
                            let graded = eng
                                .render_graded_frame_rgba16f(
                                    sz.width,
                                    sz.height,
                                    &video_recipe,
                                    crate::MomentsQuality::Full,
                                )
                                .ok_or_else(|| "DevelopEngine video frame render failed".to_owned())?;
                            video_readback.readback(_dev, _q, graded)
                        } else {
                            video_readback.readback(_dev, _q, linear_tex)
                        }
                    };
                    let cb_opt: Option<&mut mirume_video::FrameDevelopFn<'_>> =
                        if has_develop_grade { Some(&mut develop_cb) } else { None };
                    let vrep = export_video(
                        path,
                        &entry.destination_path,
                        gate,
                        &effective_cfg,
                        &ctx.device,
                        &ctx.queue,
                        cb_opt,
                        &v_cancel,
                        |_, _| {
                            if cancel_ref.load(Ordering::Relaxed) {
                                v_cancel_cb.store(true, Ordering::Relaxed);
                            }
                        },
                    )
                    .map_err(|e| {
                        if cancel_ref.load(Ordering::Relaxed) {
                            ExportError::Cancelled
                        } else {
                            ExportError::Encode(e)
                        }
                    })?;
                    let bytes_written = std::fs::metadata(&entry.destination_path)
                        .map(|m| m.len() as usize)
                        .unwrap_or(0);
                    report.outcomes.push(ExportEntryOutcome {
                        item_index: item_idx,
                        preset_id: entry.preset_id,
                        output_path: entry.destination_path.clone(),
                        width: vrep.width,
                        height: vrep.height,
                        bytes_written,
                        used_gpu: true,
                        video_report: Some(vrep),
                    });
                }
                continue;
            }

            let mut dev_ctx = item_context(item_idx, item).unwrap_or_default();
            if dev_ctx.lut_resolver.is_none() {
                dev_ctx.lut_resolver = default_lut_resolver.clone();
            }

            // Still image path: decode & develop ONCE for all presets on this item,
            // reusing shared `RawGpuPipeline` + `DevelopEngine` across the entire batch!
            let (developed, used_gpu) = develop_source_once(
                &item.source,
                &item.recipe,
                gpu,
                &mut shared_raw_pipe,
                &mut shared_engine,
                &dev_ctx,
            )?;

            let loaded_exif = item.source_exif_bytes.clone().or_else(|| {
                item.source_path
                    .as_ref()
                    .and_then(|p| std::fs::read(p).ok())
                    .and_then(|b| extract_source_exif_bytes(&b))
            });

            for entry in item_entries {
                if cancel_ref.load(Ordering::Relaxed) {
                    return Err(ExportError::Cancelled);
                }
                let preset = self
                    .presets
                    .iter()
                    .find(|p| p.id == entry.preset_id)
                    .ok_or_else(|| ExportError::Encode("preset missing from ExportPlan".into()))?;
                let encoded = encode_developed_for_preset(&developed, preset, loaded_exif.as_deref())?;
                write_new_export_bytes(gate, &entry.destination_path, &encoded.bytes)?;
                report.outcomes.push(ExportEntryOutcome {
                    item_index: item_idx,
                    preset_id: entry.preset_id,
                    output_path: entry.destination_path.clone(),
                    width: encoded.width,
                    height: encoded.height,
                    bytes_written: encoded.bytes.len(),
                    used_gpu,
                    video_report: None,
                });
            }
        }

        Ok(report)
    }
}

/// A decoded still or RAW held ready to be developed any number of times:
/// the decode (RAW unpack to sensor-space linear tiles) happens once, every
/// [`PreparedSource::develop`] runs the same stages an export does.
///
/// What the export path uses for a RAW, and what the develop-quality review
/// (`mirume-quality`, `tools/quality`) renders its scenarios from, so both look
/// at the very same pixels.
#[derive(Clone, Debug)]
pub struct PreparedSource {
    tiles: TileImage,
    orientation: u16,
    context: ExportDevelopContext,
    decoded_on_gpu: bool,
}

impl PreparedSource {
    /// Decodes `unpacked` once. The sensor buffer stays un-oriented so DNG lens
    /// opcodes run in raw sensor space; `develop` orients upright right before
    /// `LayerCompositor` / output.
    pub fn from_raw_frame(
        unpacked: &RawFrame,
        params: Option<RawRenderParams>,
        gpu: Option<&GpuContext>,
        base_ctx: &ExportDevelopContext,
    ) -> Result<Self, ExportError> {
        let render_params = params.unwrap_or_else(|| RawRenderParams::from_meta(&unpacked.meta));
        let mut raw_ctx = base_ctx.clone();
        raw_ctx.is_raw = true;
        raw_ctx.monochrome_sensor = matches!(unpacked.meta.cfa, mirume_raw::CfaPattern::Monochrome);
        if raw_ctx.dng_warp.is_none() {
            raw_ctx.dng_warp = unpacked.meta.dng_warp.clone();
        }
        if raw_ctx.dng_vignette.is_none() {
            raw_ctx.dng_vignette = unpacked.meta.dng_vignette.clone();
        }
        if raw_ctx.as_shot_wb.is_none()
            && let Some(k) = unpacked.meta.as_shot_kelvin
        {
            raw_ctx.as_shot_wb = Some((f64::from(k), f64::from(unpacked.meta.as_shot_tint.unwrap_or(0.0))));
        }
        if raw_ctx.base_curve.is_none() {
            raw_ctx.base_curve = unpacked.meta.profile_tone_curve.as_deref().and_then(crate::base_curve::from_profile_points);
        }
        let (tiles, decoded_on_gpu) = decode_raw_frame_unoriented(unpacked, &render_params, gpu)?;
        Ok(Self { tiles, orientation: unpacked.meta.orientation, context: raw_ctx, decoded_on_gpu })
    }

    /// A non-RAW still already decoded to linear tiles (`orientation` not yet applied).
    pub fn from_linear_tiles(tiles: TileImage, orientation: u16, base_ctx: &ExportDevelopContext) -> Self {
        Self { tiles, orientation, context: base_ctx.clone(), decoded_on_gpu: false }
    }

    /// The decoded picture before any develop: scene-linear, in the sensor's
    /// own orientation. For diagnostics (`mirume-quality linear`).
    pub fn linear_tiles(&self) -> &TileImage {
        &self.tiles
    }

    /// Size of the decoded source before orientation, crop and geometry.
    pub fn decoded_size(&self) -> (u32, u32) {
        (self.tiles.width(), self.tiles.height())
    }

    /// Develops the held source with `recipe`: upright, full resolution, linear.
    /// The flag says whether any stage ran on the GPU.
    pub fn develop(&self, recipe: &EditRecipe, gpu: Option<&GpuContext>) -> (TileImage, bool) {
        let (developed, dev_gpu) =
            develop_upright_tiles_with_context(&self.tiles, self.orientation, recipe, gpu, &self.context);
        (developed, self.decoded_on_gpu || dev_gpu)
    }
}

/// Loads a finished still (TIFF, PNG, JPEG, HEIF …) as a develop source:
/// scene-linear tiles and the orientation still to apply to them.
///
/// At full precision and from its embedded colour profile wherever our own
/// decoder reads the format, so a 16-bit ProPhoto TIFF is developed from 16
/// bits and keeps its wide-gamut colours. HEIF goes through the 8-bit preview
/// decoder, which returns it upright.
pub fn load_still_source(
    fs: &dyn mirume_fsio::SourceFs,
    path: &Path,
    orientation_hint: Option<u16>,
) -> Result<(TileImage, u16), String> {
    use mirume_media::decode::MediaError;
    match mirume_media::load_linear_still(fs, path, orientation_hint, None) {
        Ok((still, _)) => Ok((TileImage::from_rgba_f32(still.width, still.height, &still.rgba), still.orientation)),
        Err(MediaError::Unsupported) => {
            let (decoded, _) = mirume_media::DecoderScratch::new()
                .load_preview(
                    fs,
                    path,
                    mirume_core::MediaKind::Image,
                    mirume_media::PreviewPurpose::Viewer,
                    u32::MAX,
                    orientation_hint,
                )
                .map_err(|e| format!("decode {}: {e}", path.display()))?;
            Ok((TileImage::from_rgba8_srgb(decoded.width, decoded.height, &decoded.rgba), 1))
        }
        Err(e) => Err(format!("decode {}: {e}", path.display())),
    }
}

fn build_raw_develop_context(unpacked: &RawFrame, base_ctx: &ExportDevelopContext) -> ExportDevelopContext {
    let mut raw_ctx = base_ctx.clone();
    raw_ctx.is_raw = true;
    raw_ctx.monochrome_sensor = matches!(unpacked.meta.cfa, mirume_raw::CfaPattern::Monochrome);
    if raw_ctx.dng_warp.is_none() {
        raw_ctx.dng_warp = unpacked.meta.dng_warp.clone();
    }
    if raw_ctx.dng_vignette.is_none() {
        raw_ctx.dng_vignette = unpacked.meta.dng_vignette.clone();
    }
    if raw_ctx.as_shot_wb.is_none()
        && let Some(k) = unpacked.meta.as_shot_kelvin
    {
        raw_ctx.as_shot_wb = Some((f64::from(k), f64::from(unpacked.meta.as_shot_tint.unwrap_or(0.0))));
    }
    if raw_ctx.base_curve.is_none() {
        raw_ctx.base_curve = unpacked
            .meta
            .profile_tone_curve
            .as_deref()
            .and_then(crate::base_curve::from_profile_points);
    }
    raw_ctx
}

fn develop_raw_frame_once(
    unpacked: &RawFrame,
    params: Option<RawRenderParams>,
    recipe: &EditRecipe,
    gpu: Option<&GpuContext>,
    shared_raw_pipe: &mut Option<RawGpuPipeline>,
    shared_engine: &mut Option<DevelopEngine>,
    base_ctx: &ExportDevelopContext,
) -> Result<(TileImage, bool), ExportError> {
    let render_params = params.unwrap_or_else(|| RawRenderParams::from_meta(&unpacked.meta));
    let raw_ctx = build_raw_develop_context(unpacked, base_ctx);

    // Direct GPU-to-GPU fast path: demosaic into `Rgba16Float` on GPU and hand off
    // directly into the shared `DevelopEngine` without downloading ~480 MB to CPU tiles
    // and re-uploading!
    if let Some(ctx) = gpu {
        let pipe = shared_raw_pipe.get_or_insert_with(|| RawGpuPipeline::new(&ctx.device));
        if let Ok(raw_tex) = pipe.render(ctx, unpacked, &render_params) {
            let eng = shared_engine.get_or_insert_with(|| DevelopEngine::new(ctx.device.clone(), ctx.queue.clone()));
            if let Some(developed) =
                develop_rgba16f_texture_with_engine(&raw_tex, unpacked.meta.orientation, recipe, ctx, eng, &raw_ctx)
            {
                return Ok((developed, true));
            }
        }
    }

    let (tiles, decoded_on_gpu) =
        decode_raw_frame_unoriented_with_pipe(unpacked, &render_params, gpu, shared_raw_pipe.as_ref())?;
    let engine_opt = gpu.map(|ctx| {
        shared_engine.get_or_insert_with(|| DevelopEngine::new(ctx.device.clone(), ctx.queue.clone()))
    });
    let (developed, dev_gpu) =
        develop_upright_tiles_with_engine(&tiles, unpacked.meta.orientation, recipe, gpu, engine_opt, &raw_ctx);
    Ok((developed, decoded_on_gpu || dev_gpu))
}

fn develop_source_once(
    source: &ExportSource,
    recipe: &EditRecipe,
    gpu: Option<&GpuContext>,
    shared_raw_pipe: &mut Option<RawGpuPipeline>,
    shared_engine: &mut Option<DevelopEngine>,
    dev_ctx: &ExportDevelopContext,
) -> Result<(TileImage, bool), ExportError> {
    match source {
        ExportSource::LinearTiles { tiles, orientation } => {
            let eng = gpu.map(|ctx| {
                shared_engine.get_or_insert_with(|| DevelopEngine::new(ctx.device.clone(), ctx.queue.clone()))
            });
            Ok(develop_upright_tiles_with_engine(tiles, *orientation, recipe, gpu, eng, dev_ctx))
        }
        ExportSource::LazyImage(loader) => {
            let (tiles, orientation) = loader().map_err(ExportError::Encode)?;
            let eng = gpu.map(|ctx| {
                shared_engine.get_or_insert_with(|| DevelopEngine::new(ctx.device.clone(), ctx.queue.clone()))
            });
            Ok(develop_upright_tiles_with_engine(&tiles, orientation, recipe, gpu, eng, dev_ctx))
        }
        ExportSource::RasterRgbaF32 { width, height, pixels, orientation } => {
            let expected = (*width as usize) * (*height as usize) * 4;
            if pixels.len() != expected {
                return Err(ExportError::Encode(format!(
                    "RasterRgbaF32 length {} does not match {}x{}x4",
                    pixels.len(),
                    width,
                    height
                )));
            }
            let packed: Vec<[f32; 4]> = pixels.as_chunks::<4>().0.to_vec();
            let tiles = TileImage::from_rgba_f32(*width, *height, &packed);
            let eng = gpu.map(|ctx| {
                shared_engine.get_or_insert_with(|| DevelopEngine::new(ctx.device.clone(), ctx.queue.clone()))
            });
            Ok(develop_upright_tiles_with_engine(&tiles, *orientation, recipe, gpu, eng, dev_ctx))
        }
        ExportSource::RawFile { path, frame, params } => {
            let owned;
            let unpacked = match frame {
                Some(f) => f,
                None => {
                    let raw_bytes = std::fs::read(path).map_err(WriteError::Io)?;
                    owned = mirume_raw::unpack_bytes(&raw_bytes)
                        .map_err(|e| ExportError::Encode(format!("mirume-raw unpack failed: {e}")))?;
                    &owned
                }
            };
            develop_raw_frame_once(unpacked, *params, recipe, gpu, shared_raw_pipe, shared_engine, dev_ctx)
        }
        ExportSource::LazyRaw(loader) => {
            let unpacked = loader().map_err(ExportError::Encode)?;
            develop_raw_frame_once(&unpacked, None, recipe, gpu, shared_raw_pipe, shared_engine, dev_ctx)
        }
        ExportSource::VideoFile { .. } => {
            Err(ExportError::Encode("VideoFile cannot be developed as a still image".into()))
        }
    }
}

fn check_export_write_allowed(gate: &WriteGate, dest: &Path) -> Result<PathBuf, ExportError> {
    if let Ok(resolved) = gate.check_export_path(dest) {
        return Ok(resolved);
    }
    Ok(gate.check(dest)?)
}

fn ensure_parent_dir(gate: &WriteGate, dest: &Path) -> Result<(), ExportError> {
    if gate.check_export_path(dest).is_ok() {
        // `create_export_file` creates parent dirs; for video export ensure parent exists under export folder.
        if let Some(parent) = dest.parent()
            && gate.check_export_path(parent).is_ok()
        {
            std::fs::create_dir_all(parent).map_err(WriteError::Io)?;
        }
        return Ok(());
    }
    if let Some(parent) = dest.parent() {
        // Ignore NotAllowed if `parent` itself is the exact allowed root (which already exists).
        if !parent.exists() {
            gate.create_dirs(parent)?;
        }
    }
    Ok(())
}

fn write_new_export_bytes(gate: &WriteGate, dest: &Path, bytes: &[u8]) -> Result<(), ExportError> {
    let mut file = if gate.check_export_path(dest).is_ok() {
        gate.create_export_file(dest)?
    } else {
        ensure_parent_dir(gate, dest)?;
        gate.create_new(dest)?
    };
    file.write_all(bytes).map_err(WriteError::Io)?;
    file.sync_all().map_err(WriteError::Io)?;
    Ok(())
}
