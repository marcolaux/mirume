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
//!   grid), synchronized [`CompareMode::SideBySide`] / [`CompareMode::Split`],
//!   non-blocking 3×3 pointer RGB/zone readback, and live graded hardware video
//!   (`VideoFrameSource` -> `Rgba16Float` -> [`DevelopEngine`]).

use std::collections::{HashMap, HashSet};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use bytemuck::{Pod, Zeroable};
use mirume_core::MediaKind;
use mirume_develop::optics::GeometryMath;
use mirume_develop::params::StageFlags;
use mirume_develop::{
    DevelopEngine, DevelopPlan, DevelopView, EditRecipe, LogInterpretation, MomentsQuality,
};
use mirume_media::log_color::LogProfile;
use mirume_raw::{CfaPattern, RawGpuPipeline, RawMeta, RawRenderParams};
use mirume_video::{ColorHookParams, GpuVideoFrame, VideoRenderer, f16_to_f32};

use crate::loader::{LoaderOptions, LoaderStats, PreviewLoader, PreviewProvider, wanted_window};
use crate::model::{
    AsShotWbSlot, CompareMode, HistogramSlot, ImageSizeSlot, MAX_COMPARE_SPLIT, MIN_COMPARE_SPLIT,
    MagnifierRequest, MonochromeSlot, PointerSample, PointerSampleSlot, RenditionKey, ViewSlot, ViewerDiagnostics,
    ViewerItem, ViewerView, ZoomMode, image_rect, interpolate_hero_transition, loupe_rect,
    loupe_zoom, multi_grid_rects,
};
use crate::raw_loader::{RawLoader, RawProvider};

pub(crate) const WGSL: &str = include_str!("viewer.wgsl");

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

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniforms {
    rect: [f32; 4],
    viewport_mode: [f32; 4],
    background: [f32; 4],
    placeholder: [f32; 4],
    /// `[zoom_scale, focus_peaking_strength, pixel_grid_enabled (0/1), backdrop_alpha (0..=1)]`
    diag_params: [f32; 4],
    /// `[flags (bit 0 = focus peaking, bit 1 = clipping), active_zones_mask, loupe_mode (0..=3), 0]`
    diag_flags: [u32; 4],
    /// `[mag_center_x, mag_center_y, mag_radius_px, mag_block_px]`
    mag_circle: [f32; 4],
    /// `[mag_norm_u, mag_norm_v, mag_uv_step_x, mag_uv_step_y]`
    mag_sample: [f32; 4],
    /// Interactive crop / straighten silhouette preview:
    /// `[cos(-angle), sin(-angle), active (0/1), outside_crop_dim]`.
    crop_rot: [f32; 4],
    /// Effective crop bounds `[x0, y0, x1, y1]` in unrotated image UV space.
    crop_rect_uv: [f32; 4],
}

impl Uniforms {
    #[allow(clippy::too_many_arguments)]
    fn from_diag(
        rect: [f32; 4],
        vp_w: f32,
        vp_h: f32,
        mode: f32,
        orient: u16,
        background: [f32; 4],
        placeholder: [f32; 4],
        zoom_scale: f32,
        diag: ViewerDiagnostics,
    ) -> Self {
        let flags = u32::from(diag.focus_peaking) | (u32::from(diag.clipping_warning) << 1);
        Self {
            rect,
            viewport_mode: [vp_w, vp_h, mode, f32::from(orient)],
            background,
            placeholder,
            diag_params: [
                zoom_scale.max(1e-4),
                diag.focus_peaking_strength.clamp(0.0, 1.0),
                if diag.pixel_grid { 1.0 } else { 0.0 },
                1.0,
            ],
            diag_flags: [flags, u32::from(diag.active_zones_mask & 0x07FF), 0, 0],
            mag_circle: [0.0; 4],
            mag_sample: [0.0; 4],
            crop_rot: [1.0, 0.0, 0.0, 1.0],
            crop_rect_uv: [0.0, 0.0, 1.0, 1.0],
        }
    }

    fn with_loupe_border(mut self) -> Self {
        self.diag_flags[2] = 1;
        self
    }

    fn with_magnifier_circle(
        mut self,
        mode: u32,
        mag_circle: [f32; 4],
        mag_sample: [f32; 4],
    ) -> Self {
        self.diag_flags[2] = mode;
        self.mag_circle = mag_circle;
        self.mag_sample = mag_sample;
        self
    }

    fn with_backdrop_alpha(mut self, alpha: f32) -> Self {
        self.diag_params[3] = if alpha.is_finite() { alpha.clamp(0.0, 1.0) } else { 1.0 };
        self
    }

    fn with_crop_preview(mut self, preview: Option<([f32; 4], [f32; 4])>) -> Self {
        if let Some((rot, rect_uv)) = preview {
            self.crop_rot = rot;
            self.crop_rect_uv = rect_uv;
        }
        self
    }
}

struct GpuEntry {
    width: u32,
    height: u32,
    orientation: u16,
    full_raw: bool,
    as_shot_wb: Option<(f64, f64)>,
    dng_warp: Option<mirume_raw::DngWarpRectilinear>,
    dng_vignette: Option<mirume_raw::DngFixVignetteRadial>,
    /// The file's own base curve (DNG `ProfileToneCurve`), for the develop engine.
    base_curve: Option<mirume_develop::base_curve::BaseLut>,
    /// A monochrome sensor's RAW: the develop engine runs no default noise reduction.
    monochrome_sensor: bool,
    /// A decoded picture whose pixels carry no colour (`DecodedImage::is_monochrome`).
    /// Says nothing about a RAW when this entry is its embedded preview.
    colourless: bool,
    texture: wgpu::Texture,
    touch: u64,
}

struct StandInEntry {
    width: u32,
    height: u32,
    is_edited: bool,
    edited_from_flag: bool,
    texture: wgpu::Texture,
    touch: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DevelopSourceKey {
    item_id: i64,
    rendition_hash: u64,
    is_raw: bool,
    full_raw: bool,
    video_seq: u64,
    log_profile: Option<LogProfile>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DevelopedKey {
    source: DevelopSourceKey,
    recipe_hash: u64,
    wb_dragging: bool,
}

struct DevelopedOutput {
    key: DevelopedKey,
    width: u32,
    height: u32,
    texture: wgpu::Texture,
}

struct VideoLinearCache {
    item_id: i64,
    seq: u64,
    log_profile: Option<LogProfile>,
    width: u32,
    height: u32,
    texture: wgpu::Texture,
}

/// Per-pane uniform buffers and prepared draw commands so concurrent panes
/// (e.g. Fit + 200% Detail) never overwrite each other's GPU state.
struct PaneSlot {
    primary_uniforms: wgpu::Buffer,
    after_uniforms: wgpu::Buffer,
    loupe_uniforms: wgpu::Buffer,
    bg_uniforms: wgpu::Buffer,
    bg_bind: wgpu::BindGroup,
    multi_uniforms: Vec<wgpu::Buffer>,
    prepared: Option<PreparedPane>,
}

struct PreparedLoupe {
    sub_rect: [f32; 4],
    bind: wgpu::BindGroup,
}

struct PreparedMultiTile {
    sub_rect: [f32; 4],
    bind: wgpu::BindGroup,
}

struct PreparedPane {
    viewport_rect: [f32; 4],
    compare: CompareMode,
    /// Image-space split divider X coordinate (relative to viewport_rect[0]) for
    /// `CompareMode::Split`, keeping the wipe glued to the image during pan/zoom.
    split_x_local_px: Option<f32>,
    primary_bind: wgpu::BindGroup,
    after_bind: Option<wgpu::BindGroup>,
    video_bind: Option<wgpu::BindGroup>,
    side_by_side_rects: Option<([f32; 4], [f32; 4])>,
    loupe: Option<PreparedLoupe>,
    multi_tiles: Vec<PreparedMultiTile>,
}

const READBACK_ROW_BYTES: u32 = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT; // 256 bytes >= 3 * 8 bytes
const READBACK_BUF_SIZE: u64 = (READBACK_ROW_BYTES * 3) as u64;
/// Minimum interval between GPU histogram dispatches while a video is actively playing (~12.5 Hz).
const VIDEO_HISTOGRAM_MIN_INTERVAL: Duration = Duration::from_millis(80);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReadbackState {
    Idle,
    Mapping,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PointerTexFormat {
    Rgba16Float,
    Rgba8Srgb,
    Bgra8Srgb,
}

impl PointerTexFormat {
    fn from_wgpu(fmt: wgpu::TextureFormat) -> Self {
        match fmt {
            wgpu::TextureFormat::Rgba16Float => Self::Rgba16Float,
            wgpu::TextureFormat::Bgra8UnormSrgb | wgpu::TextureFormat::Bgra8Unorm => Self::Bgra8Srgb,
            _ => Self::Rgba8Srgb,
        }
    }
}

struct PointerReadbackSlot {
    buffer: wgpu::Buffer,
    state: ReadbackState,
    ready: Arc<AtomicBool>,
    ok: Arc<AtomicBool>,
    tex_format: PointerTexFormat,
    width: u32,
    height: u32,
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
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("viewer"),
            source: wgpu::ShaderSource::Wgsl(WGSL.into()),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("viewer"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("viewer preview"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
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

    /// Injects a decoded GPU video frame for `item_id` (useful for custom video
    /// pipelines and deterministic headless GPU tests).
    pub fn inject_video_frame(&mut self, item_id: i64, frame: GpuVideoFrame) {
        self.active_video_id = Some(item_id);
        self.active_video_frame = Some(frame);
        self.video_frame_seq = self.video_frame_seq.wrapping_add(1).max(1);
        self.uploads += 1;
    }

    /// Waits for any in-flight 3×3 pointer readback to complete and publishes the
    /// result into [`Self::pointer_sample_slot`] (for deterministic tests).
    pub fn flush_pointer_sample(&mut self) -> Option<PointerSample> {
        let _ = self.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None });
        self.harvest_pointer_readbacks();
        self.pointer_sample_slot.latest()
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

    /// Prepares a secondary viewer pane (`id != 0`, e.g. synchronized 100% detail
    /// pane or picture-in-picture loupe) in the same 120 Hz frame.
    ///
    /// Shares the preview/RAW GPU cache and the developed `Rgba16Float` output
    /// texture with the primary pane so [`DevelopEngine`] only runs once when
    /// multiple panes view the same `(item_id, rendition_hash, recipe_hash)`.
    pub fn prepare_secondary_viewport(
        &mut self,
        id: u64,
        view: &ViewerView,
        viewport_rect: [f32; 4],
    ) -> ViewerFrameStats {
        self.prepare_viewport_inner(id, view, viewport_rect, false, None)
    }

    fn prepare_viewport_inner(
        &mut self,
        pane_id: u64,
        view: &ViewerView,
        viewport_rect: [f32; 4],
        is_primary: bool,
        transition: Option<TransitionSpec>,
    ) -> ViewerFrameStats {
        // Before harvesting any completed histogram readback, invalidate stale in-flight
        // histograms if the primary pane has switched to a different active photo.
        if is_primary {
            let next_rkey = if view.multi_items.len() >= 2 {
                None
            } else {
                view.current
                    .and_then(|i| view.items.get(i))
                    .map(ViewerItem::rendition_key)
            };
            if self.active_rkey.is_some() && next_rkey != self.active_rkey {
                self.invalidate_in_flight_histogram();
            }
        }

        // Non-blocking harvest of any completed 3×3 pointer or double-buffered histogram readback.
        let _ = self.device.poll(wgpu::PollType::Poll);
        self.harvest_pointer_readbacks();
        self.harvest_histogram_readback();

        if is_primary {
            self.settled_seen = self.loader.settled_count();
            self.raw_settled_seen = self.raw_loader.as_ref().map_or(0, RawLoader::settled_count);
        }
        self.clock += 1;

        let vp_w = viewport_rect[2].max(1.0);
        let vp_h = viewport_rect[3].max(1.0);
        let bg = view.background.linear_rgba();
        let compare = view.compare.clamped();
        let diag = view.diagnostics;
        self.video.set_background(bg);

        if !self.panes.contains_key(&pane_id) {
            let slot = make_pane_slot(&self.device, &self.pipeline, &self.sampler, &self.fallback_tex);
            self.panes.insert(pane_id, slot);
        }

        if is_primary && !self.items_seen.as_ref().is_some_and(|seen| Arc::ptr_eq(seen, &view.items)) {
            self.loader.clear_failed();
            if let Some(rl) = &self.raw_loader {
                rl.clear_failed();
            }
            self.standin_misses.clear();
            self.edited_thumb_checked.clear();
            self.items_seen = Some(Arc::clone(&view.items));
        }

        // Multi-image comparison mode when 2+ items are supplied.
        if view.multi_items.len() >= 2 {
            return self.prepare_multi_pane(pane_id, view, viewport_rect, is_primary, bg);
        }

        let Some(cur_idx) = view.current.filter(|&i| i < view.items.len()) else {
            if is_primary {
                self.active_id = None;
                self.active_rkey = None;
                self.active_video_id = None;
                self.active_video_frame = None;
                self.video_linear_cache = None;
                self.video_playing = false;
                self.pending = false;
                self.hist_min_valid_tag = self.hist_next_tag.wrapping_add(1);
                self.hist_in_flight.clear();
                self.last_video_histogram_at = None;
                if self.histogram_key.take().is_some() {
                    self.histogram.set(None);
                }
                self.loader.set_wanted(&[]);
                if let Some(rl) = &self.raw_loader {
                    rl.set_active(None);
                }
                self.image_size_slot.set(None);
                self.pointer_sample_slot.set(None);
                self.as_shot_wb_slot.set(None);
                self.monochrome_slot.set(None);
            }
            let (backdrop_alpha, _) = resolve_transition(transition, (vp_w, vp_h), view.zoom, viewport_rect);
            self.write_pane_bg(pane_id, vp_w, vp_h, bg, backdrop_alpha);
            let u = Uniforms::from_diag([0.0; 4], vp_w, vp_h, 0.0, 1, bg, self.options.colors.placeholder, 1.0, diag)
                .with_backdrop_alpha(backdrop_alpha);
            self.store_simple_pane(pane_id, viewport_rect, compare, u, None, None);
            let st = ViewerFrameStats {
                active_id: None,
                ready: false,
                full_raw: false,
                video_active: false,
                image_size: None,
                gpu_cached: self.gpu_cache.len(),
                uploads: self.uploads,
                histogram_computes: self.histogram_computes,
            };
            if is_primary {
                self.stats = st;
            }
            return st;
        };

        let wanted = wanted_window(
            &view.items,
            cur_idx,
            view.direction,
            self.options.loader.prefetch_ahead,
            self.options.loader.prefetch_behind,
        );
        if is_primary {
            self.loader.set_wanted(&wanted);
        }

        let active_item = &view.items[cur_idx];
        let active_id = active_item.id;
        let active_rkey = active_item.rendition_key();
        if is_primary {
            self.active_id = Some(active_id);
            self.active_rkey = Some(active_rkey);
        }

        // Live video path (supports zero-copy direct draw OR Rgba16Float -> DevelopEngine live grading).
        if active_item.kind == MediaKind::Video {
            if is_primary {
                self.as_shot_wb_slot.set(None);
                self.monochrome_slot.set(None);
            }
            if let Some(src) = &view.video_source {
                if self.active_video_id != Some(active_id) {
                    self.active_video_id = Some(active_id);
                    self.active_video_frame = None;
                    self.video_linear_cache = None;
                }
                if let Some(new_frame) = self.video.poll_source(src) {
                    self.active_video_frame = Some(new_frame);
                    self.video_frame_seq = self.video_frame_seq.wrapping_add(1).max(1);
                    self.uploads += 1;
                }
                if is_primary {
                    self.video_playing = src.needs_poll();
                }
            } else if is_primary {
                self.video_playing = false;
            }

            if self.active_video_id == Some(active_id) && self.active_video_frame.is_some() {
                let (vw, vh) = {
                    let vf = self.active_video_frame.as_ref().expect("video frame present");
                    let (dw, dh) = vf.display_dimensions();
                    (dw.max(1), dh.max(1))
                };
                let effective_log = effective_video_log_profile(view);
                let eff_recipe = effective_video_recipe(view);
                let need_develop = (!eff_recipe.is_visually_neutral() || view.mask_overlay_layer.is_some())
                    && compare != CompareMode::Before;
                // Preserve zero-copy direct video playback on mouse hover (`view.pointer_uv.is_some()`):
                // pointer readouts sample a tiny 3×3 probe directly instead of forcing a 4K linear copy
                // and `DevelopEngine` reload.
                let need_linear = need_develop
                    || view.crop_editing
                    || transition.is_some()
                    || diag.any_overlay_active()
                    || diag.loupe_enabled
                    || view.magnifier.is_some()
                    || matches!(compare, CompareMode::Split { .. } | CompareMode::SideBySide)
                    || view.want_histogram;

                let out_video_size = if !need_linear {
                    self.write_pane_bg(pane_id, vp_w, vp_h, bg, 1.0);
                    let rect = image_rect(vw as f32, vh as f32, vp_w, vp_h, view.zoom);
                    let hook = ColorHookParams { log_profile: effective_log, ..Default::default() };
                    // Submit the tiny 3×3 zero-copy video pointer probe BEFORE updating
                    // `VideoRenderer`'s shared uniform buffer for the main display bind group.
                    if is_primary {
                        if let Some(puv) = view.pointer_uv {
                            self.enqueue_video_zero_copy_pointer_sample(puv, (vw, vh), &hook);
                        } else {
                            self.pointer_sample_slot.set(None);
                        }
                    }
                    let vbind = {
                        let vf = self.active_video_frame.as_ref().expect("video frame present");
                        self.video.prepare_bind_group(
                            vf,
                            &hook,
                            (vp_w.round() as u32, vp_h.round() as u32),
                            Some(rect),
                        )
                    };
                    let u = Uniforms::from_diag(
                        rect,
                        vp_w,
                        vp_h,
                        0.0,
                        1,
                        bg,
                        self.options.colors.placeholder,
                        rect[2] / (vw as f32),
                        diag,
                    );
                    self.store_simple_pane(pane_id, viewport_rect, compare, u, None, Some(vbind));
                    (vw, vh)
                } else {
                    // Render current video frame into a cached Rgba16Float linear texture.
                    self.ensure_video_linear_texture(active_id, effective_log);
                    let (tw, th) = self
                        .video_linear_cache
                        .as_ref()
                        .map_or((vw, vh), |c| (c.width, c.height));
                    let source_key = DevelopSourceKey {
                        item_id: active_id,
                        rendition_hash: active_rkey.hash64(),
                        is_raw: false,
                        full_raw: false,
                        video_seq: self.video_frame_seq,
                        log_profile: effective_log,
                    };
                    let has_dev = self.ensure_developed_for_video(source_key, view, &eff_recipe, need_develop);
                    let use_dev = need_develop && has_dev;
                    let after_dims = if use_dev {
                        GeometryMath::output_size(eff_recipe.geometry.as_ref(), (tw, th))
                    } else {
                        (tw, th)
                    };
                    let reported = if use_dev {
                        GeometryMath::output_size(eff_recipe.geometry.as_ref(), (vw, vh))
                    } else {
                        (vw, vh)
                    };
                    let (backdrop_alpha, hero_rect_local) = resolve_transition(
                        transition,
                        (after_dims.0 as f32, after_dims.1 as f32),
                        view.zoom,
                        viewport_rect,
                    );
                    self.write_pane_bg(pane_id, vp_w, vp_h, bg, backdrop_alpha);
                    let pane_compare = if hero_rect_local.is_some()
                        && matches!(compare, CompareMode::Split { .. } | CompareMode::SideBySide)
                    {
                        CompareMode::Off
                    } else {
                        compare
                    };
                    let pane_diag = if hero_rect_local.is_some() {
                        ViewerDiagnostics { loupe_enabled: false, ..diag }
                    } else {
                        diag
                    };
                    self.prepare_textured_pane(
                        pane_id,
                        viewport_rect,
                        (tw, th),
                        after_dims,
                        1,
                        view,
                        pane_compare,
                        bg,
                        pane_diag,
                        TextureOrigin::VideoLinear,
                        use_dev,
                        backdrop_alpha,
                        hero_rect_local,
                        true,
                    );
                    if is_primary {
                        if let Some(puv) = view.pointer_uv {
                            self.enqueue_pointer_sample(
                                puv,
                                1,
                                TextureOrigin::VideoLinear,
                                use_dev && compare != CompareMode::Before,
                            );
                        } else {
                            self.pointer_sample_slot.set(None);
                        }
                    }
                    reported
                };

                if is_primary {
                    self.pending = false;
                    if let Some(rl) = &self.raw_loader {
                        rl.set_active(None);
                    }
                    self.image_size_slot.set(Some(out_video_size));
                }
                let st = ViewerFrameStats {
                    active_id: Some(active_id),
                    ready: true,
                    full_raw: false,
                    video_active: true,
                    image_size: Some(out_video_size),
                    gpu_cached: self.gpu_cache.len(),
                    uploads: self.uploads,
                    histogram_computes: self.histogram_computes,
                };
                if is_primary {
                    self.stats = st;
                }
                return st;
            }
        } else if is_primary {
            self.active_video_id = None;
            self.active_video_frame = None;
            self.video_linear_cache = None;
            self.video_playing = false;
        }

        // Still / RAW progressive path: upload embedded/decoded preview immediately.
        if !self.gpu_cache.contains_key(&active_rkey)
            && let Some(loaded) = self.loader.get_rendition(active_rkey)
        {
            self.upload_entry(active_rkey, &loaded.image);
            self.standin_cache.remove(&active_rkey);
        }

        // Progressive RAW full-render upgrade for the active RAW rendition only
        // (never overwrites a companion Image rendition sharing the same `id`).
        if let Some(rl) = &self.raw_loader {
            if is_primary {
                rl.set_active(Some(active_item));
            }
            let already_full = self.gpu_cache.get(&active_rkey).is_some_and(|e| e.full_raw);
            if !already_full
                && active_item.kind == MediaKind::Raw
                && let Some(loaded_raw) = rl.take_or_get_loaded_rendition(active_rkey)
                && let Some(pipe) = &self.raw_pipe
                && let Ok(tex) = pipe.render_with_device_and_guide(
                    &self.device,
                    &self.queue,
                    &loaded_raw.frame,
                    &RawRenderParams::from_meta(&loaded_raw.frame.meta),
                    Some(&loaded_raw.highlight_guide),
                )
            {
                let raw_frame = &loaded_raw.frame;
                let (rw, rh) = raw_frame.meta.output_size();
                let orient = if (2..=8).contains(&raw_frame.meta.orientation) {
                    raw_frame.meta.orientation
                } else {
                    active_item.orientation.unwrap_or(1).clamp(1, 8)
                };
                let as_shot_wb = raw_as_shot_kelvin_tint(&raw_frame.meta);
                self.gpu_cache.insert(
                    active_rkey,
                    GpuEntry {
                        width: rw,
                        height: rh,
                        orientation: orient,
                        full_raw: true,
                        as_shot_wb,
                        dng_warp: raw_frame.meta.dng_warp.clone(),
                        dng_vignette: raw_frame.meta.dng_vignette.clone(),
                        base_curve: raw_frame
                            .meta
                            .profile_tone_curve
                            .as_deref()
                            .and_then(mirume_develop::base_curve::from_profile_points),
                        monochrome_sensor: matches!(raw_frame.meta.cfa, CfaPattern::Monochrome),
                        colourless: false,
                        texture: tex,
                        touch: self.clock,
                    },
                );
                self.standin_cache.remove(&active_rkey);
                self.uploads += 1;
                self.evict_gpu_cache(active_rkey);
            }
        }

        if is_primary {
            let entry = self.gpu_cache.get(&active_rkey);
            if active_item.kind == MediaKind::Raw {
                self.as_shot_wb_slot.set(entry.and_then(|e| e.as_shot_wb));
                // Only the unpacked RAW knows its sensor; its embedded preview does not.
                let mono = entry.filter(|e| e.full_raw).map(|e| e.monochrome_sensor);
                self.monochrome_slot.set(mono.map(|m| (active_id, MediaKind::Raw, m)));
            } else {
                self.as_shot_wb_slot.set(None);
                self.monochrome_slot.set(entry.map(|e| (active_id, active_item.kind, e.colourless)));
            }
        }

        // Warm at most one ready neighbour preview per frame into the GPU cache.
        if is_primary {
            for neighbor in wanted.iter().skip(1) {
                let nrkey = neighbor.rendition_key();
                if !self.gpu_cache.contains_key(&nrkey)
                    && let Some(loaded) = self.loader.get_rendition(nrkey)
                {
                    self.upload_entry(nrkey, &loaded.image);
                    self.standin_cache.remove(&nrkey);
                    break;
                }
            }
        }

        // If the real preview/RAW isn't in `gpu_cache` yet, try the fast thumbnail
        // stand-in provider once per rendition so frame 0 shows the photo instead of
        // a blank grey 3:2 box.
        if !self.gpu_cache.contains_key(&active_rkey)
            && !self.standin_cache.contains_key(&active_rkey)
            && !self.standin_misses.contains(&active_rkey)
            && let Some(provider) = self.standin_provider.clone()
        {
            if let Some(thumb) = provider.load_thumb(active_item) {
                self.upload_standin(active_rkey, &thumb);
            } else {
                if self.standin_misses.len() >= 128 {
                    self.standin_misses.clear();
                }
                self.standin_misses.insert(active_rkey);
            }
        }

        let (ready, full_raw, image_size, develop_pending) = if let Some(entry) = self.gpu_cache.get_mut(&active_rkey) {
            entry.touch = self.clock;
            let orient = entry.orientation;
            let (dw, dh) = if matches!(orient, 5..=8) {
                (entry.height, entry.width)
            } else {
                (entry.width, entry.height)
            };
            let is_full = entry.full_raw;
            let is_mono = entry.monochrome_sensor;
            let has_dng = entry.dng_warp.is_some() || entry.dng_vignette.is_some();
            let (ew, eh) = (entry.width, entry.height);

            let eff_recipe = effective_still_recipe(view);
            // Scene-linear full RAW frames always run through `DevelopEngine` when
            // `BaseCharacteristics` (default `BaseToneCurve::Auto`) or DNG optics apply,
            // matching export parity and avoiding a sudden jump on the first slider move.
            let raw_needs_base = is_full
                && StageFlags::from_recipe_with_source(&eff_recipe, has_dng, true, is_mono).uses_extended_pipeline();
            let need_develop = (!eff_recipe.is_visually_neutral() || raw_needs_base || view.mask_overlay_layer.is_some())
                && compare != CompareMode::Before;
            let source_key = DevelopSourceKey {
                item_id: active_id,
                rendition_hash: active_rkey.hash64(),
                is_raw: active_item.kind == MediaKind::Raw,
                full_raw: is_full,
                video_seq: 0,
                log_profile: None,
            };
            let (has_dev, dev_pending) = self.ensure_developed_for_still(
                source_key,
                active_rkey,
                active_item,
                ew,
                eh,
                orient,
                view,
                &eff_recipe,
                need_develop,
            );
            let use_dev = need_develop && has_dev;
            // In Before / Split / Side-by-Side compare modes on a full RAW, render the
            // unedited default base (`BaseToneCurve::Auto` + DNG optics) once so "Before"
            // shows the unedited developed RAW rather than un-curved raw sensor linear data.
            let need_raw_before = is_full
                && matches!(compare, CompareMode::Before | CompareMode::Split { .. } | CompareMode::SideBySide);
            let use_raw_before = need_raw_before
                && self.ensure_raw_base_for_still(source_key, active_rkey, ew, eh, orient, view);
            let (before_origin, before_orient) = if use_raw_before {
                (TextureOrigin::RawBase, 1)
            } else {
                (TextureOrigin::Still(active_rkey), orient)
            };
            let after_dims = if use_dev {
                GeometryMath::output_size(eff_recipe.geometry.as_ref(), (dw, dh))
            } else {
                (dw, dh)
            };

            let (backdrop_alpha, hero_rect_local) = resolve_transition(
                transition,
                (after_dims.0 as f32, after_dims.1 as f32),
                view.zoom,
                viewport_rect,
            );
            self.write_pane_bg(pane_id, vp_w, vp_h, bg, backdrop_alpha);
            let pane_compare = if hero_rect_local.is_some()
                && matches!(compare, CompareMode::Split { .. } | CompareMode::SideBySide)
            {
                CompareMode::Off
            } else {
                compare
            };
            let pane_diag = if hero_rect_local.is_some() {
                ViewerDiagnostics { loupe_enabled: false, ..diag }
            } else {
                diag
            };

            self.prepare_textured_pane(
                pane_id,
                viewport_rect,
                (dw, dh),
                after_dims,
                before_orient,
                view,
                pane_compare,
                bg,
                pane_diag,
                before_origin,
                use_dev,
                backdrop_alpha,
                hero_rect_local,
                true,
            );

            if is_primary {
                if let Some(puv) = view.pointer_uv {
                    self.enqueue_pointer_sample(
                        puv,
                        before_orient,
                        before_origin,
                        use_dev && compare != CompareMode::Before,
                    );
                } else {
                    self.pointer_sample_slot.set(None);
                }
            }

            (true, is_full, Some(after_dims), dev_pending)
        } else if let Some(standin) = self.standin_cache.get_mut(&active_rkey) {
            standin.touch = self.clock;
            let (sw, sh) = (standin.width, standin.height);
            let (backdrop_alpha, hero_rect_local) = resolve_transition(
                transition,
                (sw as f32, sh as f32),
                ZoomMode::Fit,
                viewport_rect,
            );
            self.write_pane_bg(pane_id, vp_w, vp_h, bg, backdrop_alpha);
            if !is_primary && !self.loader.is_failed_rendition(active_rkey) {
                self.loader.request_priority(active_item.clone());
            }
            self.prepare_textured_pane(
                pane_id,
                viewport_rect,
                (sw, sh),
                (sw, sh),
                1,
                view,
                CompareMode::Off,
                bg,
                ViewerDiagnostics::default(),
                TextureOrigin::StandIn(active_rkey),
                false,
                backdrop_alpha,
                hero_rect_local,
                false,
            );
            (false, false, None, false)
        } else {
            let fallback_dims = match transition {
                Some(TransitionSpec::Hero(p)) => (p.from_rect_px[2].max(1.0), p.from_rect_px[3].max(1.0)),
                _ => (3.0, 2.0),
            };
            let (backdrop_alpha, hero_rect_local) =
                resolve_transition(transition, fallback_dims, ZoomMode::Fit, viewport_rect);
            self.write_pane_bg(pane_id, vp_w, vp_h, bg, backdrop_alpha);
            let rect = hero_rect_local.unwrap_or_else(|| {
                let pw = (vp_w * 0.5).min(vp_h * 0.75);
                let ph = pw * (2.0 / 3.0);
                [(vp_w - pw) * 0.5, (vp_h - ph) * 0.5, pw, ph]
            });
            let u = Uniforms::from_diag(rect, vp_w, vp_h, 1.0, 1, bg, self.options.colors.placeholder, 1.0, diag)
                .with_backdrop_alpha(backdrop_alpha);
            self.store_simple_pane(pane_id, viewport_rect, compare, u, None, None);
            if !is_primary && !self.loader.is_failed_rendition(active_rkey) {
                self.loader.request_priority(active_item.clone());
            }
            (false, false, None, false)
        };

        let raw_pending = active_item.kind == MediaKind::Raw
            && !full_raw
            && self.raw_loader.as_ref().is_some_and(|r| r.is_pending_rendition(active_rkey));
        let preview_failed = self.loader.is_failed_rendition(active_rkey);
        if is_primary {
            self.pending = ((!ready || develop_pending) && !preview_failed) || raw_pending;
            self.image_size_slot.set(image_size);
        } else if (!ready && !preview_failed) || develop_pending {
            self.pending = true;
        }
        let st = ViewerFrameStats {
            active_id: Some(active_id),
            ready,
            full_raw,
            video_active: false,
            image_size,
            gpu_cached: self.gpu_cache.len(),
            uploads: self.uploads,
            histogram_computes: self.histogram_computes,
        };
        if is_primary {
            self.stats = st;
        }
        st
    }

    fn prepare_multi_pane(
        &mut self,
        pane_id: u64,
        view: &ViewerView,
        viewport_rect: [f32; 4],
        is_primary: bool,
        bg: [f32; 4],
    ) -> ViewerFrameStats {
        const MAX_MULTI_UPLOADS_PER_FRAME: usize = 4;
        const MAX_MULTI_STANDINS_PER_FRAME: usize = 8;

        let vp_w = viewport_rect[2].max(1.0);
        let vp_h = viewport_rect[3].max(1.0);
        let pane_x0 = viewport_rect[0];
        let pane_y0 = viewport_rect[1];
        let pane_x1 = pane_x0 + vp_w;
        let pane_y1 = pane_y0 + vp_h;

        let layout = multi_grid_rects(
            view.multi_items.len(),
            viewport_rect,
            view.multi_pad_top_px,
            view.multi_pad_bottom_px,
            view.multi_pad_side_px,
            view.multi_gap_px,
            view.multi_min_cell_px,
            view.multi_scroll_px,
        );

        let mut visible: Vec<(usize, [f32; 4], [f32; 4])> = Vec::new();
        for (idx, &cell) in layout.cells.iter().enumerate() {
            if cell[1] + cell[3] <= pane_y0
                || cell[1] >= pane_y1
                || cell[0] + cell[2] <= pane_x0
                || cell[0] >= pane_x1
            {
                continue;
            }
            let vx0 = cell[0].max(pane_x0).floor();
            let vy0 = cell[1].max(pane_y0).floor();
            let vx1 = (cell[0] + cell[2]).min(pane_x1).ceil();
            let vy1 = (cell[1] + cell[3]).min(pane_y1).ceil();
            let vw = (vx1 - vx0).max(0.0);
            let vh = (vy1 - vy0).max(0.0);
            if vw < 1.0 || vh < 1.0 {
                continue;
            }
            visible.push((idx, cell, [vx0, vy0, vw, vh]));
        }

        let mut protected_rkeys: HashSet<RenditionKey> = HashSet::with_capacity(visible.len());
        for &(idx, _, _) in &visible {
            let rkey = view.multi_items[idx].rendition_key();
            protected_rkeys.insert(rkey);
            if let Some(e) = self.gpu_cache.get_mut(&rkey) {
                e.touch = self.clock;
            }
            if let Some(s) = self.standin_cache.get_mut(&rkey) {
                s.touch = self.clock;
            }
        }
        let gpu_floor = visible.len().min(32).max(self.options.gpu_cache_slots);
        let standin_floor = 8usize.max(visible.len().min(64));

        if is_primary {
            self.active_id = view.multi_items.first().map(|i| i.id);
            self.active_rkey = view.multi_items.first().map(ViewerItem::rendition_key);
            self.active_video_id = None;
            self.active_video_frame = None;
            self.video_linear_cache = None;
            self.video_playing = false;
            self.hist_min_valid_tag = self.hist_next_tag.wrapping_add(1);
            self.hist_in_flight.clear();
            self.last_video_histogram_at = None;
            if self.histogram_key.take().is_some() {
                self.histogram.set(None);
            }
            if let Some(rl) = &self.raw_loader {
                rl.set_active(None);
            }
            self.image_size_slot.set(None);
            self.pointer_sample_slot.set(None);
            self.as_shot_wb_slot.set(None);
            self.monochrome_slot.set(None);
        }

        let mut wanted_for_loader: Vec<ViewerItem> = Vec::new();
        let mut preview_uploads = 0usize;
        let mut standin_uploads = 0usize;
        let mut gpu_eligible_used = 0usize;
        let mut any_waiting_preview = false;
        let mut any_more_standins = false;
        let mut ready_count = 0usize;

        for &(idx, _, _) in &visible {
            let item = &view.multi_items[idx];
            let rkey = item.rendition_key();
            let flagged_edited = view.multi_edited_ids.contains(&item.id);

            // If an entry was cached as edited solely via `multi_edited_ids` and that flag
            // was cleared (e.g. edits reset), drop it so the unedited preview takes over.
            if !flagged_edited
                && self
                    .standin_cache
                    .get(&rkey)
                    .is_some_and(|s| s.is_edited && s.edited_from_flag)
            {
                self.standin_cache.remove(&rkey);
            }

            let mut has_edited_standin = self.standin_cache.get(&rkey).is_some_and(|s| s.is_edited);
            if !has_edited_standin && let Some(provider) = self.standin_provider.clone() {
                if flagged_edited {
                    if !self.standin_misses.contains(&rkey) {
                        if standin_uploads < MAX_MULTI_STANDINS_PER_FRAME {
                            let img = provider.load_edited_thumb(item).or_else(|| provider.load_thumb(item));
                            if let Some(thumb) = img {
                                self.upload_standin_protected(
                                    rkey,
                                    &thumb,
                                    true,
                                    true,
                                    &protected_rkeys,
                                    standin_floor,
                                );
                                standin_uploads += 1;
                                has_edited_standin =
                                    self.standin_cache.get(&rkey).is_some_and(|s| s.is_edited);
                            } else {
                                if self.standin_misses.len() >= 256 {
                                    self.standin_misses.clear();
                                }
                                self.standin_misses.insert(rkey);
                            }
                        } else {
                            any_more_standins = true;
                        }
                    }
                } else if !self.edited_thumb_checked.contains(&rkey) {
                    if standin_uploads < MAX_MULTI_STANDINS_PER_FRAME {
                        if let Some(thumb) = provider.load_edited_thumb(item) {
                            self.upload_standin_protected(
                                rkey,
                                &thumb,
                                true,
                                false,
                                &protected_rkeys,
                                standin_floor,
                            );
                            standin_uploads += 1;
                            has_edited_standin =
                                self.standin_cache.get(&rkey).is_some_and(|s| s.is_edited);
                        }
                        if self.edited_thumb_checked.len() >= 512 {
                            self.edited_thumb_checked.clear();
                        }
                        self.edited_thumb_checked.insert(rkey);
                    } else {
                        any_more_standins = true;
                    }
                }
            }

            if has_edited_standin {
                ready_count += 1;
                continue;
            }

            if self.gpu_cache.contains_key(&rkey) {
                gpu_eligible_used += 1;
                ready_count += 1;
                continue;
            }

            if gpu_eligible_used < gpu_floor {
                gpu_eligible_used += 1;
                if let Some(loaded) = self.loader.get_rendition(rkey) {
                    if preview_uploads < MAX_MULTI_UPLOADS_PER_FRAME {
                        self.upload_entry_protected(rkey, &loaded.image, &protected_rkeys, gpu_floor);
                        self.standin_cache.remove(&rkey);
                        preview_uploads += 1;
                        ready_count += 1;
                        continue;
                    }
                    any_waiting_preview = true;
                } else if !self.loader.is_failed_rendition(rkey) {
                    wanted_for_loader.push(item.clone());
                    any_waiting_preview = true;
                }
            }

            // Fast stand-in thumbnail while PreviewLoader decodes (or beyond gpu_floor).
            if !self.standin_cache.contains_key(&rkey)
                && !self.standin_misses.contains(&rkey)
                && let Some(provider) = self.standin_provider.clone()
            {
                if standin_uploads < MAX_MULTI_STANDINS_PER_FRAME {
                    if let Some(thumb) = provider.load_thumb(item) {
                        self.upload_standin_protected(
                            rkey,
                            &thumb,
                            false,
                            false,
                            &protected_rkeys,
                            standin_floor,
                        );
                        standin_uploads += 1;
                    } else {
                        if self.standin_misses.len() >= 256 {
                            self.standin_misses.clear();
                        }
                        self.standin_misses.insert(rkey);
                    }
                } else {
                    any_more_standins = true;
                }
            }
        }

        if is_primary {
            self.loader.set_wanted(&wanted_for_loader);
        }

        self.write_pane_bg(pane_id, vp_w, vp_h, bg, 1.0);
        let placeholder_col = self.options.colors.placeholder;

        let slot = self.panes.get_mut(&pane_id).expect("pane allocated");
        while slot.multi_uniforms.len() < visible.len() {
            slot.multi_uniforms.push(make_uniform_buffer(&self.device, "viewer multi tile uniforms"));
        }

        let mut multi_tiles = Vec::with_capacity(visible.len());
        for (tile_i, &(idx, cell, vis_rect)) in visible.iter().enumerate() {
            let rkey = view.multi_items[idx].rendition_key();
            let (tex, img_w, img_h, orient, mode) =
                if let Some(s) = self.standin_cache.get(&rkey).filter(|s| s.is_edited) {
                    (&s.texture, s.width.max(1) as f32, s.height.max(1) as f32, 1u16, 2.0f32)
                } else if let Some(e) = self.gpu_cache.get(&rkey) {
                    let (dw, dh) = if matches!(e.orientation, 5..=8) {
                        (e.height, e.width)
                    } else {
                        (e.width, e.height)
                    };
                    (&e.texture, dw.max(1) as f32, dh.max(1) as f32, e.orientation, 2.0f32)
                } else if let Some(s) = self.standin_cache.get(&rkey) {
                    (&s.texture, s.width.max(1) as f32, s.height.max(1) as f32, 1u16, 2.0f32)
                } else {
                    (&self.fallback_tex, 3.0f32, 2.0f32, 1u16, 1.0f32)
                };

            let local_img = image_rect(img_w, img_h, cell[2], cell[3], ZoomMode::Fit);
            let rect_in_vis = [
                cell[0] + local_img[0] - vis_rect[0],
                cell[1] + local_img[1] - vis_rect[1],
                local_img[2],
                local_img[3],
            ];
            let zoom_scale = (local_img[2] / img_w).min(0.5);
            let u = Uniforms::from_diag(
                rect_in_vis,
                vis_rect[2],
                vis_rect[3],
                mode,
                orient,
                bg,
                placeholder_col,
                zoom_scale,
                ViewerDiagnostics::default(),
            );
            let ubuf = &slot.multi_uniforms[tile_i];
            self.queue.write_buffer(ubuf, 0, bytemuck::bytes_of(&u));
            let bind = make_bind_group(&self.device, &self.pipeline, ubuf, &self.sampler, tex);
            multi_tiles.push(PreparedMultiTile { sub_rect: vis_rect, bind });
        }

        // Fallback background uniform if `visible` was empty.
        let u_bg = Uniforms::from_diag(
            [0.0; 4],
            vp_w,
            vp_h,
            0.0,
            1,
            bg,
            placeholder_col,
            1.0,
            ViewerDiagnostics::default(),
        );
        self.queue.write_buffer(&slot.primary_uniforms, 0, bytemuck::bytes_of(&u_bg));
        let primary_bind = make_bind_group(
            &self.device,
            &self.pipeline,
            &slot.primary_uniforms,
            &self.sampler,
            &self.fallback_tex,
        );
        slot.prepared = Some(PreparedPane {
            viewport_rect,
            compare: CompareMode::Off,
            split_x_local_px: None,
            primary_bind,
            after_bind: None,
            video_bind: None,
            side_by_side_rects: None,
            loupe: None,
            multi_tiles,
        });

        let still_loading = any_waiting_preview || any_more_standins;
        if is_primary {
            self.pending = still_loading;
        } else if still_loading {
            self.pending = true;
        }
        let st = ViewerFrameStats {
            active_id: view.multi_items.first().map(|i| i.id),
            ready: !visible.is_empty() && ready_count == visible.len(),
            full_raw: false,
            video_active: false,
            image_size: None,
            gpu_cached: self.gpu_cache.len(),
            uploads: self.uploads,
            histogram_computes: self.histogram_computes,
        };
        if is_primary {
            self.stats = st;
        }
        st
    }

    fn ensure_video_linear_texture(&mut self, item_id: i64, log_profile: Option<LogProfile>) {
        let up_to_date = self.video_linear_cache.as_ref().is_some_and(|c| {
            c.item_id == item_id && c.seq == self.video_frame_seq && c.log_profile == log_profile
        });
        if up_to_date {
            return;
        }
        let Some(vframe) = self.active_video_frame.as_ref() else { return };
        let hook = ColorHookParams { log_profile, tone_map_sdr: false, ..Default::default() };
        let src_tex = self.video.render_to_linear_texture(&self.device, &self.queue, vframe, hook);
        let size = src_tex.size();
        let reuse = self
            .video_linear_cache
            .as_ref()
            .is_some_and(|c| c.width == size.width && c.height == size.height);
        let copy_tex = if reuse {
            self.video_linear_cache.take().expect("checked reuse").texture
        } else {
            self.video_linear_allocations += 1;
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("viewer video linear copy"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_DST
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            })
        };
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("viewer video linear copy"),
        });
        enc.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                texture: src_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyTextureInfo {
                texture: &copy_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            size,
        );
        self.queue.submit([enc.finish()]);
        self.video_linear_cache = Some(VideoLinearCache {
            item_id,
            seq: self.video_frame_seq,
            log_profile,
            width: size.width,
            height: size.height,
            texture: copy_tex,
        });
    }

    fn invalidate_in_flight_histogram(&mut self) {
        self.hist_min_valid_tag = self.hist_next_tag.wrapping_add(1).max(1);
        self.hist_in_flight.clear();
        self.histogram_key = None;
    }

    fn harvest_histogram_readback(&mut self) {
        let Some(eng) = self.develop.as_mut() else { return };
        if let Some((tag, hist)) = eng.poll_histogram_readback() {
            let matched_key = self
                .hist_in_flight
                .iter()
                .find(|(t, _)| *t == tag)
                .map(|(_, k)| *k);
            self.hist_in_flight.retain(|(t, _)| *t > tag);
            if tag >= self.hist_min_valid_tag
                && tag > self.hist_published_tag
                && let Some(key) = matched_key
            {
                self.histogram.set(Some(Arc::new(hist)));
                self.histogram_key = Some(key);
                self.hist_published_tag = tag;
                self.histogram_computes += 1;
            }
        }
        if !eng.has_pending_histogram_readback() {
            self.hist_in_flight.clear();
        }
    }

    fn ensure_developed_for_video(
        &mut self,
        source_key: DevelopSourceKey,
        view: &ViewerView,
        eff_recipe: &EditRecipe,
        need_develop: bool,
    ) -> bool {
        let rhash = view_develop_hash(view, eff_recipe);
        let hhash = view_histogram_hash(view, eff_recipe);
        let hist_key = if view.want_histogram && !view.wb_dragging {
            Some((source_key, hhash))
        } else {
            None
        };
        let hist_in_flight = hist_key.is_some_and(|k| self.hist_in_flight.iter().any(|(_, fk)| *fk == k));
        let video_hist_due = !self.video_playing
            || self.histogram.latest().is_none()
            || self
                .last_video_histogram_at
                .is_none_or(|t| t.elapsed() >= VIDEO_HISTOGRAM_MIN_INTERVAL);
        let need_histogram = hist_key.is_some()
            && !hist_in_flight
            && video_hist_due
            && (hist_key != self.histogram_key || self.histogram.latest().is_none());
        let dev_key = DevelopedKey { source: source_key, recipe_hash: rhash, wb_dragging: view.wb_dragging };
        let cache_hit = self.developed_cache.as_ref().is_some_and(|d| d.key == dev_key);
        if (!need_develop || cache_hit) && !need_histogram {
            return cache_hit;
        }
        let Some(vcache) = self.video_linear_cache.as_ref() else { return false };
        let (tw, th) = (vcache.width, vcache.height);
        let eng = self
            .develop
            .get_or_insert_with(|| DevelopEngine::new(self.device.clone(), self.queue.clone()));
        sync_engine_view_context(eng, view, &mut self.last_lut_serial, &mut self.last_masks_serial);
        eng.set_is_raw(false);
        eng.set_monochrome_sensor(false);
        eng.set_as_shot_wb(None);
        eng.set_base_curve(None);
        if self.develop_loaded != Some(source_key) {
            eng.load_from_rgba16f_texture(&vcache.texture, tw, th, 1);
            eng.set_dng_opcodes(None, None);
            update_develop_loaded(
                &mut self.develop_loaded,
                &mut self.hist_min_valid_tag,
                self.hist_next_tag,
                &mut self.hist_in_flight,
                &mut self.histogram_key,
                source_key,
            );
        }
        if !eng.has_image() {
            return false;
        }
        if need_histogram
            && let Some(key) = hist_key
        {
            // Non-blocking double-buffered histogram readback on the clean developed frame.
            let tag = self.hist_next_tag.wrapping_add(1).max(1);
            eng.set_mask_overlay(mirume_develop::compositor::MaskOverlayConfig::default());
            let started = eng.begin_histogram_readback(eff_recipe, tag);
            eng.set_mask_overlay(mask_overlay_config_for_view(view));
            if started {
                self.hist_next_tag = tag;
                self.hist_in_flight.push((tag, key));
                self.last_video_histogram_at = Some(Instant::now());
            }
        }
        if need_develop && !cache_hit {
            let (out_w, out_h) = GeometryMath::output_size(eff_recipe.geometry.as_ref(), (tw, th));
            self.render_develop_cache(dev_key, out_w, out_h, eff_recipe, view.wb_dragging);
        }
        self.developed_cache.as_ref().is_some_and(|d| d.key == dev_key)
    }

    #[allow(clippy::too_many_arguments)]
    fn ensure_developed_for_still(
        &mut self,
        source_key: DevelopSourceKey,
        rkey: RenditionKey,
        active_item: &ViewerItem,
        ew: u32,
        eh: u32,
        orient: u16,
        view: &ViewerView,
        eff_recipe: &EditRecipe,
        need_develop: bool,
    ) -> (bool, bool) {
        let rhash = view_develop_hash(view, eff_recipe);
        let hhash = view_histogram_hash(view, eff_recipe);
        let hist_key = if view.want_histogram && !view.wb_dragging {
            Some((source_key, hhash))
        } else {
            None
        };
        let hist_in_flight = hist_key.is_some_and(|k| self.hist_in_flight.iter().any(|(_, fk)| *fk == k));
        let need_histogram = hist_key.is_some()
            && !hist_in_flight
            && (hist_key != self.histogram_key || self.histogram.latest().is_none());
        let dev_key = DevelopedKey { source: source_key, recipe_hash: rhash, wb_dragging: view.wb_dragging };
        let cache_hit = self.developed_cache.as_ref().is_some_and(|d| d.key == dev_key);
        if (!need_develop || cache_hit) && !need_histogram {
            return (cache_hit, false);
        }

        let eng = self
            .develop
            .get_or_insert_with(|| DevelopEngine::new(self.device.clone(), self.queue.clone()));
        let (dng_warp, dng_vig, as_shot_wb, base_curve, monochrome_sensor) = self
            .gpu_cache
            .get(&rkey)
            .map(|e| (e.dng_warp.clone(), e.dng_vignette.clone(), e.as_shot_wb, e.base_curve.clone(), e.monochrome_sensor))
            .unwrap_or((None, None, None, None, false));
        eng.set_is_raw(source_key.full_raw);
        eng.set_monochrome_sensor(source_key.full_raw && monochrome_sensor);
        eng.set_as_shot_wb(if source_key.full_raw { as_shot_wb } else { None });
        eng.set_base_curve(if source_key.full_raw { base_curve } else { None });
        if self.develop_loaded != Some(source_key) {
            let mut loaded_now = false;
            if source_key.full_raw {
                if let Some(entry) = self.gpu_cache.get(&rkey) {
                    eng.load_from_rgba16f_texture(&entry.texture, ew, eh, orient);
                    eng.set_dng_opcodes(dng_warp, dng_vig);
                    loaded_now = true;
                }
            } else if let Some(entry) = self.gpu_cache.get(&rkey) {
                // Zero-CPU-copy GPU sRGB -> linear Rgba16Float load directly from the resident preview texture!
                eng.load_from_rgba8_srgb_texture(&entry.texture, ew, eh, orient);
                eng.set_dng_opcodes(dng_warp, dng_vig);
                loaded_now = true;
            } else if let Some(loaded) = self.loader.get_rendition(rkey) {
                eng.load_rgba8_srgb(loaded.image.width, loaded.image.height, &loaded.image.rgba, orient);
                eng.set_dng_opcodes(dng_warp, dng_vig);
                loaded_now = true;
            } else {
                self.loader.request_priority(active_item.clone());
                let waiting = !self.loader.is_failed_rendition(rkey);
                return (false, waiting);
            }
            if loaded_now {
                update_develop_loaded(
                    &mut self.develop_loaded,
                    &mut self.hist_min_valid_tag,
                    self.hist_next_tag,
                    &mut self.hist_in_flight,
                    &mut self.histogram_key,
                    source_key,
                );
            }
        }
        sync_engine_view_context(eng, view, &mut self.last_lut_serial, &mut self.last_masks_serial);
        if !eng.has_image() || self.develop_loaded != Some(source_key) {
            return (false, false);
        }
        if need_histogram
            && let Some(key) = hist_key
        {
            // Non-blocking double-buffered histogram readback on the clean developed photo.
            let tag = self.hist_next_tag.wrapping_add(1).max(1);
            eng.set_mask_overlay(mirume_develop::compositor::MaskOverlayConfig::default());
            let started = eng.begin_histogram_readback(eff_recipe, tag);
            eng.set_mask_overlay(mask_overlay_config_for_view(view));
            if started {
                self.hist_next_tag = tag;
                self.hist_in_flight.push((tag, key));
            }
        }
        if need_develop && !cache_hit {
            let (dw, dh) = if matches!(orient, 5..=8) { (eh, ew) } else { (ew, eh) };
            let (out_dw, out_dh) = GeometryMath::output_size(eff_recipe.geometry.as_ref(), (dw, dh));
            self.render_develop_cache(dev_key, out_dw, out_dh, eff_recipe, view.wb_dragging);
        }
        (self.developed_cache.as_ref().is_some_and(|d| d.key == dev_key), false)
    }

    fn render_develop_cache(
        &mut self,
        dev_key: DevelopedKey,
        dw: u32,
        dh: u32,
        recipe: &EditRecipe,
        wb_dragging: bool,
    ) {
        let Some(eng) = self.develop.as_mut() else { return };
        let max_dim = self.device.limits().max_texture_dimension_2d.min(4096);
        let long = dw.max(dh).max(1);
        let (tw, th) = if long > max_dim {
            let s = f64::from(max_dim) / f64::from(long);
            (
                ((f64::from(dw) * s).round() as u32).clamp(1, max_dim),
                ((f64::from(dh) * s).round() as u32).clamp(1, max_dim),
            )
        } else {
            (dw.max(1), dh.max(1))
        };

        let reuse = self
            .developed_cache
            .as_ref()
            .is_some_and(|d| d.width == tw && d.height == th);
        let tex = if reuse {
            self.developed_cache.take().expect("checked reuse").texture
        } else {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("viewer developed rgba16f"),
                size: wgpu::Extent3d { width: tw, height: th, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            })
        };
        let tv = tex.create_view(&wgpu::TextureViewDescriptor::default());
        let quality = if wb_dragging { MomentsQuality::Drag } else { MomentsQuality::Full };
        eng.render_into_view(&tv, wgpu::TextureFormat::Rgba16Float, (tw, th), DevelopView::Fit, recipe, quality);
        self.develop_renders += 1;
        self.developed_cache = Some(DevelopedOutput { key: dev_key, width: tw, height: th, texture: tex });
    }

    fn ensure_raw_base_for_still(
        &mut self,
        source_key: DevelopSourceKey,
        rkey: RenditionKey,
        ew: u32,
        eh: u32,
        orient: u16,
        view: &ViewerView,
    ) -> bool {
        let base_key = DevelopedKey { source: source_key, recipe_hash: 0, wb_dragging: false };
        if self.raw_base_cache.as_ref().is_some_and(|d| d.key == base_key) {
            return true;
        }
        let eng = self
            .develop
            .get_or_insert_with(|| DevelopEngine::new(self.device.clone(), self.queue.clone()));
        let (dng_warp, dng_vig, as_shot_wb, base_curve, monochrome_sensor) = self
            .gpu_cache
            .get(&rkey)
            .map(|e| (e.dng_warp.clone(), e.dng_vignette.clone(), e.as_shot_wb, e.base_curve.clone(), e.monochrome_sensor))
            .unwrap_or((None, None, None, None, false));
        eng.set_is_raw(true);
        eng.set_monochrome_sensor(monochrome_sensor);
        eng.set_as_shot_wb(as_shot_wb);
        eng.set_base_curve(base_curve);
        if self.develop_loaded != Some(source_key)
            && let Some(entry) = self.gpu_cache.get(&rkey)
        {
            eng.load_from_rgba16f_texture(&entry.texture, ew, eh, orient);
            eng.set_dng_opcodes(dng_warp, dng_vig);
            update_develop_loaded(
                &mut self.develop_loaded,
                &mut self.hist_min_valid_tag,
                self.hist_next_tag,
                &mut self.hist_in_flight,
                &mut self.histogram_key,
                source_key,
            );
        }
        if !eng.has_image() || self.develop_loaded != Some(source_key) {
            return false;
        }
        let (dw, dh) = if matches!(orient, 5..=8) { (eh, ew) } else { (ew, eh) };
        let max_dim = self.device.limits().max_texture_dimension_2d.min(4096);
        let long = dw.max(dh).max(1);
        let (tw, th) = if long > max_dim {
            let s = f64::from(max_dim) / f64::from(long);
            (
                ((f64::from(dw) * s).round() as u32).clamp(1, max_dim),
                ((f64::from(dh) * s).round() as u32).clamp(1, max_dim),
            )
        } else {
            (dw.max(1), dh.max(1))
        };
        let reuse = self
            .raw_base_cache
            .as_ref()
            .is_some_and(|d| d.width == tw && d.height == th);
        let tex = if reuse {
            self.raw_base_cache.take().expect("checked reuse").texture
        } else {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("viewer raw base rgba16f"),
                size: wgpu::Extent3d { width: tw, height: th, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            })
        };
        let tv = tex.create_view(&wgpu::TextureViewDescriptor::default());
        let base_recipe = EditRecipe::default();
        eng.set_mask_overlay(mirume_develop::compositor::MaskOverlayConfig::default());
        eng.render_into_view(
            &tv,
            wgpu::TextureFormat::Rgba16Float,
            (tw, th),
            DevelopView::Fit,
            &base_recipe,
            MomentsQuality::Full,
        );
        eng.set_mask_overlay(mask_overlay_config_for_view(view));
        self.raw_base_cache = Some(DevelopedOutput { key: base_key, width: tw, height: th, texture: tex });
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_textured_pane(
        &mut self,
        pane_id: u64,
        viewport_rect: [f32; 4],
        before_dims: (u32, u32),
        after_dims: (u32, u32),
        before_orient: u16,
        view: &ViewerView,
        compare: CompareMode,
        bg: [f32; 4],
        diag: ViewerDiagnostics,
        origin: TextureOrigin,
        use_dev: bool,
        backdrop_alpha: f32,
        hero_rect_local: Option<[f32; 4]>,
        allow_loupe: bool,
    ) {
        let vp_w = viewport_rect[2].max(1.0);
        let vp_h = viewport_rect[3].max(1.0);
        let (bw, bh) = (before_dims.0.max(1) as f32, before_dims.1.max(1) as f32);
        let (aw, ah) = if use_dev {
            (after_dims.0.max(1) as f32, after_dims.1.max(1) as f32)
        } else {
            (bw, bh)
        };
        let is_standin = matches!(origin, TextureOrigin::StandIn(_));
        let placeholder = self.options.colors.placeholder;

        let before_tex = match origin {
            TextureOrigin::Still(rkey) => self.gpu_cache.get(&rkey).map(|e| &e.texture).unwrap_or(&self.fallback_tex),
            TextureOrigin::StandIn(rkey) => {
                self.standin_cache.get(&rkey).map(|e| &e.texture).unwrap_or(&self.fallback_tex)
            }
            TextureOrigin::RawBase => {
                self.raw_base_cache.as_ref().map(|d| &d.texture).unwrap_or(&self.fallback_tex)
            }
            TextureOrigin::VideoLinear => {
                self.video_linear_cache.as_ref().map(|c| &c.texture).unwrap_or(&self.fallback_tex)
            }
        };
        let after_tex = if use_dev {
            self.developed_cache.as_ref().map(|d| &d.texture).unwrap_or(before_tex)
        } else {
            before_tex
        };
        let after_orient = if use_dev { 1 } else { before_orient };

        let slot = self.panes.get_mut(&pane_id).expect("pane allocated");
        let build_loupe = |loupe_buf: &wgpu::Buffer,
                           loupe_tex: &wgpu::Texture,
                           loupe_orient: u16,
                           img_w: f32,
                           img_h: f32,
                           sub_vp: [f32; 4],
                           main_r: [f32; 4]|
         -> Option<PreparedLoupe> {
            if !allow_loupe || hero_rect_local.is_some() {
                return None;
            }
            if let Some(req) = view.magnifier {
                if !req.is_valid() {
                    return None;
                }
                let vp_s = viewport_scissor(sub_vp);
                if vp_s.2 == 0 || vp_s.3 == 0 {
                    return None;
                }
                let r = req.radius_px;
                let x0 = (req.center_px[0] - r - 1.0).floor().max(vp_s.0 as f32);
                let y0 = (req.center_px[1] - r - 1.0).floor().max(vp_s.1 as f32);
                let x1 = (req.center_px[0] + r + 1.0).ceil().min((vp_s.0 + vp_s.2) as f32);
                let y1 = (req.center_px[1] + r + 1.0).ceil().min((vp_s.1 + vp_s.3) as f32);
                let sub_w = x1 - x0;
                let sub_h = y1 - y0;
                if sub_w < 1.0 || sub_h < 1.0 {
                    return None;
                }
                let mag_center = [req.center_px[0] - x0, req.center_px[1] - y0];
                let zoom = req.zoom.clamp(1.0, 64.0);
                let (loupe_mode, mag_circle, mag_sample) = if req.pixelated {
                    let norm_pos = [req.norm_pos[0].clamp(0.0, 1.0), req.norm_pos[1].clamp(0.0, 1.0)];
                    let tex_oriented_w = if matches!(loupe_orient, 5..=8) {
                        loupe_tex.height()
                    } else {
                        loupe_tex.width()
                    }
                    .max(1) as f32;
                    let tex_scale_on_screen = main_r[2].max(1.0) / tex_oriented_w;
                    let block_px = (tex_scale_on_screen * (zoom / 3.0).max(1.5))
                        .max(r * (zoom / 30.0))
                        .max(zoom);
                    (
                        3u32,
                        [mag_center[0], mag_center[1], r, block_px],
                        [norm_pos[0], norm_pos[1], 0.0, 0.0],
                    )
                } else {
                    let norm_pos = [req.norm_pos[0].clamp(-2.0, 3.0), req.norm_pos[1].clamp(-2.0, 3.0)];
                    let uv_step_x = 1.0 / (main_r[2].max(1.0) * zoom);
                    let uv_step_y = 1.0 / (main_r[3].max(1.0) * zoom);
                    (
                        2u32,
                        [mag_center[0], mag_center[1], r, 0.0],
                        [norm_pos[0], norm_pos[1], uv_step_x, uv_step_y],
                    )
                };
                let u_loupe = Uniforms::from_diag(
                    [0.0, 0.0, sub_w, sub_h],
                    sub_w,
                    sub_h,
                    2.0,
                    loupe_orient,
                    bg,
                    placeholder,
                    1.0,
                    ViewerDiagnostics::default(),
                )
                .with_magnifier_circle(loupe_mode, mag_circle, mag_sample);
                self.queue.write_buffer(loupe_buf, 0, bytemuck::bytes_of(&u_loupe));
                let bind = make_bind_group(&self.device, &self.pipeline, loupe_buf, &self.sampler, loupe_tex);
                return Some(PreparedLoupe {
                    sub_rect: [x0, y0, sub_w, sub_h],
                    bind,
                });
            }
            if !diag.loupe_enabled {
                return None;
            }
            let puv = view.pointer_uv?;
            let anchor_local = [
                main_r[0] + puv[0].clamp(0.0, 1.0) * main_r[2],
                main_r[1] + puv[1].clamp(0.0, 1.0) * main_r[3],
            ];
            let l_local = loupe_rect(anchor_local, [sub_vp[2], sub_vp[3]], diag.loupe_size_px);
            if l_local[2] < 4.0 || l_local[3] < 4.0 {
                return None;
            }
            let l_zoom = loupe_zoom(anchor_local, main_r, [img_w, img_h], l_local[2]);
            let l_img_rect = image_rect(img_w, img_h, l_local[2], l_local[3], l_zoom);
            let tex_oriented_w = if matches!(loupe_orient, 5..=8) {
                loupe_tex.height()
            } else {
                loupe_tex.width()
            }
            .max(1) as f32;
            let l_scale = (l_img_rect[2] / tex_oriented_w).max(1.0);
            let u_loupe = Uniforms::from_diag(
                l_img_rect,
                l_local[2],
                l_local[3],
                2.0,
                loupe_orient,
                bg,
                placeholder,
                l_scale,
                diag,
            )
            .with_loupe_border();
            self.queue.write_buffer(loupe_buf, 0, bytemuck::bytes_of(&u_loupe));
            let bind = make_bind_group(&self.device, &self.pipeline, loupe_buf, &self.sampler, loupe_tex);
            Some(PreparedLoupe {
                sub_rect: [sub_vp[0] + l_local[0], sub_vp[1] + l_local[1], l_local[2], l_local[3]],
                bind,
            })
        };

        let crop_preview = if view.crop_editing {
            let g = view.recipe.geometry.unwrap_or_default();
            let turned = (f64::from(after_dims.0.max(1)), f64::from(after_dims.1.max(1)));
            let crop = GeometryMath::effective_crop(&g, turned);
            let theta = (-g.angle).to_radians();
            Some((
                [theta.cos() as f32, theta.sin() as f32, 1.0, 0.28],
                [
                    crop.x as f32,
                    crop.y as f32,
                    (crop.x + crop.width) as f32,
                    (crop.y + crop.height) as f32,
                ],
            ))
        } else {
            None
        };

        match compare {
            CompareMode::SideBySide => {
                let gap = if vp_w >= 8.0 { 2.0 } else { 0.0 };
                let left_w = ((vp_w - gap) * 0.5).floor().max(1.0);
                let right_w = (vp_w - gap - left_w).max(1.0);
                let left_rect = image_rect(bw, bh, left_w, vp_h, view.zoom);
                let right_rect = image_rect(aw, ah, right_w, vp_h, view.zoom);
                let left_scale = if is_standin { (left_rect[2] / bw).min(0.5) } else { left_rect[2] / bw };
                let right_scale = if is_standin { (right_rect[2] / aw).min(0.5) } else { right_rect[2] / aw };

                // Diagnostics (Peaking, Clipping, Zones) annotate After only, never Before.
                let u_left = Uniforms::from_diag(
                    left_rect,
                    left_w,
                    vp_h,
                    2.0,
                    before_orient,
                    bg,
                    placeholder,
                    left_scale,
                    ViewerDiagnostics::default(),
                )
                .with_backdrop_alpha(backdrop_alpha);
                let u_right = Uniforms::from_diag(
                    right_rect,
                    right_w,
                    vp_h,
                    2.0,
                    after_orient,
                    bg,
                    placeholder,
                    right_scale,
                    diag,
                )
                .with_backdrop_alpha(backdrop_alpha)
                .with_crop_preview(crop_preview);
                self.queue.write_buffer(&slot.primary_uniforms, 0, bytemuck::bytes_of(&u_left));
                self.queue.write_buffer(&slot.after_uniforms, 0, bytemuck::bytes_of(&u_right));

                let primary_bind = make_bind_group(
                    &self.device,
                    &self.pipeline,
                    &slot.primary_uniforms,
                    &self.sampler,
                    before_tex,
                );
                let after_bind = make_bind_group(
                    &self.device,
                    &self.pipeline,
                    &slot.after_uniforms,
                    &self.sampler,
                    after_tex,
                );
                let sub_left = [viewport_rect[0], viewport_rect[1], left_w, vp_h];
                let sub_right = [viewport_rect[0] + left_w + gap, viewport_rect[1], right_w, vp_h];
                let mag_on_left = view.magnifier.is_some_and(|m| m.center_px[0] < sub_right[0]);
                let loupe = if mag_on_left {
                    build_loupe(
                        &slot.loupe_uniforms,
                        before_tex,
                        before_orient,
                        bw,
                        bh,
                        sub_left,
                        left_rect,
                    )
                } else {
                    build_loupe(
                        &slot.loupe_uniforms,
                        after_tex,
                        after_orient,
                        aw,
                        ah,
                        sub_right,
                        right_rect,
                    )
                };
                slot.prepared = Some(PreparedPane {
                    viewport_rect,
                    compare,
                    split_x_local_px: None,
                    primary_bind,
                    after_bind: Some(after_bind),
                    video_bind: None,
                    side_by_side_rects: Some((sub_left, sub_right)),
                    loupe,
                    multi_tiles: Vec::new(),
                });
            }
            CompareMode::Split { position } => {
                let before_rect = hero_rect_local.unwrap_or_else(|| image_rect(bw, bh, vp_w, vp_h, view.zoom));
                let after_rect = hero_rect_local.unwrap_or_else(|| image_rect(aw, ah, vp_w, vp_h, view.zoom));
                let before_scale = if is_standin { (before_rect[2] / bw).min(0.5) } else { before_rect[2] / bw };
                let after_scale = if is_standin { (after_rect[2] / aw).min(0.5) } else { after_rect[2] / aw };
                // Diagnostics (Peaking, Clipping, Zones) annotate After only, never Before.
                let u_before = Uniforms::from_diag(
                    before_rect,
                    vp_w,
                    vp_h,
                    2.0,
                    before_orient,
                    bg,
                    placeholder,
                    before_scale,
                    ViewerDiagnostics::default(),
                )
                .with_backdrop_alpha(backdrop_alpha);
                let u_after = Uniforms::from_diag(
                    after_rect,
                    vp_w,
                    vp_h,
                    2.0,
                    after_orient,
                    bg,
                    placeholder,
                    after_scale,
                    diag,
                )
                .with_backdrop_alpha(backdrop_alpha)
                .with_crop_preview(crop_preview);
                self.queue.write_buffer(&slot.primary_uniforms, 0, bytemuck::bytes_of(&u_before));
                self.queue.write_buffer(&slot.after_uniforms, 0, bytemuck::bytes_of(&u_after));
                let primary_bind = make_bind_group(
                    &self.device,
                    &self.pipeline,
                    &slot.primary_uniforms,
                    &self.sampler,
                    before_tex,
                );
                let after_bind = make_bind_group(
                    &self.device,
                    &self.pipeline,
                    &slot.after_uniforms,
                    &self.sampler,
                    after_tex,
                );
                // Split in image space so panning/zooming keeps the divider glued to the photo.
                let split_x_local = after_rect[0] + after_rect[2] * position.clamp(MIN_COMPARE_SPLIT, MAX_COMPARE_SPLIT);
                let split_x = viewport_rect[0] + split_x_local;
                let mag_on_before = view.magnifier.is_some_and(|m| m.center_px[0] < split_x);
                let loupe = if mag_on_before {
                    build_loupe(
                        &slot.loupe_uniforms,
                        before_tex,
                        before_orient,
                        bw,
                        bh,
                        viewport_rect,
                        before_rect,
                    )
                } else {
                    build_loupe(
                        &slot.loupe_uniforms,
                        after_tex,
                        after_orient,
                        aw,
                        ah,
                        viewport_rect,
                        after_rect,
                    )
                };
                slot.prepared = Some(PreparedPane {
                    viewport_rect,
                    compare,
                    split_x_local_px: Some(split_x_local),
                    primary_bind,
                    after_bind: Some(after_bind),
                    video_bind: None,
                    side_by_side_rects: None,
                    loupe,
                    multi_tiles: Vec::new(),
                });
            }
            CompareMode::Before => {
                let rect = hero_rect_local.unwrap_or_else(|| image_rect(bw, bh, vp_w, vp_h, view.zoom));
                let zoom_scale = if is_standin { (rect[2] / bw).min(0.5) } else { rect[2] / bw };
                let u = Uniforms::from_diag(
                    rect,
                    vp_w,
                    vp_h,
                    2.0,
                    before_orient,
                    bg,
                    placeholder,
                    zoom_scale,
                    ViewerDiagnostics::default(),
                )
                .with_backdrop_alpha(backdrop_alpha);
                self.queue.write_buffer(&slot.primary_uniforms, 0, bytemuck::bytes_of(&u));
                let primary_bind = make_bind_group(
                    &self.device,
                    &self.pipeline,
                    &slot.primary_uniforms,
                    &self.sampler,
                    before_tex,
                );
                let loupe = build_loupe(
                    &slot.loupe_uniforms,
                    before_tex,
                    before_orient,
                    bw,
                    bh,
                    viewport_rect,
                    rect,
                );
                slot.prepared = Some(PreparedPane {
                    viewport_rect,
                    compare,
                    split_x_local_px: None,
                    primary_bind,
                    after_bind: None,
                    video_bind: None,
                    side_by_side_rects: None,
                    loupe,
                    multi_tiles: Vec::new(),
                });
            }
            CompareMode::Off => {
                let rect = hero_rect_local.unwrap_or_else(|| image_rect(aw, ah, vp_w, vp_h, view.zoom));
                let zoom_scale = if is_standin { (rect[2] / aw).min(0.5) } else { rect[2] / aw };
                let u = Uniforms::from_diag(rect, vp_w, vp_h, 2.0, after_orient, bg, placeholder, zoom_scale, diag)
                    .with_backdrop_alpha(backdrop_alpha)
                    .with_crop_preview(crop_preview);
                self.queue.write_buffer(&slot.primary_uniforms, 0, bytemuck::bytes_of(&u));
                let primary_bind = make_bind_group(
                    &self.device,
                    &self.pipeline,
                    &slot.primary_uniforms,
                    &self.sampler,
                    after_tex,
                );
                let loupe = build_loupe(
                    &slot.loupe_uniforms,
                    after_tex,
                    after_orient,
                    aw,
                    ah,
                    viewport_rect,
                    rect,
                );
                slot.prepared = Some(PreparedPane {
                    viewport_rect,
                    compare,
                    split_x_local_px: None,
                    primary_bind,
                    after_bind: None,
                    video_bind: None,
                    side_by_side_rects: None,
                    loupe,
                    multi_tiles: Vec::new(),
                });
            }
        }
    }

    fn store_simple_pane(
        &mut self,
        pane_id: u64,
        viewport_rect: [f32; 4],
        compare: CompareMode,
        u: Uniforms,
        tex: Option<&wgpu::Texture>,
        video_bind: Option<wgpu::BindGroup>,
    ) {
        let slot = self.panes.get_mut(&pane_id).expect("pane allocated");
        self.queue.write_buffer(&slot.primary_uniforms, 0, bytemuck::bytes_of(&u));
        let primary_bind = make_bind_group(
            &self.device,
            &self.pipeline,
            &slot.primary_uniforms,
            &self.sampler,
            tex.unwrap_or(&self.fallback_tex),
        );
        slot.prepared = Some(PreparedPane {
            viewport_rect,
            compare,
            split_x_local_px: None,
            primary_bind,
            after_bind: None,
            video_bind,
            side_by_side_rects: None,
            loupe: None,
            multi_tiles: Vec::new(),
        });
    }

    /// Draws the primary viewer pane (`id = 0`) into `pass`.
    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        self.draw_pane_inner(pass, 0, None);
    }

    /// Draws viewer pane `id` (primary `0` or secondary prepared via
    /// [`Self::prepare_secondary_viewport`]) into `pass`, setting and restoring
    /// viewport and scissor rectangles against `full_size`.
    pub fn draw_viewport(&self, pass: &mut wgpu::RenderPass<'_>, id: u64, full_size: (u32, u32)) {
        self.draw_pane_inner(pass, id, Some(full_size));
    }

    fn draw_pane_inner(&self, pass: &mut wgpu::RenderPass<'_>, id: u64, full_size: Option<(u32, u32)>) {
        let Some(slot) = self.panes.get(&id) else { return };
        let Some(prep) = &slot.prepared else { return };
        let vp = viewport_scissor(prep.viewport_rect);
        if vp.2 == 0 || vp.3 == 0 {
            return;
        }

        if let Some((fw, fh)) = full_size {
            if fw == 0 || fh == 0 {
                return;
            }
            let x0 = vp.0.min(fw);
            let y0 = vp.1.min(fh);
            let w = vp.2.min(fw.saturating_sub(x0));
            let h = vp.3.min(fh.saturating_sub(y0));
            if w == 0 || h == 0 {
                return;
            }
            pass.set_viewport(x0 as f32, y0 as f32, w as f32, h as f32, 0.0, 1.0);
            pass.set_scissor_rect(x0, y0, w, h);
        }

        if !prep.multi_tiles.is_empty() {
            // Fill the full pane surround background once, then draw each visible tile.
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &slot.bg_bind, &[]);
            pass.draw(0..3, 0..1);

            let bound_x1 = full_size.map_or(vp.0.saturating_add(vp.2), |(fw, _)| (vp.0 + vp.2).min(fw));
            let bound_y1 = full_size.map_or(vp.1.saturating_add(vp.3), |(_, fh)| (vp.1 + vp.3).min(fh));
            for tile in &prep.multi_tiles {
                let ts = viewport_scissor(tile.sub_rect);
                let x0 = ts.0.max(vp.0).min(bound_x1);
                let y0 = ts.1.max(vp.1).min(bound_y1);
                let x1 = ts.0.saturating_add(ts.2).min(bound_x1);
                let y1 = ts.1.saturating_add(ts.3).min(bound_y1);
                let tw = ts.2.min(bound_x1.saturating_sub(ts.0));
                let th = ts.3.min(bound_y1.saturating_sub(ts.1));
                if x1 > x0 && y1 > y0 && tw > 0 && th > 0 {
                    pass.set_viewport(ts.0 as f32, ts.1 as f32, tw as f32, th as f32, 0.0, 1.0);
                    pass.set_scissor_rect(x0, y0, x1 - x0, y1 - y0);
                    pass.set_pipeline(&self.pipeline);
                    pass.set_bind_group(0, &tile.bind, &[]);
                    pass.draw(0..3, 0..1);
                }
            }
            let restore_w = bound_x1.saturating_sub(vp.0);
            let restore_h = bound_y1.saturating_sub(vp.1);
            if restore_w > 0 && restore_h > 0 {
                pass.set_viewport(vp.0 as f32, vp.1 as f32, restore_w as f32, restore_h as f32, 0.0, 1.0);
                pass.set_scissor_rect(vp.0, vp.1, restore_w, restore_h);
            }
        } else if let Some(vbind) = &prep.video_bind {
            self.video.draw(pass, vbind);
        } else {
            match prep.compare {
                CompareMode::Split { position } => {
                    let pos = position.clamp(MIN_COMPARE_SPLIT, MAX_COMPARE_SPLIT);
                    let raw_split = prep.split_x_local_px.unwrap_or((vp.2 as f32) * pos);
                    let split_w = raw_split.round().clamp(0.0, vp.2 as f32) as u32;
                    let right_w = vp.2.saturating_sub(split_w);
                    if split_w > 0 {
                        pass.set_scissor_rect(vp.0, vp.1, split_w, vp.3);
                        pass.set_pipeline(&self.pipeline);
                        pass.set_bind_group(0, &prep.primary_bind, &[]);
                        pass.draw(0..3, 0..1);
                    }
                    if right_w > 0 {
                        pass.set_scissor_rect(vp.0 + split_w, vp.1, right_w, vp.3);
                        pass.set_pipeline(&self.pipeline);
                        let after = prep.after_bind.as_ref().unwrap_or(&prep.primary_bind);
                        pass.set_bind_group(0, after, &[]);
                        pass.draw(0..3, 0..1);
                    }
                    pass.set_scissor_rect(vp.0, vp.1, vp.2, vp.3);
                }
                CompareMode::SideBySide => {
                    // Fill full pane with surround background (covers the center divider gap).
                    pass.set_pipeline(&self.pipeline);
                    pass.set_bind_group(0, &slot.bg_bind, &[]);
                    pass.draw(0..3, 0..1);

                    if let Some((left_r, right_r)) = prep.side_by_side_rects {
                        let ls = viewport_scissor(left_r);
                        if ls.2 > 0 && ls.3 > 0 {
                            pass.set_viewport(ls.0 as f32, ls.1 as f32, ls.2 as f32, ls.3 as f32, 0.0, 1.0);
                            pass.set_scissor_rect(ls.0, ls.1, ls.2, ls.3);
                            pass.set_pipeline(&self.pipeline);
                            pass.set_bind_group(0, &prep.primary_bind, &[]);
                            pass.draw(0..3, 0..1);
                        }
                        let rs = viewport_scissor(right_r);
                        if rs.2 > 0 && rs.3 > 0 {
                            pass.set_viewport(rs.0 as f32, rs.1 as f32, rs.2 as f32, rs.3 as f32, 0.0, 1.0);
                            pass.set_scissor_rect(rs.0, rs.1, rs.2, rs.3);
                            pass.set_pipeline(&self.pipeline);
                            let after = prep.after_bind.as_ref().unwrap_or(&prep.primary_bind);
                            pass.set_bind_group(0, after, &[]);
                            pass.draw(0..3, 0..1);
                        }
                        pass.set_viewport(vp.0 as f32, vp.1 as f32, vp.2 as f32, vp.3 as f32, 0.0, 1.0);
                        pass.set_scissor_rect(vp.0, vp.1, vp.2, vp.3);
                    }
                }
                CompareMode::Off | CompareMode::Before => {
                    pass.set_pipeline(&self.pipeline);
                    pass.set_bind_group(0, &prep.primary_bind, &[]);
                    pass.draw(0..3, 0..1);
                }
            }

            if let Some(loupe) = &prep.loupe {
                let ls = viewport_scissor(loupe.sub_rect);
                let bound_x1 = full_size.map_or(vp.0.saturating_add(vp.2), |(fw, _)| (vp.0 + vp.2).min(fw));
                let bound_y1 = full_size.map_or(vp.1.saturating_add(vp.3), |(_, fh)| (vp.1 + vp.3).min(fh));
                let x0 = ls.0.max(vp.0).min(bound_x1);
                let y0 = ls.1.max(vp.1).min(bound_y1);
                let x1 = ls.0.saturating_add(ls.2).min(bound_x1);
                let y1 = ls.1.saturating_add(ls.3).min(bound_y1);
                if x1 > x0 && y1 > y0 && ls.2 > 0 && ls.3 > 0 {
                    pass.set_viewport(ls.0 as f32, ls.1 as f32, ls.2 as f32, ls.3 as f32, 0.0, 1.0);
                    pass.set_scissor_rect(x0, y0, x1 - x0, y1 - y0);
                    pass.set_pipeline(&self.pipeline);
                    pass.set_bind_group(0, &loupe.bind, &[]);
                    pass.draw(0..3, 0..1);
                    pass.set_viewport(vp.0 as f32, vp.1 as f32, vp.2 as f32, vp.3 as f32, 0.0, 1.0);
                    pass.set_scissor_rect(vp.0, vp.1, vp.2, vp.3);
                }
            }
        }

        if let Some((fw, fh)) = full_size {
            pass.set_viewport(0.0, 0.0, fw as f32, fh as f32, 0.0, 1.0);
            pass.set_scissor_rect(0, 0, fw, fh);
        }
    }

    /// Samples a tiny 3×3 neighborhood directly from the zero-copy GPU video frame
    /// using `VideoRenderer` into a 3×3 probe texture (9 pixels instead of a 4K full-frame
    /// copy + `DevelopEngine` reload). Must be called before preparing the display bind group.
    fn enqueue_video_zero_copy_pointer_sample(
        &mut self,
        uv: [f32; 2],
        video_dims: (u32, u32),
        hook: &ColorHookParams,
    ) {
        let slot_idx = self.pointer_next_slot;
        if self.pointer_readbacks[slot_idx].state != ReadbackState::Idle {
            return;
        }
        let Some(vf) = self.active_video_frame.as_ref() else { return };
        let vw_u = video_dims.0.max(1);
        let vh_u = video_dims.1.max(1);
        let vw = vw_u as f32;
        let vh = vh_u as f32;
        let u = uv[0].clamp(0.0, 1.0);
        let v = uv[1].clamp(0.0, 1.0);
        // Clamp the 3×3 probe center pixel to [1, vw-2] / [1, vh-2] (when >= 3) so
        // hovering near image edges never blends out-of-bounds background pixels.
        let cx = if vw_u >= 3 {
            ((u * vw).floor() as u32).clamp(1, vw_u.saturating_sub(2)) as f32 + 0.5
        } else {
            vw * 0.5
        };
        let cy = if vh_u >= 3 {
            ((v * vh).floor() as u32).clamp(1, vh_u.saturating_sub(2)) as f32 + 0.5
        } else {
            vh * 0.5
        };
        let probe_rect = [1.5 - cx, 1.5 - cy, vw, vh];
        let probe_bind = self.video.prepare_bind_group(vf, hook, (3, 3), Some(probe_rect));

        let fmt = self.surface_format;
        let probe_tex = self.video_probe_tex.get_or_insert_with(|| {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("viewer video 3x3 pointer probe"),
                size: wgpu::Extent3d { width: 3, height: 3, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: fmt,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            })
        });
        let probe_view = probe_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let rb = &mut self.pointer_readbacks[slot_idx];
        rb.tex_format = PointerTexFormat::from_wgpu(fmt);
        rb.width = 3;
        rb.height = 3;
        rb.ready.store(false, Ordering::Release);
        rb.ok.store(false, Ordering::Release);

        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("viewer video 3x3 pointer probe"),
        });
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("viewer video 3x3 pointer probe"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &probe_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            self.video.draw(&mut pass, &probe_bind);
        }
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: probe_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &rb.buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(READBACK_ROW_BYTES),
                    rows_per_image: Some(3),
                },
            },
            wgpu::Extent3d { width: 3, height: 3, depth_or_array_layers: 1 },
        );
        self.queue.submit([enc.finish()]);

        let ready = Arc::clone(&rb.ready);
        let ok = Arc::clone(&rb.ok);
        rb.buffer.slice(..).map_async(wgpu::MapMode::Read, move |res| {
            ok.store(res.is_ok(), Ordering::Release);
            ready.store(true, Ordering::Release);
        });
        rb.state = ReadbackState::Mapping;
        self.pointer_next_slot = (slot_idx + 1) % self.pointer_readbacks.len();
    }

    fn enqueue_pointer_sample(&mut self, uv: [f32; 2], orient: u16, origin: TextureOrigin, use_dev: bool) {
        let slot_idx = self.pointer_next_slot;
        if self.pointer_readbacks[slot_idx].state != ReadbackState::Idle {
            return;
        }
        let (tex, tex_orient) = if use_dev {
            let Some(dev) = self.developed_cache.as_ref() else { return };
            (&dev.texture, 1u16)
        } else {
            match origin {
                TextureOrigin::Still(rkey) => {
                    let Some(e) = self.gpu_cache.get(&rkey) else { return };
                    (&e.texture, orient)
                }
                TextureOrigin::StandIn(rkey) => {
                    let Some(e) = self.standin_cache.get(&rkey) else { return };
                    (&e.texture, orient)
                }
                TextureOrigin::RawBase => {
                    let Some(b) = self.raw_base_cache.as_ref() else { return };
                    (&b.texture, 1u16)
                }
                TextureOrigin::VideoLinear => {
                    let Some(v) = self.video_linear_cache.as_ref() else { return };
                    (&v.texture, 1u16)
                }
            }
        };
        let tex_format = PointerTexFormat::from_wgpu(tex.format());
        let size = tex.size();
        if size.width == 0 || size.height == 0 {
            return;
        }
        let suv = orient_uv_cpu(uv, tex_orient);
        let cx = ((suv[0] * size.width as f32).floor() as i32).clamp(0, size.width as i32 - 1);
        let cy = ((suv[1] * size.height as f32).floor() as i32).clamp(0, size.height as i32 - 1);
        let x0 = (cx - 1).clamp(0, size.width as i32 - 1) as u32;
        let y0 = (cy - 1).clamp(0, size.height as i32 - 1) as u32;
        let copy_w = (size.width - x0).clamp(1, 3);
        let copy_h = (size.height - y0).clamp(1, 3);

        let rb = &mut self.pointer_readbacks[slot_idx];
        rb.tex_format = tex_format;
        rb.width = copy_w;
        rb.height = copy_h;
        rb.ready.store(false, Ordering::Release);
        rb.ok.store(false, Ordering::Release);

        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("viewer pointer 3x3 readback"),
        });
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: tex,
                mip_level: 0,
                origin: wgpu::Origin3d { x: x0, y: y0, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &rb.buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(READBACK_ROW_BYTES),
                    rows_per_image: Some(copy_h),
                },
            },
            wgpu::Extent3d { width: copy_w, height: copy_h, depth_or_array_layers: 1 },
        );
        self.queue.submit([enc.finish()]);

        let ready = Arc::clone(&rb.ready);
        let ok = Arc::clone(&rb.ok);
        rb.buffer.slice(..).map_async(wgpu::MapMode::Read, move |res| {
            ok.store(res.is_ok(), Ordering::Release);
            ready.store(true, Ordering::Release);
        });
        rb.state = ReadbackState::Mapping;
        self.pointer_next_slot = (slot_idx + 1) % self.pointer_readbacks.len();
    }

    fn harvest_pointer_readbacks(&mut self) {
        for rb in &mut self.pointer_readbacks {
            if rb.state == ReadbackState::Mapping && rb.ready.load(Ordering::Acquire) {
                if rb.ok.load(Ordering::Acquire) {
                    if let Ok(view) = rb.buffer.slice(..).get_mapped_range() {
                        let mut sum = [0.0f64; 3];
                        let mut count = 0u32;
                        for y in 0..rb.height {
                            let row = (y * READBACK_ROW_BYTES) as usize;
                            for x in 0..rb.width {
                                match rb.tex_format {
                                    PointerTexFormat::Rgba16Float => {
                                        let i = row + (x * 8) as usize;
                                        sum[0] += f64::from(f16_to_f32(u16::from_le_bytes([view[i], view[i + 1]])));
                                        sum[1] += f64::from(f16_to_f32(u16::from_le_bytes([view[i + 2], view[i + 3]])));
                                        sum[2] += f64::from(f16_to_f32(u16::from_le_bytes([view[i + 4], view[i + 5]])));
                                    }
                                    PointerTexFormat::Rgba8Srgb => {
                                        let i = row + (x * 4) as usize;
                                        sum[0] += f64::from(srgb_u8_to_linear(view[i]));
                                        sum[1] += f64::from(srgb_u8_to_linear(view[i + 1]));
                                        sum[2] += f64::from(srgb_u8_to_linear(view[i + 2]));
                                    }
                                    PointerTexFormat::Bgra8Srgb => {
                                        let i = row + (x * 4) as usize;
                                        sum[0] += f64::from(srgb_u8_to_linear(view[i + 2]));
                                        sum[1] += f64::from(srgb_u8_to_linear(view[i + 1]));
                                        sum[2] += f64::from(srgb_u8_to_linear(view[i]));
                                    }
                                }
                                count += 1;
                            }
                        }
                        drop(view);
                        if count > 0 {
                            let inv = 1.0 / f64::from(count);
                            let avg = [(sum[0] * inv) as f32, (sum[1] * inv) as f32, (sum[2] * inv) as f32];
                            self.pointer_sample_slot.set(Some(PointerSample::from_linear_rgb(avg)));
                        }
                    }
                    rb.buffer.unmap();
                }
                rb.state = ReadbackState::Idle;
                rb.ready.store(false, Ordering::Release);
            }
        }
    }

    fn upload_entry(&mut self, rkey: RenditionKey, img: &mirume_media::DecodedImage) {
        self.upload_entry_protected(rkey, img, &HashSet::new(), 0);
    }

    fn upload_entry_protected(
        &mut self,
        rkey: RenditionKey,
        img: &mirume_media::DecodedImage,
        protected: &HashSet<RenditionKey>,
        min_cap: usize,
    ) {
        let max_dim = self.device.limits().max_texture_dimension_2d;
        if img.width == 0 || img.height == 0 || img.width > max_dim || img.height > max_dim {
            return;
        }
        let tex = upload_texture(&self.device, &self.queue, img.width, img.height, &img.rgba);
        self.gpu_cache.insert(
            rkey,
            GpuEntry {
                width: img.width,
                height: img.height,
                orientation: 1,
                full_raw: false,
                as_shot_wb: None,
                dng_warp: None,
                dng_vignette: None,
                base_curve: None,
                monochrome_sensor: false,
                colourless: img.is_monochrome(),
                texture: tex,
                touch: self.clock,
            },
        );
        self.uploads += 1;
        self.evict_gpu_cache_with_protected(rkey, protected, min_cap);
    }

    fn upload_standin(&mut self, rkey: RenditionKey, img: &mirume_media::DecodedImage) {
        self.upload_standin_protected(rkey, img, false, false, &HashSet::new(), 0);
    }

    fn upload_standin_protected(
        &mut self,
        rkey: RenditionKey,
        img: &mirume_media::DecodedImage,
        is_edited: bool,
        edited_from_flag: bool,
        protected: &HashSet<RenditionKey>,
        min_cap: usize,
    ) {
        let max_dim = self.device.limits().max_texture_dimension_2d;
        if img.width == 0
            || img.height == 0
            || img.width > max_dim
            || img.height > max_dim
            || img.rgba.len() != (img.width as usize) * (img.height as usize) * 4
        {
            return;
        }
        let tex = upload_texture(&self.device, &self.queue, img.width, img.height, &img.rgba);
        self.standin_cache.insert(
            rkey,
            StandInEntry {
                width: img.width,
                height: img.height,
                is_edited,
                edited_from_flag,
                texture: tex,
                touch: self.clock,
            },
        );
        self.evict_standin_cache_with_protected(rkey, protected, min_cap);
    }

    fn evict_gpu_cache(&mut self, keep_key: RenditionKey) {
        self.evict_gpu_cache_with_protected(keep_key, &HashSet::new(), 0);
    }

    fn evict_gpu_cache_with_protected(
        &mut self,
        keep_key: RenditionKey,
        protected: &HashSet<RenditionKey>,
        min_cap: usize,
    ) {
        let cap = self.options.gpu_cache_slots.max(1).max(min_cap);
        while self.gpu_cache.len() > cap {
            let victim = self
                .gpu_cache
                .iter()
                .filter(|&(&k, _)| Some(k) != self.active_rkey && k != keep_key && !protected.contains(&k))
                .min_by_key(|(_, e)| e.touch)
                .map(|(&k, _)| k);
            let Some(k) = victim else { break };
            self.gpu_cache.remove(&k);
        }
    }

    fn evict_standin_cache_with_protected(
        &mut self,
        keep_key: RenditionKey,
        protected: &HashSet<RenditionKey>,
        min_cap: usize,
    ) {
        const STANDIN_CAP: usize = 8;
        let cap = STANDIN_CAP.max(min_cap);
        while self.standin_cache.len() > cap {
            let victim = self
                .standin_cache
                .iter()
                .filter(|&(&k, _)| Some(k) != self.active_rkey && k != keep_key && !protected.contains(&k))
                .min_by_key(|(_, e)| e.touch)
                .map(|(&k, _)| k);
            let Some(k) = victim else { break };
            self.standin_cache.remove(&k);
        }
    }

    fn write_pane_bg(&self, pane_id: u64, vp_w: f32, vp_h: f32, background: [f32; 4], backdrop_alpha: f32) {
        let Some(slot) = self.panes.get(&pane_id) else { return };
        let u = Uniforms::from_diag(
            [0.0; 4],
            vp_w,
            vp_h,
            0.0,
            1,
            background,
            self.options.colors.placeholder,
            1.0,
            ViewerDiagnostics::default(),
        )
        .with_backdrop_alpha(backdrop_alpha);
        self.queue.write_buffer(&slot.bg_uniforms, 0, bytemuck::bytes_of(&u));
    }
}

fn resolve_transition(
    spec: Option<TransitionSpec>,
    img_dims: (f32, f32),
    zoom: ZoomMode,
    draw_viewport_px: [f32; 4],
) -> (f32, Option<[f32; 4]>) {
    match spec {
        None => (1.0, None),
        Some(TransitionSpec::Override(ov)) => {
            let alpha = if ov.backdrop_alpha.is_finite() {
                ov.backdrop_alpha.clamp(0.0, 1.0)
            } else {
                1.0
            };
            (alpha, ov.hero_rect_px)
        }
        Some(TransitionSpec::Hero(params)) => {
            let tvp = params.target_viewport_px;
            let tw = tvp[2].max(1.0);
            let th = tvp[3].max(1.0);
            let local_target = image_rect(img_dims.0.max(1.0), img_dims.1.max(1.0), tw, th, zoom);
            let target_win = [
                tvp[0] + local_target[0],
                tvp[1] + local_target[1],
                local_target[2],
                local_target[3],
            ];
            let (hero_win, alpha) = interpolate_hero_transition(
                params.from_rect_px,
                target_win,
                params.progress,
                params.entering_viewer,
            );
            let hero_local = [
                hero_win[0] - draw_viewport_px[0],
                hero_win[1] - draw_viewport_px[1],
                hero_win[2],
                hero_win[3],
            ];
            (alpha, Some(hero_local))
        }
    }
}

#[derive(Clone, Copy)]
enum TextureOrigin {
    Still(RenditionKey),
    StandIn(RenditionKey),
    RawBase,
    VideoLinear,
}

fn srgb_u8_to_linear(v: u8) -> f32 {
    let c = f32::from(v) / 255.0;
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn orient_uv_cpu(uv: [f32; 2], orient: u16) -> [f32; 2] {
    let [u, v] = [uv[0].clamp(0.0, 1.0), uv[1].clamp(0.0, 1.0)];
    match orient {
        2 => [1.0 - u, v],
        3 => [1.0 - u, 1.0 - v],
        4 => [u, 1.0 - v],
        5 => [v, u],
        6 => [v, 1.0 - u],
        7 => [1.0 - v, 1.0 - u],
        8 => [1.0 - v, u],
        _ => [u, v],
    }
}

fn effective_still_recipe(view: &ViewerView) -> EditRecipe {
    let mut r = view.recipe.clone();
    if view.crop_editing
        && let Some(mut geom) = r.geometry
    {
        // While crop/straighten editing is active, render the full uncropped,
        // un-straightened (but EXIF-oriented, quarter-turned, flipped, keystone-corrected)
        // frame and let `viewer.wgsl` apply live rotation + dimmed out-of-crop silhouette
        // at 120 Hz without clipping rotated corners or re-developing per angle tick.
        geom.crop = None;
        geom.angle = 0.0;
        r.geometry = if geom.is_default() { None } else { Some(geom) };
    }
    r
}

fn effective_video_log_profile(view: &ViewerView) -> Option<LogProfile> {
    match view.recipe.base.map(|b| b.log_interpretation) {
        Some(LogInterpretation::AsRecorded) => None,
        Some(LogInterpretation::Automatic | LogInterpretation::Corrected) | None => view.log_profile,
    }
}

fn effective_video_recipe(view: &ViewerView) -> EditRecipe {
    let mut r = effective_still_recipe(view);
    r.base = None;
    r
}

fn raw_as_shot_kelvin_tint(meta: &RawMeta) -> Option<(f64, f64)> {
    if let Some(k) = meta.as_shot_kelvin {
        let t = meta.as_shot_tint.unwrap_or(0.0);
        return Some((f64::from(k), f64::from(t)));
    }
    if matches!(meta.cfa, CfaPattern::Monochrome) {
        return None;
    }
    mirume_raw::color::cct_tint_from_matrix(meta.as_shot_wb, mirume_raw::color::XYZ_D65_TO_SRGB.0)
        .map(|(k, t)| (f64::from(k), f64::from(t)))
}

fn update_develop_loaded(
    develop_loaded: &mut Option<DevelopSourceKey>,
    hist_min_valid_tag: &mut u64,
    hist_next_tag: u64,
    hist_in_flight: &mut Vec<(u64, (DevelopSourceKey, u64))>,
    histogram_key: &mut Option<(DevelopSourceKey, u64)>,
    source_key: DevelopSourceKey,
) {
    let photo_changed = develop_loaded.is_some_and(|prev| {
        prev.item_id != source_key.item_id
            || prev.rendition_hash != source_key.rendition_hash
            || prev.is_raw != source_key.is_raw
            || prev.full_raw != source_key.full_raw
            || prev.log_profile != source_key.log_profile
    });
    if photo_changed {
        *hist_min_valid_tag = hist_next_tag.wrapping_add(1).max(1);
        hist_in_flight.clear();
        *histogram_key = None;
    }
    *develop_loaded = Some(source_key);
}

fn view_histogram_hash(view: &ViewerView, eff_recipe: &EditRecipe) -> u64 {
    let mut h = DefaultHasher::new();
    eff_recipe.content_hash().hash(&mut h);
    view.crop_editing.hash(&mut h);
    let plan = DevelopPlan::from_recipe(eff_recipe);
    plan.moments_key().hash(&mut h);
    plan.guided_key().hash(&mut h);
    plan.llap_key().hash(&mut h);
    plan.llap_active.hash(&mut h);
    bytemuck::bytes_of(&plan.uniforms).hash(&mut h);
    view.external_masks_serial.hash(&mut h);
    view.lut_resolver_serial.hash(&mut h);
    h.finish()
}

fn view_develop_hash(view: &ViewerView, eff_recipe: &EditRecipe) -> u64 {
    let mut h = DefaultHasher::new();
    view_histogram_hash(view, eff_recipe).hash(&mut h);
    view.mask_overlay_layer.hash(&mut h);
    view.mask_overlay_style.hash(&mut h);
    view.mask_overlay_alpha_pct.hash(&mut h);
    h.finish()
}

fn mask_overlay_config_for_view(view: &ViewerView) -> mirume_develop::compositor::MaskOverlayConfig {
    let alpha = (f32::from(view.mask_overlay_alpha_pct) / 100.0).clamp(0.0, 1.0);
    let (color, display) = match view.mask_overlay_style {
        crate::model::ViewerMaskOverlayStyle::Red => (
            [1.0, 0.15, 0.10, alpha],
            mirume_develop::compositor::MaskOverlayDisplay::Tint,
        ),
        crate::model::ViewerMaskOverlayStyle::Green => (
            [0.15, 0.90, 0.32, alpha],
            mirume_develop::compositor::MaskOverlayDisplay::Tint,
        ),
        crate::model::ViewerMaskOverlayStyle::BlackAndWhite => (
            [1.0, 1.0, 1.0, 1.0],
            mirume_develop::compositor::MaskOverlayDisplay::BlackAndWhite,
        ),
    };
    mirume_develop::compositor::MaskOverlayConfig {
        active_layer_index: view.mask_overlay_layer,
        color,
        display,
    }
}

fn sync_engine_view_context(
    eng: &mut DevelopEngine,
    view: &ViewerView,
    last_lut_serial: &mut u64,
    last_masks_serial: &mut u64,
) {
    eng.set_active_layer_index(view.active_layer_index);
    eng.set_mask_overlay(mask_overlay_config_for_view(view));
    if view.lut_resolver_serial != *last_lut_serial {
        eng.set_lut_resolver(view.lut_resolver.clone());
        *last_lut_serial = view.lut_resolver_serial;
    }
    if view.external_masks_serial != *last_masks_serial {
        eng.set_external_masks(view.external_masks.clone());
        *last_masks_serial = view.external_masks_serial;
    }
}

fn viewport_scissor(vp: [f32; 4]) -> (u32, u32, u32, u32) {
    let x = if vp[0].is_finite() { vp[0].max(0.0) as u32 } else { 0 };
    let y = if vp[1].is_finite() { vp[1].max(0.0) as u32 } else { 0 };
    let w = if vp[2].is_finite() { vp[2].max(0.0) as u32 } else { 0 };
    let h = if vp[3].is_finite() { vp[3].max(0.0) as u32 } else { 0 };
    (x, y, w, h)
}

fn make_uniform_buffer(device: &wgpu::Device, label: &str) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: std::mem::size_of::<Uniforms>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn make_pane_slot(
    device: &wgpu::Device,
    pipeline: &wgpu::RenderPipeline,
    sampler: &wgpu::Sampler,
    fallback_tex: &wgpu::Texture,
) -> PaneSlot {
    let primary_uniforms = make_uniform_buffer(device, "viewer pane primary uniforms");
    let after_uniforms = make_uniform_buffer(device, "viewer pane after uniforms");
    let loupe_uniforms = make_uniform_buffer(device, "viewer pane loupe uniforms");
    let bg_uniforms = make_uniform_buffer(device, "viewer pane bg uniforms");
    let bg_bind = make_bind_group(device, pipeline, &bg_uniforms, sampler, fallback_tex);
    PaneSlot {
        primary_uniforms,
        after_uniforms,
        loupe_uniforms,
        bg_uniforms,
        bg_bind,
        multi_uniforms: Vec::new(),
        prepared: None,
    }
}

fn make_readback_slot(device: &wgpu::Device) -> PointerReadbackSlot {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("viewer pointer 3x3 staging"),
        size: READBACK_BUF_SIZE,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    PointerReadbackSlot {
        buffer,
        state: ReadbackState::Idle,
        ready: Arc::new(AtomicBool::new(false)),
        ok: Arc::new(AtomicBool::new(false)),
        tex_format: PointerTexFormat::Rgba8Srgb,
        width: 1,
        height: 1,
    }
}

fn upload_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> wgpu::Texture {
    let size = wgpu::Extent3d { width, height, depth_or_array_layers: 1 };
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("viewer preview"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: Some(height),
        },
        size,
    );
    tex
}

fn make_bind_group(
    device: &wgpu::Device,
    pipeline: &wgpu::RenderPipeline,
    uniforms: &wgpu::Buffer,
    sampler: &wgpu::Sampler,
    texture: &wgpu::Texture,
) -> wgpu::BindGroup {
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("viewer"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: uniforms.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
        ],
    })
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};

    use mirume_develop::{EditRecipe, Exposure};
    use mirume_gpu::{GpuContext, Layer};
    use mirume_media::{DecodedImage, DecoderScratch};
    use mirume_raw::color::Mat3;
    use mirume_raw::{CfaPattern, RawFrame, RawMeta};

    use crate::model::{ViewerBackground, ViewerModel};

    struct TestTarget {
        target: wgpu::Texture,
        view: wgpu::TextureView,
        readback: wgpu::Buffer,
        row_bytes: u32,
        w: u32,
        h: u32,
    }

    fn make_target(gpu: &GpuContext, w: u32, h: u32) -> TestTarget {
        let format = wgpu::TextureFormat::Rgba16Float;
        let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("viewer unit target"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = target.create_view(&Default::default());
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let row_bytes = (w * 8).div_ceil(align) * align;
        let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("viewer unit readback"),
            size: u64::from(row_bytes * h),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        TestTarget { target, view, readback, row_bytes, w, h }
    }

    fn draw_and_read(
        gpu: &GpuContext,
        tgt: &TestTarget,
        clear_color: Option<wgpu::Color>,
        draw_fn: impl FnOnce(&mut wgpu::RenderPass<'_>),
    ) -> Vec<u8> {
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        {
            let load = match clear_color {
                Some(c) => wgpu::LoadOp::Clear(c),
                None => wgpu::LoadOp::Load,
            };
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &tgt.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            draw_fn(&mut pass);
        }
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &tgt.target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &tgt.readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(tgt.row_bytes),
                    rows_per_image: Some(tgt.h),
                },
            },
            wgpu::Extent3d { width: tgt.w, height: tgt.h, depth_or_array_layers: 1 },
        );
        gpu.queue.submit([enc.finish()]);
        tgt.readback.slice(..).map_async(wgpu::MapMode::Read, |r| r.expect("map"));
        gpu.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None }).expect("poll");
        let bytes = tgt.readback.slice(..).get_mapped_range().expect("mapped").to_vec();
        tgt.readback.unmap();
        bytes
    }

    fn px_f32(bytes: &[u8], row_bytes: u32, x: u32, y: u32) -> [f32; 4] {
        let i = (y * row_bytes + x * 8) as usize;
        [
            f16_to_f32(u16::from_le_bytes([bytes[i], bytes[i + 1]])),
            f16_to_f32(u16::from_le_bytes([bytes[i + 2], bytes[i + 3]])),
            f16_to_f32(u16::from_le_bytes([bytes[i + 4], bytes[i + 5]])),
            f16_to_f32(u16::from_le_bytes([bytes[i + 6], bytes[i + 7]])),
        ]
    }

    fn solid_img(w: u32, h: u32, rgba: [u8; 4]) -> DecodedImage {
        let mut buf = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            buf.extend_from_slice(&rgba);
        }
        DecodedImage { width: w, height: h, rgba: buf }
    }

    #[test]
    fn shader_validates() {
        let src = super::WGSL;
        let module = naga::front::wgsl::parse_str(src)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(src)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("{e:?}"));
    }

    #[test]
    fn companion_switch_recomputes_develop_and_wb_without_cache_collision() {
        let Ok(gpu) = GpuContext::new_headless() else { return };

        struct SplitKindPreview;
        impl PreviewProvider for SplitKindPreview {
            fn load(&self, item: &ViewerItem, _max_edge: u32, _scratch: &mut DecoderScratch) -> Option<DecodedImage> {
                let color = match item.kind {
                    MediaKind::Raw => [240, 20, 20, 255],
                    MediaKind::Image => [20, 20, 240, 255],
                    _ => [128, 128, 128, 255],
                };
                Some(solid_img(64, 48, color))
            }
        }

        struct GreenRawProvider;
        impl RawProvider for GreenRawProvider {
            fn unpack(&self, item: &ViewerItem) -> Option<RawFrame> {
                if item.kind != MediaKind::Raw {
                    return None;
                }
                let (w, h) = (64u32, 48u32);
                let mut pixels = vec![500u16; (w * h) as usize];
                for y in 0..h {
                    for x in 0..w {
                        // RGGB: green sites at (odd, even) and (even, odd)
                        if (x % 2) != (y % 2) {
                            pixels[(y * w + x) as usize] = 14000;
                        }
                    }
                }
                Some(RawFrame {
                    meta: RawMeta {
                        width: w,
                        height: h,
                        active_rect: [0, 0, w, h],
                        cfa: CfaPattern::RGGB,
                        black_level: [0.0; 4],
                        white_level: [16384.0; 4],
                        as_shot_wb: [1.0, 1.0, 1.0],
                        cam_to_srgb: Mat3::IDENTITY.to_f32(),
                        baseline_exposure_ev: 0.0,
                        orientation: 1,
                        make: "Test".into(),
                        model: "GreenRaw".into(),
                        as_shot_kelvin: Some(4800.0),
                        as_shot_tint: Some(2.0),
                        dng_warp: None,
                        dng_vignette: None,
                        profile_tone_curve: None,
                    },
                    pixels,
                })
            }
        }

        let tgt = make_target(&gpu, 160, 120);
        let wb_slot = AsShotWbSlot::new();
        let mut renderer = ViewerRenderer::new_with_raw(
            &gpu.device,
            &gpu.queue,
            wgpu::TextureFormat::Rgba16Float,
            Arc::new(SplitKindPreview),
            Some(Arc::new(GreenRawProvider)),
            ViewerOptions {
                as_shot_wb_slot: Some(wb_slot.clone()),
                gpu_cache_slots: 4,
                ..Default::default()
            },
        );

        let raw_item = ViewerItem {
            id: 10,
            path: PathBuf::from("/shot/10.arw"),
            kind: MediaKind::Raw,
            orientation: Some(1),
        };
        let jpg_item = ViewerItem {
            id: 10,
            path: PathBuf::from("/shot/10.jpg"),
            kind: MediaKind::Image,
            orientation: Some(1),
        };

        let mut model = ViewerModel::new();
        model.set_recipe(
            EditRecipe {
                exposure: Some(Exposure { exposure: 0.2, ..Exposure::default() }),
                ..Default::default()
            },
            false,
        );
        model.set_items(Arc::new(vec![raw_item.clone()]));
        model.set_current(Some(0));
        model.publish();

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let v = model.view_slot().latest().unwrap();
            let st = renderer.prepare(&v, (160.0, 120.0));
            if st.full_raw && !renderer.needs_frame() {
                break;
            }
            assert!(Instant::now() < deadline, "RAW never settled");
            std::thread::sleep(Duration::from_millis(2));
        }
        let raw_px = draw_and_read(&gpu, &tgt, Some(wgpu::Color::BLACK), |pass| renderer.draw(pass));
        let p_raw = px_f32(&raw_px, tgt.row_bytes, 80, 60);
        assert!(p_raw[1] > p_raw[2] + 0.15, "RAW must render green demosaic: {p_raw:?}");
        assert_eq!(wb_slot.get(), Some((4800.0, 2.0)));

        // Switch to companion JPEG with identical item.id = 10.
        model.set_items(Arc::new(vec![jpg_item]));
        model.set_current(Some(0));
        model.publish();

        loop {
            let v = model.view_slot().latest().unwrap();
            let st = renderer.prepare(&v, (160.0, 120.0));
            if st.ready && !renderer.needs_frame() {
                break;
            }
            assert!(Instant::now() < deadline, "companion JPEG never settled");
            std::thread::sleep(Duration::from_millis(2));
        }
        let jpg_px = draw_and_read(&gpu, &tgt, Some(wgpu::Color::BLACK), |pass| renderer.draw(pass));
        let p_jpg = px_f32(&jpg_px, tgt.row_bytes, 80, 60);
        assert!(p_jpg[2] > p_jpg[1] + 0.25, "companion JPEG must render blue, not stale RAW: {p_jpg:?}");
        assert_eq!(wb_slot.get(), None);
        assert!(!renderer.last_stats().full_raw);

        // Toggle back to RAW: hits cached full-RAW rendition immediately without re-decoding.
        let uploads_before = renderer.last_stats().uploads;
        model.set_items(Arc::new(vec![raw_item]));
        model.set_current(Some(0));
        model.publish();
        let v = model.view_slot().latest().unwrap();
        let st_back = renderer.prepare(&v, (160.0, 120.0));
        assert!(st_back.ready && st_back.full_raw);
        assert_eq!(renderer.last_stats().uploads, uploads_before);
        assert_eq!(wb_slot.get(), Some((4800.0, 2.0)));
        let back_px = draw_and_read(&gpu, &tgt, Some(wgpu::Color::BLACK), |pass| renderer.draw(pass));
        let p_back = px_f32(&back_px, tgt.row_bytes, 80, 60);
        assert!(p_back[1] > p_back[2] + 0.15, "RAW toggle back must restore green demosaic: {p_back:?}");
    }

    #[test]
    fn standin_thumbnail_eliminates_grey_flash_and_upgrades_to_preview() {
        let Ok(gpu) = GpuContext::new_headless() else { return };

        struct GatedPreview(Arc<AtomicBool>);
        impl PreviewProvider for GatedPreview {
            fn load(&self, _item: &ViewerItem, _max_edge: u32, _scratch: &mut DecoderScratch) -> Option<DecodedImage> {
                while !self.0.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Some(solid_img(64, 48, [10, 220, 30, 255]))
            }
        }

        let gate = Arc::new(AtomicBool::new(false));
        let tgt = make_target(&gpu, 160, 120);
        let mut renderer = ViewerRenderer::new_with_raw(
            &gpu.device,
            &gpu.queue,
            wgpu::TextureFormat::Rgba16Float,
            Arc::new(GatedPreview(Arc::clone(&gate))),
            None,
            ViewerOptions {
                standin_provider: Some(Arc::new(|_item: &ViewerItem| {
                    Some(solid_img(32, 24, [255, 128, 10, 255]))
                })),
                ..Default::default()
            },
        );

        let mut model = ViewerModel::new();
        model.set_items(Arc::new(vec![ViewerItem {
            id: 1,
            path: PathBuf::from("a.jpg"),
            kind: MediaKind::Image,
            orientation: Some(1),
        }]));
        model.set_current(Some(0));
        model.publish();
        let v = model.view_slot().latest().unwrap();

        // Frame 0 while PreviewLoader is gated: must draw orange stand-in instead of grey placeholder.
        let st0 = renderer.prepare(&v, (160.0, 120.0));
        assert!(!st0.ready);
        assert!(renderer.needs_frame());
        let bytes0 = draw_and_read(&gpu, &tgt, Some(wgpu::Color::BLACK), |pass| renderer.draw(pass));
        let c0 = px_f32(&bytes0, tgt.row_bytes, 80, 60);
        assert!(c0[0] > 0.7 && c0[1] > 0.15 && c0[2] < 0.05, "frame 0 must show orange stand-in, got {c0:?}");

        // Release gate -> upgrades cleanly to full green preview.
        gate.store(true, Ordering::Release);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let st = renderer.prepare(&v, (160.0, 120.0));
            if st.ready && !renderer.needs_frame() {
                break;
            }
            assert!(Instant::now() < deadline, "preview never finished after gate release");
            std::thread::sleep(Duration::from_millis(2));
        }
        let bytes1 = draw_and_read(&gpu, &tgt, Some(wgpu::Color::BLACK), |pass| renderer.draw(pass));
        let c1 = px_f32(&bytes1, tgt.row_bytes, 80, 60);
        assert!(c1[1] > 0.6 && c1[0] < 0.05, "upgraded frame must show green preview, got {c1:?}");
    }

    #[test]
    fn hero_transition_blends_backdrop_over_existing_grid_and_interpolates_rect() {
        let Ok(gpu) = GpuContext::new_headless() else { return };

        let tgt = make_target(&gpu, 200, 100);
        let mut renderer = ViewerRenderer::new_with_raw(
            &gpu.device,
            &gpu.queue,
            wgpu::TextureFormat::Rgba16Float,
            Arc::new(crate::loader::MemoryPreviews(Arc::new(HashMap::from([(
                1i64,
                solid_img(100, 100, [0, 200, 255, 255]),
            )])))),
            None,
            ViewerOptions::default(),
        );

        let mut model = ViewerModel::new();
        model.set_background(ViewerBackground::Black);
        model.set_items(Arc::new(vec![ViewerItem {
            id: 1,
            path: PathBuf::from("sq.jpg"),
            kind: MediaKind::Image,
            orientation: Some(1),
        }]));
        model.set_current(Some(0));
        model.publish();
        let v = model.view_slot().latest().unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let st = renderer.prepare(&v, (200.0, 100.0));
            if st.ready && !renderer.needs_frame() {
                break;
            }
            assert!(Instant::now() < deadline, "preview never loaded");
            std::thread::sleep(Duration::from_millis(2));
        }

        // Underlying "grid" color: bright magenta (1, 0, 1).
        let grid_bg = wgpu::Color { r: 1.0, g: 0.0, b: 1.0, a: 1.0 };
        let from_rect = [10.0, 10.0, 20.0, 20.0];
        let vp_rect = [0.0, 0.0, 200.0, 100.0];

        // At t = 0.0 (GridToViewer): surround alpha = 0 -> corner remains magenta; hero box (10..30, 10..30) shows cyan photo.
        renderer.prepare_rect_with_transition(
            &v,
            vp_rect,
            HeroTransitionParams {
                from_rect_px: from_rect,
                target_viewport_px: vp_rect,
                progress: 0.0,
                entering_viewer: true,
            },
        );
        // Seed target with grid_bg first, then blend Viewer on top via LoadOp::Load.
        let _ = draw_and_read(&gpu, &tgt, Some(grid_bg), |_| {});
        let b0 = draw_and_read(&gpu, &tgt, None, |pass| renderer.draw(pass));
        let corner0 = px_f32(&b0, tgt.row_bytes, 190, 90);
        let hero0 = px_f32(&b0, tgt.row_bytes, 20, 20);
        assert!((corner0[0] - 1.0).abs() < 0.02 && corner0[1] < 0.02 && (corner0[2] - 1.0).abs() < 0.02, "t=0 corner must stay magenta: {corner0:?}");
        assert!(hero0[1] > 0.5 && hero0[2] > 0.8 && hero0[0] < 0.05, "t=0 hero rect must show cyan photo: {hero0:?}");

        // At t = 0.5 (e = 0.875): Black backdrop blends 87.5% over magenta -> ~(0.125, 0.0, 0.125).
        renderer.prepare_rect_with_transition(
            &v,
            vp_rect,
            HeroTransitionParams {
                from_rect_px: from_rect,
                target_viewport_px: vp_rect,
                progress: 0.5,
                entering_viewer: true,
            },
        );
        let _ = draw_and_read(&gpu, &tgt, Some(grid_bg), |_| {});
        let bmid = draw_and_read(&gpu, &tgt, None, |pass| renderer.draw(pass));
        let corner_mid = px_f32(&bmid, tgt.row_bytes, 190, 90);
        assert!((corner_mid[0] - 0.125).abs() < 0.02 && (corner_mid[2] - 0.125).abs() < 0.02, "t=0.5 surround must crossfade 87.5% to black: {corner_mid:?}");

        // At t = 1.0 (GridToViewer): surround is opaque black, resting square (50..150, 0..100) is cyan.
        renderer.prepare_rect_with_transition(
            &v,
            vp_rect,
            HeroTransitionParams {
                from_rect_px: from_rect,
                target_viewport_px: vp_rect,
                progress: 1.0,
                entering_viewer: true,
            },
        );
        let _ = draw_and_read(&gpu, &tgt, Some(grid_bg), |_| {});
        let b1 = draw_and_read(&gpu, &tgt, None, |pass| renderer.draw(pass));
        let corner1 = px_f32(&b1, tgt.row_bytes, 190, 90);
        let center1 = px_f32(&b1, tgt.row_bytes, 100, 50);
        assert!(corner1[0] < 0.01 && corner1[2] < 0.01, "t=1 corner must be black: {corner1:?}");
        assert!(center1[1] > 0.5 && center1[2] > 0.8, "t=1 center must be cyan photo: {center1:?}");
    }

    #[test]
    fn gpu_magnifier_renders_smooth_keystone_pixelated_eyedropper_and_fallbacks() {
        let Ok(gpu) = GpuContext::new_headless() else { return };

        // 600×600 image: dark blue everywhere, with:
        // - a 40×40 bright yellow square centered at (150, 150) -> norm (0.25, 0.25)
        // - single-pixel target at (450, 450) -> norm (0.7508, 0.7508): red at (450, 450),
        //   green at (451, 450), white at (450, 451)
        let (w, h) = (600u32, 600u32);
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let c = if (130..170).contains(&x) && (130..170).contains(&y) {
                    [245, 225, 20, 255]
                } else if x == 450 && y == 450 {
                    [245, 20, 20, 255]
                } else if x == 451 && y == 450 {
                    [20, 240, 20, 255]
                } else if x == 450 && y == 451 {
                    [245, 245, 245, 255]
                } else {
                    [15, 30, 130, 255]
                };
                rgba.extend_from_slice(&c);
            }
        }

        let tgt = make_target(&gpu, 300, 300);
        let mut renderer = ViewerRenderer::new_with_raw(
            &gpu.device,
            &gpu.queue,
            wgpu::TextureFormat::Rgba16Float,
            Arc::new(crate::loader::MemoryPreviews(Arc::new(HashMap::from([(
                1i64,
                DecodedImage { width: w, height: h, rgba },
            )])))),
            None,
            ViewerOptions::default(),
        );

        let mut model = ViewerModel::new();
        model.set_background(ViewerBackground::Black);

        // 1) Graceful fallback when no item / texture is loaded yet.
        model.set_magnifier(Some(MagnifierRequest {
            norm_pos: [0.5, 0.5],
            center_px: [150.0, 150.0],
            radius_px: 40.0,
            zoom: 4.0,
            pixelated: false,
        }));
        model.publish();
        let empty_v = model.view_slot().latest().unwrap();
        let st_empty = renderer.prepare(&empty_v, (300.0, 300.0));
        assert!(!st_empty.ready);
        let empty_px = draw_and_read(&gpu, &tgt, Some(wgpu::Color::BLACK), |pass| renderer.draw(pass));
        let empty_center = px_f32(&empty_px, tgt.row_bytes, 150, 150);
        assert!(empty_center[0] < 0.02 && empty_center[1] < 0.02 && empty_center[2] < 0.02);

        // Load item and apply a small develop recipe so `developed_cache` (Rgba16Float) is active.
        model.set_items(Arc::new(vec![ViewerItem {
            id: 1,
            path: PathBuf::from("mag.jpg"),
            kind: MediaKind::Image,
            orientation: Some(1),
        }]));
        model.set_current(Some(0));
        model.set_recipe(
            EditRecipe {
                exposure: Some(Exposure { exposure: 0.1, ..Exposure::default() }),
                ..Default::default()
            },
            false,
        );
        model.set_magnifier(None);
        model.publish();

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let v = model.view_slot().latest().unwrap();
            let st = renderer.prepare(&v, (300.0, 300.0));
            if st.ready && !renderer.needs_frame() {
                break;
            }
            assert!(Instant::now() < deadline, "preview never settled");
            std::thread::sleep(Duration::from_millis(2));
        }

        // 2) Keystone smooth 4× magnifier centered on (200, 200) sampling norm (0.25, 0.25).
        //    Also enable 100% loupe to confirm circular magnifier takes priority.
        //    In 300×300 Fit (0.5×), the 40×40 yellow square is ±10 px on canvas; at 4× Keystone
        //    zoom it expands to ±40 px -> pixel (225, 200) inside the r=45 lens is bright yellow,
        //    while pixel (255, 200) outside the circular lens remains dark blue!
        model.set_diagnostics(ViewerDiagnostics {
            loupe_enabled: true,
            loupe_size_px: 120.0,
            ..Default::default()
        });
        model.set_pointer_uv(Some([0.75, 0.25]));
        model.set_magnifier(Some(MagnifierRequest {
            norm_pos: [0.25, 0.25],
            center_px: [200.0, 200.0],
            radius_px: 32.0,
            zoom: 4.0,
            pixelated: false,
        }));
        model.publish();
        let v_ks = model.view_slot().latest().unwrap();
        renderer.prepare(&v_ks, (300.0, 300.0));
        let ks_px = draw_and_read(&gpu, &tgt, Some(wgpu::Color::BLACK), |pass| renderer.draw(pass));
        let ks_center = px_f32(&ks_px, tgt.row_bytes, 200, 200);
        let ks_mag_offset = px_f32(&ks_px, tgt.row_bytes, 225, 200);
        let ks_aa_edge = px_f32(&ks_px, tgt.row_bytes, 222, 222); // dist ≈ 31.82 on r=32 -> ~76% yellow + ~24% blue
        let ks_outside_circle = px_f32(&ks_px, tgt.row_bytes, 236, 200);
        assert!(
            ks_center[0] > 0.7 && ks_center[1] > 0.6 && ks_center[2] < 0.05,
            "Keystone magnifier center must be yellow: {ks_center:?}"
        );
        assert!(
            ks_mag_offset[0] > 0.7 && ks_mag_offset[1] > 0.6 && ks_mag_offset[2] < 0.05,
            "Keystone 4x zoom must keep (225, 200) inside yellow square: {ks_mag_offset:?}"
        );
        assert!(
            ks_aa_edge[0] > 0.35 && ks_aa_edge[0] < ks_center[0] * 0.9 && ks_aa_edge[2] > ks_center[2] + 0.03,
            "1 px anti-aliased circular edge at r=32 must blend yellow and blue: {ks_aa_edge:?}"
        );
        assert!(
            ks_outside_circle[2] > ks_outside_circle[0] * 3.0,
            "Outside circular Keystone lens must stay dark blue canvas: {ks_outside_circle:?}"
        );

        // 3) Eyedropper pixelated magnifier (`pixelated = true`, `zoom = 6.0`, `radius_px = 45.0`):
        //    `block_px = (45 * 6 / 30).max(6) = 9.0` px per texel -> 10×10 crisp pixel neighborhood!
        //    Sampling norm (450.5/600, 450.5/600) centered at (150, 150):
        //    - (150, 150) & (152, 150) are inside the 9×9 red center block -> pure red!
        //    - (159, 150) (+9 px = +1 texel right) is inside the green block (451, 450) -> pure green!
        //    - (150, 159) (+9 px = +1 texel down) is inside the white block (450, 451) -> white!
        //    - (200, 150) (outside radius 45) remains dark blue canvas!
        model.set_diagnostics(ViewerDiagnostics::default());
        model.set_pointer_uv(None);
        model.set_magnifier(Some(MagnifierRequest {
            norm_pos: [450.5 / 600.0, 450.5 / 600.0],
            center_px: [150.0, 150.0],
            radius_px: 45.0,
            zoom: 6.0,
            pixelated: true,
        }));
        model.publish();
        let v_eye = model.view_slot().latest().unwrap();
        renderer.prepare(&v_eye, (300.0, 300.0));
        let eye_px = draw_and_read(&gpu, &tgt, Some(wgpu::Color::BLACK), |pass| renderer.draw(pass));
        let eye_c0 = px_f32(&eye_px, tgt.row_bytes, 150, 150);
        let eye_c1 = px_f32(&eye_px, tgt.row_bytes, 152, 150);
        let eye_grid = px_f32(&eye_px, tgt.row_bytes, 154, 150);
        let eye_right = px_f32(&eye_px, tgt.row_bytes, 159, 150);
        let eye_down = px_f32(&eye_px, tgt.row_bytes, 150, 159);
        let eye_outside = px_f32(&eye_px, tgt.row_bytes, 200, 150);
        assert!(eye_c0[0] > 0.7 && eye_c0[1] < 0.05 && eye_c0[2] < 0.05, "center red block: {eye_c0:?}");
        assert!(eye_c1[0] > 0.7 && eye_c1[1] < 0.05 && eye_c1[2] < 0.05, "nearest-neighbor unblurred block: {eye_c1:?}");
        assert!(
            eye_grid[1] < eye_right[1] - 0.15 && eye_grid[0] > eye_right[0] + 0.01,
            "1 px hairline pixel grid line at block boundary (154, 150): {eye_grid:?} vs {eye_right:?}"
        );
        assert!(eye_right[1] > 0.6 && eye_right[0] < 0.05 && eye_right[2] < 0.05, "adjacent green pixel block: {eye_right:?}");
        assert!(eye_down[0] > 0.7 && eye_down[1] > 0.7 && eye_down[2] > 0.7, "adjacent white pixel block: {eye_down:?}");
        assert!(eye_outside[2] > eye_outside[0] * 3.0, "outside eyedropper lens must remain dark blue: {eye_outside:?}");

        // 4) Zoomed-in mode + offset pane viewport (`[60, 40, 220, 220]`): swapchain `center_px`
        //    renders accurately at swapchain pixel `(180, 160)` and clips cleanly at pane edges.
        model.set_actual(2.0);
        model.set_magnifier(Some(MagnifierRequest {
            norm_pos: [0.25, 0.25],
            center_px: [180.0, 160.0],
            radius_px: 30.0,
            zoom: 4.0,
            pixelated: false,
        }));
        model.publish();
        let v_zoom = model.view_slot().latest().unwrap();
        let offset_vp = [60.0, 40.0, 220.0, 220.0];
        renderer.prepare_rect(&v_zoom, offset_vp);
        let zoom_px = draw_and_read(&gpu, &tgt, Some(wgpu::Color::BLACK), |pass| {
            pass.set_viewport(60.0, 40.0, 220.0, 220.0, 0.0, 1.0);
            pass.set_scissor_rect(60, 40, 220, 220);
            renderer.draw(pass);
        });
        let zoom_center = px_f32(&zoom_px, tgt.row_bytes, 180, 160);
        let zoom_outside_pane = px_f32(&zoom_px, tgt.row_bytes, 20, 20);
        assert!(zoom_center[0] > 0.7 && zoom_center[1] > 0.6, "zoomed + offset pane center must be yellow: {zoom_center:?}");
        assert!(zoom_outside_pane[0] < 0.02 && zoom_outside_pane[2] < 0.02, "outside pane stays clear black: {zoom_outside_pane:?}");

        // 5) ViewerLayer::set_magnifier_override overrides published view cleanly and updates animating().
        model.set_fit();
        model.set_magnifier(None);
        model.publish();
        let mut layer = ViewerLayer::new(renderer, model.view_slot());
        let frame = mirume_gpu::FrameInfo {
            gpu: &gpu,
            format: wgpu::TextureFormat::Rgba16Float,
            extended: true,
            viewport: mirume_gpu::PxRect { x: 0.0, y: 0.0, w: 300.0, h: 300.0 },
            time: Duration::ZERO,
        };
        layer.prepare(&frame);
        assert!(!layer.animating());

        layer.set_magnifier_override(Some(Some(MagnifierRequest {
            norm_pos: [0.25, 0.25],
            center_px: [220.0, 220.0],
            radius_px: 30.0,
            zoom: 4.0,
            pixelated: false,
        })));
        assert!(layer.animating());
        layer.prepare(&frame);
        assert!(!layer.animating());
        let ov_px = draw_and_read(&gpu, &tgt, Some(wgpu::Color::BLACK), |pass| layer.draw(pass));
        let ov_center = px_f32(&ov_px, tgt.row_bytes, 220, 220);
        assert!(ov_center[0] > 0.7 && ov_center[1] > 0.6, "ViewerLayer override must render yellow lens: {ov_center:?}");

        layer.set_magnifier_override(Some(None));
        assert!(layer.animating());
        layer.prepare(&frame);
        let cleared_px = draw_and_read(&gpu, &tgt, Some(wgpu::Color::BLACK), |pass| layer.draw(pass));
        let cleared_center = px_f32(&cleared_px, tgt.row_bytes, 220, 220);
        assert!(cleared_center[2] > cleared_center[0] * 3.0, "cleared override must restore dark blue canvas: {cleared_center:?}");
    }

    #[test]
    fn multi_image_grid_renders_distinct_tiles_preserves_edited_standin_and_scrolls() {
        let Ok(gpu) = GpuContext::new_headless() else { return };

        // 12 items with distinct preview colors; item 2 has an edited cyan stand-in
        // that must NOT be overwritten by its green unedited preview.
        let mut previews = HashMap::new();
        previews.insert(1, solid_img(64, 64, [240, 20, 20, 255])); // red
        previews.insert(2, solid_img(64, 64, [20, 240, 20, 255])); // green (unedited preview)
        previews.insert(3, solid_img(64, 64, [20, 40, 240, 255])); // blue
        previews.insert(4, solid_img(64, 64, [240, 230, 20, 255])); // yellow
        for id in 5..=12i64 {
            previews.insert(id, solid_img(64, 64, [200, 80, 200, 255])); // magenta
        }

        struct EditedProvider(Arc<std::sync::Mutex<HashMap<i64, DecodedImage>>>);
        impl ThumbStandInProvider for EditedProvider {
            fn load_thumb(&self, item: &ViewerItem) -> Option<DecodedImage> {
                self.0.lock().unwrap_or_else(|e| e.into_inner()).get(&item.id).cloned()
            }

            fn load_edited_thumb(&self, item: &ViewerItem) -> Option<DecodedImage> {
                self.0.lock().unwrap_or_else(|e| e.into_inner()).get(&item.id).cloned()
            }
        }

        let edited_map = Arc::new(std::sync::Mutex::new(HashMap::from([(
            2i64,
            solid_img(48, 48, [10, 230, 240, 255]), // cyan edited stand-in
        )])));

        let tgt = make_target(&gpu, 240, 240);
        let mut renderer = ViewerRenderer::new_with_raw(
            &gpu.device,
            &gpu.queue,
            wgpu::TextureFormat::Rgba16Float,
            Arc::new(crate::loader::MemoryPreviews(Arc::new(previews))),
            None,
            ViewerOptions {
                gpu_cache_slots: 4,
                standin_provider: Some(Arc::new(EditedProvider(Arc::clone(&edited_map)))),
                ..Default::default()
            },
        );

        let mk_item = |id: i64| ViewerItem {
            id,
            path: PathBuf::from(format!("{id}.jpg")),
            kind: MediaKind::Image,
            orientation: Some(1),
        };

        // 1) 4-item 2x2 grid with explicit layout matching 240x240 target.
        let mut model = ViewerModel::new();
        model.set_background(ViewerBackground::Black);
        model.set_multi_layout_px(10.0, 10.0, 10.0, 20.0, 80.0);
        model.set_multi_items(Arc::new((1..=4).map(mk_item).collect()));
        model.publish();
        let v4 = model.view_slot().latest().unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let st = renderer.prepare(&v4, (240.0, 240.0));
            if st.ready && !renderer.needs_frame() {
                break;
            }
            assert!(Instant::now() < deadline, "4-item multi view never settled");
            std::thread::sleep(Duration::from_millis(2));
        }

        let bytes = draw_and_read(&gpu, &tgt, Some(wgpu::Color::BLACK), |pass| renderer.draw(pass));
        let layout4 = multi_grid_rects(4, [0.0, 0.0, 240.0, 240.0], 10.0, 10.0, 10.0, 20.0, 80.0, 0.0);
        let center_of = |c: [f32; 4]| ((c[0] + c[2] * 0.5) as u32, (c[1] + c[3] * 0.5) as u32);
        let (x0, y0) = center_of(layout4.cells[0]);
        let (x1, y1) = center_of(layout4.cells[1]);
        let (x2, y2) = center_of(layout4.cells[2]);
        let (x3, y3) = center_of(layout4.cells[3]);
        let p0 = px_f32(&bytes, tgt.row_bytes, x0, y0);
        let p1 = px_f32(&bytes, tgt.row_bytes, x1, y1);
        let p2 = px_f32(&bytes, tgt.row_bytes, x2, y2);
        let p3 = px_f32(&bytes, tgt.row_bytes, x3, y3);
        let gap_px = px_f32(&bytes, tgt.row_bytes, 120, 120);

        assert!(p0[0] > 0.7 && p0[1] < 0.05 && p0[2] < 0.05, "tile 0 must be red: {p0:?}");
        assert!(p1[1] > 0.7 && p1[2] > 0.7 && p1[0] < 0.05, "tile 1 must keep cyan edited stand-in: {p1:?}");
        assert!(p2[2] > 0.7 && p2[0] < 0.05 && p2[1] < 0.1, "tile 2 must be blue: {p2:?}");
        assert!(p3[0] > 0.7 && p3[1] > 0.6 && p3[2] < 0.05, "tile 3 must be yellow: {p3:?}");
        assert!(gap_px[0] < 0.02 && gap_px[1] < 0.02 && gap_px[2] < 0.02, "center gap must show black bg: {gap_px:?}");

        // 2) invalidate_standins refreshes edited tile 2 to orange without touching others.
        edited_map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(2, solid_img(48, 48, [250, 120, 10, 255]));
        renderer.invalidate_standins(&[2]);
        assert!(renderer.needs_frame());
        renderer.prepare(&v4, (240.0, 240.0));
        let bytes_inv = draw_and_read(&gpu, &tgt, Some(wgpu::Color::BLACK), |pass| renderer.draw(pass));
        let p1_new = px_f32(&bytes_inv, tgt.row_bytes, x1, y1);
        assert!(p1_new[0] > 0.8 && p1_new[1] > 0.15 && p1_new[2] < 0.05, "invalidated edited tile must show orange: {p1_new:?}");

        // 3) 12-item scrollable multi-image grid with partial top/bottom clipping + dynamic cache floor > 4.
        model.set_multi_layout_px(8.0, 8.0, 8.0, 8.0, 64.0);
        model.set_multi_items(Arc::new((1..=12).map(mk_item).collect()));
        model.set_multi_scroll_px(30.0);
        model.publish();
        let v12 = model.view_slot().latest().unwrap();

        loop {
            let st = renderer.prepare(&v12, (240.0, 240.0));
            if st.ready && !renderer.needs_frame() {
                break;
            }
            assert!(Instant::now() < deadline, "12-item scrolled multi view never settled");
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(
            renderer.last_stats().gpu_cached >= 6,
            "dynamic cache floor must retain all visible tiles without thrashing: {}",
            renderer.last_stats().gpu_cached
        );
        let scrolled_px = draw_and_read(&gpu, &tgt, Some(wgpu::Color::BLACK), |pass| {
            renderer.draw_viewport(pass, 0, (240, 240));
        });
        // Tile 5+ (magenta) should now be visible in the lower half of the 240x240 target.
        let p_lower = px_f32(&scrolled_px, tgt.row_bytes, 120, 200);
        assert!(p_lower[0] > 0.4 && p_lower[2] > 0.4, "scrolled lower tile must render magenta: {p_lower:?}");
    }
}
