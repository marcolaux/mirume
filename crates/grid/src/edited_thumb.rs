//! Background edited-thumbnail renderer (`mirume-develop` 512 px render -> JPEG bytes).
//!
//! Renders non-destructive [`EditRecipe`] thumbnails off the UI and render
//! threads so edited grid tiles and virtual copies update smoothly without
//! blocking 120 Hz scrolling.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use mirume_develop::{EditRecipe, MomentsQuality, render_cpu};
use mirume_media::{DecodedImage, DecoderScratch};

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

/// Renders an edited thumbnail from `source` (`orientation` 1..=8) using
/// `mirume_develop::render_cpu` at most `max_edge` px on the long edge and
/// encodes it to JPEG bytes.
pub fn render_edited_thumbnail_jpeg(
    source: &DecodedImage,
    orientation: u16,
    recipe: &EditRecipe,
    max_edge: u32,
) -> Result<Vec<u8>, String> {
    if source.width == 0 || source.height == 0 {
        return Err("empty source image".into());
    }
    let fitted = downscale_rgba8(source, max_edge.max(16))?;
    let linear_in = rgba8_srgb_to_linear(&fitted.rgba);
    let linear_out = render_cpu(&linear_in, fitted.width, fitted.height, recipe, MomentsQuality::Full);
    let (out_w, out_h, oriented) = apply_orientation(&linear_out, fitted.width, fitted.height, orientation.clamp(1, 8));
    let rgba_out = linear_to_rgba8_srgb(&oriented);
    let mut scratch = DecoderScratch::new();
    scratch
        .encode_jpeg(&DecodedImage { width: out_w, height: out_h, rgba: rgba_out }, EDITED_THUMB_JPEG_QUALITY)
        .map_err(|e| format!("encode edited thumb jpeg: {e}"))
}

fn apply_orientation(pixels: &[[f32; 4]], w: u32, h: u32, orient: u16) -> (u32, u32, Vec<[f32; 4]>) {
    if orient <= 1 || orient > 8 {
        return (w, h, pixels.to_vec());
    }
    let (ow, oh) = if matches!(orient, 5..=8) { (h, w) } else { (w, h) };
    let mut out = vec![[0.0f32; 4]; (ow * oh) as usize];
    for y in 0..oh {
        for x in 0..ow {
            let (sx, sy) = match orient {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (y, h - 1 - x),
                7 => (w - 1 - y, h - 1 - x),
                8 => (w - 1 - y, x),
                _ => (x, y),
            };
            out[(y * ow + x) as usize] = pixels[(sy * w + sx) as usize];
        }
    }
    (ow, oh, out)
}

fn downscale_rgba8(src: &DecodedImage, max_edge: u32) -> Result<DecodedImage, String> {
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
        .map_err(|e| format!("resize src: {e}"))?;
    let mut dst_img = Image::new(nw, nh, PixelType::U8x4);
    let mut resizer = Resizer::new();
    resizer
        .resize(&src_img, &mut dst_img, &ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Bilinear)))
        .map_err(|e| format!("resize: {e}"))?;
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
