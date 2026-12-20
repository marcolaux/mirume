use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use mirume_core::MediaKind;
use mirume_develop::base_curve::BaseLut;
use mirume_develop::cpu::{DevelopContext, render_cpu_with_context};
use mirume_develop::lut::LutResolver;
use mirume_develop::masks::ExternalMaskProvider;
use mirume_develop::optics::DngOptics;
use mirume_develop::tiles::srgb_to_linear;
use mirume_develop::{EditRecipe, Histogram, MomentsQuality, compute_histogram_cpu};
use mirume_fsio::SourceFs;
use mirume_grid::{EDITED_THUMB_JPEG_QUALITY, EDITED_THUMB_MAX_EDGE, EditedThumbStore};
use mirume_media::{DecodedImage, DecoderScratch, ThumbnailStore};
use mirume_raw::{CfaPattern, RawRenderParams, render_cpu_thumbnail};
use mirume_session::Item as SessionItem;
use mirume_viewer::{RawProvider, SandboxedRawProvider, ViewerItem};
use winit::event_loop::EventLoopProxy;

use crate::events::UserEvent;
use crate::wave3_actions::CombinedLutResolver;
use crate::workspace::LibrarySnapshot;

// ---- Filmstrip thumbnail texture cache -------------------------------------------

pub(crate) const FILMSTRIP_MAX_CACHED: usize = 96;
pub(crate) const FILMSTRIP_DECODE_BUDGET_PER_FRAME: usize = 6;
pub(crate) const FILMSTRIP_THUMB_MAX_EDGE: u32 = 240;

#[derive(Default)]
pub(crate) struct FilmstripThumbCache {
    pub(crate) handles: HashMap<i64, egui::TextureHandle>,
    pub(crate) ids: HashMap<i64, egui::TextureId>,
    pub(crate) sizes: HashMap<i64, [u32; 2]>,
    pub(crate) order: VecDeque<i64>,
    pub(crate) missing: std::collections::HashSet<i64>,
    pub(crate) scratch: DecoderScratch,
}

impl FilmstripThumbCache {
    pub(crate) fn clear(&mut self) {
        self.handles.clear();
        self.ids.clear();
        self.sizes.clear();
        self.order.clear();
        self.missing.clear();
    }

    pub(crate) fn reset_missing(&mut self) {
        self.missing.clear();
    }

    pub(crate) fn clear_missing_for(&mut self, ids: &[i64]) {
        for id in ids {
            self.missing.remove(id);
        }
    }

    pub(crate) fn contains(&self, key: i64) -> bool {
        self.ids.contains_key(&key)
    }

    pub(crate) fn invalidate(&mut self, key: i64) {
        self.handles.remove(&key);
        self.ids.remove(&key);
        self.sizes.remove(&key);
        self.order.retain(|&k| k != key);
        self.missing.remove(&key);
    }

    pub(crate) fn update_rgba(&mut self, ctx: &egui::Context, key: i64, width: u32, height: u32, rgba: &[u8]) {
        let color_img = egui::ColorImage::from_rgba_unmultiplied([width as usize, height as usize], rgba);
        let handle = ctx.load_texture(format!("filmstrip-{key}"), color_img, egui::TextureOptions::LINEAR);
        let tid = handle.id();
        self.handles.insert(key, handle);
        self.ids.insert(key, tid);
        self.sizes.insert(key, [width, height]);
        self.missing.remove(&key);
        if !self.order.contains(&key) {
            self.order.push_back(key);
        }
    }

    /// Lazily decodes up to [`FILMSTRIP_DECODE_BUDGET_PER_FRAME`] visible filmstrip
    /// thumbnails from `edited_thumbs` (when available) or `thumbs` into egui textures.
    /// Returns `true` if more remain.
    pub(crate) fn pump(
        &mut self,
        ctx: &egui::Context,
        thumbs: &ThumbnailStore,
        edited_thumbs: Option<&EditedThumbStore>,
        snap: &LibrarySnapshot,
        items: &[SessionItem],
        selected: Option<usize>,
    ) -> bool {
        if items.is_empty() {
            return false;
        }
        let center = selected.unwrap_or(0).min(items.len() - 1);
        let start = center.saturating_sub(20);
        let end = (center + 28).min(items.len());

        let mut decoded = 0usize;
        let mut more_pending = false;

        // Prioritize the selected item and nearest neighbors outward.
        let mut indices: Vec<usize> = (start..end).collect();
        indices.sort_by_key(|&i| i.abs_diff(center));

        for idx in indices {
            let key = items[idx].key;
            if self.ids.contains_key(&key) || self.missing.contains(&key) {
                continue;
            }
            if decoded >= FILMSTRIP_DECODE_BUDGET_PER_FRAME {
                more_pending = true;
                break;
            }
            let bytes = edited_thumbs
                .and_then(|ed| ed.get(key))
                .or_else(|| {
                    let master_key = snap.master_file_key(key);
                    thumbs.get(master_key).ok().flatten()
                });
            match bytes {
                Some(bytes) => {
                    if let Ok(img) = self.scratch.decode_jpeg_bytes(&bytes, FILMSTRIP_THUMB_MAX_EDGE) {
                        let color_img = egui::ColorImage::from_rgba_unmultiplied(
                            [img.width as usize, img.height as usize],
                            &img.rgba,
                        );
                        let handle = ctx.load_texture(format!("filmstrip-{key}"), color_img, egui::TextureOptions::LINEAR);
                        let tid = handle.id();
                        self.handles.insert(key, handle);
                        self.ids.insert(key, tid);
                        self.sizes.insert(key, [img.width, img.height]);
                        self.order.push_back(key);
                        decoded += 1;
                    } else {
                        self.missing.insert(key);
                    }
                }
                None => {
                    self.missing.insert(key);
                }
            }
        }

        while self.handles.len() > FILMSTRIP_MAX_CACHED {
            if let Some(oldest) = self.order.pop_front() {
                self.handles.remove(&oldest);
                self.ids.remove(&oldest);
                self.sizes.remove(&oldest);
            } else {
                break;
            }
        }
        more_pending
    }
}

// ---- Shared RAM LRU of scene-linear RAW thumbnails for Grid/Live editing ----------

const RAW_THUMB_CACHE_CAP: usize = 16;

type RawThumbCacheKey = (i64, u64, Option<u64>);

pub(crate) struct CachedRawThumb {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) linear: Vec<[f32; 4]>,
    pub(crate) orientation: u16,
    pub(crate) monochrome_sensor: bool,
    pub(crate) as_shot_wb: Option<(f64, f64)>,
    pub(crate) base_curve: Option<BaseLut>,
    pub(crate) dng_optics: Option<DngOptics>,
}

struct RawThumbLru {
    map: HashMap<RawThumbCacheKey, Arc<CachedRawThumb>>,
    order: VecDeque<RawThumbCacheKey>,
}

/// Shared between [`LiveThumbPreviewWorker`] and [`EditedThumbPool`] so Grid-mode
/// RAW edits (White Balance, Exposure, Styles, Paste Edits, etc.) always develop
/// from the actual scene-linear RAW sensor data rather than the camera's baked
/// embedded JPEG preview, with 0 ms unpack cost on repeated slider drags.
pub(crate) struct LinearRawThumbCache {
    provider: SandboxedRawProvider,
    decode_lock: Mutex<()>,
    lru: Mutex<RawThumbLru>,
}

impl LinearRawThumbCache {
    pub(crate) fn new(fs: Arc<dyn SourceFs>) -> Self {
        Self {
            provider: SandboxedRawProvider::new(fs),
            decode_lock: Mutex::new(()),
            lru: Mutex::new(RawThumbLru {
                map: HashMap::with_capacity(RAW_THUMB_CACHE_CAP),
                order: VecDeque::with_capacity(RAW_THUMB_CACHE_CAP),
            }),
        }
    }

    pub(crate) fn clear(&self) {
        let mut lru = self.lru.lock().unwrap_or_else(|e| e.into_inner());
        lru.map.clear();
        lru.order.clear();
    }

    fn get_cached(&self, key: RawThumbCacheKey) -> Option<Arc<CachedRawThumb>> {
        let mut lru = self.lru.lock().unwrap_or_else(|e| e.into_inner());
        let hit = lru.map.get(&key).cloned()?;
        lru.order.retain(|k| *k != key);
        lru.order.push_back(key);
        Some(hit)
    }

    pub(crate) fn get_or_decode(
        &self,
        master_key: i64,
        path: &Path,
        size: u64,
        modified: Option<f64>,
        max_edge: u32,
    ) -> Option<Arc<CachedRawThumb>> {
        let key = (master_key, size, modified.map(f64::to_bits));
        if let Some(hit) = self.get_cached(key) {
            return Some(hit);
        }
        let _decode_guard = self.decode_lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = self.get_cached(key) {
            return Some(hit);
        }
        let item = ViewerItem {
            id: master_key,
            path: path.to_path_buf(),
            kind: MediaKind::Raw,
            orientation: None,
        };
        let frame = self.provider.unpack(&item)?;
        let params = RawRenderParams::from_meta(&frame.meta);
        let lin_img = render_cpu_thumbnail(&frame, &params, max_edge).ok()?;
        let linear: Vec<[f32; 4]> = lin_img.rgba_f32.as_chunks::<4>().0.to_vec();
        let orientation = if (1..=8).contains(&frame.meta.orientation) {
            frame.meta.orientation
        } else {
            1
        };
        let dng_optics = (frame.meta.dng_warp.is_some() || frame.meta.dng_vignette.is_some()).then(|| DngOptics {
            warp: frame.meta.dng_warp.clone(),
            vignette: frame.meta.dng_vignette.clone(),
        });
        let entry = Arc::new(CachedRawThumb {
            width: lin_img.width,
            height: lin_img.height,
            linear,
            orientation,
            monochrome_sensor: matches!(frame.meta.cfa, CfaPattern::Monochrome),
            as_shot_wb: frame.meta.as_shot_kelvin_tint(),
            base_curve: frame
                .meta
                .profile_tone_curve
                .as_deref()
                .and_then(mirume_develop::base_curve::from_profile_points),
            dng_optics,
        });
        let mut lru = self.lru.lock().unwrap_or_else(|e| e.into_inner());
        if lru.map.len() >= RAW_THUMB_CACHE_CAP
            && let Some(old_key) = lru.order.pop_front()
        {
            lru.map.remove(&old_key);
        }
        lru.order.retain(|k| *k != key);
        lru.order.push_back(key);
        lru.map.insert(key, Arc::clone(&entry));
        Some(entry)
    }
}

// ---- Throttled ~65 ms latest-wins Live Preview Worker (Grid + Navigator + Histogram) ----

pub(crate) const LIVE_PREVIEW_THROTTLE: Duration = Duration::from_millis(65);
pub(crate) const GRID_HISTOGRAM_MAX_EDGE: u32 = 256;

pub(crate) struct LiveThumbJob {
    pub(crate) item_key: i64,
    pub(crate) master_key: i64,
    pub(crate) source_path: Option<PathBuf>,
    pub(crate) source_size: u64,
    pub(crate) source_modified: Option<f64>,
    pub(crate) recipe: EditRecipe,
    pub(crate) lut_resolver: Arc<CombinedLutResolver>,
    pub(crate) external_masks: Option<Arc<ExternalMaskProvider>>,
    pub(crate) is_raw: bool,
    pub(crate) as_shot_wb: Option<(f64, f64)>,
    pub(crate) compute_histogram: bool,
    /// When `false` (transient slider drags), renders are sent to the UI without
    /// churning `thumbs.sqlite`; committed/seeded renders set `true`.
    pub(crate) persist_to_disk: bool,
}

pub(crate) struct LiveThumbPreviewWorker {
    pub(crate) slot: Arc<(Mutex<Option<LiveThumbJob>>, Condvar)>,
}

impl LiveThumbPreviewWorker {
    pub(crate) fn spawn(
        thumbs: Arc<ThumbnailStore>,
        raw_cache: Arc<LinearRawThumbCache>,
        proxy: EventLoopProxy<UserEvent>,
    ) -> Self {
        let slot: Arc<(Mutex<Option<LiveThumbJob>>, Condvar)> = Arc::new((Mutex::new(None), Condvar::new()));
        let slot_bg = Arc::clone(&slot);
        let _ = std::thread::Builder::new()
            .name("mirume-live-thumb".into())
            .spawn(move || {
                let (lock, cvar) = &*slot_bg;
                loop {
                    let job = {
                        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                        while guard.is_none() {
                            guard = cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
                        }
                        guard.take()
                    };
                    let Some(job) = job else { continue };
                    let t_start = Instant::now();
                    render_and_send_edited_thumb(&thumbs, &raw_cache, &proxy, job);
                    if let Some(rem) = LIVE_PREVIEW_THROTTLE.checked_sub(t_start.elapsed()) {
                        std::thread::sleep(rem);
                    }
                }
            });
        Self { slot }
    }

    pub(crate) fn submit(&self, job: LiveThumbJob) {
        let (lock, cvar) = &*self.slot;
        if let Ok(mut guard) = lock.lock() {
            *guard = Some(job);
            cvar.notify_one();
        }
    }
}

/// Already-developed sRGB RGBA8 pixels captured asynchronously from the Viewer's
/// GPU `DevelopEngine` (exact RAW demosaic, tone curve, lens correction, masks, LUTs)
/// to be JPEG-encoded and persisted into `thumbs.sqlite` off the UI thread.
pub(crate) struct CapturedThumbJob {
    pub(crate) item_key: i64,
    pub(crate) master_key: i64,
    pub(crate) recipe_hash: String,
    pub(crate) process_version: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) rgba: Arc<[u8]>,
}

enum EditedThumbPoolJob {
    Render(Box<LiveThumbJob>),
    PersistCaptured(CapturedThumbJob),
}

impl EditedThumbPoolJob {
    fn item_key(&self) -> i64 {
        match self {
            Self::Render(j) => j.item_key,
            Self::PersistCaptured(j) => j.item_key,
        }
    }
}

/// Bounded worker pool for batch/seeded edited grid thumbnails and GPU-captured
/// Viewer thumbnail encoding/persistence.
pub(crate) struct EditedThumbPool {
    queue: Arc<(Mutex<VecDeque<EditedThumbPoolJob>>, Condvar)>,
}

impl EditedThumbPool {
    const MAX_QUEUED: usize = 512;

    pub(crate) fn spawn(
        thumbs: Arc<ThumbnailStore>,
        raw_cache: Arc<LinearRawThumbCache>,
        proxy: EventLoopProxy<UserEvent>,
    ) -> Self {
        let workers = std::thread::available_parallelism()
            .map(|n| n.get().clamp(2, 4))
            .unwrap_or(2);
        let queue: Arc<(Mutex<VecDeque<EditedThumbPoolJob>>, Condvar)> =
            Arc::new((Mutex::new(VecDeque::new()), Condvar::new()));
        for idx in 0..workers {
            let q = Arc::clone(&queue);
            let t = Arc::clone(&thumbs);
            let rc = Arc::clone(&raw_cache);
            let p = proxy.clone();
            let _ = std::thread::Builder::new()
                .name(format!("mirume-edited-thumb-{idx}"))
                .spawn(move || {
                    let (lock, cvar) = &*q;
                    loop {
                        let job = {
                            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                            while guard.is_empty() {
                                guard = cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
                            }
                            guard.pop_front()
                        };
                        match job {
                            Some(EditedThumbPoolJob::Render(j)) => render_and_send_edited_thumb(&t, &rc, &p, *j),
                            Some(EditedThumbPoolJob::PersistCaptured(j)) => {
                                persist_captured_edited_thumb(&t, &p, j);
                            }
                            None => {}
                        }
                    }
                });
        }
        Self { queue }
    }

    fn enqueue(&self, job: EditedThumbPoolJob) {
        let (lock, cvar) = &*self.queue;
        if let Ok(mut guard) = lock.lock() {
            // Coalesce duplicate pending jobs for the same item, preferring GPU captures
            // over background CPU fallback renders when both target the same item.
            let key = job.item_key();
            if let Some(existing) = guard.iter_mut().find(|j| j.item_key() == key) {
                let keep_existing_capture = matches!(existing, EditedThumbPoolJob::PersistCaptured(_))
                    && matches!(job, EditedThumbPoolJob::Render(_));
                if !keep_existing_capture {
                    *existing = job;
                }
            } else {
                if guard.len() >= Self::MAX_QUEUED {
                    guard.pop_front();
                }
                guard.push_back(job);
            }
            cvar.notify_one();
        }
    }

    pub(crate) fn submit(&self, job: LiveThumbJob) {
        self.enqueue(EditedThumbPoolJob::Render(Box::new(job)));
    }

    pub(crate) fn submit_captured(&self, job: CapturedThumbJob) {
        self.enqueue(EditedThumbPoolJob::PersistCaptured(job));
    }
}

fn edited_thumb_engine_version(process_version: u32) -> u32 {
    (mirume_media::store::EDITED_THUMB_RENDERER_VERSION << 8) | (process_version & 0xFF)
}

fn persist_captured_edited_thumb(
    thumbs: &ThumbnailStore,
    proxy: &EventLoopProxy<UserEvent>,
    job: CapturedThumbJob,
) {
    if job.width == 0 || job.height == 0 || job.rgba.len() != (job.width as usize) * (job.height as usize) * 4 {
        return;
    }
    let mut scratch = DecoderScratch::new();
    let img = DecodedImage {
        width: job.width,
        height: job.height,
        rgba: job.rgba.to_vec(),
    };
    let Ok(jpeg) = scratch.encode_jpeg(&img, EDITED_THUMB_JPEG_QUALITY) else {
        return;
    };
    let file_key_str = job.item_key.to_string();
    let engine_version = edited_thumb_engine_version(job.process_version);
    let _ = thumbs.put_edited_thumb(
        &file_key_str,
        job.master_key,
        &job.recipe_hash,
        engine_version,
        job.width,
        job.height,
        &jpeg,
    );
    let _ = proxy.send_event(UserEvent::EditedThumbReady {
        file_key: job.item_key,
        recipe_hash: job.recipe_hash,
        jpeg: Some(jpeg),
        rgba: Some((job.width, job.height, job.rgba)),
        histogram: None,
        as_shot_wb: None,
        from_gpu_viewer: true,
    });
}

pub(crate) fn linear_to_srgb_u8(v: f32) -> u8 {
    let c = v.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

pub(crate) fn recipe_uses_external_masks(recipe: &EditRecipe) -> bool {
    recipe.mask_layers.as_ref().is_some_and(|layers| {
        layers.iter().any(|l| {
            l.is_enabled
                && l.opacity > 0.0
                && l.mask.components.iter().any(|c| {
                    matches!(
                        c.shape,
                        mirume_develop::MaskShape::Subject
                            | mirume_develop::MaskShape::People
                            | mirume_develop::MaskShape::Select(_)
                            | mirume_develop::MaskShape::Face(_)
                    )
                })
        })
    })
}

pub(crate) fn render_and_send_edited_thumb(
    thumbs: &ThumbnailStore,
    raw_cache: &LinearRawThumbCache,
    proxy: &EventLoopProxy<UserEvent>,
    job: LiveThumbJob,
) {
    let recipe_hash = job.recipe.content_hash();
    let file_key_str = job.item_key.to_string();
    let engine_version = edited_thumb_engine_version(job.recipe.process_version as u32);
    // Maskless background renders for AI-mask recipes must not persist maskless output;
    // Viewer GPU captures and mask-complete/RAW renders persist under canonical `recipe_hash`.
    let uses_ai_masks = recipe_uses_external_masks(&job.recipe);
    let maskless_ai_fallback = uses_ai_masks && job.external_masks.is_none();
    let neutral = job.recipe.is_visually_neutral();
    if neutral {
        let _ = thumbs.delete_edited_thumbs_for_file(&file_key_str);
        if !job.compute_histogram {
            let _ = proxy.send_event(UserEvent::EditedThumbReady {
                file_key: job.item_key,
                recipe_hash,
                jpeg: None,
                rgba: None,
                histogram: None,
                as_shot_wb: None,
                from_gpu_viewer: false,
            });
            return;
        }
    }

    // Fast path: reuse persisted edited thumbnail from `thumbs.sqlite` (including exact
    // GPU-captured and scene-linear RAW renders persisted under `recipe_hash`). Even when
    // Grid mode also requests a histogram (`compute_histogram == true`), compute it directly
    // from the persisted developed image instead of falling back to the camera JPEG preview.
    let mut scratch = DecoderScratch::new();
    if !neutral
        && let Ok(Some((_w, _h, cached_jpeg))) =
            thumbs.get_edited_thumb(&file_key_str, &recipe_hash, engine_version)
        && let Ok(decoded_cached) = scratch.decode_jpeg_bytes(&cached_jpeg, EDITED_THUMB_MAX_EDGE)
    {
        let histogram = job.compute_histogram.then(|| {
            let mut linear = Vec::with_capacity((decoded_cached.width as usize) * (decoded_cached.height as usize));
            for px in decoded_cached.rgba.as_chunks::<4>().0 {
                linear.push([
                    srgb_to_linear(f32::from(px[0]) / 255.0),
                    srgb_to_linear(f32::from(px[1]) / 255.0),
                    srgb_to_linear(f32::from(px[2]) / 255.0),
                    1.0,
                ]);
            }
            Arc::new(compute_histogram_cpu(&linear))
        });
        let rgba = Some((
            decoded_cached.width,
            decoded_cached.height,
            Arc::from(decoded_cached.rgba),
        ));
        let _ = proxy.send_event(UserEvent::EditedThumbReady {
            file_key: job.item_key,
            recipe_hash,
            jpeg: Some(cached_jpeg),
            rgba,
            histogram,
            as_shot_wb: None,
            from_gpu_viewer: false,
        });
        return;
    }

    let mut jpeg: Option<Vec<u8>> = None;
    let mut rgba: Option<(u32, u32, Arc<[u8]>)> = None;
    let mut histogram: Option<Arc<Histogram>> = None;
    let mut resolved_as_shot_wb: Option<(f64, f64)> = None;

    if !neutral {
        // For RAW files, ALWAYS develop from the actual scene-linear RAW sensor data
        // (via shared RAM LRU + fast box-binned `render_cpu_thumbnail`) so Grid edits
        // (e.g. White Balance on a B&W-camera-preview CR2) match the Viewer and Export.
        let raw_thumb = if job.is_raw {
            job.source_path.as_deref().and_then(|p| {
                raw_cache.get_or_decode(
                    job.master_key,
                    p,
                    job.source_size,
                    job.source_modified,
                    EDITED_THUMB_MAX_EDGE,
                )
            })
        } else {
            None
        };

        let quality = if job.persist_to_disk { MomentsQuality::Full } else { MomentsQuality::Drag };
        let developed_opt = if let Some(raw) = raw_thumb {
            resolved_as_shot_wb = raw.as_shot_wb;
            let ctx = DevelopContext {
                orientation: raw.orientation,
                dng: raw.dng_optics.as_ref(),
                lut_resolver: Some(&*job.lut_resolver as &dyn LutResolver),
                external_masks: job.external_masks.as_deref(),
                is_raw: true,
                monochrome_sensor: raw.monochrome_sensor,
                as_shot_wb: raw.as_shot_wb.or(job.as_shot_wb),
                base_curve: raw.base_curve.as_ref(),
                ..DevelopContext::default()
            };
            Some((
                render_cpu_with_context(&raw.linear, raw.width, raw.height, &job.recipe, quality, ctx),
                true,
            ))
        } else if let Ok(Some(orig_bytes)) = thumbs.get(job.master_key)
            && let Ok(decoded) = scratch.decode_jpeg_bytes(&orig_bytes, EDITED_THUMB_MAX_EDGE)
        {
            // Display-referred base thumbnail (for non-RAW stills or offline RAW fallback).
            let mut linear = Vec::with_capacity((decoded.width as usize) * (decoded.height as usize));
            for px in decoded.rgba.as_chunks::<4>().0 {
                linear.push([
                    srgb_to_linear(f32::from(px[0]) / 255.0),
                    srgb_to_linear(f32::from(px[1]) / 255.0),
                    srgb_to_linear(f32::from(px[2]) / 255.0),
                    f32::from(px[3]) / 255.0,
                ]);
            }
            let ctx = DevelopContext {
                lut_resolver: Some(&*job.lut_resolver as &dyn LutResolver),
                external_masks: job.external_masks.as_deref(),
                is_raw: false,
                as_shot_wb: job.as_shot_wb,
                orientation: 1,
                ..DevelopContext::default()
            };
            Some((
                render_cpu_with_context(&linear, decoded.width, decoded.height, &job.recipe, quality, ctx),
                false,
            ))
        } else {
            None
        };

        if let Some(((developed, out_w, out_h), used_real_raw)) = developed_opt
            && out_w > 0
            && out_h > 0
            && developed.len() == (out_w as usize) * (out_h as usize)
        {
            if job.compute_histogram {
                histogram = Some(Arc::new(compute_histogram_cpu(&developed)));
            }
            let mut rgba_out = Vec::with_capacity(developed.len() * 4);
            for px in &developed {
                rgba_out.push(linear_to_srgb_u8(px[0]));
                rgba_out.push(linear_to_srgb_u8(px[1]));
                rgba_out.push(linear_to_srgb_u8(px[2]));
                rgba_out.push((px[3].clamp(0.0, 1.0) * 255.0).round().clamp(0.0, 255.0) as u8);
            }
            let out_img = DecodedImage { width: out_w, height: out_h, rgba: rgba_out };
            jpeg = scratch.encode_jpeg(&out_img, EDITED_THUMB_JPEG_QUALITY).ok();
            if let Some(ref jpeg_bytes) = jpeg {
                // Persist committed renders when authoritative (real RAW or non-RAW still,
                // and not a maskless AI-mask fallback). Never persist offline camera-JPEG
                // fallbacks for RAW files.
                if job.persist_to_disk && !maskless_ai_fallback && (!job.is_raw || used_real_raw) {
                    let _ = thumbs.put_edited_thumb(
                        &file_key_str,
                        job.master_key,
                        &recipe_hash,
                        engine_version,
                        out_img.width,
                        out_img.height,
                        jpeg_bytes,
                    );
                }
                rgba = Some((out_img.width, out_img.height, Arc::from(out_img.rgba)));
            }
        }
    } else if job.compute_histogram {
        let Ok(Some(orig_bytes)) = thumbs.get(job.master_key) else {
            return;
        };
        let Ok(hist_img) = scratch.decode_jpeg_bytes(&orig_bytes, GRID_HISTOGRAM_MAX_EDGE) else {
            return;
        };
        let mut linear = Vec::with_capacity((hist_img.width as usize) * (hist_img.height as usize));
        for px in hist_img.rgba.as_chunks::<4>().0 {
            linear.push([
                srgb_to_linear(f32::from(px[0]) / 255.0),
                srgb_to_linear(f32::from(px[1]) / 255.0),
                srgb_to_linear(f32::from(px[2]) / 255.0),
                1.0,
            ]);
        }
        histogram = Some(Arc::new(compute_histogram_cpu(&linear)));
    }

    let _ = proxy.send_event(UserEvent::EditedThumbReady {
        file_key: job.item_key,
        recipe_hash,
        jpeg,
        rgba,
        histogram,
        as_shot_wb: resolved_as_shot_wb,
        from_gpu_viewer: false,
    });
}

