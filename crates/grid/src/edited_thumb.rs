//! Background edited-thumbnail renderer (`mirume-develop` 512 px render -> JPEG bytes).
//!
//! Renders non-destructive [`EditRecipe`] thumbnails off the UI and render
//! threads so edited grid tiles and virtual copies update smoothly without
//! blocking 120 Hz scrolling.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use mirume_develop::cpu::{DevelopContext, render_cpu_with_context};
use mirume_develop::{EditRecipe, MomentsQuality};
use mirume_media::{DecodedImage, DecoderScratch, MediaError};

use crate::source::EditedThumbStore;

/// Default maximum long edge for rendered edited grid thumbnails.
pub const EDITED_THUMB_MAX_EDGE: u32 = 512;

/// Default JPEG quality for edited grid thumbnails.
pub const EDITED_THUMB_JPEG_QUALITY: u8 = 85;

/// One background edited-thumbnail render job.
#[derive(Clone, Debug)]
pub struct EditedThumbJob {
    /// Target item id (or synthetic virtual-copy id).
    pub id: i64,
    /// Source unedited RGBA8 sRGB pixels (typically the embedded thumbnail or preview).
    pub source: DecodedImage,
    /// EXIF orientation (`1..=8`).
    pub orientation: u16,
    /// Non-destructive develop recipe to bake into the thumbnail.
    pub recipe: EditRecipe,
}

/// Renders an edited thumbnail from `decoded` (`orientation` 1..=8) using
/// [`render_edited_thumbnail_jpeg_with_context`] with default [`DevelopContext`]
/// at most `max_edge` px on the long edge and encodes it to JPEG bytes.
pub fn render_edited_thumbnail_jpeg(
    decoded: &DecodedImage,
    orientation: u16,
    recipe: &EditRecipe,
    max_edge: u32,
) -> Result<Vec<u8>, MediaError> {
    render_edited_thumbnail_jpeg_with_context(decoded, orientation, recipe, max_edge, DevelopContext::default())
}

/// Renders an edited thumbnail from `decoded` (`orientation` 1..=8) using
/// [`mirume_develop::cpu::render_cpu_with_context`] (which applies EXIF
/// orientation, crop, quarter turns, straighten, keystone, DNG optics, LUT
/// resolver, and external masks in one pass without double-orienting) and
/// encodes the resulting `(out_w, out_h)` frame to sRGB JPEG bytes capped at
/// `max_edge`.
pub fn render_edited_thumbnail_jpeg_with_context(
    decoded: &DecodedImage,
    orientation: u16,
    recipe: &EditRecipe,
    max_edge: u32,
    mut ctx: DevelopContext<'_>,
) -> Result<Vec<u8>, MediaError> {
    if decoded.width == 0 || decoded.height == 0 {
        return Err(MediaError::DecodeFailed("empty source image".into()));
    }
    let expected_len = (decoded.width as usize)
        .checked_mul(decoded.height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| MediaError::DecodeFailed("source image dimensions overflow".into()))?;
    if decoded.rgba.len() != expected_len {
        return Err(MediaError::DecodeFailed(format!(
            "source rgba length {} does not match {}x{}x4",
            decoded.rgba.len(),
            decoded.width,
            decoded.height
        )));
    }

    let cap = max_edge.max(16);
    let fitted_owned;
    let fitted = if decoded.width.max(decoded.height) > cap {
        fitted_owned = downscale_rgba8(decoded, cap)?;
        &fitted_owned
    } else {
        decoded
    };

    let linear = rgba8_srgb_to_linear(&fitted.rgba);
    ctx.orientation = orientation.clamp(1, 8);
    let (developed, out_w, out_h) =
        render_cpu_with_context(&linear, fitted.width, fitted.height, recipe, MomentsQuality::Drag, ctx);
    if out_w == 0 || out_h == 0 || developed.len() != (out_w as usize) * (out_h as usize) {
        return Err(MediaError::EncodeFailed(format!(
            "invalid developed thumbnail dimensions {}x{} ({} px)",
            out_w,
            out_h,
            developed.len()
        )));
    }

    let rgba_out = linear_to_rgba8_srgb(&developed);
    let out_img = if out_w.max(out_h) > cap {
        downscale_rgba8(&DecodedImage { width: out_w, height: out_h, rgba: rgba_out }, cap)?
    } else {
        DecodedImage { width: out_w, height: out_h, rgba: rgba_out }
    };
    let mut scratch = DecoderScratch::new();
    scratch.encode_jpeg(&out_img, EDITED_THUMB_JPEG_QUALITY)
}

fn downscale_rgba8(src: &DecodedImage, max_edge: u32) -> Result<DecodedImage, MediaError> {
    use fast_image_resize::images::{Image, ImageRef};
    use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
    let long = src.width.max(src.height);
    if long <= max_edge {
        return Ok(src.clone());
    }
    let scale = f64::from(max_edge) / f64::from(long);
    let nw = ((f64::from(src.width) * scale).round() as u32).clamp(1, max_edge);
    let nh = ((f64::from(src.height) * scale).round() as u32).clamp(1, max_edge);
    let src_img = ImageRef::new(src.width, src.height, &src.rgba, PixelType::U8x4)
        .map_err(|e| MediaError::DecodeFailed(format!("resize src: {e}")))?;
    let mut dst_img = Image::new(nw, nh, PixelType::U8x4);
    let mut resizer = Resizer::new();
    resizer
        .resize(&src_img, &mut dst_img, &ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Bilinear)))
        .map_err(|e| MediaError::DecodeFailed(format!("resize: {e}")))?;
    Ok(DecodedImage { width: nw, height: nh, rgba: dst_img.into_vec() })
}

fn srgb_u8_to_linear(v: u8) -> f32 {
    let c = f32::from(v) / 255.0;
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn linear_to_srgb_u8(v: f32) -> u8 {
    let c = v.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

fn rgba8_srgb_to_linear(rgba: &[u8]) -> Vec<[f32; 4]> {
    rgba.as_chunks::<4>()
        .0
        .iter()
        .map(|px| [srgb_u8_to_linear(px[0]), srgb_u8_to_linear(px[1]), srgb_u8_to_linear(px[2]), f32::from(px[3]) / 255.0])
        .collect()
}

fn linear_to_rgba8_srgb(pixels: &[[f32; 4]]) -> Vec<u8> {
    let mut out = Vec::with_capacity(pixels.len() * 4);
    for px in pixels {
        out.push(linear_to_srgb_u8(px[0]));
        out.push(linear_to_srgb_u8(px[1]));
        out.push(linear_to_srgb_u8(px[2]));
        out.push((px[3].clamp(0.0, 1.0) * 255.0).round() as u8);
    }
    out
}

struct Shared {
    queue: Mutex<VecDeque<EditedThumbJob>>,
    ready: Condvar,
    stop: AtomicBool,
    completed: AtomicU64,
    store: EditedThumbStore,
    on_ready: Option<Arc<dyn Fn(i64) + Send + Sync>>,
}

/// Asynchronous worker that renders 512 px developed JPEG thumbnails into an
/// [`EditedThumbStore`] and optionally notifies the caller (e.g. to invoke
/// `GridRenderer::invalidate_ids`).
pub struct EditedThumbWorker {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl EditedThumbWorker {
    pub fn new(store: EditedThumbStore, on_ready: Option<Arc<dyn Fn(i64) + Send + Sync>>) -> Self {
        let shared = Arc::new(Shared {
            queue: Mutex::new(VecDeque::new()),
            ready: Condvar::new(),
            stop: AtomicBool::new(false),
            completed: AtomicU64::new(0),
            store,
            on_ready,
        });
        let worker_shared = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("mirume-edited-thumb".into())
            .spawn(move || run_worker(worker_shared))
            .ok();
        Self { shared, thread }
    }

    /// Enqueues a job, coalescing any pending older job for the same `job.id`.
    pub fn submit(&self, job: EditedThumbJob) {
        let mut q = self.shared.queue.lock().unwrap_or_else(|e| e.into_inner());
        q.retain(|existing| existing.id != job.id);
        q.push_back(job);
        drop(q);
        self.shared.ready.notify_one();
    }

    /// Number of edited thumbnails completed so far.
    pub fn completed(&self) -> u64 {
        self.shared.completed.load(Ordering::Acquire)
    }

    pub fn store(&self) -> &EditedThumbStore {
        &self.shared.store
    }
}

impl Drop for EditedThumbWorker {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.shared.ready.notify_all();
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

fn run_worker(shared: Arc<Shared>) {
    loop {
        let job = {
            let mut q = shared.queue.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if shared.stop.load(Ordering::Acquire) {
                    return;
                }
                if let Some(j) = q.pop_front() {
                    break j;
                }
                q = shared.ready.wait(q).unwrap_or_else(|e| e.into_inner());
            }
        };
        if let Ok(jpeg) = render_edited_thumbnail_jpeg(&job.source, job.orientation, &job.recipe, EDITED_THUMB_MAX_EDGE) {
            shared.store.insert(job.id, jpeg);
            shared.completed.fetch_add(1, Ordering::AcqRel);
            if let Some(cb) = &shared.on_ready {
                cb(job.id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mirume_develop::{Exposure, Geometry, NormalizedRect};

    fn quadrant_image(w: u32, h: u32) -> DecodedImage {
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let px = match (x >= w / 2, y >= h / 2) {
                    (false, false) => [210, 50, 50, 255],  // top-left: red
                    (true, false) => [50, 200, 70, 255],   // top-right: green
                    (false, true) => [50, 90, 220, 255],   // bottom-left: blue
                    (true, true) => [220, 200, 60, 255],   // bottom-right: yellow
                };
                rgba.extend_from_slice(&px);
            }
        }
        DecodedImage { width: w, height: h, rgba }
    }

    #[test]
    fn cropped_and_rotated_edited_thumbnail_produces_valid_cropped_dimensions() {
        // 120×80 landscape -> `quarter_turns = 1` rotates 90° CW to 80×120 -> 1:1 square crop (height = 80/120) -> 80×80!
        let src = quadrant_image(120, 80);
        let recipe = EditRecipe {
            geometry: Some(Geometry {
                quarter_turns: 1,
                crop: Some(NormalizedRect {
                    x: 0.0,
                    y: 1.0 / 6.0,
                    width: 1.0,
                    height: 80.0 / 120.0,
                }),
                ..Default::default()
            }),
            ..Default::default()
        };

        let jpeg = render_edited_thumbnail_jpeg(&src, 1, &recipe, EDITED_THUMB_MAX_EDGE)
            .expect("cropped + rotated edited thumbnail should encode cleanly");
        let decoded = DecoderScratch::new()
            .decode_jpeg_bytes(&jpeg, EDITED_THUMB_MAX_EDGE)
            .expect("encoded JPEG should decode cleanly");
        assert_eq!((decoded.width, decoded.height), (80, 80));

        // EXIF orientation 6 (90° CW) must not be applied twice: 120×80 -> 80×120.
        let orient_recipe = EditRecipe {
            exposure: Some(Exposure { exposure: 0.5, ..Default::default() }),
            ..Default::default()
        };
        let orient_jpeg = render_edited_thumbnail_jpeg_with_context(
            &src,
            6,
            &orient_recipe,
            96,
            DevelopContext::default(),
        )
        .expect("oriented edited thumbnail with context");
        let orient_dec = DecoderScratch::new().decode_jpeg_bytes(&orient_jpeg, 256).expect("decode oriented jpeg");
        assert_eq!((orient_dec.width, orient_dec.height), (64, 96));
    }
}
