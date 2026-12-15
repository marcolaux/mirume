//! The GPU side: turns a [`View`] into one instanced draw, feeds the loader
//! the wanted list, and implements `mirume_gpu::Layer` so a window's render
//! thread can draw the grid under the chrome.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use bytemuck::{Pod, Zeroable};

use crate::cache::{CLASS_PX, Cache, Class, PAGE, cells_per_page, class_for};
use crate::layout::{Mode, Placed};
use crate::loader::{Decoder, Loader, LoaderStats, Request, UploadTarget, lock};
use crate::model::{CopyGroupRole, View, ViewSlot};
use crate::source::{SourceError, ThumbnailSource};

/// Identifies an independent grid pane inside a multi-pane [`GridRenderer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GridViewportId(pub u64);

/// Colours in linear light, premultiplied alpha.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colors {
    pub background: [f32; 4],
    pub placeholder: [f32; 4],
    pub header: [f32; 4],
    /// Ring around selected tiles.
    pub accent: [f32; 4],
    /// Ring around the focused tile when it is not selected.
    pub focus: [f32; 4],
}

fn srgb_u8_to_linear(v: u8) -> f32 {
    let c = f32::from(v) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

impl Colors {
    /// Builds linear-light grid colours matching the active light/dark appearance
    /// and optional system accent colour (sRGB 8-bit `[r, g, b]`).
    pub fn for_appearance(dark: bool, accent_srgb: Option<[u8; 3]>) -> Self {
        let accent = match accent_srgb {
            Some([r, g, b]) => [
                srgb_u8_to_linear(r),
                srgb_u8_to_linear(g),
                srgb_u8_to_linear(b),
                1.0,
            ],
            // macOS's system blue (#0A84FF) in linear light.
            None => [0.0030, 0.235, 1.0, 1.0],
        };
        if dark {
            Self {
                background: [0.010, 0.010, 0.011, 1.0],
                placeholder: [0.032, 0.032, 0.036, 1.0],
                header: [0.020, 0.022, 0.028, 1.0],
                accent,
                focus: [0.35, 0.35, 0.37, 1.0],
            }
        } else {
            // Matches `Palette::light()`: #FAFAFB background, #E9E9ED placeholder,
            // #F3F3F5 header, and a visible dark-neutral focus ring.
            Self {
                background: [0.956, 0.956, 0.965, 1.0],
                placeholder: [0.815, 0.815, 0.840, 1.0],
                header: [0.896, 0.896, 0.913, 1.0],
                accent,
                focus: [0.22, 0.22, 0.25, 1.0],
            }
        }
    }
}

impl Default for Colors {
    fn default() -> Self {
        Self::for_appearance(true, None)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RenderOptions {
    pub threads: usize,
    pub decoder: Decoder,
    /// GPU memory for thumbnails (512² pages of 1 MB).
    pub budget_mb: u32,
    /// Prefetch in the scroll direction, in screens.
    pub ahead: f64,
    pub behind: f64,
    /// The spike's behaviour, for comparison only: a new texture array and an
    /// empty cache whenever the size class changes.
    pub rebuild_on_class_change: bool,
    pub colors: Colors,
}

impl Default for RenderOptions {
    fn default() -> Self {
        RenderOptions {
            threads: 6,
            decoder: Decoder::default(),
            budget_mb: 256,
            ahead: 1.5,
            behind: 0.5,
            rebuild_on_class_change: false,
            colors: Colors::default(),
        }
    }
}

/// One frame's numbers.
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameStats {
    /// All CPU work in `prepare`.
    pub prepare_ms: f64,
    /// Finding what is visible and what to prefetch.
    pub region_ms: f64,
    pub instances_ms: f64,
    /// Handing the wanted list to the loader.
    pub wants_ms: f64,
    pub visible: u32,
    /// Visible tiles showing a placeholder.
    pub missing: u32,
    /// Visible tiles showing a thumbnail of another size class (soft or
    /// downscaled) while the right one loads.
    pub stale: u32,
    pub wanted: u32,
    /// Uploads by the loader since the previous frame.
    pub uploads: u32,
    pub class: Class,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Instance {
    rect: [f32; 4],
    uv: [f32; 4],
    color: [f32; 4],
    layer: u32,
    kind: u32,
    radius: f32,
    param: f32,
}

const IMAGE: u32 = 0;
const SOLID: u32 = 1;
const RING: u32 = 2;
const SOLID_MASKED: u32 = 3;

const CORNER_TL: u32 = 1;
const CORNER_TR: u32 = 2;
const CORNER_BR: u32 = 4;
const CORNER_BL: u32 = 8;

struct ViewportState {
    uniforms: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    instance_buffer: wgpu::Buffer,
    instance_capacity: usize,
    drawn: u32,
    rect: mirume_gpu::PxRect,
    last_scroll: f64,
    direction: f64,
    cache_generation: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniforms {
    size: [f32; 2],
    _pad: [f32; 2],
}

pub(crate) const WGSL: &str = include_str!("grid.wgsl");

pub struct GridRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::RenderPipeline,
    uniforms: wgpu::Buffer,
    sampler: wgpu::Sampler,
    instance_buffer: wgpu::Buffer,
    instance_capacity: usize,
    instances: Vec<Instance>,
    drawn: u32,

    cache: Arc<Mutex<Cache>>,
    bind_group: wgpu::BindGroup,
    loader: Loader,
    clock: Arc<AtomicU64>,
    options: RenderOptions,
    frame: u64,
    items_seen: Option<Arc<Vec<crate::Item>>>,
    last_scroll: f64,
    direction: f64,
    uploads_seen: u64,
    /// The loader's settled count when the last frame started building.
    settled_seen: u64,
    pending: bool,
    stats: FrameStats,
    visible: Vec<Placed>,
    region: Vec<(u32, u8)>,
    wants: Vec<Request>,
    viewports: HashMap<u64, ViewportState>,
    /// Last rendered `w / h` aspect per `(item.id, show_original)` so tiles
    /// never jump vertically between `r.w / r.h` and fallback `item.aspect()`.
    last_aspect: HashMap<(i64, bool), f32>,
    rings: RingFade,
}

impl GridRenderer {
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: wgpu::TextureFormat,
        source: &dyn ThumbnailSource,
        options: RenderOptions,
    ) -> Result<GridRenderer, SourceError> {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("grid"),
            source: wgpu::ShaderSource::Wgsl(WGSL.into()),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("grid"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Instance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![
                        0 => Float32x4, 1 => Float32x4, 2 => Float32x4,
                        3 => Uint32, 4 => Uint32, 5 => Float32, 6 => Float32
                    ],
                })],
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
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("grid uniforms"),
            size: std::mem::size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("thumbs"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        let instance_capacity = 4096;
        let instance_buffer = make_instance_buffer(device, instance_capacity);
        let cache = Cache::new(device, queue, options.budget_mb, 1, 0);
        let bind_group = make_bind_group(device, &pipeline, &uniforms, &sampler, &cache.texture);
        let cache = Arc::new(Mutex::new(cache));
        let clock = Arc::new(AtomicU64::new(0));
        let target = UploadTarget { queue: queue.clone(), cache: cache.clone(), clock: clock.clone() };
        let loader = Loader::new(source, options.threads, options.decoder, target)?;
        Ok(GridRenderer {
            device: device.clone(),
            queue: queue.clone(),
            pipeline,
            uniforms,
            sampler,
            instance_buffer,
            instance_capacity,
            instances: Vec::with_capacity(instance_capacity),
            drawn: 0,
            cache,
            bind_group,
            loader,
            clock,
            options,
            frame: 0,
            items_seen: None,
            last_scroll: 0.0,
            direction: 1.0,
            uploads_seen: 0,
            settled_seen: 0,
            pending: false,
            stats: FrameStats::default(),
            visible: Vec::new(),
            region: Vec::new(),
            wants: Vec::new(),
            viewports: HashMap::new(),
            last_aspect: HashMap::new(),
            rings: RingFade::default(),
        })
    }

    pub fn loader_stats(&self) -> LoaderStats {
        self.loader.stats()
    }

    pub fn last_stats(&self) -> FrameStats {
        self.stats
    }

    /// Returns the active linear-light grid palette.
    pub fn colors(&self) -> Colors {
        self.options.colors
    }

    /// Updates the linear-light grid palette; applied immediately on the next
    /// `prepare` / `prepare_viewports` call.
    pub fn set_colors(&mut self, colors: Colors) {
        if self.options.colors != colors {
            self.options.colors = colors;
            self.pending = true;
        }
    }

    /// Forgets previously missing thumbnail ids and requests a redraw so
    /// thumbnails newly written into `thumbs.sqlite` appear right away.
    pub fn refresh_thumbnails(&mut self) {
        self.loader.clear_failed();
        self.pending = true;
    }

    /// Marks `ids` stale in the GPU thumbnail texture-array cache (keeping the
    /// previous frame's thumbnails drawable until fresh replacements upload) and
    /// forgets previous load failures so updated edited thumbnails (or virtual
    /// copies) reload smoothly without placeholder or aspect flicker.
    pub fn invalidate_ids(&self, ids: &[i64]) {
        if ids.is_empty() {
            return;
        }
        {
            let mut cache = lock(&self.cache);
            for &id in ids {
                cache.pool.mark_stale(id);
            }
        }
        self.loader.invalidate_ids(ids);
    }

    /// Cell edge of the current class, cells it could hold, thumbnails held,
    /// bytes of texture.
    pub fn cache_info(&self) -> (u32, u32, usize, u64) {
        let c = lock(&self.cache);
        (CLASS_PX[c.class as usize], c.pool.page_count() * cells_per_page(c.class), c.pool.len(), c.bytes())
    }

    /// Whether another frame would show something new: thumbnails are still
    /// arriving for what is on screen.
    pub fn needs_frame(&self) -> bool {
        self.pending || self.rings.active || self.loader.settled_count() != self.settled_seen
    }

    /// Switches the size class; rebuilds the cache only in comparison mode.
    fn set_class(&mut self, class: Class) {
        let mut cache = lock(&self.cache);
        if cache.class == class {
            return;
        }
        if self.options.rebuild_on_class_change {
            let generation = cache.pool.generation + 1;
            *cache = Cache::new(&self.device, &self.queue, self.options.budget_mb, class, generation);
            self.bind_group = make_bind_group(&self.device, &self.pipeline, &self.uniforms, &self.sampler, &cache.texture);
        } else {
            cache.class = class;
        }
        drop(cache);
        self.loader.set_wanted(&[]);
    }

    /// All CPU work for one frame: what is visible, instance data, and the
    /// next wanted list. `viewport_px` is the size of the target area.
    pub fn prepare(&mut self, view: &View, viewport_px: (f32, f32)) -> FrameStats {
        let started = Instant::now();
        let mut stats = FrameStats::default();
        // Before reading the cache: anything settling after this point
        // makes `needs_frame` ask for one more frame.
        self.settled_seen = self.loader.settled_count();
        let uploads = self.loader.upload_count();
        self.frame += 1;
        self.clock.store(self.frame, Ordering::Release);
        let base = self.frame * 4;
        let layout = &*view.layout;
        let items = &*view.items;

        if !self.items_seen.as_ref().is_some_and(|seen| Arc::ptr_eq(seen, &view.items)) {
            // New items: thumbnails missing before may exist now.
            self.loader.clear_failed();
            self.items_seen = Some(view.items.clone());
        }
        let current = lock(&self.cache).class;
        let class = class_for(layout.tile * view.scale, Some(current));
        if class != current {
            self.set_class(class);
        }

        let len = layout.viewport_len();
        let (from, to) = (view.scroll, view.scroll + len);
        let delta = view.scroll - self.last_scroll;
        if delta.abs() > 0.5 {
            self.direction = delta.signum();
        }
        self.last_scroll = view.scroll;

        // What is on screen, and the prefetch region around it, nearest first.
        self.visible.clear();
        let visible = &mut self.visible;
        layout.visit(from, to, |p| visible.push(p));
        self.region.clear();
        let region = &mut self.region;
        for p in &self.visible {
            if let Placed::Tile { index, .. } = p {
                region.push((*index, 3));
            }
        }
        let visible_tiles = region.len();
        let ahead = self.options.ahead * len;
        let behind = self.options.behind * len;
        let (ahead_range, behind_range) =
            if self.direction >= 0.0 { ((to, to + ahead), (from - behind, from)) } else { ((from - ahead, from), (to, to + behind)) };
        let mark = region.len();
        layout.visit(ahead_range.0, ahead_range.1, |p| {
            if let Placed::Tile { index, .. } = p {
                region.push((index, 2));
            }
        });
        if self.direction < 0.0 {
            region[mark..].reverse();
        }
        let mark = region.len();
        layout.visit(behind_range.0, behind_range.1, |p| {
            if let Placed::Tile { index, .. } = p {
                region.push((index, 1));
            }
        });
        if self.direction >= 0.0 {
            region[mark..].reverse();
        }
        stats.region_ms = ms(started);

        let mut cache = lock(&self.cache);
        let pool = &mut cache.pool;
        let show_original = view.show_original;
        // Never want more than the cache holds.
        let capacity = (pool.page_count() * cells_per_page(class)) as usize;
        let limit = (capacity * 9 / 10).max(visible_tiles);
        self.region.truncate(limit);
        for &(index, priority) in &self.region {
            if let Some(it) = items.get(index as usize) {
                pool.touch_variant(it.id, class, show_original, base + priority as u64);
            }
        }

        // Instances.
        let instances_started = Instant::now();
        self.instances.clear();
        self.rings.begin_frame();
        build_view_instances(
            0,
            &mut self.rings,
            view,
            viewport_px,
            &self.visible,
            class,
            base,
            self.options.colors,
            pool,
            &self.loader,
            &mut self.last_aspect,
            &mut self.instances,
            &mut stats,
        );
        self.rings.end_frame();
        stats.instances_ms = ms(instances_started);

        // The next wanted list.
        let wants_started = Instant::now();
        self.wants.clear();
        for &(index, priority) in &self.region {
            if let Some(it) = items.get(index as usize)
                && !pool.has_variant(it.id, class, show_original)
            {
                self.wants.push(Request { id: it.id, class, priority, original: show_original });
            }
        }
        drop(cache);
        stats.wanted = self.wants.len() as u32;
        self.loader.set_wanted(&self.wants);
        stats.wants_ms = ms(wants_started);

        // GPU data for `draw`.
        let u = Uniforms { size: [viewport_px.0.max(1.0), viewport_px.1.max(1.0)], _pad: [0.0; 2] };
        self.queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&u));
        if self.instances.len() > self.instance_capacity {
            self.instance_capacity = self.instances.len().next_power_of_two();
            self.instance_buffer = make_instance_buffer(&self.device, self.instance_capacity);
        }
        self.queue.write_buffer(&self.instance_buffer, 0, bytemuck::cast_slice(&self.instances));
        self.drawn = self.instances.len() as u32;

        stats.uploads = (uploads - self.uploads_seen) as u32;
        self.uploads_seen = uploads;
        stats.class = class;
        // Keep drawing while something on screen is still coming.
        self.pending = (stats.missing > 0 || stats.stale > 0) && self.loader.busy();
        stats.prepare_ms = ms(started);
        self.stats = stats;
        stats
    }

    /// Prepares multiple independent grid panes in one frame, giving each pane
    /// its own uniform + instance GPU buffers while sharing the single GPU
    /// thumbnail texture-array cache and loader worker pool.
    ///
    /// Visible and prefetch windows across all panes are unioned when feeding
    /// the loader, with the first (focused) pane given the highest priority.
    pub fn prepare_viewports(&mut self, viewports: &[(u64, &View, mirume_gpu::PxRect)]) -> FrameStats {
        let started = Instant::now();
        let mut stats = FrameStats::default();
        self.settled_seen = self.loader.settled_count();
        let uploads = self.loader.upload_count();
        self.frame += 1;
        self.clock.store(self.frame, Ordering::Release);
        let base = self.frame * 4;

        if viewports.is_empty() {
            self.loader.set_wanted(&[]);
            self.pending = false;
            stats.prepare_ms = ms(started);
            self.stats = stats;
            return stats;
        }

        // Choose the sharpest size class needed by any active pane.
        let current = lock(&self.cache).class;
        let mut class = 2u8;
        for (_, view, rect) in viewports {
            if !rect.is_empty() {
                let c = class_for(view.layout.tile * view.scale, Some(current));
                class = class.min(c);
            }
        }
        if class != current {
            self.set_class(class);
        }

        // Collect per-pane visible lists and unioned wanted priorities.
        let mut per_pane_visible: Vec<Vec<Placed>> = Vec::with_capacity(viewports.len());
        let mut union_wants: Vec<(i64, bool, u8)> = Vec::new();
        let mut seen_want: HashMap<(i64, bool), usize> = HashMap::new();

        for (pane_idx, (vp_id, view, rect)) in viewports.iter().enumerate() {
            if rect.is_empty() {
                per_pane_visible.push(Vec::new());
                continue;
            }
            if pane_idx == 0 && !self.items_seen.as_ref().is_some_and(|seen| Arc::ptr_eq(seen, &view.items)) {
                self.loader.clear_failed();
                self.items_seen = Some(view.items.clone());
            }
            let layout = &*view.layout;
            let items = &*view.items;
            let len = layout.viewport_len();
            let (from, to) = (view.scroll, view.scroll + len);
            let direction = {
                let st = self.viewports.get_mut(vp_id);
                if let Some(vp) = st {
                    let delta = view.scroll - vp.last_scroll;
                    if delta.abs() > 0.5 {
                        vp.direction = delta.signum();
                    }
                    vp.last_scroll = view.scroll;
                    vp.direction
                } else {
                    1.0
                }
            };

            let mut vis = Vec::new();
            layout.visit(from, to, |p| vis.push(p));

            let vis_prio = if pane_idx == 0 { 3u8 } else { 2u8 };
            let ahead_prio = if pane_idx == 0 { 2u8 } else { 1u8 };
            let behind_prio = 1u8;
            let orig = view.show_original;

            let mut add_want = |index: u32, prio: u8| {
                if let Some(it) = items.get(index as usize) {
                    let key = (it.id, orig);
                    if let Some(&pos) = seen_want.get(&key) {
                        if prio > union_wants[pos].2 {
                            union_wants[pos].2 = prio;
                        }
                    } else {
                        seen_want.insert(key, union_wants.len());
                        union_wants.push((it.id, orig, prio));
                    }
                }
            };

            for p in &vis {
                if let Placed::Tile { index, .. } = *p {
                    add_want(index, vis_prio);
                }
            }
            let ahead = self.options.ahead * len;
            let behind = self.options.behind * len;
            let (ahead_range, behind_range) =
                if direction >= 0.0 { ((to, to + ahead), (from - behind, from)) } else { ((from - ahead, from), (to, to + behind)) };
            let mut tmp = Vec::new();
            layout.visit(ahead_range.0, ahead_range.1, |p| {
                if let Placed::Tile { index, .. } = p {
                    tmp.push(index);
                }
            });
            if direction < 0.0 {
                tmp.reverse();
            }
            for index in tmp.drain(..) {
                add_want(index, ahead_prio);
            }
            layout.visit(behind_range.0, behind_range.1, |p| {
                if let Placed::Tile { index, .. } = p {
                    tmp.push(index);
                }
            });
            if direction >= 0.0 {
                tmp.reverse();
            }
            for index in tmp {
                add_want(index, behind_prio);
            }
            per_pane_visible.push(vis);
        }
        // Highest priority first, preserving insertion order within each tier.
        union_wants.sort_by_key(|a| std::cmp::Reverse(a.2));
        stats.region_ms = ms(started);

        let mut cache = lock(&self.cache);
        let cache_gen = cache.pool.generation;
        let capacity = (cache.pool.page_count() * cells_per_page(class)) as usize;
        let min_visible: usize = per_pane_visible.iter().map(Vec::len).sum();
        union_wants.truncate((capacity * 9 / 10).max(min_visible));
        for &(id, orig, prio) in &union_wants {
            cache.pool.touch_variant(id, class, orig, base + prio as u64);
        }

        // Build and upload each pane's own uniform & instance buffers.
        let instances_started = Instant::now();
        self.rings.begin_frame();
        for (pane_idx, (vp_id, view, rect)) in viewports.iter().enumerate() {
            let vp = self.viewports.entry(*vp_id).or_insert_with(|| {
                let uniforms = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("grid viewport uniforms"),
                    size: std::mem::size_of::<Uniforms>() as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let bind_group =
                    make_bind_group(&self.device, &self.pipeline, &uniforms, &self.sampler, &cache.texture);
                let instance_capacity = 1024;
                let instance_buffer = make_instance_buffer(&self.device, instance_capacity);
                ViewportState {
                    uniforms,
                    bind_group,
                    instance_buffer,
                    instance_capacity,
                    drawn: 0,
                    rect: *rect,
                    last_scroll: view.scroll,
                    direction: 1.0,
                    cache_generation: cache_gen,
                }
            });
            if vp.cache_generation != cache_gen {
                vp.bind_group =
                    make_bind_group(&self.device, &self.pipeline, &vp.uniforms, &self.sampler, &cache.texture);
                vp.cache_generation = cache_gen;
            }
            vp.rect = *rect;
            if rect.is_empty() {
                vp.drawn = 0;
                continue;
            }
            self.instances.clear();
            build_view_instances(
                *vp_id,
                &mut self.rings,
                view,
                (rect.w, rect.h),
                &per_pane_visible[pane_idx],
                class,
                base,
                self.options.colors,
                &mut cache.pool,
                &self.loader,
                &mut self.last_aspect,
                &mut self.instances,
                &mut stats,
            );
            let u = Uniforms { size: [rect.w.max(1.0), rect.h.max(1.0)], _pad: [0.0; 2] };
            self.queue.write_buffer(&vp.uniforms, 0, bytemuck::bytes_of(&u));
            if self.instances.len() > vp.instance_capacity {
                vp.instance_capacity = self.instances.len().next_power_of_two();
                vp.instance_buffer = make_instance_buffer(&self.device, vp.instance_capacity);
            }
            self.queue.write_buffer(&vp.instance_buffer, 0, bytemuck::cast_slice(&self.instances));
            vp.drawn = self.instances.len() as u32;
        }
        self.rings.end_frame();
        stats.instances_ms = ms(instances_started);

        let wants_started = Instant::now();
        self.wants.clear();
        for &(id, orig, priority) in &union_wants {
            if !cache.pool.has_variant(id, class, orig) {
                self.wants.push(Request { id, class, priority, original: orig });
            }
        }
        drop(cache);
        stats.wanted = self.wants.len() as u32;
        self.loader.set_wanted(&self.wants);
        stats.wants_ms = ms(wants_started);

        stats.uploads = (uploads - self.uploads_seen) as u32;
        self.uploads_seen = uploads;
        stats.class = class;
        self.pending = (stats.missing > 0 || stats.stale > 0) && self.loader.busy();
        stats.prepare_ms = ms(started);
        self.stats = stats;
        stats
    }

    /// Draws the prepared frame into a pass whose viewport is the grid's area.
    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        if self.drawn == 0 {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.set_vertex_buffer(0, self.instance_buffer.slice(..));
        pass.draw(0..4, 0..self.drawn);
    }

    /// Draws a single pane prepared via [`Self::prepare_viewports`] into `pass`,
    /// setting and then restoring viewport and scissor rectangles against `full_size`.
    pub fn draw_viewport(&self, pass: &mut wgpu::RenderPass<'_>, id: u64, full_size: (u32, u32)) {
        let Some(vp) = self.viewports.get(&id) else { return };
        if vp.drawn == 0 || vp.rect.is_empty() || full_size.0 == 0 || full_size.1 == 0 {
            return;
        }
        let fw = full_size.0 as f32;
        let fh = full_size.1 as f32;
        let x0 = vp.rect.x.clamp(0.0, fw).floor();
        let y0 = vp.rect.y.clamp(0.0, fh).floor();
        let x1 = (vp.rect.x + vp.rect.w).clamp(x0, fw).floor();
        let y1 = (vp.rect.y + vp.rect.h).clamp(y0, fh).floor();
        let w = (x1 - x0).max(0.0);
        let h = (y1 - y0).max(0.0);
        if w < 1.0 || h < 1.0 {
            return;
        }
        pass.set_viewport(x0, y0, w, h, 0.0, 1.0);
        pass.set_scissor_rect(x0 as u32, y0 as u32, w as u32, h as u32);
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &vp.bind_group, &[]);
        pass.set_vertex_buffer(0, vp.instance_buffer.slice(..));
        pass.draw(0..4, 0..vp.drawn);
        pass.set_viewport(0.0, 0.0, fw, fh, 0.0, 1.0);
        pass.set_scissor_rect(0, 0, full_size.0, full_size.1);
    }
}

#[allow(clippy::too_many_arguments)]
fn build_view_instances(
    scope: u64,
    rings: &mut RingFade,
    view: &View,
    viewport_px: (f32, f32),
    visible: &[Placed],
    class: Class,
    base: u64,
    colors: Colors,
    pool: &mut crate::cache::Pool,
    loader: &Loader,
    last_aspect: &mut HashMap<(i64, bool), f32>,
    instances: &mut Vec<Instance>,
    stats: &mut FrameStats,
) {
    let layout = &*view.layout;
    let items = &*view.items;
    let scale = view.scale as f32;
    let (ox, oy) = match layout.params.mode {
        Mode::Grid => (0.0, view.scroll),
        Mode::Strip => (view.scroll, 0.0),
    };
    instances.push(solid([0.0, 0.0, viewport_px.0, viewport_px.1], colors.background, 0.0));
    let page = PAGE as f32;
    let focus = view.selection.focus();
    let show_original = view.show_original;
    let gutter = (layout.params.gap as f32) * 0.5;
    let sel_changed = rings.begin_scope(scope, Arc::as_ptr(&view.selection) as usize);

    for p in visible {
        match *p {
            Placed::Header { .. } => {
                // Swift-parity day headers render cleanly as crisp typography directly
                // on the canvas in `grid_ui`, without a heavy dark pill background.
            }
            Placed::Tile { index, rect } => {
                stats.visible += 1;
                let Some(item) = items.get(index as usize) else { continue };
                let tile = rect.w as f32;
                let role = view.copy_rails.get(&item.id).copied().unwrap_or(CopyGroupRole::Solo);

                // Connected Virtual-Copy backdrop extending half a gutter toward
                // connected neighbors (matching Swift `AssetCell.swift`).
                let group_rect_pt = if role != CopyGroupRole::Solo {
                    let extend_left = match role {
                        CopyGroupRole::Middle | CopyGroupRole::Trailing => gutter,
                        CopyGroupRole::Leading => 2.0,
                        CopyGroupRole::Solo => 0.0,
                    };
                    let extend_right = match role {
                        CopyGroupRole::Leading | CopyGroupRole::Middle => gutter,
                        CopyGroupRole::Trailing => 2.0,
                        CopyGroupRole::Solo => 0.0,
                    };
                    let gr = [
                        (rect.x - ox) as f32 - extend_left,
                        (rect.y - oy) as f32 - 2.0,
                        tile + extend_left + extend_right,
                        tile + 3.0,
                    ];
                    let backdrop_mask = match role {
                        CopyGroupRole::Leading => CORNER_TL | CORNER_BL,
                        CopyGroupRole::Middle => 0,
                        CopyGroupRole::Trailing => CORNER_TR | CORNER_BR,
                        CopyGroupRole::Solo => 0,
                    };
                    instances.push(solid_masked(
                        [gr[0] * scale, gr[1] * scale, gr[2] * scale, gr[3] * scale],
                        premul_alpha(colors.accent, 0.08),
                        6.0 * scale,
                        backdrop_mask,
                    ));
                    Some(gr)
                } else {
                    None
                };

                let best = pool.best_variant(item.id, class, show_original);
                if let Some((_, c, false)) = best {
                    // Keep a stand-in alive while drawn, but let anything
                    // on screen or ahead take its cell.
                    pool.touch_variant(item.id, c, show_original, base + 1);
                }
                let aspect = match best {
                    Some((r, _, _)) if r.w > 0 && r.h > 0 => {
                        let a = r.w as f32 / r.h as f32;
                        if last_aspect.len() > 8192 {
                            last_aspect.clear();
                        }
                        last_aspect.insert((item.id, show_original), a);
                        a
                    }
                    Some(_) => last_aspect.get(&(item.id, show_original)).copied().unwrap_or_else(|| item.aspect()),
                    None => {
                        if loader.is_failed(item.id, show_original) {
                            last_aspect.remove(&(item.id, show_original));
                            item.aspect()
                        } else {
                            last_aspect.get(&(item.id, show_original)).copied().unwrap_or_else(|| item.aspect())
                        }
                    }
                };
                // Reserve a clean 22 pt caption strip below each tile (matching Swift
                // `AssetCell`) when tiles are large enough for filenames, so captions
                // never cover the photograph on either landscape or portrait frames.
                let caption_h = crate::layout::caption_height(f64::from(tile)) as f32;
                let img_h_box = (tile - caption_h).max(16.0);
                let (w, h) = if tile / img_h_box <= aspect {
                    (tile, tile / aspect)
                } else {
                    (img_h_box * aspect, img_h_box)
                };
                let x = (rect.x - ox) as f32 + (tile - w) / 2.0;
                let y = (rect.y - oy) as f32 + (img_h_box - h) / 2.0;
                let px = [x * scale, y * scale, w * scale, h * scale];
                match best {
                    Some((r, c, exact)) => {
                        if !exact || r.stale {
                            stats.stale += 1;
                        }
                        let (cx, cy) = r.origin(c);
                        let (cx, cy) = (cx as f32, cy as f32);
                        instances.push(Instance {
                            rect: px,
                            uv: [
                                (cx + 0.5) / page,
                                (cy + 0.5) / page,
                                (cx + r.w as f32 - 0.5) / page,
                                (cy + r.h as f32 - 0.5) / page,
                            ],
                            color: [0.0; 4],
                            layer: r.page(),
                            kind: IMAGE,
                            radius: 3.0 * scale,
                            param: 0.0,
                        });
                    }
                    None => {
                        // A hole with no thumbnail is final, not missing.
                        if !loader.is_failed(item.id, show_original) {
                            stats.missing += 1;
                        }
                        instances.push(solid(px, colors.placeholder, 3.0 * scale));
                    }
                }

                // Connected Virtual-Copy top accent rail (2.5 pt tall, 0.65 alpha, 1.5 pt radius).
                if let Some(gr) = group_rect_pt {
                    let rail_mask = match role {
                        CopyGroupRole::Leading => CORNER_TL,
                        CopyGroupRole::Middle => 0,
                        CopyGroupRole::Trailing => CORNER_TR,
                        CopyGroupRole::Solo => 0,
                    };
                    instances.push(solid_masked(
                        [gr[0] * scale, gr[1] * scale, gr[2] * scale, 2.5 * scale],
                        premul_alpha(colors.accent, 0.65),
                        1.5 * scale,
                        rail_mask,
                    ));
                }

                let selected = view.selection.contains(index);
                let focused = focus == Some(index);
                let level = rings.level(scope, index, selected || focused, sel_changed);
                if level > 0.0 {
                    // Fades in settling from slightly outside (≈120 ms), fades out the same way.
                    let grow = (3.0 + 1.5 * (1.0 - level)) * scale;
                    let ring = [px[0] - grow, px[1] - grow, px[2] + 2.0 * grow, px[3] + 2.0 * grow];
                    let (color, width) = match (selected, focused) {
                        (true, true) => (colors.accent, 3.5 * scale),
                        (true, false) => (colors.accent, 2.5 * scale),
                        _ => (colors.focus, 1.5 * scale),
                    };
                    instances.push(Instance {
                        rect: ring,
                        uv: [0.0; 4],
                        color: premul_alpha(color, level),
                        layer: 0,
                        kind: RING,
                        radius: 6.0 * scale,
                        param: width,
                    });
                }
            }
        }
    }
}

/// Seconds a selection ring takes to fade in or out.
const RING_FADE_SECS: f32 = 0.12;

/// Eases selection rings in and out instead of snapping them.
///
/// Rings of tiles that *become* selected or deselected while on screen fade;
/// a selected tile that merely scrolls into view appears fully drawn.
#[derive(Default)]
struct RingFade {
    levels: HashMap<(u64, u32), (f32, u64)>,
    selections: HashMap<u64, usize>,
    last: Option<Instant>,
    dt: f32,
    generation: u64,
    /// A fade is still running (keeps the render thread drawing).
    active: bool,
    running: bool,
}

impl RingFade {
    fn begin_frame(&mut self) {
        let now = Instant::now();
        self.dt = self.last.map_or(0.0, |t| now.saturating_duration_since(t).as_secs_f32().clamp(0.0, 0.05));
        self.last = Some(now);
        self.generation += 1;
        self.running = false;
    }

    fn end_frame(&mut self) {
        let generation = self.generation;
        self.levels.retain(|_, (_, seen)| *seen == generation);
        self.active = self.running;
        if !self.active {
            // Idle: the next frame must not inherit a long gap as `dt`.
            self.last = None;
        }
    }

    /// Notes this scope's selection identity; `true` when it changed since last frame.
    fn begin_scope(&mut self, scope: u64, selection_id: usize) -> bool {
        self.selections.insert(scope, selection_id).is_some_and(|prev| prev != selection_id)
    }

    /// Ring opacity `0..=1` for one tile this frame.
    fn level(&mut self, scope: u64, index: u32, want: bool, sel_changed: bool) -> f32 {
        let target = if want { 1.0 } else { 0.0 };
        let generation = self.generation;
        let step = self.dt / RING_FADE_SECS;
        match self.levels.get_mut(&(scope, index)) {
            Some((level, seen)) => {
                *seen = generation;
                if *level < target {
                    *level = (*level + step).min(target);
                } else if *level > target {
                    *level = (*level - step).max(target);
                }
                let l = *level;
                if l != target {
                    self.running = true;
                }
                if l <= 0.0 && !want {
                    self.levels.remove(&(scope, index));
                }
                // Ease-out so the ring lands softly.
                1.0 - (1.0 - l) * (1.0 - l)
            }
            None if want => {
                let start = if sel_changed { 0.0 } else { 1.0 };
                self.levels.insert((scope, index), (start, generation));
                if start < 1.0 {
                    self.running = true;
                }
                1.0 - (1.0 - start) * (1.0 - start)
            }
            None => 0.0,
        }
    }
}

fn premul_alpha(color: [f32; 4], alpha: f32) -> [f32; 4] {
    let a = alpha.clamp(0.0, 1.0);
    let src_a = color[3].max(1e-5);
    [color[0] / src_a * a, color[1] / src_a * a, color[2] / src_a * a, a]
}

fn solid_masked(rect: [f32; 4], color: [f32; 4], radius: f32, corner_mask: u32) -> Instance {
    Instance { rect, uv: [0.0; 4], color, layer: corner_mask, kind: SOLID_MASKED, radius, param: 0.0 }
}

fn ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}

fn solid(rect: [f32; 4], color: [f32; 4], radius: f32) -> Instance {
    Instance { rect, uv: [0.0; 4], color, layer: 0, kind: SOLID, radius, param: 0.0 }
}

fn make_instance_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("grid instances"),
        size: (capacity * std::mem::size_of::<Instance>()) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn make_bind_group(
    device: &wgpu::Device,
    pipeline: &wgpu::RenderPipeline,
    uniforms: &wgpu::Buffer,
    sampler: &wgpu::Sampler,
    texture: &wgpu::Texture,
) -> wgpu::BindGroup {
    let view = texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    });
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("grid"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: uniforms.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
        ],
    })
}

/// The grid as a content layer of a window ([`mirume_gpu::WindowRenderer`]).
///
/// The input thread owns the [`GridModel`](crate::GridModel) and calls
/// `publish()` after handling events, then `WindowRenderer::request_frame()`
/// if it returned true. The render thread calls `prepare` and `draw` here,
/// drawing the latest published view. The layer asks for more frames only
/// while thumbnails for the screen are still arriving or a new view is
/// waiting, so an idle grid presents nothing.
pub struct GridLayer {
    renderer: GridRenderer,
    slot: ViewSlot,
    drawn_serial: u64,
}

impl GridLayer {
    pub fn new(renderer: GridRenderer, slot: ViewSlot) -> GridLayer {
        GridLayer { renderer, slot, drawn_serial: 0 }
    }

    pub fn renderer(&self) -> &GridRenderer {
        &self.renderer
    }

    pub fn renderer_mut(&mut self) -> &mut GridRenderer {
        &mut self.renderer
    }

    pub fn slot(&self) -> &ViewSlot {
        &self.slot
    }
}

impl mirume_gpu::Layer for GridLayer {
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
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::{Duration, Instant};

    use mirume_gpu::GpuContext;

    use crate::item::{Item, MediaKind, SortOrder};
    use crate::layout::Params;
    use crate::model::GridModel;
    use crate::source::{DualThumbnailSource, EditedThumbStore, MemoryThumbnails, SourceError, ThumbnailReader, ThumbnailSource};

    use super::{Colors, GridRenderer, IMAGE, RING, RenderOptions, RingFade, SOLID};

    fn frame(r: &mut RingFade, dt: f32) {
        r.end_frame();
        r.begin_frame();
        r.dt = dt;
    }

    #[test]
    fn rings_fade_on_selection_change_but_not_when_scrolled_into_view() {
        let mut r = RingFade::default();
        r.begin_frame();
        // First sight of a selected tile (scrolled into view): fully drawn at once.
        let changed = r.begin_scope(0, 1);
        assert!(!changed);
        assert_eq!(r.level(0, 5, true, changed), 1.0);
        frame(&mut r, 0.016);
        // The selection identity changes: tile 6 fades in, tile 5 fades out.
        let changed = r.begin_scope(0, 2);
        assert!(changed);
        let a = r.level(0, 6, true, changed);
        let b = r.level(0, 5, false, changed);
        assert_eq!(a, 0.0);
        assert!(b > 0.5 && b < 1.0);
        r.end_frame();
        assert!(r.active, "a fade keeps the frame loop running");
        let mut last = a;
        for _ in 0..10 {
            r.begin_frame();
            r.dt = 0.016;
            let changed = r.begin_scope(0, 2);
            let lvl = r.level(0, 6, true, changed);
            r.level(0, 5, false, changed);
            assert!(lvl >= last);
            last = lvl;
            r.end_frame();
        }
        assert_eq!(last, 1.0);
        assert!(!r.active, "settled: no more frames needed");
        assert!(!r.levels.contains_key(&(0, 5)), "the faded-out ring is forgotten");
    }

    #[test]
    fn colors_for_appearance_dark_light_and_accent() {
        let dark_default = Colors::for_appearance(true, None);
        assert_eq!(dark_default, Colors::default());
        assert_eq!(dark_default.background, [0.010, 0.010, 0.011, 1.0]);
        assert_eq!(dark_default.placeholder, [0.032, 0.032, 0.036, 1.0]);
        assert_eq!(dark_default.header, [0.020, 0.022, 0.028, 1.0]);
        assert_eq!(dark_default.focus, [0.35, 0.35, 0.37, 1.0]);
        assert_eq!(dark_default.accent, [0.0030, 0.235, 1.0, 1.0]);

        let light_default = Colors::for_appearance(false, None);
        assert_eq!(light_default.background, [0.956, 0.956, 0.965, 1.0]);
        assert_eq!(light_default.placeholder, [0.815, 0.815, 0.840, 1.0]);
        assert_eq!(light_default.header, [0.896, 0.896, 0.913, 1.0]);
        assert_eq!(light_default.focus, [0.22, 0.22, 0.25, 1.0]);
        assert_eq!(light_default.accent, [0.0030, 0.235, 1.0, 1.0]);

        // Custom sRGB accent converts cleanly to linear light (sRGB 128 ≈ 0.21586 linear).
        let custom = Colors::for_appearance(false, Some([255, 128, 0]));
        assert!((custom.accent[0] - 1.0).abs() < 1e-5);
        assert!((custom.accent[1] - 0.21586).abs() < 1e-3);
        assert!((custom.accent[2] - 0.0).abs() < 1e-5);
        assert_eq!(custom.accent[3], 1.0);

        // Low-end linear segment (v <= 10 -> c <= 0.04045 -> c / 12.92).
        let low = Colors::for_appearance(true, Some([10, 0, 255]));
        assert!((low.accent[0] - (10.0 / 255.0 / 12.92)).abs() < 1e-6);
        assert_eq!(low.accent[1], 0.0);
        assert!((low.accent[2] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn set_colors_updates_rendered_background_immediately() {
        let Some(h) = Harness::new(160, 120) else {
            return;
        };
        let params = Params { viewport_w: h.w as f64, viewport_h: h.h as f64, tile: 80.0, ..Params::default() };
        let model = GridModel::new(Vec::new(), SortOrder::NewestFirst, params, 1.0);
        let source = MemoryThumbnails(Arc::new(HashMap::new()));
        let mut renderer = GridRenderer::new(
            &h.gpu.device,
            &h.gpu.queue,
            h.format,
            &source,
            RenderOptions { threads: 1, ..Default::default() },
        )
        .expect("renderer");

        let dark_buf = h.step(&model, &mut renderer);
        let p_dark = h.px(&dark_buf, 80, 60);
        assert!(p_dark[0] < 20 && p_dark[1] < 20 && p_dark[2] < 20, "expected dark bg, got {p_dark:?}");

        let light = Colors::for_appearance(false, Some([255, 64, 0]));
        renderer.set_colors(light);
        assert_eq!(renderer.colors(), light);
        assert!(renderer.needs_frame(), "set_colors should mark a frame needed");

        let light_buf = h.step(&model, &mut renderer);
        let p_light = h.px(&light_buf, 80, 60);
        assert!(p_light[0] > 220 && p_light[1] > 220 && p_light[2] > 220, "expected light bg, got {p_light:?}");
    }

    #[test]
    fn shader_validates() {
        let src = super::WGSL;
        let module = naga::front::wgsl::parse_str(src).unwrap_or_else(|e| panic!("{}", e.emit_to_string(src)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all())
            .validate(&module)
            .unwrap_or_else(|e| panic!("{e:?}"));
    }

    #[test]
    fn instance_matches_the_vertex_layout() {
        // 3 × vec4 + u32 + u32 + f32 + f32.
        assert_eq!(std::mem::size_of::<super::Instance>(), 64);
    }

    fn solid_jpeg(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
        mirume_media::DecoderScratch::new()
            .encode_jpeg(&mirume_media::DecodedImage { width: w, height: h, rgba }, 92)
            .expect("encode jpeg")
    }

    #[derive(Clone)]
    struct GatedSource {
        inner: Arc<dyn ThumbnailSource>,
        blocked: Arc<(Mutex<bool>, Condvar)>,
    }

    impl ThumbnailSource for GatedSource {
        fn open_reader(&self) -> Result<Box<dyn ThumbnailReader>, SourceError> {
            Ok(Box::new(GatedReader {
                inner: self.inner.open_reader()?,
                blocked: self.blocked.clone(),
            }))
        }
    }

    struct GatedReader {
        inner: Box<dyn ThumbnailReader>,
        blocked: Arc<(Mutex<bool>, Condvar)>,
    }

    impl ThumbnailReader for GatedReader {
        fn read(&mut self, id: i64, out: &mut Vec<u8>) -> Result<bool, SourceError> {
            let (lock, cvar) = &*self.blocked;
            let mut b = lock.lock().unwrap_or_else(|e| e.into_inner());
            while *b {
                b = cvar.wait(b).unwrap_or_else(|e| e.into_inner());
            }
            drop(b);
            self.inner.read(id, out)
        }

        fn read_original(&mut self, id: i64, out: &mut Vec<u8>) -> Result<bool, SourceError> {
            self.inner.read_original(id, out)
        }
    }

    struct Harness {
        gpu: Arc<GpuContext>,
        format: wgpu::TextureFormat,
        target_view: wgpu::TextureView,
        target: wgpu::Texture,
        readback: wgpu::Buffer,
        row_bytes: u32,
        w: u32,
        h: u32,
    }

    impl Harness {
        fn new(w: u32, h: u32) -> Option<Self> {
            let gpu = GpuContext::new_headless().ok()?;
            let format = wgpu::TextureFormat::Rgba8Unorm;
            let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("test target"),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let target_view = target.create_view(&Default::default());
            let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
            let row_bytes = (w * 4).div_ceil(align) * align;
            let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("test readback"),
                size: (row_bytes * h) as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            Some(Self { gpu, format, target_view, target, readback, row_bytes, w, h })
        }

        fn step(&self, model: &GridModel, renderer: &mut GridRenderer) -> Vec<u8> {
            let view = model.view();
            renderer.prepare(&view, (self.w as f32, self.h as f32));
            let mut enc = self.gpu.device.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: None,
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &self.target_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                    })],
                    ..Default::default()
                });
                renderer.draw(&mut pass);
            }
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.target,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &self.readback,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(self.row_bytes),
                        rows_per_image: Some(self.h),
                    },
                },
                wgpu::Extent3d { width: self.w, height: self.h, depth_or_array_layers: 1 },
            );
            self.gpu.queue.submit([enc.finish()]);
            self.readback.slice(..).map_async(wgpu::MapMode::Read, |r| r.expect("map"));
            self.gpu.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None }).expect("poll");
            let bytes = self.readback.slice(..).get_mapped_range().expect("mapped").to_vec();
            self.readback.unmap();
            bytes
        }

        fn render_settled(&self, model: &GridModel, renderer: &mut GridRenderer) -> Vec<u8> {
            let started = Instant::now();
            loop {
                let bytes = self.step(model, renderer);
                if !renderer.needs_frame() && renderer.last_stats().missing == 0 && renderer.last_stats().stale == 0 {
                    return bytes;
                }
                assert!(started.elapsed() < Duration::from_secs(10), "grid never settled: {:?}", renderer.last_stats());
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        fn px(&self, buf: &[u8], x: u32, y: u32) -> [u8; 4] {
            let i = (y * self.row_bytes + x * 4) as usize;
            [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
        }
    }

    fn tile_image_and_ring_rects(renderer: &GridRenderer) -> (Vec<[f32; 4]>, Vec<[f32; 4]>, usize) {
        let mut images = Vec::new();
        let mut rings = Vec::new();
        let mut placeholders = 0usize;
        for inst in &renderer.instances {
            match inst.kind {
                IMAGE => images.push(inst.rect),
                RING => rings.push(inst.rect),
                // Background is the full viewport solid; tile placeholders have radius > 0.
                SOLID if inst.radius > 0.0 => placeholders += 1,
                _ => {}
            }
        }
        (images, rings, placeholders)
    }

    #[test]
    fn stale_while_revalidate_no_placeholder_and_stable_aspect_on_edit_and_reset() {
        let Some(h) = Harness::new(400, 240) else {
            return;
        };
        let orig_4_3 = solid_jpeg(64, 48, [40, 200, 60]); // green 4:3
        let edit_1_1 = solid_jpeg(64, 64, [220, 40, 40]); // red 1:1 crop
        let mut base = HashMap::new();
        base.insert(1, orig_4_3);
        let edited_store = EditedThumbStore::new();
        let dual = Arc::new(DualThumbnailSource::new(Arc::new(MemoryThumbnails(Arc::new(base))), edited_store.clone()));
        let blocked = Arc::new((Mutex::new(false), Condvar::new()));
        let gated = GatedSource { inner: dual, blocked: blocked.clone() };

        let params = Params { viewport_w: h.w as f64, viewport_h: h.h as f64, tile: 120.0, ..Params::default() };
        // `item.aspect` intentionally differs from both 4:3 (1.333) and 1:1 (1.0) to catch aspect fallback flicker!
        let items = vec![Item { id: 1, key: 100, day: 7, aspect: 1.8, kind: MediaKind::Image }];
        let mut model = GridModel::new(items, SortOrder::NewestFirst, params, 1.0);
        model.select_single(Some(0));

        let mut renderer = GridRenderer::new(
            &h.gpu.device,
            &h.gpu.queue,
            h.format,
            &gated,
            RenderOptions { threads: 2, ..Default::default() },
        )
        .expect("renderer");

        // 1. Settle initial green 4:3 original.
        let buf1 = h.render_settled(&model, &mut renderer);
        let r0 = model.layout().item_rect(0);
        let cx = (r0.x + r0.w * 0.5) as u32;
        let cy = (r0.y + (r0.h - 22.0) * 0.5) as u32;
        let p_orig = h.px(&buf1, cx, cy);
        assert!(p_orig[1] > 100 && p_orig[0] < 40, "expected green original, got {p_orig:?}");
        let (imgs_orig, rings_orig, ph_orig) = tile_image_and_ring_rects(&renderer);
        assert_eq!((imgs_orig.len(), rings_orig.len(), ph_orig), (1, 1, 0));
        let rect_4_3 = imgs_orig[0];
        let ring_4_3 = rings_orig[0];

        // 2. Block loader, insert red 1:1 edit, invalidate -> zero blank flash & zero aspect jump across frames!
        *blocked.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
        edited_store.insert(1, edit_1_1);
        renderer.invalidate_ids(&[1]);
        assert!(renderer.needs_frame());

        for frame in 0..3 {
            let buf_mid = h.step(&model, &mut renderer);
            let stats = renderer.last_stats();
            assert_eq!(stats.missing, 0, "frame {frame}: must never flash placeholder");
            assert_eq!(stats.stale, 1, "frame {frame}: stale slot should be counted while revalidating");
            let p_mid = h.px(&buf_mid, cx, cy);
            assert!(p_mid[1] > 100 && p_mid[0] < 40, "frame {frame}: stale green thumb must stay visible, got {p_mid:?}");
            let (imgs_mid, rings_mid, ph_mid) = tile_image_and_ring_rects(&renderer);
            assert_eq!((imgs_mid.len(), rings_mid.len(), ph_mid), (1, 1, 0));
            assert_eq!(imgs_mid[0], rect_4_3, "frame {frame}: image rect must not jump to item.aspect()");
            assert_eq!(rings_mid[0], ring_4_3, "frame {frame}: selection ring must not jump vertically");
        }

        // Release loader -> settles cleanly to red 1:1.
        {
            let mut b = blocked.0.lock().unwrap_or_else(|e| e.into_inner());
            *b = false;
            blocked.1.notify_all();
        }
        let buf2 = h.render_settled(&model, &mut renderer);
        let p_edit = h.px(&buf2, cx, cy);
        assert!(p_edit[0] > 120 && p_edit[1] < 40, "expected red edited thumb, got {p_edit:?}");
        let (imgs_edit, rings_edit, ph_edit) = tile_image_and_ring_rects(&renderer);
        assert_eq!((imgs_edit.len(), rings_edit.len(), ph_edit), (1, 1, 0));
        let rect_1_1 = imgs_edit[0];
        let ring_1_1 = rings_edit[0];
        assert!(rect_1_1[3] > rect_4_3[3] + 1.0, "1:1 thumb height {} should exceed 4:3 {}", rect_1_1[3], rect_4_3[3]);

        // 3. Neutral reset back to original while loader blocked -> keeps red 1:1 with zero flash, then swaps to green 4:3.
        *blocked.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
        edited_store.remove(1);
        renderer.invalidate_ids(&[1]);
        for frame in 0..2 {
            let buf_reset = h.step(&model, &mut renderer);
            let stats = renderer.last_stats();
            assert_eq!(stats.missing, 0, "reset frame {frame}: zero placeholder flash");
            assert_eq!(stats.stale, 1);
            let p_mid = h.px(&buf_reset, cx, cy);
            assert!(p_mid[0] > 120 && p_mid[1] < 40, "reset frame {frame}: stale red must remain visible, got {p_mid:?}");
            let (imgs_mid, rings_mid, ph_mid) = tile_image_and_ring_rects(&renderer);
            assert_eq!((imgs_mid.len(), rings_mid.len(), ph_mid), (1, 1, 0));
            assert_eq!(imgs_mid[0], rect_1_1);
            assert_eq!(rings_mid[0], ring_1_1);
        }

        {
            let mut b = blocked.0.lock().unwrap_or_else(|e| e.into_inner());
            *b = false;
            blocked.1.notify_all();
        }
        let buf3 = h.render_settled(&model, &mut renderer);
        let p_back = h.px(&buf3, cx, cy);
        assert!(p_back[1] > 100 && p_back[0] < 40, "expected green original after reset, got {p_back:?}");
    }

    #[test]
    fn neutral_reset_to_missing_base_clears_stale_slot() {
        let Some(h) = Harness::new(320, 200) else {
            return;
        };
        let edit_jpg = solid_jpeg(64, 48, [220, 40, 40]);
        let edited_store = EditedThumbStore::new();
        edited_store.insert(1, edit_jpg);
        // Base source has NO thumbnail for id 1.
        let dual = DualThumbnailSource::new(Arc::new(MemoryThumbnails(Arc::new(HashMap::new()))), edited_store.clone());

        let params = Params { viewport_w: h.w as f64, viewport_h: h.h as f64, tile: 100.0, ..Params::default() };
        let items = vec![Item { id: 1, key: 100, day: 7, aspect: 4.0 / 3.0, kind: MediaKind::Image }];
        let model = GridModel::new(items, SortOrder::NewestFirst, params, 1.0);
        let mut renderer = GridRenderer::new(
            &h.gpu.device,
            &h.gpu.queue,
            h.format,
            &dual,
            RenderOptions { threads: 2, ..Default::default() },
        )
        .expect("renderer");

        let buf1 = h.render_settled(&model, &mut renderer);
        let r0 = model.layout().item_rect(0);
        let cx = (r0.x + r0.w * 0.5) as u32;
        let cy = (r0.y + (r0.h - 22.0) * 0.5) as u32;
        let p1 = h.px(&buf1, cx, cy);
        assert!(p1[0] > 120 && p1[1] < 40, "expected red edited thumb, got {p1:?}");

        // Neutral reset removes edited thumb -> Loader sees Ok(false), clears stale slot, settles to placeholder.
        edited_store.remove(1);
        renderer.invalidate_ids(&[1]);
        let buf2 = h.render_settled(&model, &mut renderer);
        let stats = renderer.last_stats();
        assert_eq!((stats.stale, stats.missing), (0, 0));
        assert!(!renderer.needs_frame());
        let (imgs, _, placeholders) = tile_image_and_ring_rects(&renderer);
        assert_eq!((imgs.len(), placeholders), (0, 1));
        let p2 = h.px(&buf2, cx, cy);
        assert!(p2[0] < 25 && p2[1] < 25 && p2[2] < 25, "expected placeholder after clearing stale, got {p2:?}");
    }

    #[test]
    fn in_flight_invalidation_discards_stale_decode_and_requeues_latest() {
        let Some(h) = Harness::new(320, 200) else {
            return;
        };
        struct RaceSource {
            green: Vec<u8>,
            blue: Vec<u8>,
            calls: AtomicUsize,
            first_entered: Arc<(Mutex<bool>, Condvar)>,
            release_first: Arc<(Mutex<bool>, Condvar)>,
        }
        struct SharedRaceSource(Arc<RaceSource>);
        struct SharedRaceReader(Arc<RaceSource>);
        impl ThumbnailSource for SharedRaceSource {
            fn open_reader(&self) -> Result<Box<dyn ThumbnailReader>, SourceError> {
                Ok(Box::new(SharedRaceReader(self.0.clone())))
            }
        }
        impl ThumbnailReader for SharedRaceReader {
            fn read(&mut self, id: i64, out: &mut Vec<u8>) -> Result<bool, SourceError> {
                if id != 1 {
                    return Ok(false);
                }
                let n = self.0.calls.fetch_add(1, Ordering::AcqRel);
                out.clear();
                if n == 0 {
                    {
                        let (lk, cv) = &*self.0.first_entered;
                        let mut entered = lk.lock().unwrap_or_else(|e| e.into_inner());
                        *entered = true;
                        cv.notify_all();
                    }
                    let (lk, cv) = &*self.0.release_first;
                    let mut go = lk.lock().unwrap_or_else(|e| e.into_inner());
                    while !*go {
                        go = cv.wait(go).unwrap_or_else(|e| e.into_inner());
                    }
                    out.extend_from_slice(&self.0.green);
                } else {
                    out.extend_from_slice(&self.0.blue);
                }
                Ok(true)
            }
        }

        let first_entered = Arc::new((Mutex::new(false), Condvar::new()));
        let release_first = Arc::new((Mutex::new(false), Condvar::new()));
        let source = SharedRaceSource(Arc::new(RaceSource {
            green: solid_jpeg(64, 48, [40, 200, 60]),
            blue: solid_jpeg(64, 48, [30, 100, 230]),
            calls: AtomicUsize::new(0),
            first_entered: first_entered.clone(),
            release_first: release_first.clone(),
        }));

        let params = Params { viewport_w: h.w as f64, viewport_h: h.h as f64, tile: 100.0, ..Params::default() };
        let items = vec![Item { id: 1, key: 100, day: 7, aspect: 4.0 / 3.0, kind: MediaKind::Image }];
        let model = GridModel::new(items, SortOrder::NewestFirst, params, 1.0);
        let mut renderer = GridRenderer::new(
            &h.gpu.device,
            &h.gpu.queue,
            h.format,
            &source,
            RenderOptions { threads: 2, ..Default::default() },
        )
        .expect("renderer");

        // Trigger initial request (gen 0, green) and wait until worker 0 is inside `read`.
        let _ = h.step(&model, &mut renderer);
        {
            let (lk, cv) = &*first_entered;
            let mut entered = lk.lock().unwrap_or_else(|e| e.into_inner());
            while !*entered {
                entered = cv.wait(entered).unwrap_or_else(|e| e.into_inner());
            }
        }

        // Invalidate while gen 0 is STILL in flight -> worker 1 immediately picks up gen 1 (blue)!
        renderer.invalidate_ids(&[1]);
        let buf_blue = h.render_settled(&model, &mut renderer);
        let r0 = model.layout().item_rect(0);
        let cx = (r0.x + r0.w * 0.5) as u32;
        let cy = (r0.y + (r0.h - 22.0) * 0.5) as u32;
        let p_blue = h.px(&buf_blue, cx, cy);
        assert!(p_blue[2] > 140 && p_blue[1] < 60, "gen 1 blue must load while gen 0 is blocked, got {p_blue:?}");

        // Now release late gen 0 (green): it must be discarded and NEVER overwrite blue!
        {
            let (lk, cv) = &*release_first;
            let mut go = lk.lock().unwrap_or_else(|e| e.into_inner());
            *go = true;
            cv.notify_all();
        }
        std::thread::sleep(Duration::from_millis(50));
        let buf_after = h.render_settled(&model, &mut renderer);
        let p_after = h.px(&buf_after, cx, cy);
        assert!(p_after[2] > 140 && p_after[1] < 60, "late gen 0 green must not overwrite gen 1 blue, got {p_after:?}");
    }

    #[test]
    fn scroll_away_skips_decode_and_upload_for_offscreen_in_flight_tile() {
        let Some(h) = Harness::new(260, 140) else { return };

        struct GateSource {
            jpeg: Vec<u8>,
            first_entered: Arc<(Mutex<bool>, Condvar)>,
            release_first: Arc<(Mutex<bool>, Condvar)>,
        }
        struct SharedGateSource(Arc<GateSource>);
        struct SharedGateReader(Arc<GateSource>);
        impl ThumbnailSource for SharedGateSource {
            fn open_reader(&self) -> Result<Box<dyn ThumbnailReader>, SourceError> {
                Ok(Box::new(SharedGateReader(self.0.clone())))
            }
        }
        impl ThumbnailReader for SharedGateReader {
            fn read(&mut self, id: i64, out: &mut Vec<u8>) -> Result<bool, SourceError> {
                out.clear();
                if id == 1 {
                    {
                        let (lk, cv) = &*self.0.first_entered;
                        *lk.lock().unwrap_or_else(|e| e.into_inner()) = true;
                        cv.notify_all();
                    }
                    let (lk, cv) = &*self.0.release_first;
                    let mut go = lk.lock().unwrap_or_else(|e| e.into_inner());
                    while !*go {
                        go = cv.wait(go).unwrap_or_else(|e| e.into_inner());
                    }
                }
                out.extend_from_slice(&self.0.jpeg);
                Ok(true)
            }
        }

        let first_entered = Arc::new((Mutex::new(false), Condvar::new()));
        let release_first = Arc::new((Mutex::new(false), Condvar::new()));
        let source = SharedGateSource(Arc::new(GateSource {
            jpeg: solid_jpeg(64, 48, [40, 200, 60]),
            first_entered: first_entered.clone(),
            release_first: release_first.clone(),
        }));

        let params = Params { viewport_w: h.w as f64, viewport_h: h.h as f64, tile: 100.0, ..Params::default() };
        let items: Vec<Item> = (1..=400)
            .map(|id| Item { id, key: 1000 - id, day: 7, aspect: 4.0 / 3.0, kind: MediaKind::Image })
            .collect();
        let mut model = GridModel::new(items, SortOrder::NewestFirst, params, 1.0);
        let mut renderer = GridRenderer::new(
            &h.gpu.device,
            &h.gpu.queue,
            h.format,
            &source,
            RenderOptions { threads: 1, ahead: 0.0, behind: 0.0, ..Default::default() },
        )
        .expect("renderer");

        // Start reading tile 1 at the top, and wait for the single worker to enter `read(1)`.
        let _ = h.step(&model, &mut renderer);
        {
            let (lk, cv) = &*first_entered;
            let mut entered = lk.lock().unwrap_or_else(|e| e.into_inner());
            while !*entered {
                entered = cv.wait(entered).unwrap_or_else(|e| e.into_inner());
            }
        }

        // Scroll all the way to the bottom BEFORE tile 1 finishes reading!
        model.set_scroll_fraction(1.0);
        let _ = h.step(&model, &mut renderer);

        // Release tile 1's blocked read: it must skip decode & upload because it scrolled off-screen!
        {
            let (lk, cv) = &*release_first;
            *lk.lock().unwrap_or_else(|e| e.into_inner()) = true;
            cv.notify_all();
        }
        let _ = h.render_settled(&model, &mut renderer);

        // Tile 1 must NOT have been uploaded into the GPU cache; bottom tiles must be resident.
        let cache = super::lock(&renderer.cache);
        let class = cache.class;
        assert!(
            !cache.pool.has_variant(1, class, false),
            "scrolled-away in-flight tile 1 must skip decode and GPU upload"
        );
        assert!(
            cache.pool.has_variant(400, class, false),
            "bottom visible tile 400 must be uploaded after scrolling"
        );
    }
}
