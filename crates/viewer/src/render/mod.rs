//! GPU viewer renderer and [`ViewerLayer`] (`mirume_gpu::Layer`).
//!
//! - Keeps a small GPU texture LRU (default 4 textures) populated on the render
//!   thread from [`PreviewLoader`]'s decoded RAM cache for instant stepping.
//! - Progressively upgrades active RAW items via [`RawLoader`] +
//!   [`mirume_raw::RawGpuPipeline`] directly into unclipped scene-linear
//!   `Rgba16Float` textures.
//! - Shares a cached developed `Rgba16Float` output texture across concurrent
//!   multi-pane [`ViewerViewportId`] panes viewing the same `(item_id, recipe_hash)`
//!   so [`DevelopEngine`] only runs once.
//! - Renders display-only WGSL visual diagnostics (Focus Peaking `P`, Highlight/Shadow
//!   Clipping `W`, 11-Zone Ansel Adams Hatching, nearest-neighbor & `>= 600%` pixel
//!   grid), synchronized [`CompareMode::SideBySide`](crate::CompareMode::SideBySide) /
//!   [`CompareMode::Split`](crate::CompareMode::Split),
//!   non-blocking 3×3 pointer RGB/zone readback, and live graded hardware video
//!   (`VideoFrameSource` -> `Rgba16Float` -> [`DevelopEngine`]).

mod develop_bridge;
mod draw;
mod multi_pane;
mod readback;
mod uniforms;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use mirume_develop::DevelopEngine;
use mirume_raw::RawGpuPipeline;
use mirume_video::{GpuVideoFrame, VideoRenderer};

use crate::loader::{LoaderOptions, LoaderStats, PreviewLoader, PreviewProvider};
use crate::model::{
    AsShotWbSlot, DevelopedThumbSlot, HistogramSlot, ImageSizeSlot, MagnifierRequest,
    MonochromeSlot, PointerSampleSlot, RenditionKey, ViewSlot, ViewerItem, ViewerView,
};
use crate::raw_loader::{RawLoader, RawProvider};

use develop_bridge::{
    DevelopSourceKey, DevelopedKey, DevelopedOutput, GpuEntry, StandInEntry, VideoLinearCache,
};
use readback::{PointerReadbackSlot, ReadbackState, ThumbReadbackSlot, make_readback_slot};
use uniforms::{
    PaneSlot, create_viewer_pipeline, create_viewer_sampler, make_pane_slot, upload_texture,
};

pub(crate) const WGSL: &str = include_str!("../viewer.wgsl");

/// Identifies an independent viewer pane inside [`ViewerRenderer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ViewerViewportId(pub u64);

/// Colours in linear light.
#[derive(Clone, Copy, Debug)]
pub struct ViewerColors {
    pub background: [f32; 4],
    pub placeholder: [f32; 4],
}

impl Default for ViewerColors {
    fn default() -> Self {
        Self {
            background: [0.008, 0.008, 0.009, 1.0],
            placeholder: [0.024, 0.024, 0.028, 1.0],
        }
    }
}

/// Supplies a fast, already-oriented RGBA8 stand-in thumbnail for a
/// [`ViewerItem`] while its full viewer preview or RAW decode is loading.
pub trait ThumbStandInProvider: Send + Sync {
    fn load_thumb(&self, item: &ViewerItem) -> Option<mirume_media::DecodedImage>;

    /// Returns `Some(img)` only when an edited thumbnail exists for `item`.
    /// Multi-image comparison prefers this over unedited embedded previews
    /// from [`PreviewLoader`]. Default returns `None`.
    fn load_edited_thumb(&self, _item: &ViewerItem) -> Option<mirume_media::DecodedImage> {
        None
    }
}

impl<F> ThumbStandInProvider for F
where
    F: Fn(&ViewerItem) -> Option<mirume_media::DecodedImage> + Send + Sync,
{
    fn load_thumb(&self, item: &ViewerItem) -> Option<mirume_media::DecodedImage> {
        self(item)
    }
}

/// Optional per-draw hero-zoom and backdrop crossfade override used during
/// Grid ↔ Viewer mode transitions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TransitionOverride {
    /// Surround backdrop alpha in `0.0..=1.0` (`1.0` = opaque resting draw).
    pub backdrop_alpha: f32,
    /// Optional photograph rectangle `[x, y, w, h]` in physical pixels relative
    /// to the viewer draw viewport.
    pub hero_rect_px: Option<[f32; 4]>,
}

impl Default for TransitionOverride {
    fn default() -> Self {
        Self { backdrop_alpha: 1.0, hero_rect_px: None }
    }
}

/// High-level hero-zoom transition parameters resolved against the active
/// photograph's aspect ratio (including frame-0 stand-in thumbnails).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeroTransitionParams {
    /// Source grid thumbnail image rect `[x, y, w, h]` in physical window pixels.
    pub from_rect_px: [f32; 4],
    /// Target resting viewer viewport `[x, y, w, h]` in physical window pixels.
    pub target_viewport_px: [f32; 4],
    /// Normalized linear progress `0.0..=1.0`.
    pub progress: f32,
    /// `true` for `GridToViewer`, `false` for `ViewerToGrid`.
    pub entering_viewer: bool,
}

#[derive(Clone, Copy)]
enum TransitionSpec {
    Override(TransitionOverride),
    Hero(HeroTransitionParams),
}

#[derive(Clone)]
pub struct ViewerOptions {
    pub loader: LoaderOptions,
    /// Maximum preview/RAW textures kept resident on the GPU.
    pub gpu_cache_slots: usize,
    pub colors: ViewerColors,
    /// Optional pre-created histogram slot shared with the UI thread.
    pub histogram_slot: Option<HistogramSlot>,
    pub image_size_slot: Option<ImageSizeSlot>,
    /// Optional pre-created pointer 3×3 sample slot shared with the UI thread.
    pub pointer_sample_slot: Option<PointerSampleSlot>,
    /// Optional pre-created RAW as-shot Kelvin/Tint slot shared with the UI thread.
    pub as_shot_wb_slot: Option<AsShotWbSlot>,
    /// Told whether the picture on screen carries colour ([`MonochromeSlot`]).
    pub monochrome_slot: Option<MonochromeSlot>,
    /// Optional slot receiving asynchronously captured GPU-developed thumbnails
    /// (`<= 512 px` sRGB RGBA8) so Grid/Filmstrip match the Viewer's exact RAW develop.
    pub developed_thumb_slot: Option<DevelopedThumbSlot>,
    /// Optional fast stand-in thumbnail provider to eliminate blank grey
    /// frame-0 placeholders before `PreviewLoader` finishes decoding.
    pub standin_provider: Option<Arc<dyn ThumbStandInProvider>>,
}

impl std::fmt::Debug for ViewerOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ViewerOptions")
            .field("loader", &self.loader)
            .field("gpu_cache_slots", &self.gpu_cache_slots)
            .field("colors", &self.colors)
            .field("histogram_slot", &self.histogram_slot)
            .field("image_size_slot", &self.image_size_slot)
            .field("pointer_sample_slot", &self.pointer_sample_slot)
            .field("as_shot_wb_slot", &self.as_shot_wb_slot)
            .field("monochrome_slot", &self.monochrome_slot)
            .field("developed_thumb_slot", &self.developed_thumb_slot)
            .field("has_standin_provider", &self.standin_provider.is_some())
            .finish()
    }
}

impl Default for ViewerOptions {
    fn default() -> Self {
        Self {
            loader: LoaderOptions::default(),
            gpu_cache_slots: 4,
            colors: ViewerColors::default(),
            histogram_slot: None,
            image_size_slot: None,
            pointer_sample_slot: None,
            as_shot_wb_slot: None,
            monochrome_slot: None,
            developed_thumb_slot: None,
            standin_provider: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ViewerFrameStats {
    /// Item currently targeted by the viewer (`None` when empty).
    pub active_id: Option<i64>,
    /// True when the active item's image or video frame is drawn on screen.
    pub ready: bool,
    /// True when the active RAW item has upgraded from preview to full GPU demosaic.
    pub full_raw: bool,
    /// True when a live hardware video frame is drawn.
    pub video_active: bool,
    /// Active image or video dimensions once loaded.
    pub image_size: Option<(u32, u32)>,
    /// Number of still/RAW textures resident on the GPU.
    pub gpu_cached: usize,
    /// Total textures uploaded/rendered so far.
    pub uploads: u64,
    /// Total settled GPU histograms computed so far.
    pub histogram_computes: u64,
}

pub struct ViewerRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface_format: wgpu::TextureFormat,
    pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    fallback_tex: wgpu::Texture,
    panes: HashMap<u64, PaneSlot>,

    loader: PreviewLoader,
    raw_loader: Option<RawLoader>,
    raw_pipe: Option<RawGpuPipeline>,
    develop: Option<DevelopEngine>,
    develop_loaded: Option<DevelopSourceKey>,
    developed_cache: Option<DevelopedOutput>,
    raw_base_cache: Option<DevelopedOutput>,
    develop_renders: u64,

    histogram: HistogramSlot,
    image_size_slot: ImageSizeSlot,
    pointer_sample_slot: PointerSampleSlot,
    as_shot_wb_slot: AsShotWbSlot,
    monochrome_slot: MonochromeSlot,
    developed_thumb_slot: Option<DevelopedThumbSlot>,
    thumb_readback: ThumbReadbackSlot,
    thumb_captured_dev_key: Option<DevelopedKey>,
    pointer_readbacks: [PointerReadbackSlot; 2],
    pointer_next_slot: usize,
    histogram_key: Option<(DevelopSourceKey, u64)>,
    hist_in_flight: Vec<(u64, (DevelopSourceKey, u64))>,
    hist_next_tag: u64,
    hist_min_valid_tag: u64,
    hist_published_tag: u64,
    last_video_histogram_at: Option<Instant>,
    histogram_computes: u64,
    last_lut_serial: u64,
    last_masks_serial: u64,

    video: VideoRenderer,
    active_video_id: Option<i64>,
    active_video_frame: Option<GpuVideoFrame>,
    video_frame_seq: u64,
    video_linear_cache: Option<VideoLinearCache>,
    video_probe_tex: Option<wgpu::Texture>,
    video_linear_allocations: u64,
    video_playing: bool,

    options: ViewerOptions,
    standin_provider: Option<Arc<dyn ThumbStandInProvider>>,
    gpu_cache: HashMap<RenditionKey, GpuEntry>,
    standin_cache: HashMap<RenditionKey, StandInEntry>,
    standin_misses: HashSet<RenditionKey>,
    edited_thumb_checked: HashSet<RenditionKey>,
    clock: u64,
    items_seen: Option<Arc<Vec<ViewerItem>>>,
    active_id: Option<i64>,
    active_rkey: Option<RenditionKey>,
    settled_seen: u64,
    raw_settled_seen: u64,
    pending: bool,
    uploads: u64,
    stats: ViewerFrameStats,
}

impl ViewerRenderer {
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: wgpu::TextureFormat,
        provider: Arc<dyn PreviewProvider>,
        options: ViewerOptions,
    ) -> Self {
        Self::new_with_raw(device, queue, format, provider, None, options)
    }

    pub fn new_with_raw(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: wgpu::TextureFormat,
        provider: Arc<dyn PreviewProvider>,
        raw_provider: Option<Arc<dyn RawProvider>>,
        options: ViewerOptions,
    ) -> Self {
        let pipeline = create_viewer_pipeline(device, format);
        let sampler = create_viewer_sampler(device);
        let fallback_tex = upload_texture(device, queue, 1, 1, &[0, 0, 0, 255]);
        let mut panes = HashMap::new();
        panes.insert(0, make_pane_slot(device, &pipeline, &sampler, &fallback_tex));

        let loader = PreviewLoader::new(provider, options.loader.clone());
        let (raw_loader, raw_pipe) = match raw_provider {
            Some(rp) => (Some(RawLoader::new(rp)), Some(RawGpuPipeline::new(device))),
            None => (None, None),
        };
        let mut video = VideoRenderer::new(device, queue, format);
        video.set_background(options.colors.background);
        let histogram = options.histogram_slot.clone().unwrap_or_default();
        let image_size_slot = options.image_size_slot.clone().unwrap_or_default();
        let pointer_sample_slot = options.pointer_sample_slot.clone().unwrap_or_default();
        let as_shot_wb_slot = options.as_shot_wb_slot.clone().unwrap_or_default();
        let monochrome_slot = options.monochrome_slot.clone().unwrap_or_default();
        let developed_thumb_slot = options.developed_thumb_slot.clone();
        let pointer_readbacks = [make_readback_slot(device), make_readback_slot(device)];

        let standin_provider = options.standin_provider.clone();
        Self {
            device: device.clone(),
            queue: queue.clone(),
            surface_format: format,
            pipeline,
            sampler,
            fallback_tex,
            panes,
            loader,
            raw_loader,
            raw_pipe,
            develop: None,
            develop_loaded: None,
            developed_cache: None,
            raw_base_cache: None,
            develop_renders: 0,
            histogram,
            image_size_slot,
            pointer_sample_slot,
            as_shot_wb_slot,
            monochrome_slot,
            developed_thumb_slot,
            thumb_readback: ThumbReadbackSlot::new(),
            thumb_captured_dev_key: None,
            pointer_readbacks,
            pointer_next_slot: 0,
            histogram_key: None,
            hist_in_flight: Vec::with_capacity(2),
            hist_next_tag: 0,
            hist_min_valid_tag: 0,
            hist_published_tag: 0,
            last_video_histogram_at: None,
            histogram_computes: 0,
            last_lut_serial: 0,
            last_masks_serial: 0,
            video,
            active_video_id: None,
            active_video_frame: None,
            video_frame_seq: 0,
            video_linear_cache: None,
            video_probe_tex: None,
            video_linear_allocations: 0,
            video_playing: false,
            options,
            standin_provider,
            gpu_cache: HashMap::new(),
            standin_cache: HashMap::new(),
            standin_misses: HashSet::new(),
            edited_thumb_checked: HashSet::new(),
            clock: 0,
            items_seen: None,
            active_id: None,
            active_rkey: None,
            settled_seen: 0,
            raw_settled_seen: 0,
            pending: false,
            uploads: 0,
            stats: ViewerFrameStats::default(),
        }
    }

    pub fn last_stats(&self) -> ViewerFrameStats {
        self.stats
    }

    pub fn loader_stats(&self) -> LoaderStats {
        self.loader.stats()
    }

    pub fn histogram_slot(&self) -> HistogramSlot {
        self.histogram.clone()
    }

    pub fn histogram_computes(&self) -> u64 {
        self.histogram_computes
    }

    /// Shared slot populated non-blockingly with the 3×3 RGB & zone sample under `pointer_uv`.
    pub fn pointer_sample_slot(&self) -> PointerSampleSlot {
        self.pointer_sample_slot.clone()
    }

    /// Shared slot carrying the active RAW item's camera as-shot `(kelvin, tint)`.
    pub fn as_shot_wb_slot(&self) -> AsShotWbSlot {
        self.as_shot_wb_slot.clone()
    }

    /// Shared slot telling whether the picture on screen carries colour.
    pub fn monochrome_slot(&self) -> MonochromeSlot {
        self.monochrome_slot.clone()
    }

    /// Shared slot carrying the active frame's GPU-rendered `(width, height)`.
    pub fn image_size_slot(&self) -> ImageSizeSlot {
        self.image_size_slot.clone()
    }

    /// Number of offscreen `Rgba16Float` video linear cache textures allocated so far.
    pub fn video_linear_allocations(&self) -> u64 {
        self.video_linear_allocations
    }

    /// Number of times `DevelopEngine` rendered into the shared `Rgba16Float` cache.
    pub fn develop_renders(&self) -> u64 {
        self.develop_renders
    }

    /// Invalidates cached stand-in thumbnails for `ids` so newly rendered edited
    /// thumbnails are picked up immediately on the next frame (e.g. in multi-image
    /// comparison mode).
    pub fn invalidate_standins(&mut self, ids: &[i64]) {
        if ids.is_empty() {
            return;
        }
        self.standin_cache.retain(|k, _| !ids.contains(&k.id));
        self.standin_misses.retain(|k| !ids.contains(&k.id));
        self.edited_thumb_checked.retain(|k| !ids.contains(&k.id));
        self.pending = true;
    }

    /// Flushes all cached GPU textures, stand-ins, developed outputs, and
    /// preview/RAW loader caches so removed/re-added/relinked files reload cleanly.
    pub fn clear_caches(&mut self) {
        self.loader.clear_all();
        if let Some(rl) = &self.raw_loader {
            rl.clear_all();
        }
        self.gpu_cache.clear();
        self.standin_cache.clear();
        self.standin_misses.clear();
        self.edited_thumb_checked.clear();
        self.developed_cache = None;
        self.develop_loaded = None;
        self.active_id = None;
        self.active_rkey = None;
        self.items_seen = None;
        self.hist_min_valid_tag = self.hist_next_tag.wrapping_add(1);
        self.hist_in_flight.clear();
        self.histogram_key = None;
        self.thumb_captured_dev_key = None;
        self.pending = true;
    }

    /// Polls any in-flight non-blocking GPU thumbnail capture even when the viewer
    /// is no longer the active layer (e.g. immediately after returning to Grid).
    pub fn poll_thumb_readback(&mut self) {
        if self.thumb_readback.state == ReadbackState::Mapping {
            let _ = self.device.poll(wgpu::PollType::Poll);
            self.harvest_thumb_readback();
        }
    }

    pub fn has_pending_thumb_readback(&self) -> bool {
        self.thumb_readback.state == ReadbackState::Mapping
    }

    /// Injects a decoded GPU video frame for `item_id` (useful for custom video
    /// pipelines and deterministic headless GPU tests).
    pub fn inject_video_frame(&mut self, item_id: i64, frame: GpuVideoFrame) {
        self.active_video_id = Some(item_id);
        self.active_video_frame = Some(frame);
        self.video_frame_seq = self.video_frame_seq.wrapping_add(1).max(1);
        self.uploads += 1;
    }

    /// True while the active image/RAW is still loading, a decode just settled,
    /// or a live video is actively playing. Returns `false` when settled/paused
    /// so the window presents 0 frames at idle.
    pub fn needs_frame(&self) -> bool {
        let raw_changed = self
            .raw_loader
            .as_ref()
            .is_some_and(|r| r.settled_count() != self.raw_settled_seen);
        let hist_pending = self
            .develop
            .as_ref()
            .is_some_and(DevelopEngine::has_pending_histogram_readback);
        self.pending
            || self.video_playing
            || hist_pending
            || self.has_pending_thumb_readback()
            || self.loader.settled_count() != self.settled_seen
            || raw_changed
    }

    /// Prepares the primary viewer pane (`id = 0`) for rendering into `(w, h)`.
    pub fn prepare(&mut self, view: &ViewerView, viewport_px: (f32, f32)) -> ViewerFrameStats {
        self.prepare_rect(view, [0.0, 0.0, viewport_px.0, viewport_px.1])
    }

    /// Prepares the primary viewer pane (`id = 0`), accepting the full
    /// render-target viewport rectangle `[x, y, w, h]`.
    pub fn prepare_rect(&mut self, view: &ViewerView, viewport_rect: [f32; 4]) -> ViewerFrameStats {
        self.prepare_viewport_inner(0, view, viewport_rect, true, None)
    }

    /// Prepares the primary viewer pane (`id = 0`) with an explicit hero-rect /
    /// backdrop-alpha [`TransitionOverride`].
    pub fn prepare_rect_with_override(
        &mut self,
        view: &ViewerView,
        viewport_rect: [f32; 4],
        transition: Option<TransitionOverride>,
    ) -> ViewerFrameStats {
        self.prepare_viewport_inner(0, view, viewport_rect, true, transition.map(TransitionSpec::Override))
    }

    /// Prepares the primary viewer pane (`id = 0`) for one frame of a Grid ↔ Viewer
    /// hero-zoom transition, resolving the target fitted rect against the active
    /// photograph (or frame-0 stand-in thumbnail).
    pub fn prepare_rect_with_transition(
        &mut self,
        view: &ViewerView,
        viewport_rect: [f32; 4],
        params: HeroTransitionParams,
    ) -> ViewerFrameStats {
        self.prepare_viewport_inner(0, view, viewport_rect, true, Some(TransitionSpec::Hero(params)))
    }
}

/// The viewer as a [`mirume_gpu::Layer`] on a window's render thread.
pub struct ViewerLayer {
    renderer: ViewerRenderer,
    slot: ViewSlot,
    drawn_serial: u64,
    magnifier_override: Option<Option<MagnifierRequest>>,
    prepared_magnifier_override: Option<Option<MagnifierRequest>>,
}

impl ViewerLayer {
    pub fn new(renderer: ViewerRenderer, slot: ViewSlot) -> Self {
        Self {
            renderer,
            slot,
            drawn_serial: 0,
            magnifier_override: None,
            prepared_magnifier_override: None,
        }
    }

    pub fn renderer(&self) -> &ViewerRenderer {
        &self.renderer
    }

    pub fn renderer_mut(&mut self) -> &mut ViewerRenderer {
        &mut self.renderer
    }

    pub fn invalidate_standins(&mut self, ids: &[i64]) {
        self.renderer.invalidate_standins(ids);
    }

    pub fn clear_caches(&mut self) {
        self.renderer.clear_caches();
    }

    pub fn poll_thumb_readback(&mut self) {
        self.renderer.poll_thumb_readback();
    }

    pub fn has_pending_thumb_readback(&self) -> bool {
        self.renderer.has_pending_thumb_readback()
    }

    pub fn histogram_slot(&self) -> HistogramSlot {
        self.renderer.histogram_slot()
    }

    pub fn pointer_sample_slot(&self) -> PointerSampleSlot {
        self.renderer.pointer_sample_slot()
    }

    pub fn as_shot_wb_slot(&self) -> AsShotWbSlot {
        self.renderer.as_shot_wb_slot()
    }

    pub fn monochrome_slot(&self) -> MonochromeSlot {
        self.renderer.monochrome_slot()
    }

    pub fn image_size_slot(&self) -> ImageSizeSlot {
        self.renderer.image_size_slot()
    }

    pub fn slot(&self) -> &ViewSlot {
        &self.slot
    }

    /// Sets or clears an optional render-thread magnifier override (e.g. from
    /// `LayerHandle::set_magnifier`).
    ///
    /// - `None`: use `ViewerView::magnifier` from the published view slot.
    /// - `Some(req)`: override `ViewerView::magnifier` with `req`.
    pub fn set_magnifier_override(&mut self, magnifier: Option<Option<MagnifierRequest>>) {
        self.magnifier_override = magnifier;
    }

    pub fn magnifier_override(&self) -> Option<Option<MagnifierRequest>> {
        self.magnifier_override
    }

    fn resolve_view<'a>(&self, view: &'a ViewerView) -> std::borrow::Cow<'a, ViewerView> {
        match self.magnifier_override {
            Some(req_opt) if view.magnifier != req_opt => {
                let mut cloned = view.clone();
                cloned.magnifier = req_opt;
                std::borrow::Cow::Owned(cloned)
            }
            _ => std::borrow::Cow::Borrowed(view),
        }
    }

    /// Prepares the viewer layer for one frame of a Grid ↔ Viewer hero-zoom
    /// transition.
    pub fn prepare_with_transition(&mut self, frame: &mirume_gpu::FrameInfo<'_>, params: HeroTransitionParams) {
        let serial = self.slot.serial();
        self.prepared_magnifier_override = self.magnifier_override;
        if let Some(view) = self.slot.latest() {
            let resolved = self.resolve_view(&view);
            self.renderer.prepare_rect_with_transition(
                resolved.as_ref(),
                [frame.viewport.x, frame.viewport.y, frame.viewport.w, frame.viewport.h],
                params,
            );
            self.drawn_serial = serial.max(view.serial);
        }
    }
}

impl mirume_gpu::Layer for ViewerLayer {
    fn prepare(&mut self, frame: &mirume_gpu::FrameInfo<'_>) {
        let serial = self.slot.serial();
        self.prepared_magnifier_override = self.magnifier_override;
        if let Some(view) = self.slot.latest() {
            let resolved = self.resolve_view(&view);
            self.renderer.prepare_rect(
                resolved.as_ref(),
                [frame.viewport.x, frame.viewport.y, frame.viewport.w, frame.viewport.h],
            );
            self.drawn_serial = serial.max(view.serial);
        }
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        self.renderer.draw(pass);
    }

    fn animating(&self) -> bool {
        self.slot.serial() != self.drawn_serial
            || self.magnifier_override != self.prepared_magnifier_override
            || self.renderer.needs_frame()
    }
}
