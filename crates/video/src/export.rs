//! Hardware-accelerated non-destructive video export (`AVAssetReader` ->
//! zero-copy Metal -> `VideoRenderer::render_to_linear_texture` -> optional
//! GPU develop callback -> `AVAssetWriter` with audio passthrough & metadata
//! filtering).

use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use mirume_fsio::write::{WriteError, WriteGate};
use mirume_gpu::wgpu;
use mirume_media::log_color::LogProfile;

use crate::color::{f16_to_f32, ColorHookParams};

/// Output video codec for hardware export.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum VideoExportCodec {
    /// HEVC (H.265) hardware encode.
    #[default]
    Hevc,
    /// Apple ProRes 422 for downstream grading.
    ProRes422,
}

/// Container metadata retention policy for exported clips.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum VideoExportMetadata {
    /// Copy all source container metadata items.
    #[default]
    All,
    /// Strip GPS / ISO 6709 / `©xyz` / common location items while preserving other metadata.
    NoGps,
    /// Strip all source metadata, writing only a `"Mirume"` software tag.
    None,
}

/// Cross-platform configuration for hardware video export.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VideoExportConfig {
    pub codec: VideoExportCodec,
    /// Maximum long-edge output dimension (never enlarges; rounded to even `>= 2`).
    pub max_long_edge: u32,
    /// Convenience toggle: when `true` and `metadata == All`, strips GPS/location items.
    pub strip_gps: bool,
    /// Full metadata retention policy (`All`, `NoGps`, `None`).
    pub metadata: VideoExportMetadata,
    /// Optional vendor LOG -> Rec.709 correction baked into exported frames.
    pub log_profile: Option<LogProfile>,
    /// Optional per-frame colour hook (`exposure_ev`, `contrast`, `saturation`).
    pub color_hook: ColorHookParams,
}

impl Default for VideoExportConfig {
    fn default() -> Self {
        Self {
            codec: VideoExportCodec::Hevc,
            max_long_edge: 8192,
            strip_gps: false,
            metadata: VideoExportMetadata::All,
            log_profile: None,
            color_hook: ColorHookParams::default(),
        }
    }
}

impl VideoExportConfig {
    /// Resolves the effective metadata policy taking `strip_gps` into account.
    pub fn effective_metadata(&self) -> VideoExportMetadata {
        match (self.metadata, self.strip_gps) {
            (VideoExportMetadata::All, true) => VideoExportMetadata::NoGps,
            (mode, _) => mode,
        }
    }
}

/// Summary returned after a successful video export.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VideoExportReport {
    pub frames_written: u64,
    pub width: u32,
    pub height: u32,
    pub audio_passed_through: bool,
}

/// Per-frame GPU develop callback receiving the upright scene-linear
/// `Rgba16Float` video frame texture and its presentation timestamp in seconds,
/// returning tightly packed IEEE-754 `f16` RGBA (`width * height * 4` `u16`s).
pub type FrameDevelopFn<'a> =
    dyn FnMut(&wgpu::Device, &wgpu::Queue, &wgpu::Texture, f64) -> Result<Vec<u16>, String> + 'a;

/// Returns true if a metadata item's `commonKey` or `identifier` describes a
/// GPS / ISO 6709 / `©xyz` capture location that must be removed under `NoGps`.
pub fn is_location_metadata(common_key: Option<&str>, identifier: Option<&str>) -> bool {
    if let Some(ck) = common_key
        && ck.eq_ignore_ascii_case("location")
    {
        return true;
    }
    if let Some(id) = identifier {
        let lower = id.to_ascii_lowercase();
        if lower.contains("location") || lower.contains("%a9xyz") || lower.contains("©xyz") {
            return true;
        }
    }
    false
}

/// Reads an `Rgba16Float` `wgpu::Texture` (which must include `COPY_SRC` usage)
/// back into a tightly packed `Vec<u16>` (`width * height * 4` IEEE-754 `f16`s).
pub fn readback_rgba16f_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
) -> Result<Vec<u16>, String> {
    let size = texture.size();
    let w = size.width;
    let h = size.height;
    if w == 0 || h == 0 {
        return Err("cannot read back empty Rgba16Float texture".into());
    }
    let bpp = 8u32; // 4 * 2 bytes (f16)
    let unpadded = w.checked_mul(bpp).ok_or_else(|| "texture row overflow".to_string())?;
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let padded = unpadded.div_ceil(align) * align;
    let buf_size = u64::from(padded) * u64::from(h);

    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("video export rgba16f readback"),
        size: buf_size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("video export readback"),
    });
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded),
                rows_per_image: Some(h),
            },
        },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    queue.submit([enc.finish()]);

    let slice = staging.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    rx.recv()
        .map_err(|_| "GPU staging readback channel closed".to_string())?
        .map_err(|e| format!("GPU staging readback map failed: {e:?}"))?;

    let mapped = slice
        .get_mapped_range()
        .map_err(|e| format!("GPU staging readback range failed: {e:?}"))?;
    let mut out = Vec::with_capacity((w as usize) * (h as usize) * 4);
    for row in 0..(h as usize) {
        let start = row * (padded as usize);
        let row_bytes = &mapped[start..start + (unpadded as usize)];
        for pair in row_bytes.as_chunks::<2>().0 {
            out.push(u16::from_le_bytes(*pair));
        }
    }
    drop(mapped);
    staging.unmap();
    Ok(out)
}

/// Converts a scene-linear float channel to an 8-bit sRGB code value (IEC 61966-2-1).
#[inline]
pub fn linear_to_srgb_u8(v: f32) -> u8 {
    let x = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
    let srgb = if x <= 0.003_130_8 {
        x * 12.92
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    };
    (srgb * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Converts tightly packed linear `f16` RGBA (`width * height * 4` `u16`s) into
/// strided 8-bit sRGB `BGRA` rows for `kCVPixelFormatType_32BGRA`.
///
/// When `src_f16` contains HDR linear values (`> 1.0`, e.g. from `DevelopEngine`
/// or HDR footage), applies a C1-smooth hue-preserving Reinhard highlight
/// shoulder so highlights roll off cleanly into `[0, 255]` instead of hard-clipping.
pub fn linear_f16_rgba_to_srgb_bgra8(
    src_f16: &[u16],
    dst_bgra: &mut [u8],
    width: usize,
    height: usize,
    dst_bytes_per_row: usize,
) -> Result<(), String> {
    let expected_u16 = width
        .checked_mul(height)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "export pixel count overflow".to_string())?;
    if src_f16.len() < expected_u16 {
        return Err(format!(
            "develop frame buffer too small: got {} u16s, expected {expected_u16}",
            src_f16.len()
        ));
    }
    let min_row_bytes = width.checked_mul(4).ok_or_else(|| "export stride overflow".to_string())?;
    if dst_bytes_per_row < min_row_bytes || dst_bgra.len() < dst_bytes_per_row * height {
        return Err("destination BGRA buffer too small".into());
    }

    let has_hdr = src_f16[..expected_u16].as_chunks::<4>().0.iter().any(|px| {
        px[..3].iter().any(|&ch_bits| {
            let v = f16_to_f32(ch_bits);
            v.is_finite() && v > 1.0 + 1e-4
        })
    });
    // Fixed, deterministic HDR -> SDR highlight rolloff (no per-frame peak pumping).
    // Preserves SDR clips (<= 1.0) verbatim and smoothly compresses HDR (> 0.80) into [0.80, 1.0).
    const KNEE: f32 = 0.80;
    const SPAN: f32 = 1.0 - KNEE;

    for y in 0..height {
        let src_row = &src_f16[y * width * 4..(y + 1) * width * 4];
        let dst_row = &mut dst_bgra[y * dst_bytes_per_row..y * dst_bytes_per_row + min_row_bytes];
        for (px, dst) in src_row.as_chunks::<4>().0.iter().zip(dst_row.as_chunks_mut::<4>().0.iter_mut()) {
            let mut rf = f16_to_f32(px[0]);
            let mut gf = f16_to_f32(px[1]);
            let mut bf = f16_to_f32(px[2]);
            rf = if rf.is_finite() { rf.max(0.0) } else { 0.0 };
            gf = if gf.is_finite() { gf.max(0.0) } else { 0.0 };
            bf = if bf.is_finite() { bf.max(0.0) } else { 0.0 };

            if has_hdr {
                let m = rf.max(gf).max(bf);
                if m > KNEE {
                    let t = m - KNEE;
                    let mapped = KNEE + SPAN * t / (SPAN + t);
                    let scale = mapped / m;
                    rf *= scale;
                    gf *= scale;
                    bf *= scale;
                }
            }

            let r = linear_to_srgb_u8(rf);
            let g = linear_to_srgb_u8(gf);
            let b = linear_to_srgb_u8(bf);
            let af = f16_to_f32(px[3]);
            let a = ((if af.is_finite() { af.clamp(0.0, 1.0) } else { 1.0 }) * 255.0).round() as u8;
            dst[0] = b;
            dst[1] = g;
            dst[2] = r;
            dst[3] = a;
        }
    }
    Ok(())
}

/// Cross-platform hardware video export entry point gated strictly through [`WriteGate`].
#[allow(clippy::too_many_arguments)]
pub fn export_video<P>(
    source: &Path,
    output: &Path,
    gate: &WriteGate,
    config: &VideoExportConfig,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    develop_fn: Option<&mut FrameDevelopFn<'_>>,
    cancel: &Arc<AtomicBool>,
    on_progress: P,
) -> Result<VideoExportReport, String>
where
    P: FnMut(u64, u64),
{
    #[cfg(target_os = "macos")]
    {
        export_video_macos(source, output, gate, config, device, queue, develop_fn, cancel, on_progress)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (source, output, gate, config, device, queue, develop_fn, cancel, on_progress);
        Err("hardware video export is only implemented on macOS".into())
    }
}

pub(crate) fn check_export_destination(gate: &WriteGate, output: &Path) -> Result<(), String> {
    match gate.check(output) {
        Ok(_) => Ok(()),
        Err(WriteError::Protected(_) | WriteError::NotAllowed(_)) => {
            gate.check_export_path(output).map(|_| ()).map_err(|e| e.to_string())
        }
        Err(e) => Err(e.to_string()),
    }
}

pub(crate) fn create_gated_export_output(gate: &WriteGate, output: &Path) -> Result<std::fs::File, String> {
    match gate.create_new(output) {
        Ok(f) => Ok(f),
        Err(WriteError::Protected(_) | WriteError::NotAllowed(_)) => {
            gate.create_export_file(output).map_err(|e| e.to_string())
        }
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(target_os = "macos")]
pub use macos::export_video_macos;

#[cfg(target_os = "macos")]
mod macos {
    use std::io::Write;
    use std::path::Path;
    use std::ptr::NonNull;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Arc};
    use std::time::Duration;

    use block2::RcBlock;
    use mirume_fsio::write::WriteGate;
    use mirume_gpu::wgpu;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2_av_foundation::{
        AVAsset, AVAssetReader, AVAssetReaderOutput, AVAssetReaderStatus,
        AVAssetReaderTrackOutput, AVAssetWriter, AVAssetWriterInput,
        AVAssetWriterInputPixelBufferAdaptor, AVAssetWriterStatus, AVFileTypeQuickTimeMovie,
        AVMediaTypeAudio, AVMediaTypeVideo, AVMetadataItem,
        AVMetadataIdentifierQuickTimeMetadataSoftware, AVMutableMetadataItem, AVURLAsset,
        AVVideoCodecKey, AVVideoCodecTypeAppleProRes422, AVVideoCodecTypeHEVC,
        AVVideoColorPrimariesKey, AVVideoColorPrimaries_ITU_R_709_2, AVVideoColorPropertiesKey,
        AVVideoHeightKey, AVVideoTransferFunctionKey, AVVideoTransferFunction_ITU_R_709_2,
        AVVideoWidthKey, AVVideoYCbCrMatrixKey, AVVideoYCbCrMatrix_ITU_R_709_2,
    };
    use objc2_core_foundation::{CFDictionary, CFRetained};
    use objc2_core_media::{CMFormatDescription, CMSampleBuffer, CMTime};
    use objc2_core_video::{
        kCVPixelFormatType_32BGRA, kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange,
        kCVReturnSuccess, CVPixelBuffer, CVPixelBufferCreate, CVPixelBufferGetBaseAddress,
        CVPixelBufferGetBytesPerRow, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
        CVPixelBufferPool, CVPixelBufferUnlockBaseAddress,
    };
    use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString, NSURL};

    use super::{
        check_export_destination, create_gated_export_output, is_location_metadata,
        linear_f16_rgba_to_srgb_bgra8, readback_rgba16f_texture, FrameDevelopFn, VideoExportCodec,
        VideoExportConfig, VideoExportMetadata, VideoExportReport,
    };
    use crate::color::ColorHookParams;
    use crate::mac_player::{color_desc_from_attachments, inspect_video_track};
    use crate::metal_import::MetalZeroCopyImporter;
    use crate::renderer::{fit_even_dimensions, VideoRenderer};

    /// Exports `source` to `output` strictly through [`WriteGate`] using
    /// `AVAssetReader` + zero-copy Metal import +
    /// `VideoRenderer::render_to_linear_texture_capped` + optional GPU
    /// `develop_fn` + `AVAssetWriter` (staged in a private `TempDir` and streamed
    /// into a `WriteGate`-created output file) with audio passthrough and
    /// metadata filtering.
    #[allow(clippy::too_many_arguments, deprecated)]
    pub fn export_video_macos<P>(
        source: &Path,
        output: &Path,
        gate: &WriteGate,
        config: &VideoExportConfig,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mut develop_fn: Option<&mut FrameDevelopFn<'_>>,
        cancel: &Arc<AtomicBool>,
        mut on_progress: P,
    ) -> Result<VideoExportReport, String>
    where
        P: FnMut(u64, u64),
    {
        if cancel.load(Ordering::Acquire) {
            return Err("video export cancelled".into());
        }
        if !source.exists() {
            return Err(format!("source video does not exist: {}", source.display()));
        }
        if output.exists() {
            return Err(format!(
                "export output path already exists (never overwrites existing files): {}",
                output.display()
            ));
        }
        check_export_destination(gate, output)?;

        let staging_dir = tempfile::tempdir()
            .map_err(|e| format!("failed to allocate export staging directory: {e}"))?;
        let staged_path = staging_dir.path().join("staged_export.mov");

        let src_str = source.to_str().ok_or_else(|| "non-UTF8 source video path".to_string())?;
        let dst_str = staged_path
            .to_str()
            .ok_or_else(|| "non-UTF8 staging video path".to_string())?;
        let src_url = NSURL::fileURLWithPath(&NSString::from_str(src_str));
        let dst_url = NSURL::fileURLWithPath(&NSString::from_str(dst_str));

        // SAFETY: `src_url` is a valid file URL.
        let url_asset = unsafe { AVURLAsset::URLAssetWithURL_options(&src_url, None) };
        let asset: &AVAsset = &url_asset;

        let video_type = unsafe { AVMediaTypeVideo }
            .ok_or_else(|| "AVMediaTypeVideo unavailable".to_string())?;
        let video_tracks = unsafe { asset.tracksWithMediaType(video_type) };
        let video_track = video_tracks
            .firstObject()
            .ok_or_else(|| "source asset contains no video track".to_string())?;

        let track_info = inspect_video_track(asset);
        let (raw_w, raw_h) = track_info
            .coded_dimensions
            .ok_or_else(|| "source video track reported zero dimensions".to_string())?;
        let (orient_w, orient_h) = if (5..=8).contains(&track_info.orientation) {
            (raw_h, raw_w)
        } else {
            (raw_w, raw_h)
        };
        let (out_w, out_h) = fit_even_dimensions(orient_w, orient_h, config.max_long_edge);

        let duration_secs = {
            let d = unsafe { asset.duration() };
            let s = unsafe { d.seconds() };
            if s.is_finite() && s > 0.0 { s } else { 0.0 }
        };
        let fps = f64::from(track_info.nominal_fps).max(24.0);
        let est_total_frames = (duration_secs * fps).round().max(1.0) as u64;

        // ---- Reader setup ----
        let reader = unsafe { AVAssetReader::assetReaderWithAsset_error(asset) }
            .map_err(|e| format!("AVAssetReader init failed: {e:?}"))?;

        let pix_fmt_key = NSString::from_str("PixelFormatType");
        let metal_key = NSString::from_str("MetalCompatibility");
        let iosurf_key = NSString::from_str("IOSurfaceProperties");
        let x420_val = NSNumber::new_u32(kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange);
        let yes_val = NSNumber::new_bool(true);
        let empty_dict = NSDictionary::<NSString, AnyObject>::new();
        let reader_keys: [&NSString; 3] = [&pix_fmt_key, &metal_key, &iosurf_key];
        let reader_vals: [&AnyObject; 3] = [x420_val.as_ref(), yes_val.as_ref(), empty_dict.as_ref()];
        let reader_settings = NSDictionary::from_slices(&reader_keys, &reader_vals);

        let video_reader_output = unsafe {
            AVAssetReaderTrackOutput::assetReaderTrackOutputWithTrack_outputSettings(
                &video_track,
                Some(&reader_settings),
            )
        };
        unsafe { video_reader_output.setAlwaysCopiesSampleData(false) };
        let video_reader_base: &AVAssetReaderOutput = &video_reader_output;
        if !unsafe { reader.canAddOutput(video_reader_base) } {
            return Err("AVAssetReader cannot add video track output".into());
        }
        unsafe { reader.addOutput(video_reader_base) };

        // Optional audio track passthrough.
        let audio_track = unsafe { AVMediaTypeAudio }
            .and_then(|audio_type| unsafe { asset.tracksWithMediaType(audio_type) }.firstObject());
        let mut audio_reader_output: Option<Retained<AVAssetReaderTrackOutput>> = None;
        if let Some(ref atrack) = audio_track {
            let out = unsafe {
                AVAssetReaderTrackOutput::assetReaderTrackOutputWithTrack_outputSettings(atrack, None)
            };
            let base: &AVAssetReaderOutput = &out;
            if unsafe { reader.canAddOutput(base) } {
                unsafe { reader.addOutput(base) };
                audio_reader_output = Some(out);
            }
        }

        // ---- Writer setup ----
        let file_type = unsafe { AVFileTypeQuickTimeMovie }
            .ok_or_else(|| "AVFileTypeQuickTimeMovie unavailable".to_string())?;
        let writer = unsafe { AVAssetWriter::assetWriterWithURL_fileType_error(&dst_url, file_type) }
            .map_err(|e| format!("AVAssetWriter init failed: {e:?}"))?;

        apply_export_metadata(asset, &writer, config.effective_metadata());

        let codec_key = unsafe { AVVideoCodecKey }
            .ok_or_else(|| "AVVideoCodecKey unavailable".to_string())?;
        let width_key = unsafe { AVVideoWidthKey }
            .ok_or_else(|| "AVVideoWidthKey unavailable".to_string())?;
        let height_key = unsafe { AVVideoHeightKey }
            .ok_or_else(|| "AVVideoHeightKey unavailable".to_string())?;
        let codec_val = match config.codec {
            VideoExportCodec::Hevc => unsafe { AVVideoCodecTypeHEVC }
                .ok_or_else(|| "AVVideoCodecTypeHEVC unavailable".to_string())?,
            VideoExportCodec::ProRes422 => unsafe { AVVideoCodecTypeAppleProRes422 }
                .ok_or_else(|| "AVVideoCodecTypeAppleProRes422 unavailable".to_string())?,
        };
        let w_num = NSNumber::new_u32(out_w);
        let h_num = NSNumber::new_u32(out_h);
        let video_settings = if let (
            Some(color_props_key),
            Some(prim_key),
            Some(prim_709),
            Some(tf_key),
            Some(tf_709),
            Some(mat_key),
            Some(mat_709),
        ) = unsafe {
            (
                AVVideoColorPropertiesKey,
                AVVideoColorPrimariesKey,
                AVVideoColorPrimaries_ITU_R_709_2,
                AVVideoTransferFunctionKey,
                AVVideoTransferFunction_ITU_R_709_2,
                AVVideoYCbCrMatrixKey,
                AVVideoYCbCrMatrix_ITU_R_709_2,
            )
        } {
            let c_keys: [&NSString; 3] = [prim_key, tf_key, mat_key];
            let c_vals: [&AnyObject; 3] = [prim_709.as_ref(), tf_709.as_ref(), mat_709.as_ref()];
            let color_props = NSDictionary::from_slices(&c_keys, &c_vals);
            let writer_keys: [&NSString; 4] = [codec_key, width_key, height_key, color_props_key];
            let writer_vals: [&AnyObject; 4] =
                [codec_val.as_ref(), w_num.as_ref(), h_num.as_ref(), color_props.as_ref()];
            NSDictionary::from_slices(&writer_keys, &writer_vals)
        } else {
            let writer_keys: [&NSString; 3] = [codec_key, width_key, height_key];
            let writer_vals: [&AnyObject; 3] = [codec_val.as_ref(), w_num.as_ref(), h_num.as_ref()];
            NSDictionary::from_slices(&writer_keys, &writer_vals)
        };

        let video_input = unsafe {
            AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(
                video_type,
                Some(&video_settings),
            )
        };
        unsafe { video_input.setExpectsMediaDataInRealTime(false) };
        if !unsafe { writer.canAddInput(&video_input) } {
            return Err("AVAssetWriter cannot add video input".into());
        }
        unsafe { writer.addInput(&video_input) };

        let bgra_val = NSNumber::new_u32(kCVPixelFormatType_32BGRA);
        let pb_width_key = NSString::from_str("Width");
        let pb_height_key = NSString::from_str("Height");
        let adaptor_keys: [&NSString; 3] = [&pix_fmt_key, &pb_width_key, &pb_height_key];
        let adaptor_vals: [&AnyObject; 3] = [bgra_val.as_ref(), w_num.as_ref(), h_num.as_ref()];
        let adaptor_attrs = NSDictionary::from_slices(&adaptor_keys, &adaptor_vals);
        let adaptor = unsafe {
            AVAssetWriterInputPixelBufferAdaptor::assetWriterInputPixelBufferAdaptorWithAssetWriterInput_sourcePixelBufferAttributes(
                &video_input,
                Some(&adaptor_attrs),
            )
        };

        // Optional audio writer input (passthrough).
        let mut audio_input: Option<Retained<AVAssetWriterInput>> = None;
        if let (Some(atrack), Some(_), Some(audio_type)) =
            (&audio_track, &audio_reader_output, unsafe { AVMediaTypeAudio })
        {
            let fmt_descs = unsafe { atrack.formatDescriptions() };
            let hint: Option<&CMFormatDescription> = fmt_descs
                .firstObject()
                .map(|obj| unsafe { &*(Retained::as_ptr(&obj).cast::<CMFormatDescription>()) });
            let a_in = unsafe {
                AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings_sourceFormatHint(
                    audio_type, None, hint,
                )
            };
            unsafe { a_in.setExpectsMediaDataInRealTime(false) };
            if unsafe { writer.canAddInput(&a_in) } {
                unsafe { writer.addInput(&a_in) };
                audio_input = Some(a_in);
            }
        }
        let audio_passed_through = audio_input.is_some();

        // ---- Start reading & writing ----
        if !unsafe { reader.startReading() } {
            let err = unsafe { reader.error() };
            return Err(format!("AVAssetReader::startReading failed: {err:?}"));
        }
        if !unsafe { writer.startWriting() } {
            unsafe { reader.cancelReading() };
            let err = unsafe { writer.error() };
            return Err(format!("AVAssetWriter::startWriting failed: {err:?}"));
        }

        let mut importer = MetalZeroCopyImporter::new(device).inspect_err(|_| {
            unsafe {
                reader.cancelReading();
                writer.cancelWriting();
            }
        })?;
        let mut renderer = VideoRenderer::new(device, queue, wgpu::TextureFormat::Rgba16Float);
        let base_hook = ColorHookParams {
            log_profile: config.log_profile.or(config.color_hook.log_profile),
            ..config.color_hook
        };

        let mut session_started = false;
        let mut video_done = false;
        let mut audio_done = audio_input.is_none();
        let mut pending_audio: Option<Retained<CMSampleBuffer>> = None;
        let mut last_video_pts_secs: f64 = f64::NEG_INFINITY;
        let mut frames_written: u64 = 0;

        let abort = |msg: String| -> Result<VideoExportReport, String> {
            unsafe {
                reader.cancelReading();
                writer.cancelWriting();
            }
            Err(msg)
        };

        while !video_done || !audio_done {
            if cancel.load(Ordering::Acquire) {
                return abort("video export cancelled".into());
            }
            let wstatus = unsafe { writer.status() };
            if wstatus == AVAssetWriterStatus::Failed || wstatus == AVAssetWriterStatus::Cancelled {
                let err = unsafe { writer.error() };
                return abort(format!("AVAssetWriter failed mid-export: {err:?}"));
            }

            let mut progressed = false;

            // Interleave audio samples up to the latest written video timestamp (or drain once video finishes).
            if !audio_done
                && let (Some(a_out), Some(a_in)) = (&audio_reader_output, &audio_input)
                && unsafe { a_in.isReadyForMoreMediaData() }
            {
                if pending_audio.is_none() {
                    pending_audio = unsafe { a_out.copyNextSampleBuffer() };
                }
                match pending_audio.take() {
                    Some(sample) => {
                        let a_pts = unsafe { sample.presentation_time_stamp() };
                        let a_secs = unsafe { a_pts.seconds() };
                        let should_emit = video_done
                            || !a_secs.is_finite()
                            || (session_started && a_secs <= last_video_pts_secs + 0.1);
                        if should_emit {
                            if !session_started {
                                unsafe { writer.startSessionAtSourceTime(a_pts) };
                                session_started = true;
                            }
                            if !unsafe { a_in.appendSampleBuffer(&sample) } {
                                let err = unsafe { writer.error() };
                                return abort(format!("failed to append audio sample: {err:?}"));
                            }
                            progressed = true;
                        } else {
                            // Hold until video catches up.
                            pending_audio = Some(sample);
                        }
                    }
                    None => {
                        unsafe { a_in.markAsFinished() };
                        audio_done = true;
                        progressed = true;
                    }
                }
            }

            // Pull, develop, and encode next video frame.
            if !video_done && unsafe { video_input.isReadyForMoreMediaData() } {
                match unsafe { video_reader_output.copyNextSampleBuffer() } {
                    Some(sample) => {
                        let pts = unsafe { sample.presentation_time_stamp() };
                        let pts_secs = unsafe { pts.seconds() };
                        if !session_started {
                            unsafe { writer.startSessionAtSourceTime(pts) };
                            session_started = true;
                        }
                        if let Some(img_buf) = unsafe { sample.image_buffer() } {
                            let color = color_desc_from_attachments(&img_buf, track_info.orientation);
                            // Keep full HDR headroom through the GPU render & develop callback;
                            // single deterministic SDR highlight rolloff runs once in `linear_f16_rgba_to_srgb_bgra8`
                            // (avoiding double-tonemapping HDR exports).
                            let frame_hook = base_hook;
                            let gpu_frame = match importer.import_pixel_buffer(device, img_buf, color) {
                                Ok(f) => f,
                                Err(e) => return abort(format!("zero-copy import failed: {e}")),
                            };
                            let linear_tex = renderer.render_to_linear_texture_inner(
                                device,
                                queue,
                                &gpu_frame,
                                frame_hook,
                                config.max_long_edge,
                            );
                            let f16_pixels = match develop_fn.as_deref_mut() {
                                Some(cb) => match cb(device, queue, linear_tex, pts_secs) {
                                    Ok(px) => px,
                                    Err(e) => return abort(format!("frame develop callback failed: {e}")),
                                },
                                None => match readback_rgba16f_texture(device, queue, linear_tex) {
                                    Ok(px) => px,
                                    Err(e) => return abort(format!("linear readback failed: {e}")),
                                },
                            };
                            let out_pb = match acquire_bgra_pixel_buffer(&adaptor, out_w, out_h) {
                                Ok(pb) => pb,
                                Err(e) => return abort(e),
                            };
                            if let Err(e) = write_f16_into_bgra_pb(&out_pb, &f16_pixels, out_w, out_h) {
                                return abort(e);
                            }
                            if !unsafe { adaptor.appendPixelBuffer_withPresentationTime(&out_pb, pts) } {
                                let err = unsafe { writer.error() };
                                return abort(format!("failed to append video frame: {err:?}"));
                            }
                            frames_written += 1;
                            if pts_secs.is_finite() {
                                last_video_pts_secs = pts_secs;
                            }
                            on_progress(frames_written, est_total_frames.max(frames_written));
                        }
                        progressed = true;
                    }
                    None => {
                        if unsafe { reader.status() } == AVAssetReaderStatus::Failed {
                            let err = unsafe { reader.error() };
                            return abort(format!("AVAssetReader failed mid-export: {err:?}"));
                        }
                        unsafe { video_input.markAsFinished() };
                        video_done = true;
                        progressed = true;
                    }
                }
            }

            if !progressed {
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        if !session_started {
            let zero = unsafe { CMTime::with_seconds(0.0, 600) };
            unsafe { writer.startSessionAtSourceTime(zero) };
        }

        let (done_tx, done_rx) = mpsc::channel::<()>();
        let finish_block = RcBlock::new(move || {
            let _ = done_tx.send(());
        });
        // SAFETY: all inputs are marked finished and no concurrent appends are running.
        unsafe { writer.finishWritingWithCompletionHandler(&finish_block) };
        let _ = done_rx.recv();

        if unsafe { writer.status() } != AVAssetWriterStatus::Completed {
            let err = unsafe { writer.error() };
            return Err(format!("AVAssetWriter finish failed: {err:?}"));
        }

        let mut staged_file = std::fs::File::open(&staged_path)
            .map_err(|e| format!("failed to open staged video export: {e}"))?;
        let mut out_file = create_gated_export_output(gate, output)?;
        std::io::copy(&mut staged_file, &mut out_file)
            .map_err(|e| format!("failed to copy staged video export: {e}"))?;
        out_file
            .flush()
            .and_then(|()| out_file.sync_all())
            .map_err(|e| format!("failed to sync exported video: {e}"))?;

        Ok(VideoExportReport {
            frames_written,
            width: out_w,
            height: out_h,
            audio_passed_through,
        })
    }

    #[allow(deprecated)]
    fn apply_export_metadata(asset: &AVAsset, writer: &AVAssetWriter, policy: VideoExportMetadata) {
        match policy {
            VideoExportMetadata::All => {
                let items = unsafe { asset.metadata() };
                if !items.is_empty() {
                    unsafe { writer.setMetadata(&items) };
                }
            }
            VideoExportMetadata::NoGps => {
                let items = unsafe { asset.metadata() };
                let mut kept: Vec<Retained<AVMetadataItem>> = Vec::with_capacity(items.len());
                for item in items.iter() {
                    let common = unsafe { item.commonKey() }.map(|k| k.to_string());
                    let ident = unsafe { item.identifier() }.map(|i| i.to_string());
                    if !is_location_metadata(common.as_deref(), ident.as_deref()) {
                        kept.push(item);
                    }
                }
                let refs: Vec<&AVMetadataItem> = kept.iter().map(Retained::as_ref).collect();
                let filtered = NSArray::from_slice(&refs);
                unsafe { writer.setMetadata(&filtered) };
            }
            VideoExportMetadata::None => {
                let item = unsafe { AVMutableMetadataItem::metadataItem() };
                if let Some(id) = unsafe { AVMetadataIdentifierQuickTimeMetadataSoftware } {
                    unsafe { item.setIdentifier(Some(id)) };
                }
                let val = NSString::from_str("Mirume");
                let val_obj: &AnyObject = val.as_ref();
                unsafe { item.setValue(Some(val_obj)) };
                let utf8 = NSString::from_str("com.apple.metadata.datatype.UTF-8");
                unsafe { item.setDataType(Some(&utf8)) };
                let base: &AVMetadataItem = &item;
                let arr = NSArray::from_slice(&[base]);
                unsafe { writer.setMetadata(&arr) };
            }
        }
    }

    fn acquire_bgra_pixel_buffer(
        adaptor: &AVAssetWriterInputPixelBufferAdaptor,
        width: u32,
        height: u32,
    ) -> Result<CFRetained<CVPixelBuffer>, String> {
        let mut pb_ptr: *mut CVPixelBuffer = std::ptr::null_mut();
        if let Some(pool) = unsafe { adaptor.pixelBufferPool() } {
            let status = unsafe {
                CVPixelBufferPool::create_pixel_buffer(None, &pool, NonNull::from(&mut pb_ptr))
            };
            if status == kCVReturnSuccess && !pb_ptr.is_null() {
                // SAFETY: Create Rule (+1 retained).
                return Ok(unsafe { CFRetained::from_raw(NonNull::new_unchecked(pb_ptr)) });
            }
        }

        // Fallback if the adaptor pool is not yet populated.
        let io_key = NSString::from_str("IOSurfaceProperties");
        let empty = NSDictionary::<NSString, AnyObject>::new();
        let keys: [&NSString; 1] = [&io_key];
        let vals: [&AnyObject; 1] = [empty.as_ref()];
        let attrs = NSDictionary::from_slices(&keys, &vals);
        let cf_attrs: &CFDictionary = unsafe { &*((&*attrs as *const NSDictionary<_, _>).cast()) };
        let status = unsafe {
            CVPixelBufferCreate(
                None,
                width as usize,
                height as usize,
                kCVPixelFormatType_32BGRA,
                Some(cf_attrs),
                NonNull::from(&mut pb_ptr),
            )
        };
        if status != kCVReturnSuccess || pb_ptr.is_null() {
            return Err(format!("CVPixelBufferCreate BGRA failed: status={status}"));
        }
        // SAFETY: Create Rule (+1 retained).
        Ok(unsafe { CFRetained::from_raw(NonNull::new_unchecked(pb_ptr)) })
    }

    fn write_f16_into_bgra_pb(
        pb: &CVPixelBuffer,
        src_f16: &[u16],
        width: u32,
        height: u32,
    ) -> Result<(), String> {
        let lock_status = unsafe { CVPixelBufferLockBaseAddress(pb, CVPixelBufferLockFlags(0)) };
        if lock_status != kCVReturnSuccess {
            return Err(format!("CVPixelBufferLockBaseAddress failed: {lock_status}"));
        }
        let base = CVPixelBufferGetBaseAddress(pb) as *mut u8;
        let stride = CVPixelBufferGetBytesPerRow(pb);
        let res = if base.is_null() {
            Err("BGRA CVPixelBuffer returned null base address".into())
        } else {
            let dst = unsafe { std::slice::from_raw_parts_mut(base, stride * (height as usize)) };
            linear_f16_rgba_to_srgb_bgra8(src_f16, dst, width as usize, height as usize, stride)
        };
        let _ = unsafe { CVPixelBufferUnlockBaseAddress(pb, CVPixelBufferLockFlags(0)) };
        res
    }
}
