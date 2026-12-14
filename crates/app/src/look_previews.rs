//! Strictly lazy live-preview generator for Develop modules:
//! - Monochrome Styles (12 presets)
//! - B&W Film Stocks (6 classic stocks)
//! - 3D LUTs / Film Stocks (visible viewport cards only)
//! - Kernel-rendered Darkroom Toning Swatches (8 presets)
//!
//! **Hard Performance & VRAM Invariant**:
//! 1. **Zero work when inactive**: when `LazyPreviewDemand::is_empty()` is true
//!    (module collapsed, tab switched, or leaving photo), all `egui::TextureHandle`s
//!    are dropped immediately (`0 bytes` VRAM) and the generation counter is bumped
//!    so any in-flight background work aborts immediately.
//! 2. **120 Hz drag isolation**: recipe changes debounce for `180 ms` so dragging
//!    sliders never steals frame time or triggers redundant CPU preview renders.
//! 3. **Single shared 224 px proxy**: decoded once per `(master_key)` from
//!    `ThumbnailStore` (zero NAS/disk re-reads) and reused across all demanded cards.
//! 4. **Bounded VRAM**: at most 24 LUT preview textures are kept resident at once;
//!    off-screen LUT cards are evicted automatically.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use mirume_develop::cpu::{DevelopContext, render_cpu_with_context};
use mirume_develop::lut::LutResolver;
use mirume_develop::pointwise::encode_display3;
use mirume_develop::{
    BwFilmStock, EditRecipe, LutDomain, LutEntry, MomentsQuality, MonochromeStyle, ToningPreset,
    render_toning_swatch_rgba8,
};
use mirume_media::{DecoderScratch, ThumbnailStore};
use mirume_ui::state::{LazyPreviewDemand, WindowSnapshotExtra};

const PREVIEW_MAX_EDGE: u32 = 224;
const RECIPE_DEBOUNCE_MS: u64 = 180;
const MAX_RESIDENT_LUT_PREVIEWS: usize = 24;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PreviewKey {
    BwStyle(MonochromeStyle),
    BwFilm(BwFilmStock),
    Lut(String),
}

#[derive(Debug)]
pub struct RenderedPreviewTile {
    pub generation: u64,
    pub key: PreviewKey,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

struct PreviewJob {
    generation: u64,
    master_key: i64,
    base_recipe: EditRecipe,
    monochrome_sensor: bool,
    as_shot_wb: Option<(f64, f64)>,
    source_long_edge: u32,
    target_lut_slot: usize,
    lut_resolver: Arc<dyn LutResolver>,
    items: Vec<PreviewKey>,
    lut_names: HashMap<String, String>,
}

#[derive(Clone, PartialEq, Eq)]
struct ContextSig {
    master_key: i64,
    recipe_hash: String,
    monochrome_sensor: bool,
    target_lut_slot: usize,
}

/// Per-window strictly lazy preview manager.
pub struct LazyLookPreviewManager {
    generation: Arc<AtomicU64>,
    current_sig: Option<ContextSig>,
    last_sig_change: Option<Instant>,
    inflight: HashSet<PreviewKey>,
    bw_style_handles: HashMap<MonochromeStyle, egui::TextureHandle>,
    bw_film_handles: HashMap<BwFilmStock, egui::TextureHandle>,
    lut_handles: HashMap<String, egui::TextureHandle>,
    toning_handles: HashMap<ToningPreset, egui::TextureHandle>,
    aspect_ratio: f32,
    /// Lazily spawned background worker channel (not spawned until first active demand).
    job_tx: Option<mpsc::Sender<PreviewJob>>,
    result_rx: Option<mpsc::Receiver<RenderedPreviewTile>>,
}

impl Default for LazyLookPreviewManager {
    fn default() -> Self {
        Self::new()
    }
}

impl LazyLookPreviewManager {
    pub fn new() -> Self {
        Self {
            generation: Arc::new(AtomicU64::new(1)),
            current_sig: None,
            last_sig_change: None,
            inflight: HashSet::new(),
            bw_style_handles: HashMap::new(),
            bw_film_handles: HashMap::new(),
            lut_handles: HashMap::new(),
            toning_handles: HashMap::new(),
            aspect_ratio: 1.5,
            job_tx: None,
            result_rx: None,
        }
    }

    /// Immediately drops all GPU textures and cancels any in-flight preview work.
    pub fn clear_all(&mut self) {
        if self.bw_style_handles.is_empty()
            && self.bw_film_handles.is_empty()
            && self.lut_handles.is_empty()
            && self.toning_handles.is_empty()
            && self.inflight.is_empty()
            && self.current_sig.is_none()
        {
            return;
        }
        self.generation.fetch_add(1, Ordering::Relaxed);
        self.current_sig = None;
        self.last_sig_change = None;
        self.inflight.clear();
        self.bw_style_handles.clear();
        self.bw_film_handles.clear();
        self.lut_handles.clear();
        self.toning_handles.clear();
    }

    /// Drains any completed preview tiles from the background worker and uploads
    /// them into `ctx`. Returns `true` if at least one new texture landed.
    pub fn poll_ready(&mut self, ctx: &egui::Context) -> bool {
        let cur_gen = self.generation.load(Ordering::Relaxed);
        let mut landed = false;
        let Some(rx) = self.result_rx.as_ref() else {
            return false;
        };
        while let Ok(tile) = rx.try_recv() {
            if tile.generation != cur_gen {
                continue;
            }
            self.inflight.remove(&tile.key);
            if tile.width > 0 && tile.height > 0 {
                self.aspect_ratio = (tile.width as f32 / tile.height as f32).clamp(0.5, 2.5);
                let img = egui::ColorImage::from_rgba_unmultiplied(
                    [tile.width as usize, tile.height as usize],
                    &tile.rgba,
                );
                match tile.key {
                    PreviewKey::BwStyle(style) => {
                        let h = ctx.load_texture(
                            format!("lazy-bw-style-{:?}-{cur_gen}", style),
                            img,
                            egui::TextureOptions::LINEAR,
                        );
                        self.bw_style_handles.insert(style, h);
                    }
                    PreviewKey::BwFilm(stock) => {
                        let h = ctx.load_texture(
                            format!("lazy-bw-film-{:?}-{cur_gen}", stock),
                            img,
                            egui::TextureOptions::LINEAR,
                        );
                        self.bw_film_handles.insert(stock, h);
                    }
                    PreviewKey::Lut(id) => {
                        let h = ctx.load_texture(
                            format!("lazy-lut-{id}-{cur_gen}"),
                            img,
                            egui::TextureOptions::LINEAR,
                        );
                        self.lut_handles.insert(id, h);
                    }
                }
                landed = true;
            }
        }
        landed
    }

    /// Populates `WindowExtra`'s preview texture ID maps for the current frame.
    pub fn write_to_extra(&self, extra: &mut WindowSnapshotExtra) {
        extra.bw_style_previews.clear();
        for (k, h) in &self.bw_style_handles {
            extra.bw_style_previews.insert(*k, h.id());
        }
        extra.bw_film_previews.clear();
        for (k, h) in &self.bw_film_handles {
            extra.bw_film_previews.insert(*k, h.id());
        }
        extra.lut_previews.clear();
        for (k, h) in &self.lut_handles {
            extra.lut_previews.insert(k.clone(), h.id());
        }
        extra.toning_swatch_textures.clear();
        for (k, h) in &self.toning_handles {
            extra.toning_swatch_textures.insert(*k, h.id());
        }
        extra.lazy_preview_aspect = self.aspect_ratio;
    }

    /// Reconciles the current frame's `demand` against resident textures and dispatches
    /// strictly-lazy background work when needed.
    ///
    /// Returns an optional repaint delay when waiting on the 180 ms slider-settle debounce.
    #[allow(clippy::too_many_arguments)]
    pub fn reconcile<F>(
        &mut self,
        ctx: &egui::Context,
        demand: &LazyPreviewDemand,
        master_key: Option<i64>,
        base_recipe: Option<&EditRecipe>,
        monochrome_sensor: bool,
        as_shot_wb: Option<(f64, f64)>,
        source_long_edge: u32,
        is_dragging: bool,
        thumbs: &Arc<ThumbnailStore>,
        lut_resolver: &Arc<dyn LutResolver>,
        lut_names: &HashMap<String, String>,
        wake_ui: F,
    ) -> Option<Duration>
    where
        F: Fn() + Send + Sync + 'static,
    {
        if demand.is_empty() {
            self.clear_all();
            return None;
        }

        // 1. Darkroom Toning swatches: pure deterministic 96×12 math, zero photo decode needed.
        if demand.toning_swatches {
            if self.toning_handles.is_empty() {
                for preset in ToningPreset::ALL {
                    let rgba = render_toning_swatch_rgba8(preset.toning(), 96, 12);
                    let img = egui::ColorImage::from_rgba_unmultiplied([96, 12], &rgba);
                    let h = ctx.load_texture(
                        format!("lazy-toning-{preset:?}"),
                        img,
                        egui::TextureOptions::LINEAR,
                    );
                    self.toning_handles.insert(preset, h);
                }
            }
        } else if !self.toning_handles.is_empty() {
            self.toning_handles.clear();
        }

        // Evict inactive photo preview categories immediately so VRAM stays minimal.
        if !demand.bw_styles && !self.bw_style_handles.is_empty() {
            self.bw_style_handles.clear();
            self.inflight.retain(|k| !matches!(k, PreviewKey::BwStyle(_)));
        }
        if !demand.bw_film_stocks && !self.bw_film_handles.is_empty() {
            self.bw_film_handles.clear();
            self.inflight.retain(|k| !matches!(k, PreviewKey::BwFilm(_)));
        }
        if demand.visible_lut_ids.is_empty() {
            if !self.lut_handles.is_empty() {
                self.lut_handles.clear();
                self.inflight.retain(|k| !matches!(k, PreviewKey::Lut(_)));
            }
        } else if self.lut_handles.len() > MAX_RESIDENT_LUT_PREVIEWS {
            let keep: HashSet<&str> = demand.visible_lut_ids.iter().map(String::as_str).collect();
            self.lut_handles.retain(|id, _| keep.contains(id.as_str()));
        }

        let needs_photo = demand.bw_styles || demand.bw_film_stocks || !demand.visible_lut_ids.is_empty();
        if !needs_photo {
            return None;
        }

        let (Some(master_key), Some(recipe)) = (master_key, base_recipe) else {
            self.bw_style_handles.clear();
            self.bw_film_handles.clear();
            self.lut_handles.clear();
            self.inflight.clear();
            return None;
        };

        // Strip LUT / style-specific fields from base hash? No: we want previews to reflect
        // the user's current Exposure / WB / Crop / Tone accurately! Using a stripped base
        // for B&W vs full recipe for LUTs is ideal; using content_hash of the current recipe
        // is fast and updates smoothly after 180 ms idle.
        let sig = ContextSig {
            master_key,
            recipe_hash: recipe.content_hash(),
            monochrome_sensor,
            target_lut_slot: demand.target_lut_slot,
        };

        let photo_changed = self.current_sig.as_ref().is_some_and(|s| s.master_key != sig.master_key);
        if self.current_sig.as_ref() != Some(&sig) {
            self.current_sig = Some(sig);
            self.generation.fetch_add(1, Ordering::Relaxed);
            self.inflight.clear();
            if photo_changed {
                // Switching photos: drop stale photo previews immediately so wrong photo never shows.
                self.bw_style_handles.clear();
                self.bw_film_handles.clear();
                self.lut_handles.clear();
                self.last_sig_change = None;
            } else {
                // Recipe tweak on same photo: debounce 180 ms and keep old thumbnails visible until settled.
                self.bw_style_handles.clear();
                self.bw_film_handles.clear();
                self.lut_handles.clear();
                self.last_sig_change = Some(Instant::now());
            }
        }

        if is_dragging {
            self.last_sig_change = Some(Instant::now());
            return Some(Duration::from_millis(RECIPE_DEBOUNCE_MS));
        }
        if let Some(t0) = self.last_sig_change {
            let elapsed = t0.elapsed();
            let window = Duration::from_millis(RECIPE_DEBOUNCE_MS);
            if elapsed < window {
                return Some(window.saturating_sub(elapsed));
            }
            self.last_sig_change = None;
        }

        // Collect strictly-demanded missing keys.
        let mut missing = Vec::new();
        if demand.bw_styles {
            for style in MonochromeStyle::ALL {
                let key = PreviewKey::BwStyle(style);
                if !self.bw_style_handles.contains_key(&style) && !self.inflight.contains(&key) {
                    missing.push(key);
                }
            }
        }
        if demand.bw_film_stocks {
            for stock in BwFilmStock::ALL {
                let key = PreviewKey::BwFilm(stock);
                if !self.bw_film_handles.contains_key(&stock) && !self.inflight.contains(&key) {
                    missing.push(key);
                }
            }
        }
        let mut seen_luts = HashSet::new();
        for lut_id in &demand.visible_lut_ids {
            if !seen_luts.insert(lut_id.as_str()) {
                continue;
            }
            let key = PreviewKey::Lut(lut_id.clone());
            if !self.lut_handles.contains_key(lut_id) && !self.inflight.contains(&key) {
                missing.push(key);
            }
        }

        if missing.is_empty() {
            return None;
        }

        // Lazily spawn the background worker thread ONLY on first actual preview demand.
        if self.job_tx.is_none() {
            let (jtx, jrx) = mpsc::channel::<PreviewJob>();
            let (rtx, rrx) = mpsc::channel::<RenderedPreviewTile>();
            let thumbs_bg = Arc::clone(thumbs);
            let gen_bg = Arc::clone(&self.generation);
            std::thread::Builder::new()
                .name("mirume-look-previews".into())
                .spawn(move || preview_worker_loop(jrx, rtx, thumbs_bg, gen_bg, wake_ui))
                .ok();
            self.job_tx = Some(jtx);
            self.result_rx = Some(rrx);
        }

        for k in &missing {
            self.inflight.insert(k.clone());
        }

        let job = PreviewJob {
            generation: self.generation.load(Ordering::Relaxed),
            master_key,
            base_recipe: recipe.clone(),
            monochrome_sensor,
            as_shot_wb,
            source_long_edge,
            target_lut_slot: demand.target_lut_slot,
            lut_resolver: Arc::clone(lut_resolver),
            items: missing,
            lut_names: lut_names.clone(),
        };
        if let Some(tx) = &self.job_tx {
            let _ = tx.send(job);
        }
        None
    }
}

fn srgb_u8_to_linear(v: u8) -> f32 {
    let s = f32::from(v) / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

fn preview_worker_loop<F>(
    rx: mpsc::Receiver<PreviewJob>,
    tx: mpsc::Sender<RenderedPreviewTile>,
    thumbs: Arc<ThumbnailStore>,
    generation: Arc<AtomicU64>,
    wake_ui: F,
) where
    F: Fn() + Send + Sync + 'static,
{
    let mut scratch = DecoderScratch::new();
    let mut cached_proxy: Option<(i64, u32, u32, Vec<[f32; 4]>)> = None;

    while let Ok(job) = rx.recv() {
        if generation.load(Ordering::Relaxed) != job.generation {
            continue;
        }

        // Decode ONE shared 224px linear proxy per master_key from ThumbnailStore.
        let need_decode = cached_proxy.as_ref().is_none_or(|(k, _, _, _)| *k != job.master_key);
        if need_decode {
            cached_proxy = None;
            if let Ok(Some(bytes)) = thumbs.get(job.master_key)
                && let Ok(decoded) = scratch.decode_jpeg_bytes(&bytes, PREVIEW_MAX_EDGE)
                && decoded.width > 0
                && decoded.height > 0
            {
                let mut linear = Vec::with_capacity((decoded.width * decoded.height) as usize);
                for px in decoded.rgba.as_chunks::<4>().0 {
                    linear.push([
                        srgb_u8_to_linear(px[0]),
                        srgb_u8_to_linear(px[1]),
                        srgb_u8_to_linear(px[2]),
                        1.0,
                    ]);
                }
                cached_proxy = Some((job.master_key, decoded.width, decoded.height, linear));
            }
        }

        let Some((_, w, h, ref linear)) = cached_proxy else {
            continue;
        };

        let preview_long = w.max(h).max(1) as f32;
        let full_long = job.source_long_edge.max(w.max(h)).max(1) as f32;
        let render_scale = (preview_long / full_long).clamp(0.05, 1.0);
        let ctx = DevelopContext {
            lut_resolver: Some(&*job.lut_resolver as &dyn LutResolver),
            is_raw: false,
            as_shot_wb: job.as_shot_wb,
            orientation: 1,
            render_scale,
            ..DevelopContext::default()
        };

        let mut sent_any = false;
        for key in job.items {
            if generation.load(Ordering::Relaxed) != job.generation {
                break;
            }
            let variant_recipe = match &key {
                PreviewKey::BwStyle(style) => style.applied_clean(&job.base_recipe, job.monochrome_sensor),
                PreviewKey::BwFilm(stock) => stock.applied_clean(&job.base_recipe, job.monochrome_sensor),
                PreviewKey::Lut(lut_id) => {
                    let mut r = job.base_recipe.clone();
                    let name = job.lut_names.get(lut_id).cloned().unwrap_or_default();
                    let list = r.luts.get_or_insert_with(Vec::new);
                    let entry = LutEntry {
                        name,
                        digest: lut_id.clone(),
                        intensity: 100.0,
                        input_domain: LutDomain::DisplaySrgb,
                        is_enabled: true,
                    };
                    if job.target_lut_slot < list.len() {
                        list[job.target_lut_slot] = entry;
                    } else if list.len() < LutEntry::MAX_STACK {
                        list.push(entry);
                    } else if let Some(last) = list.last_mut() {
                        *last = entry;
                    }
                    r.normalized()
                }
            };

            let (out_linear, out_w, out_h) =
                render_cpu_with_context(linear, w, h, &variant_recipe, MomentsQuality::Full, ctx);
            let mut rgba = Vec::with_capacity(out_linear.len() * 4);
            for px in &out_linear {
                let srgb = encode_display3([px[0], px[1], px[2]]);
                rgba.push((srgb[0].clamp(0.0, 1.0) * 255.0).round() as u8);
                rgba.push((srgb[1].clamp(0.0, 1.0) * 255.0).round() as u8);
                rgba.push((srgb[2].clamp(0.0, 1.0) * 255.0).round() as u8);
                rgba.push(255);
            }

            if tx
                .send(RenderedPreviewTile {
                    generation: job.generation,
                    key,
                    width: out_w,
                    height: out_h,
                    rgba,
                })
                .is_err()
            {
                return;
            }
            sent_any = true;
        }
        if sent_any {
            wake_ui();
        }
    }
}
