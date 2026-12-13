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

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bytemuck::{Pod, Zeroable};
use mirume_core::MediaKind;
use mirume_develop::optics::GeometryMath;
use mirume_develop::{
    DevelopEngine, DevelopPlan, DevelopView, EditRecipe, LogInterpretation, MomentsQuality,
    NormalizedRect,
};
use mirume_media::log_color::LogProfile;
use mirume_raw::{CfaPattern, RawGpuPipeline, RawMeta, RawRenderParams};
use mirume_video::{ColorHookParams, GpuVideoFrame, VideoRenderer, f16_to_f32};

use crate::loader::{LoaderOptions, LoaderStats, PreviewLoader, PreviewProvider, wanted_window};
use crate::model::{
    AsShotWbSlot, CompareMode, HistogramSlot, ImageSizeSlot, MAX_COMPARE_SPLIT, MIN_COMPARE_SPLIT,
    PointerSample, PointerSampleSlot, ViewSlot, ViewerDiagnostics, ViewerItem, ViewerView,
    image_rect, loupe_rect, loupe_zoom,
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

#[derive(Clone, Debug)]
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
    /// `[zoom_scale, focus_peaking_strength, pixel_grid_enabled (0/1), 0.0]`
    diag_params: [f32; 4],
    /// `[flags (bit 0 = focus peaking, bit 1 = clipping), active_zones_mask, 0, 0]`
    diag_flags: [u32; 4],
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
                0.0,
            ],
            diag_flags: [flags, u32::from(diag.active_zones_mask & 0x07FF), 0, 0],
        }
    }

    fn with_loupe_border(mut self) -> Self {
        self.diag_flags[2] = 1;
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
    texture: wgpu::Texture,
    touch: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DevelopSourceKey {
    item_id: i64,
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
    prepared: Option<PreparedPane>,
}

struct PreparedLoupe {
    sub_rect: [f32; 4],
    bind: wgpu::BindGroup,
}

struct PreparedPane {
    viewport_rect: [f32; 4],
    compare: CompareMode,
    primary_bind: wgpu::BindGroup,
    after_bind: Option<wgpu::BindGroup>,
    video_bind: Option<wgpu::BindGroup>,
    side_by_side_rects: Option<([f32; 4], [f32; 4])>,
    loupe: Option<PreparedLoupe>,
}

const READBACK_ROW_BYTES: u32 = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT; // 256 bytes >= 3 * 8 bytes
const READBACK_BUF_SIZE: u64 = (READBACK_ROW_BYTES * 3) as u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReadbackState {
    Idle,
    Mapping,
}

struct PointerReadbackSlot {
    buffer: wgpu::Buffer,
    state: ReadbackState,
    ready: Arc<AtomicBool>,
    ok: Arc<AtomicBool>,
    is_f16: bool,
    width: u32,
    height: u32,
}

pub struct ViewerRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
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
    develop_renders: u64,

    histogram: HistogramSlot,
    image_size_slot: ImageSizeSlot,
    pointer_sample_slot: PointerSampleSlot,
    as_shot_wb_slot: AsShotWbSlot,
    pointer_readbacks: [PointerReadbackSlot; 2],
    pointer_next_slot: usize,
    histogram_key: Option<(DevelopSourceKey, u64)>,
    histogram_computes: u64,
    last_lut_serial: u64,
    last_masks_serial: u64,

    video: VideoRenderer,
    active_video_id: Option<i64>,
    active_video_frame: Option<GpuVideoFrame>,
    video_frame_seq: u64,
    video_linear_cache: Option<VideoLinearCache>,
    video_linear_allocations: u64,
    video_playing: bool,

    options: ViewerOptions,
    gpu_cache: HashMap<i64, GpuEntry>,
    clock: u64,
    items_seen: Option<Arc<Vec<ViewerItem>>>,
    active_id: Option<i64>,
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
                targets: &[Some(format.into())],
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
        let pointer_readbacks = [make_readback_slot(device), make_readback_slot(device)];

        Self {
            device: device.clone(),
            queue: queue.clone(),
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
            develop_renders: 0,
            histogram,
            image_size_slot,
            pointer_sample_slot,
            as_shot_wb_slot,
            pointer_readbacks,
            pointer_next_slot: 0,
            histogram_key: None,
            histogram_computes: 0,
            last_lut_serial: 0,
            last_masks_serial: 0,
            video,
            active_video_id: None,
            active_video_frame: None,
            video_frame_seq: 0,
            video_linear_cache: None,
            video_linear_allocations: 0,
            video_playing: false,
            options,
            gpu_cache: HashMap::new(),
            clock: 0,
            items_seen: None,
            active_id: None,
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
        self.pending
            || self.video_playing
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
        self.prepare_viewport_inner(0, view, viewport_rect, true)
    }

    /// Prepares a secondary viewer pane (`id != 0`, e.g. synchronized 100% detail
    /// pane or picture-in-picture loupe) in the same 120 Hz frame.
    ///
    /// Shares the preview/RAW GPU cache and the developed `Rgba16Float` output
    /// texture with the primary pane so [`DevelopEngine`] only runs once when
    /// multiple panes view the same `(item_id, recipe_hash)`.
    pub fn prepare_secondary_viewport(
        &mut self,
        id: u64,
        view: &ViewerView,
        viewport_rect: [f32; 4],
    ) -> ViewerFrameStats {
        self.prepare_viewport_inner(id, view, viewport_rect, false)
    }

    fn prepare_viewport_inner(
        &mut self,
        pane_id: u64,
        view: &ViewerView,
        viewport_rect: [f32; 4],
        is_primary: bool,
    ) -> ViewerFrameStats {
        // Non-blocking harvest of any completed 3×3 pointer readback.
        let _ = self.device.poll(wgpu::PollType::Poll);
        self.harvest_pointer_readbacks();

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
        self.write_pane_bg(pane_id, vp_w, vp_h, bg);

        if is_primary && !self.items_seen.as_ref().is_some_and(|seen| Arc::ptr_eq(seen, &view.items)) {
            self.loader.clear_failed();
            if let Some(rl) = &self.raw_loader {
                rl.clear_failed();
            }
            self.items_seen = Some(Arc::clone(&view.items));
        }

        let Some(cur_idx) = view.current.filter(|&i| i < view.items.len()) else {
            if is_primary {
                self.active_id = None;
                self.active_video_id = None;
                self.active_video_frame = None;
                self.video_linear_cache = None;
                self.video_playing = false;
                self.pending = false;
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
            }
            let u = Uniforms::from_diag([0.0; 4], vp_w, vp_h, 0.0, 1, bg, self.options.colors.placeholder, 1.0, diag);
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
        if is_primary {
            self.active_id = Some(active_id);
        }

        // Live video path (supports zero-copy direct draw OR Rgba16Float -> DevelopEngine live grading).
        if active_item.kind == MediaKind::Video {
            if is_primary {
                self.as_shot_wb_slot.set(None);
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
                let need_linear = need_develop
                    || diag.any_overlay_active()
                    || diag.loupe_enabled
                    || matches!(compare, CompareMode::Split { .. } | CompareMode::SideBySide)
                    || view.pointer_uv.is_some()
                    || view.want_histogram;

                let out_video_size = if !need_linear {
                    let rect = image_rect(vw as f32, vh as f32, vp_w, vp_h, view.zoom);
                    let hook = ColorHookParams { log_profile: effective_log, ..Default::default() };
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
                    self.prepare_textured_pane(
                        pane_id,
                        viewport_rect,
                        (tw, th),
                        after_dims,
                        1,
                        view,
                        compare,
                        bg,
                        diag,
                        TextureOrigin::VideoLinear,
                        use_dev,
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

        // Still / RAW progressive path: upload embedded preview immediately.
        if !self.gpu_cache.contains_key(&active_id)
            && let Some(loaded) = self.loader.get(active_id)
        {
            self.upload_entry(active_id, &loaded.image);
        }

        // Progressive RAW full-render upgrade for the active RAW item.
        if let Some(rl) = &self.raw_loader {
            if is_primary {
                rl.set_active(Some(active_item));
            }
            let already_full = self.gpu_cache.get(&active_id).is_some_and(|e| e.full_raw);
            if !already_full
                && active_item.kind == MediaKind::Raw
                && let Some(raw_frame) = rl.take_or_get(active_id)
                && let Some(pipe) = &self.raw_pipe
                && let Ok(tex) = pipe.render_with_device(
                    &self.device,
                    &self.queue,
                    &raw_frame,
                    &RawRenderParams::from_meta(&raw_frame.meta),
                )
            {
                let (rw, rh) = raw_frame.meta.output_size();
                let orient = if (2..=8).contains(&raw_frame.meta.orientation) {
                    raw_frame.meta.orientation
                } else {
                    active_item.orientation.unwrap_or(1).clamp(1, 8)
                };
                let as_shot_wb = raw_as_shot_kelvin_tint(&raw_frame.meta);
                self.gpu_cache.insert(
                    active_id,
                    GpuEntry {
                        width: rw,
                        height: rh,
                        orientation: orient,
                        full_raw: true,
                        as_shot_wb,
                        dng_warp: raw_frame.meta.dng_warp.clone(),
                        dng_vignette: raw_frame.meta.dng_vignette.clone(),
                        texture: tex,
                        touch: self.clock,
                    },
                );
                self.uploads += 1;
                self.evict_gpu_cache(active_id);
            }
        }

        if is_primary {
            if active_item.kind == MediaKind::Raw {
                let wb = self.gpu_cache.get(&active_id).and_then(|e| e.as_shot_wb);
                self.as_shot_wb_slot.set(wb);
            } else {
                self.as_shot_wb_slot.set(None);
            }
        }

        // Warm at most one ready neighbour preview per frame into the GPU cache.
        if is_primary {
            for neighbor in wanted.iter().skip(1) {
                if !self.gpu_cache.contains_key(&neighbor.id)
                    && let Some(loaded) = self.loader.get(neighbor.id)
                {
                    self.upload_entry(neighbor.id, &loaded.image);
                    break;
                }
            }
        }

        let (ready, full_raw, image_size, develop_pending) = if let Some(entry) = self.gpu_cache.get_mut(&active_id) {
            entry.touch = self.clock;
            let orient = entry.orientation;
            let (dw, dh) = if matches!(orient, 5..=8) {
                (entry.height, entry.width)
            } else {
                (entry.width, entry.height)
            };
            let is_full = entry.full_raw;
            let (ew, eh) = (entry.width, entry.height);

            let eff_recipe = effective_still_recipe(view);
            let need_develop = (!eff_recipe.is_visually_neutral() || view.mask_overlay_layer.is_some())
                && compare != CompareMode::Before;
            let source_key = DevelopSourceKey {
                item_id: active_id,
                full_raw: is_full,
                video_seq: 0,
                log_profile: None,
            };
            let (has_dev, dev_pending) = self.ensure_developed_for_still(
                source_key,
                active_item,
                ew,
                eh,
                orient,
                view,
                &eff_recipe,
                need_develop,
            );
            let use_dev = need_develop && has_dev;
            let after_dims = if use_dev {
                GeometryMath::output_size(eff_recipe.geometry.as_ref(), (dw, dh))
            } else {
                (dw, dh)
            };

            self.prepare_textured_pane(
                pane_id,
                viewport_rect,
                (dw, dh),
                after_dims,
                orient,
                view,
                compare,
                bg,
                diag,
                TextureOrigin::Still(active_id),
                use_dev,
            );

            if is_primary {
                if let Some(puv) = view.pointer_uv {
                    self.enqueue_pointer_sample(
                        puv,
                        orient,
                        TextureOrigin::Still(active_id),
                        use_dev && compare != CompareMode::Before,
                    );
                } else {
                    self.pointer_sample_slot.set(None);
                }
            }

            (true, is_full, Some(after_dims), dev_pending)
        } else {
            let pw = (vp_w * 0.5).min(vp_h * 0.75);
            let ph = pw * (2.0 / 3.0);
            let rect = [(vp_w - pw) * 0.5, (vp_h - ph) * 0.5, pw, ph];
            let u = Uniforms::from_diag(rect, vp_w, vp_h, 1.0, 1, bg, self.options.colors.placeholder, 1.0, diag);
            self.store_simple_pane(pane_id, viewport_rect, compare, u, None, None);
            (false, false, None, false)
        };

        let raw_pending = active_item.kind == MediaKind::Raw
            && !full_raw
            && self.raw_loader.as_ref().is_some_and(|r| r.is_pending(active_id));
        if is_primary {
            self.pending = ((!ready || develop_pending) && !self.loader.is_failed(active_id)) || raw_pending;
            self.image_size_slot.set(image_size);
        } else if develop_pending {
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

    fn ensure_developed_for_video(
        &mut self,
        source_key: DevelopSourceKey,
        view: &ViewerView,
        eff_recipe: &EditRecipe,
        need_develop: bool,
    ) -> bool {
        let rhash = view_develop_hash(view, eff_recipe);
        let hist_key = if view.want_histogram && !view.wb_dragging {
            Some((source_key, rhash))
        } else {
            None
        };
        let need_histogram = hist_key.is_some() && hist_key != self.histogram_key;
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
        eng.set_as_shot_wb(None);
        if self.develop_loaded != Some(source_key) {
            eng.load_from_rgba16f_texture(&vcache.texture, tw, th, 1);
            eng.set_dng_opcodes(None, None);
            self.develop_loaded = Some(source_key);
        }
        if !eng.has_image() {
            return false;
        }
        if need_histogram
            && let Some(key) = hist_key
            && let Some(hist) = eng.compute_histogram(eff_recipe)
        {
            self.histogram.set(Some(Arc::new(hist)));
            self.histogram_key = Some(key);
            self.histogram_computes += 1;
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
        active_item: &ViewerItem,
        ew: u32,
        eh: u32,
        orient: u16,
        view: &ViewerView,
        eff_recipe: &EditRecipe,
        need_develop: bool,
    ) -> (bool, bool) {
        let rhash = view_develop_hash(view, eff_recipe);
        let hist_key = if view.want_histogram && !view.wb_dragging {
            Some((source_key, rhash))
        } else {
            None
        };
        let need_histogram = hist_key.is_some() && hist_key != self.histogram_key;
        let dev_key = DevelopedKey { source: source_key, recipe_hash: rhash, wb_dragging: view.wb_dragging };
        let cache_hit = self.developed_cache.as_ref().is_some_and(|d| d.key == dev_key);
        if (!need_develop || cache_hit) && !need_histogram {
            return (cache_hit, false);
        }

        let eng = self
            .develop
            .get_or_insert_with(|| DevelopEngine::new(self.device.clone(), self.queue.clone()));
        let (dng_warp, dng_vig, as_shot_wb) = self
            .gpu_cache
            .get(&source_key.item_id)
            .map(|e| (e.dng_warp.clone(), e.dng_vignette.clone(), e.as_shot_wb))
            .unwrap_or((None, None, None));
        eng.set_is_raw(source_key.full_raw);
        eng.set_as_shot_wb(if source_key.full_raw { as_shot_wb } else { None });
        if self.develop_loaded != Some(source_key) {
            if source_key.full_raw {
                if let Some(entry) = self.gpu_cache.get(&source_key.item_id) {
                    eng.load_from_rgba16f_texture(&entry.texture, ew, eh, orient);
                    eng.set_dng_opcodes(dng_warp, dng_vig);
                    self.develop_loaded = Some(source_key);
                }
            } else if let Some(loaded) = self.loader.get(source_key.item_id) {
                eng.load_rgba8_srgb(loaded.image.width, loaded.image.height, &loaded.image.rgba, orient);
                eng.set_dng_opcodes(dng_warp, dng_vig);
                self.develop_loaded = Some(source_key);
            } else {
                self.loader.request_priority(active_item.clone());
                let waiting = !self.loader.is_failed(source_key.item_id);
                return (false, waiting);
            }
        }
        sync_engine_view_context(eng, view, &mut self.last_lut_serial, &mut self.last_masks_serial);
        if !eng.has_image() || self.develop_loaded != Some(source_key) {
            return (false, false);
        }
        if need_histogram
            && let Some(key) = hist_key
            && let Some(hist) = eng.compute_histogram(eff_recipe)
        {
            self.histogram.set(Some(Arc::new(hist)));
            self.histogram_key = Some(key);
            self.histogram_computes += 1;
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
    ) {
        let vp_w = viewport_rect[2].max(1.0);
        let vp_h = viewport_rect[3].max(1.0);
        let (bw, bh) = (before_dims.0.max(1) as f32, before_dims.1.max(1) as f32);
        let (aw, ah) = if use_dev {
            (after_dims.0.max(1) as f32, after_dims.1.max(1) as f32)
        } else {
            (bw, bh)
        };
        let placeholder = self.options.colors.placeholder;

        let before_tex = match origin {
            TextureOrigin::Still(id) => self.gpu_cache.get(&id).map(|e| &e.texture).unwrap_or(&self.fallback_tex),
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

        match compare {
            CompareMode::SideBySide => {
                let gap = if vp_w >= 8.0 { 2.0 } else { 0.0 };
                let left_w = ((vp_w - gap) * 0.5).floor().max(1.0);
                let right_w = (vp_w - gap - left_w).max(1.0);
                let left_rect = image_rect(bw, bh, left_w, vp_h, view.zoom);
                let right_rect = image_rect(aw, ah, right_w, vp_h, view.zoom);
                let left_scale = left_rect[2] / bw;
                let right_scale = right_rect[2] / aw;

                let u_left = Uniforms::from_diag(
                    left_rect,
                    left_w,
                    vp_h,
                    2.0,
                    before_orient,
                    bg,
                    placeholder,
                    left_scale,
                    diag,
                );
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
                );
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
                let loupe = build_loupe(
                    &slot.loupe_uniforms,
                    after_tex,
                    after_orient,
                    aw,
                    ah,
                    sub_right,
                    right_rect,
                );
                slot.prepared = Some(PreparedPane {
                    viewport_rect,
                    compare,
                    primary_bind,
                    after_bind: Some(after_bind),
                    video_bind: None,
                    side_by_side_rects: Some((sub_left, sub_right)),
                    loupe,
                });
            }
            CompareMode::Split { .. } => {
                let before_rect = image_rect(bw, bh, vp_w, vp_h, view.zoom);
                let after_rect = image_rect(aw, ah, vp_w, vp_h, view.zoom);
                let before_scale = before_rect[2] / bw;
                let after_scale = after_rect[2] / aw;
                let u_before = Uniforms::from_diag(
                    before_rect,
                    vp_w,
                    vp_h,
                    2.0,
                    before_orient,
                    bg,
                    placeholder,
                    before_scale,
                    diag,
                );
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
                );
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
                let loupe = build_loupe(
                    &slot.loupe_uniforms,
                    after_tex,
                    after_orient,
                    aw,
                    ah,
                    viewport_rect,
                    after_rect,
                );
                slot.prepared = Some(PreparedPane {
                    viewport_rect,
                    compare,
                    primary_bind,
                    after_bind: Some(after_bind),
                    video_bind: None,
                    side_by_side_rects: None,
                    loupe,
                });
            }
            CompareMode::Before => {
                let rect = image_rect(bw, bh, vp_w, vp_h, view.zoom);
                let zoom_scale = rect[2] / bw;
                let u = Uniforms::from_diag(rect, vp_w, vp_h, 2.0, before_orient, bg, placeholder, zoom_scale, diag);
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
                    primary_bind,
                    after_bind: None,
                    video_bind: None,
                    side_by_side_rects: None,
                    loupe,
                });
            }
            CompareMode::Off => {
                let rect = image_rect(aw, ah, vp_w, vp_h, view.zoom);
                let zoom_scale = rect[2] / aw;
                let u = Uniforms::from_diag(rect, vp_w, vp_h, 2.0, after_orient, bg, placeholder, zoom_scale, diag);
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
                    primary_bind,
                    after_bind: None,
                    video_bind: None,
                    side_by_side_rects: None,
                    loupe,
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
            primary_bind,
            after_bind: None,
            video_bind,
            side_by_side_rects: None,
            loupe: None,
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

        if let Some(vbind) = &prep.video_bind {
            self.video.draw(pass, vbind);
        } else {
            match prep.compare {
                CompareMode::Split { position } => {
                    let pos = position.clamp(MIN_COMPARE_SPLIT, MAX_COMPARE_SPLIT);
                    let split_w = ((vp.2 as f32) * pos).round().clamp(0.0, vp.2 as f32) as u32;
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
                TextureOrigin::Still(id) => {
                    let Some(e) = self.gpu_cache.get(&id) else { return };
                    (&e.texture, orient)
                }
                TextureOrigin::VideoLinear => {
                    let Some(v) = self.video_linear_cache.as_ref() else { return };
                    (&v.texture, 1u16)
                }
            }
        };
        let is_f16 = tex.format() == wgpu::TextureFormat::Rgba16Float;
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
        rb.is_f16 = is_f16;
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
                if rb.ok.load(Ordering::Acquire)
                    && let Ok(view) = rb.buffer.slice(..).get_mapped_range()
                {
                    let mut sum = [0.0f64; 3];
                    let mut count = 0u32;
                    for y in 0..rb.height {
                        let row = (y * READBACK_ROW_BYTES) as usize;
                        for x in 0..rb.width {
                            if rb.is_f16 {
                                let i = row + (x * 8) as usize;
                                sum[0] += f64::from(f16_to_f32(u16::from_le_bytes([view[i], view[i + 1]])));
                                sum[1] += f64::from(f16_to_f32(u16::from_le_bytes([view[i + 2], view[i + 3]])));
                                sum[2] += f64::from(f16_to_f32(u16::from_le_bytes([view[i + 4], view[i + 5]])));
                            } else {
                                let i = row + (x * 4) as usize;
                                sum[0] += f64::from(srgb_u8_to_linear(view[i]));
                                sum[1] += f64::from(srgb_u8_to_linear(view[i + 1]));
                                sum[2] += f64::from(srgb_u8_to_linear(view[i + 2]));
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
                rb.state = ReadbackState::Idle;
                rb.ready.store(false, Ordering::Release);
            }
        }
    }

    fn upload_entry(&mut self, id: i64, img: &mirume_media::DecodedImage) {
        let max_dim = self.device.limits().max_texture_dimension_2d;
        if img.width == 0 || img.height == 0 || img.width > max_dim || img.height > max_dim {
            return;
        }
        let tex = upload_texture(&self.device, &self.queue, img.width, img.height, &img.rgba);
        self.gpu_cache.insert(
            id,
            GpuEntry {
                width: img.width,
                height: img.height,
                orientation: 1,
                full_raw: false,
                as_shot_wb: None,
                dng_warp: None,
                dng_vignette: None,
                texture: tex,
                touch: self.clock,
            },
        );
        self.uploads += 1;
        self.evict_gpu_cache(id);
    }

    fn evict_gpu_cache(&mut self, keep_id: i64) {
        let cap = self.options.gpu_cache_slots.max(1);
        while self.gpu_cache.len() > cap {
            let victim = self
                .gpu_cache
                .iter()
                .filter(|&(&k, _)| Some(k) != self.active_id && k != keep_id)
                .min_by_key(|(_, e)| e.touch)
                .map(|(&k, _)| k);
            let Some(k) = victim else { break };
            self.gpu_cache.remove(&k);
        }
    }

    fn write_pane_bg(&self, pane_id: u64, vp_w: f32, vp_h: f32, background: [f32; 4]) {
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
        );
        self.queue.write_buffer(&slot.bg_uniforms, 0, bytemuck::bytes_of(&u));
    }
}

#[derive(Clone, Copy)]
enum TextureOrigin {
    Still(i64),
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
        if geom.angle.abs() > 1e-9 {
            geom.crop = Some(NormalizedRect::FULL);
            r.geometry = Some(geom);
        } else {
            geom.crop = None;
            r.geometry = if geom.is_default() { None } else { Some(geom) };
        }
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

fn view_develop_hash(view: &ViewerView, eff_recipe: &EditRecipe) -> u64 {
    let mut h = DefaultHasher::new();
    eff_recipe.content_hash().hash(&mut h);
    view.crop_editing.hash(&mut h);
    let plan = DevelopPlan::from_recipe(eff_recipe);
    plan.moments_key().hash(&mut h);
    plan.guided_key().hash(&mut h);
    plan.llap_key().hash(&mut h);
    plan.llap_active.hash(&mut h);
    bytemuck::bytes_of(&plan.uniforms).hash(&mut h);
    view.mask_overlay_layer.hash(&mut h);
    view.external_masks_serial.hash(&mut h);
    view.lut_resolver_serial.hash(&mut h);
    h.finish()
}

fn sync_engine_view_context(
    eng: &mut DevelopEngine,
    view: &ViewerView,
    last_lut_serial: &mut u64,
    last_masks_serial: &mut u64,
) {
    eng.set_active_layer_index(view.active_layer_index);
    eng.set_mask_overlay(mirume_develop::compositor::MaskOverlayConfig {
        active_layer_index: view.mask_overlay_layer,
        ..Default::default()
    });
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
        is_f16: false,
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
}

impl ViewerLayer {
    pub fn new(renderer: ViewerRenderer, slot: ViewSlot) -> Self {
        Self { renderer, slot, drawn_serial: 0 }
    }

    pub fn renderer(&self) -> &ViewerRenderer {
        &self.renderer
    }

    pub fn renderer_mut(&mut self) -> &mut ViewerRenderer {
        &mut self.renderer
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

    pub fn image_size_slot(&self) -> ImageSizeSlot {
        self.renderer.image_size_slot()
    }

    pub fn slot(&self) -> &ViewSlot {
        &self.slot
    }
}

impl mirume_gpu::Layer for ViewerLayer {
    fn prepare(&mut self, frame: &mirume_gpu::FrameInfo<'_>) {
        let serial = self.slot.serial();
        if let Some(view) = self.slot.latest() {
            self.renderer.prepare_rect(
                &view,
                [frame.viewport.x, frame.viewport.y, frame.viewport.w, frame.viewport.h],
            );
            self.drawn_serial = serial.max(view.serial);
        }
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        self.renderer.draw(pass);
    }

    fn animating(&self) -> bool {
        self.slot.serial() != self.drawn_serial || self.renderer.needs_frame()
    }
}

#[cfg(test)]
mod tests {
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
}
