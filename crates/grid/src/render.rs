//! The GPU side: turns a [`View`] into one instanced draw, feeds the loader
//! the wanted list, and implements `mirume_gpu::Layer` so a window's render
//! thread can draw the grid under the chrome.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use bytemuck::{Pod, Zeroable};

use crate::cache::{CLASS_PX, Cache, Class, PAGE, cells_per_page, class_for};
use crate::layout::{Mode, Placed};
use crate::loader::{Decoder, Loader, LoaderStats, Request, UploadTarget, lock};
use crate::model::{View, ViewSlot};
use crate::source::{SourceError, ThumbnailSource};

/// Colours in linear light, premultiplied alpha.
#[derive(Clone, Copy, Debug)]
pub struct Colors {
    pub background: [f32; 4],
    pub placeholder: [f32; 4],
    pub header: [f32; 4],
    /// Ring around selected tiles.
    pub accent: [f32; 4],
    /// Ring around the focused tile when it is not selected.
    pub focus: [f32; 4],
}

impl Default for Colors {
    fn default() -> Self {
        Colors {
            background: [0.010, 0.010, 0.011, 1.0],
            placeholder: [0.032, 0.032, 0.036, 1.0],
            header: [0.020, 0.022, 0.028, 1.0],
            // macOS's system blue (#0A84FF) in linear light.
            accent: [0.0030, 0.235, 1.0, 1.0],
            focus: [0.35, 0.35, 0.37, 1.0],
        }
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
        })
    }

    pub fn loader_stats(&self) -> LoaderStats {
        self.loader.stats()
    }

    pub fn last_stats(&self) -> FrameStats {
        self.stats
    }

    /// Forgets previously missing thumbnail ids and requests a redraw so
    /// thumbnails newly written into `thumbs.sqlite` appear right away.
    pub fn refresh_thumbnails(&mut self) {
        self.loader.clear_failed();
        self.pending = true;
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
        self.pending || self.loader.settled_count() != self.settled_seen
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
        let class = class_for(layout.params.tile * view.scale, Some(current));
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
        // Never want more than the cache holds.
        let capacity = (pool.page_count() * cells_per_page(class)) as usize;
        let limit = (capacity * 9 / 10).max(visible_tiles);
        self.region.truncate(limit);
        for &(index, priority) in &self.region {
            if let Some(it) = items.get(index as usize) {
                pool.touch(it.id, class, base + priority as u64);
            }
        }

        // Instances.
        let instances_started = Instant::now();
        let colors = self.options.colors;
        let scale = view.scale as f32;
        let (ox, oy) = match layout.params.mode {
            Mode::Grid => (0.0, view.scroll),
            Mode::Strip => (view.scroll, 0.0),
        };
        self.instances.clear();
        self.instances.push(solid([0.0, 0.0, viewport_px.0, viewport_px.1], colors.background, 0.0));
        let page = PAGE as f32;
        let focus = view.selection.focus();
        for p in &self.visible {
            match *p {
                Placed::Header { .. } => {
                    // Swift-parity day headers render cleanly as crisp typography directly
                    // on the canvas in `grid_ui`, without a heavy dark pill background.
                }
                Placed::Tile { index, rect } => {
                    stats.visible += 1;
                    let Some(item) = items.get(index as usize) else { continue };
                    let best = pool.best(item.id, class);
                    if let Some((_, c, false)) = best {
                        // Keep a stand-in alive while drawn, but let anything
                        // on screen or ahead take its cell.
                        pool.touch(item.id, c, base + 1);
                    }
                    let aspect = best.map(|(r, _, _)| r.w as f32 / r.h.max(1) as f32).unwrap_or_else(|| item.aspect());
                    let tile = rect.w as f32;
                    // Reserve a clean 22 pt caption strip below each tile (matching Swift
                    // `AssetCell`) when tiles are large enough for filenames, so captions
                    // never cover the photograph on either landscape or portrait frames.
                    let caption_h = if tile >= 84.0 { 22.0 } else { 0.0 };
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
                            if !exact {
                                stats.stale += 1;
                            }
                            let (cx, cy) = r.origin(c);
                            let (cx, cy) = (cx as f32, cy as f32);
                            self.instances.push(Instance {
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
                            if !self.loader.is_failed(item.id) {
                                stats.missing += 1;
                            }
                            self.instances.push(solid(px, colors.placeholder, 3.0 * scale));
                        }
                    }
                    let selected = view.selection.contains(index);
                    let focused = focus == Some(index);
                    if selected || focused {
                        let grow = 3.0 * scale;
                        let ring = [px[0] - grow, px[1] - grow, px[2] + 2.0 * grow, px[3] + 2.0 * grow];
                        let (color, width) = match (selected, focused) {
                            (true, true) => (colors.accent, 3.5 * scale),
                            (true, false) => (colors.accent, 2.5 * scale),
                            _ => (colors.focus, 1.5 * scale),
                        };
                        self.instances.push(Instance {
                            rect: ring,
                            uv: [0.0; 4],
                            color,
                            layer: 0,
                            kind: RING,
                            radius: 6.0 * scale,
                            param: width,
                        });
                    }
                }
            }
        }
        stats.instances_ms = ms(instances_started);

        // The next wanted list.
        let wants_started = Instant::now();
        self.wants.clear();
        for &(index, priority) in &self.region {
            if let Some(it) = items.get(index as usize)
                && !pool.has(it.id, class)
            {
                self.wants.push(Request { id: it.id, class, priority });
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
}
