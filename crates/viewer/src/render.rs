//! GPU viewer renderer and [`ViewerLayer`] (`mirume_gpu::Layer`).
//!
//! - Keeps a small GPU texture LRU (default 4 textures) populated on the render
//!   thread from [`PreviewLoader`]'s decoded RAM cache for instant stepping.
//! - Progressively upgrades active RAW items via [`RawLoader`] +
//!   [`mirume_raw::RawGpuPipeline`] directly into unclipped scene-linear
//!   `Rgba16Float` textures.
//! - Renders live zero-copy hardware-decoded video frames via
//!   [`mirume_video::VideoRenderer`] with display-only 3D LOG LUT support.

use std::collections::HashMap;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use mirume_core::MediaKind;
use mirume_develop::{DevelopEngine, DevelopView, MomentsQuality};
use mirume_raw::{RawGpuPipeline, RawRenderParams};
use mirume_video::{ColorHookParams, GpuVideoFrame, VideoRenderer};

use crate::loader::{LoaderOptions, LoaderStats, PreviewLoader, PreviewProvider, wanted_window};
use crate::model::{ViewSlot, ViewerItem, ViewerView, image_rect};
use crate::raw_loader::{RawLoader, RawProvider};

pub(crate) const WGSL: &str = include_str!("viewer.wgsl");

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
}

impl Default for ViewerOptions {
    fn default() -> Self {
        Self { loader: LoaderOptions::default(), gpu_cache_slots: 4, colors: ViewerColors::default() }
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
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniforms {
    rect: [f32; 4],
    viewport_mode: [f32; 4],
    background: [f32; 4],
    placeholder: [f32; 4],
}

struct GpuEntry {
    width: u32,
    height: u32,
    orientation: u16,
    full_raw: bool,
    texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    touch: u64,
}

pub struct ViewerRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface_format: wgpu::TextureFormat,
    pipeline: wgpu::RenderPipeline,
    uniforms: wgpu::Buffer,
    sampler: wgpu::Sampler,
    fallback_bind: wgpu::BindGroup,
    _fallback_tex: wgpu::Texture,

    loader: PreviewLoader,
    raw_loader: Option<RawLoader>,
    raw_pipe: Option<RawGpuPipeline>,
    develop: Option<DevelopEngine>,
    develop_loaded: Option<(i64, bool)>,
    develop_active: bool,
    video: VideoRenderer,
    active_video_id: Option<i64>,
    active_video_frame: Option<GpuVideoFrame>,
    active_video_bind: Option<wgpu::BindGroup>,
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
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("viewer uniforms"),
            size: std::mem::size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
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
        let fallback_bind = make_bind_group(device, &pipeline, &uniforms, &sampler, &fallback_tex);
        let loader = PreviewLoader::new(provider, options.loader.clone());
        let (raw_loader, raw_pipe) = match raw_provider {
            Some(rp) => (Some(RawLoader::new(rp)), Some(RawGpuPipeline::new(device))),
            None => (None, None),
        };
        let mut video = VideoRenderer::new(device, queue, format);
        video.set_background(options.colors.background);

        Self {
            device: device.clone(),
            queue: queue.clone(),
            surface_format: format,
            pipeline,
            uniforms,
            sampler,
            fallback_bind,
            _fallback_tex: fallback_tex,
            loader,
            raw_loader,
            raw_pipe,
            develop: None,
            develop_loaded: None,
            develop_active: false,
            video,
            active_video_id: None,
            active_video_frame: None,
            active_video_bind: None,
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

    /// Prepares uniforms, kicks off prefetching and optional RAW full-render
    /// upgrade, polls live video frames, and uploads ready textures to the GPU.
    pub fn prepare(&mut self, view: &ViewerView, viewport_px: (f32, f32)) -> ViewerFrameStats {
        self.settled_seen = self.loader.settled_count();
        self.raw_settled_seen = self.raw_loader.as_ref().map_or(0, RawLoader::settled_count);
        self.clock += 1;
        let vp_w = viewport_px.0.max(1.0);
        let vp_h = viewport_px.1.max(1.0);

        if !self.items_seen.as_ref().is_some_and(|seen| Arc::ptr_eq(seen, &view.items)) {
            self.loader.clear_failed();
            if let Some(rl) = &self.raw_loader {
                rl.clear_failed();
            }
            self.items_seen = Some(Arc::clone(&view.items));
        }

        let Some(cur_idx) = view.current.filter(|&i| i < view.items.len()) else {
            self.active_id = None;
            self.active_video_id = None;
            self.active_video_frame = None;
            self.active_video_bind = None;
            self.video_playing = false;
            self.develop_active = false;
            self.pending = false;
            self.loader.set_wanted(&[]);
            if let Some(rl) = &self.raw_loader {
                rl.set_active(None);
            }
            self.write_uniforms([0.0; 4], vp_w, vp_h, 0.0, 1);
            self.stats = ViewerFrameStats {
                active_id: None,
                ready: false,
                full_raw: false,
                video_active: false,
                image_size: None,
                gpu_cached: self.gpu_cache.len(),
                uploads: self.uploads,
            };
            return self.stats;
        };

        let wanted = wanted_window(
            &view.items,
            cur_idx,
            view.direction,
            self.options.loader.prefetch_ahead,
            self.options.loader.prefetch_behind,
        );
        self.loader.set_wanted(&wanted);

        let active_item = &view.items[cur_idx];
        let active_id = active_item.id;
        self.active_id = Some(active_id);

        // Live video path when viewing a video with an active hardware puller.
        if active_item.kind == MediaKind::Video
            && let Some(src) = &view.video_source
        {
            if self.active_video_id != Some(active_id) {
                self.active_video_id = Some(active_id);
                self.active_video_frame = None;
                self.active_video_bind = None;
            }
            if let Some(new_frame) = self.video.poll_source(src) {
                self.active_video_frame = Some(new_frame);
                self.uploads += 1;
            }
            self.video_playing = src.is_playing();
            if let Some(vframe) = &self.active_video_frame {
                let (vw, vh) = (vframe.color.width.max(1), vframe.color.height.max(1));
                let rect = image_rect(vw as f32, vh as f32, vp_w, vp_h, view.zoom);
                let hook = ColorHookParams { log_profile: view.log_profile, ..Default::default() };
                let bind = self.video.prepare_bind_group(
                    vframe,
                    &hook,
                    (vp_w.round() as u32, vp_h.round() as u32),
                    Some(rect),
                );
                self.active_video_bind = Some(bind);
                self.develop_active = false;
                self.pending = false;
                if let Some(rl) = &self.raw_loader {
                    rl.set_active(None);
                }
                self.stats = ViewerFrameStats {
                    active_id: Some(active_id),
                    ready: true,
                    full_raw: false,
                    video_active: true,
                    image_size: Some((vw, vh)),
                    gpu_cached: self.gpu_cache.len(),
                    uploads: self.uploads,
                };
                return self.stats;
            }
        } else {
            self.active_video_id = None;
            self.active_video_frame = None;
            self.active_video_bind = None;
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
            rl.set_active(Some(active_item));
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
                let orient = active_item.orientation.unwrap_or(raw_frame.meta.orientation).clamp(1, 8);
                let bind_group =
                    make_bind_group(&self.device, &self.pipeline, &self.uniforms, &self.sampler, &tex);
                self.gpu_cache.insert(
                    active_id,
                    GpuEntry {
                        width: rw,
                        height: rh,
                        orientation: orient,
                        full_raw: true,
                        texture: tex,
                        bind_group,
                        touch: self.clock,
                    },
                );
                self.uploads += 1;
                self.evict_gpu_cache(active_id);
            }
        }

        // Warm at most one ready neighbour preview per frame into the GPU cache.
        for neighbor in wanted.iter().skip(1) {
            if !self.gpu_cache.contains_key(&neighbor.id)
                && let Some(loaded) = self.loader.get(neighbor.id)
            {
                self.upload_entry(neighbor.id, &loaded.image);
                break;
            }
        }

        self.develop_active = false;
        let (ready, full_raw, image_size) = if let Some(entry) = self.gpu_cache.get_mut(&active_id) {
            entry.touch = self.clock;
            let orient = entry.orientation;
            let (dw, dh) = if matches!(orient, 5..=8) {
                (entry.height, entry.width)
            } else {
                (entry.width, entry.height)
            };
            let is_full = entry.full_raw;
            let (ew, eh) = (entry.width, entry.height);
            let rect = image_rect(dw as f32, dh as f32, vp_w, vp_h, view.zoom);
            if !view.recipe.is_visually_neutral() {
                let eng = self
                    .develop
                    .get_or_insert_with(|| DevelopEngine::new(self.device.clone(), self.queue.clone()));
                if self.develop_loaded != Some((active_id, is_full)) {
                    if is_full {
                        eng.load_from_rgba16f_texture(&entry.texture, ew, eh, orient);
                        self.develop_loaded = Some((active_id, true));
                    } else if let Some(loaded) = self.loader.get(active_id) {
                        eng.load_rgba8_srgb(loaded.image.width, loaded.image.height, &loaded.image.rgba, orient);
                        self.develop_loaded = Some((active_id, false));
                    }
                }
                if eng.has_image() && self.develop_loaded.is_some_and(|(id, _)| id == active_id) {
                    let quality = if view.wb_dragging { MomentsQuality::Drag } else { MomentsQuality::Full };
                    let actual_pixels = matches!(view.zoom, crate::model::ZoomMode::Custom { scale, .. } if scale >= 0.95);
                    eng.prepare_view(
                        self.surface_format,
                        (vp_w.round() as u32, vp_h.round() as u32),
                        DevelopView::Rect { rect, actual_pixels },
                        &view.recipe,
                        quality,
                    );
                    self.develop_active = true;
                }
            }
            if !self.develop_active {
                self.write_uniforms(rect, vp_w, vp_h, 2.0, orient);
            }
            (true, is_full, Some((dw, dh)))
        } else {
            let pw = (vp_w * 0.5).min(vp_h * 0.75);
            let ph = pw * (2.0 / 3.0);
            let rect = [(vp_w - pw) * 0.5, (vp_h - ph) * 0.5, pw, ph];
            self.write_uniforms(rect, vp_w, vp_h, 1.0, 1);
            (false, false, None)
        };

        let raw_pending = active_item.kind == MediaKind::Raw
            && !full_raw
            && self.raw_loader.as_ref().is_some_and(|r| r.is_pending(active_id));
        self.pending = (!ready && !self.loader.is_failed(active_id)) || raw_pending;
        self.stats = ViewerFrameStats {
            active_id: Some(active_id),
            ready,
            full_raw,
            video_active: false,
            image_size,
            gpu_cached: self.gpu_cache.len(),
            uploads: self.uploads,
        };
        self.stats
    }

    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        if let Some(vbind) = &self.active_video_bind {
            self.video.draw(pass, vbind);
            return;
        }
        if self.develop_active
            && let Some(eng) = &self.develop
        {
            eng.draw_view(pass, self.surface_format);
            return;
        }
        let bind = self
            .active_id
            .and_then(|id| self.gpu_cache.get(&id))
            .map(|e| &e.bind_group)
            .unwrap_or(&self.fallback_bind);
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, bind, &[]);
        pass.draw(0..3, 0..1);
    }

    fn upload_entry(&mut self, id: i64, img: &mirume_media::DecodedImage) {
        let max_dim = self.device.limits().max_texture_dimension_2d;
        if img.width == 0 || img.height == 0 || img.width > max_dim || img.height > max_dim {
            return;
        }
        let tex = upload_texture(&self.device, &self.queue, img.width, img.height, &img.rgba);
        let bind_group =
            make_bind_group(&self.device, &self.pipeline, &self.uniforms, &self.sampler, &tex);
        self.gpu_cache.insert(
            id,
            GpuEntry {
                width: img.width,
                height: img.height,
                orientation: 1,
                full_raw: false,
                texture: tex,
                bind_group,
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

    fn write_uniforms(&self, rect: [f32; 4], vp_w: f32, vp_h: f32, mode: f32, orient: u16) {
        let u = Uniforms {
            rect,
            viewport_mode: [vp_w, vp_h, mode, f32::from(orient)],
            background: self.options.colors.background,
            placeholder: self.options.colors.placeholder,
        };
        self.queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&u));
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
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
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
}

impl mirume_gpu::Layer for ViewerLayer {
    fn prepare(&mut self, frame: &mirume_gpu::FrameInfo<'_>) {
        let serial = self.slot.serial();
        if let Some(view) = self.slot.latest() {
            self.renderer.prepare(&view, (frame.viewport.w, frame.viewport.h));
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
