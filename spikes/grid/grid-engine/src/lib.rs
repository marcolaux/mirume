//! A toolkit-independent thumbnail grid on wgpu.
//!
//! The host owns the window, the surface and the event loop. It hands the grid
//! a device, a queue, the surface format and a viewport, calls `prepare` once
//! per frame and `render` into whatever target it has. The grid owns layout,
//! the GPU thumbnail cache and the loader threads.

pub mod layout;
pub mod loader;
mod slots;

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use bytemuck::{Pod, Zeroable};
pub use layout::{Anchor, Item, Mode, Params};
use layout::{Layout, Placed, Run};
pub use loader::{Decoder, LoaderStats};
use loader::{Decoded, Loader, Request, UploadTarget};
use slots::Slots;

#[derive(Clone, Copy, Debug)]
pub struct GridOptions {
    pub threads: usize,
    pub decoder: Decoder,
    /// GPU memory for thumbnails.
    pub budget_mb: u32,
    pub tile: f64,
    pub mode: Mode,
    /// Prefetch in the scroll direction, in screens.
    pub ahead: f64,
    pub behind: f64,
    /// Upper bound on texture uploads per frame (main-thread uploads only).
    pub uploads_per_frame: usize,
    /// Loader threads upload their own thumbnails; the main thread only draws.
    pub worker_uploads: bool,
}

impl Default for GridOptions {
    fn default() -> Self {
        GridOptions {
            threads: 6,
            decoder: Decoder::Turbo,
            budget_mb: 256,
            tile: 160.0,
            mode: Mode::Grid,
            ahead: 1.5,
            behind: 0.5,
            uploads_per_frame: 64,
            worker_uploads: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FrameStats {
    /// All CPU work in `prepare`, uploads included.
    pub prepare_ms: f64,
    /// Finding what is visible and what to prefetch.
    pub region_ms: f64,
    pub upload_ms: f64,
    pub instances_ms: f64,
    /// Handing the wanted list to the loader.
    pub wants_ms: f64,
    pub uploads: u32,
    /// Uploads refused because every slot held something more urgent.
    pub refused: u32,
    pub visible: u32,
    /// Visible tiles still showing a placeholder.
    pub missing: u32,
    pub wanted: u32,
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
    _pad: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniforms {
    size: [f32; 2],
    _pad: [f32; 2],
}

const BACKGROUND: wgpu::Color = wgpu::Color { r: 0.010, g: 0.010, b: 0.011, a: 1.0 };
const PLACEHOLDER: [f32; 4] = [0.032, 0.032, 0.036, 1.0];
const HEADER: [f32; 4] = [0.020, 0.022, 0.028, 1.0];

pub struct Grid {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::RenderPipeline,
    uniforms: wgpu::Buffer,
    sampler: wgpu::Sampler,
    instance_buffer: wgpu::Buffer,
    instance_capacity: usize,
    instances: Vec<Instance>,

    items: Vec<Item>,
    runs: Vec<Run>,
    layout: Layout,
    params: Params,
    scale: f64,
    scroll: f64,
    last_scroll: f64,
    direction: f64,
    /// Kept through relayouts until the user scrolls, so a series of
    /// relayouts (a resize, a zoom drag) never walks the place away.
    sticky: Option<Anchor>,

    loader: Loader,
    slots: Arc<Mutex<Slots>>,
    bind_group: wgpu::BindGroup,
    clock: Arc<AtomicU64>,
    options: GridOptions,
    frame: u64,
    visible: Vec<Placed>,
    region: Vec<(u32, u8)>,
    decoded: Vec<Decoded>,
    wants: Vec<Request>,
}

fn slot_size_for(tile_px: f64) -> u32 {
    if tile_px <= 128.0 {
        128
    } else if tile_px <= 256.0 {
        256
    } else {
        512
    }
}

impl Grid {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        device: wgpu::Device,
        queue: wgpu::Queue,
        format: wgpu::TextureFormat,
        items: Vec<Item>,
        thumbs: &Path,
        viewport: (f64, f64),
        scale: f64,
        options: GridOptions,
    ) -> Result<Grid, String> {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("grid"),
            source: wgpu::ShaderSource::Wgsl(include_str!("grid.wgsl").into()),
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
                        3 => Uint32, 4 => Uint32, 5 => Float32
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
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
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
        let instance_buffer = make_instance_buffer(&device, instance_capacity);

        let params = Params {
            viewport_w: viewport.0,
            viewport_h: viewport.1,
            tile: options.tile,
            gap: 4.0,
            header: 28.0,
            margin: 12.0,
            mode: options.mode,
        };
        let runs = layout::day_runs(&items);
        let layout = Layout::new(&runs, items.len() as u32, params);
        let slots = Slots::new(&device, slot_size_for(options.tile * scale), options.budget_mb, 0);
        let bind_group = make_bind_group(&device, &pipeline, &uniforms, &sampler, &slots.texture);
        let slots = Arc::new(Mutex::new(slots));
        let clock = Arc::new(AtomicU64::new(0));
        let target = options.worker_uploads.then(|| UploadTarget {
            queue: queue.clone(),
            slots: slots.clone(),
            clock: clock.clone(),
        });
        let loader = Loader::new(thumbs, options.threads, options.decoder, target)?;

        Ok(Grid {
            device,
            queue,
            pipeline,
            uniforms,
            sampler,
            instance_buffer,
            instance_capacity,
            instances: Vec::with_capacity(instance_capacity),
            items,
            runs,
            layout,
            params,
            scale,
            scroll: 0.0,
            last_scroll: 0.0,
            direction: 1.0,
            sticky: None,
            loader,
            slots,
            bind_group,
            clock,
            options,
            frame: 0,
            visible: Vec::new(),
            region: Vec::new(),
            decoded: Vec::new(),
            wants: Vec::new(),
        })
    }

    // ---- state -------------------------------------------------------------

    pub fn items(&self) -> &[Item] {
        &self.items
    }
    pub fn scroll(&self) -> f64 {
        self.scroll
    }
    pub fn max_scroll(&self) -> f64 {
        self.layout.max_scroll()
    }
    pub fn viewport_len(&self) -> f64 {
        self.layout.viewport_len()
    }
    pub fn params(&self) -> Params {
        self.params
    }
    pub fn mode(&self) -> Mode {
        self.params.mode
    }
    pub fn section_count(&self) -> usize {
        self.layout.section_count()
    }
    pub fn columns(&self) -> u32 {
        self.layout.cols
    }
    pub fn pitch(&self) -> f64 {
        self.layout.pitch
    }
    pub fn loader_stats(&self) -> LoaderStats {
        self.loader.stats()
    }
    /// Slot size in pixels, slot count, slots in use, bytes of texture.
    pub fn cache_info(&self) -> (u32, u32, usize, u64) {
        let s = self.slots.lock().unwrap();
        (s.size, s.capacity, s.map.len(), s.bytes())
    }

    /// A scroll by the user: the place to keep is wherever this lands.
    pub fn set_scroll(&mut self, scroll: f64) {
        self.scroll = scroll.clamp(0.0, self.layout.max_scroll());
        self.sticky = None;
    }

    pub fn scroll_by(&mut self, delta: f64) {
        self.set_scroll(self.scroll + delta);
    }

    /// Scrolls so `index` sits in the middle of the viewport.
    pub fn center_on(&mut self, index: u32) {
        let r = self.layout.item_rect(index.min(self.layout.count.saturating_sub(1)));
        let (start, len) = match self.params.mode {
            Mode::Grid => (r.y, r.h),
            Mode::Strip => (r.x, r.w),
        };
        self.set_scroll(start + len / 2.0 - self.layout.viewport_len() / 2.0);
    }

    pub fn anchor(&self) -> Option<Anchor> {
        self.layout.anchor(&self.items, self.scroll)
    }

    /// How far, in points, the anchor's item moved on screen since `anchor` was taken.
    pub fn drift(&self, anchor: &Anchor) -> Option<f64> {
        let index = layout::find(&self.items, anchor.key, anchor.id)?;
        let r = self.layout.item_rect(index);
        let (start, len) = match self.params.mode {
            Mode::Grid => (r.y, r.h),
            Mode::Strip => (r.x, r.w),
        };
        let now = (start + len / 2.0 - self.scroll) / self.layout.viewport_len();
        Some((now - anchor.fraction).abs() * self.layout.viewport_len())
    }

    // ---- changes that relayout ----------------------------------------------

    fn relayout(&mut self, params: Params, scale: f64, items: Option<Vec<Item>>) {
        let anchor = self.sticky.or_else(|| self.anchor());
        self.sticky = anchor;
        if let Some(items) = items {
            self.runs = layout::day_runs(&items);
            self.items = items;
        }
        self.params = params;
        self.scale = scale;
        self.layout = Layout::new(&self.runs, self.items.len() as u32, params);
        self.scroll = anchor
            .and_then(|a| self.layout.scroll_for(&self.items, &a))
            .unwrap_or(self.scroll)
            .clamp(0.0, self.layout.max_scroll());
        self.last_scroll = self.scroll;
        let size = slot_size_for(params.tile * scale);
        let mut slots = self.slots.lock().unwrap();
        if size != slots.size {
            let generation = slots.generation + 1;
            *slots = Slots::new(&self.device, size, self.options.budget_mb, generation);
            self.bind_group =
                make_bind_group(&self.device, &self.pipeline, &self.uniforms, &self.sampler, &slots.texture);
            drop(slots);
            self.loader.set_wanted(&[]);
        }
    }

    pub fn set_viewport(&mut self, width: f64, height: f64, scale: f64) {
        let mut p = self.params;
        p.viewport_w = width;
        p.viewport_h = height;
        self.relayout(p, scale, None);
    }

    pub fn set_tile(&mut self, tile: f64) {
        let mut p = self.params;
        p.tile = tile;
        self.relayout(p, self.scale, None);
    }

    pub fn set_mode(&mut self, mode: Mode) {
        let mut p = self.params;
        p.mode = mode;
        self.relayout(p, self.scale, None);
    }

    /// A new item list (a scan tick). Keeps the item in the middle where it is.
    pub fn set_items(&mut self, items: Vec<Item>) {
        self.relayout(self.params, self.scale, Some(items));
    }

    // ---- per frame -----------------------------------------------------------

    /// All CPU work for one frame: what is visible, uploads of finished
    /// thumbnails, instance data, and the next wanted list.
    pub fn prepare(&mut self) -> FrameStats {
        let started = Instant::now();
        let mut stats = FrameStats::default();
        self.frame += 1;
        self.clock.store(self.frame, Ordering::Release);
        let base = self.frame * 4;
        let view = self.layout.viewport_len();
        let (from, to) = (self.scroll, self.scroll + view);
        let delta = self.scroll - self.last_scroll;
        if delta.abs() > 0.5 {
            self.direction = delta.signum();
        }
        self.last_scroll = self.scroll;

        // What is on screen, and the prefetch region around it, nearest first.
        self.visible.clear();
        let visible = &mut self.visible;
        self.layout.visit(from, to, |p| visible.push(p));
        self.region.clear();
        let region = &mut self.region;
        for p in &self.visible {
            if let Placed::Tile { index, .. } = p {
                region.push((*index, 3));
            }
        }
        let ahead = self.options.ahead * view;
        let behind = self.options.behind * view;
        let (ahead_range, behind_range) = if self.direction >= 0.0 {
            ((to, to + ahead), (from - behind, from))
        } else {
            ((from - ahead, from), (to, to + behind))
        };
        let visible_tiles = region.len();
        let mark = region.len();
        self.layout.visit(ahead_range.0, ahead_range.1, |p| {
            if let Placed::Tile { index, .. } = p {
                region.push((index, 2));
            }
        });
        if self.direction < 0.0 {
            region[mark..].reverse();
        }
        let mark = region.len();
        self.layout.visit(behind_range.0, behind_range.1, |p| {
            if let Placed::Tile { index, .. } = p {
                region.push((index, 1));
            }
        });
        if self.direction >= 0.0 {
            region[mark..].reverse();
        }
        stats.region_ms = started.elapsed().as_secs_f64() * 1000.0;
        let mut slots = self.slots.lock().unwrap();
        // Never want more than the cache holds.
        let limit = (slots.capacity as usize * 9 / 10).max(visible_tiles);
        if self.region.len() > limit {
            self.region.truncate(limit);
        }
        for &(index, priority) in &self.region {
            if let Some(r) = slots.map.get(&self.items[index as usize].id).copied() {
                if r.ready {
                    let s = &mut slots.stamp[r.slot as usize];
                    *s = (*s).max(base + priority as u64);
                }
            }
        }

        // Uploads, when the main thread does them.
        let upload_started = Instant::now();
        if !self.options.worker_uploads {
            self.decoded.clear();
            self.loader.drain(self.options.uploads_per_frame, &mut self.decoded);
            for d in self.decoded.drain(..) {
                if d.slot != slots.size || slots.map.contains_key(&d.id) {
                    continue;
                }
                let one = Instant::now();
                let stamp = base + d.priority as u64;
                let ok = match slots.claim(d.id, stamp) {
                    Some(slot) => {
                        slots::write(&self.queue, &slots.texture, slot, d.width, d.height, &d.rgba);
                        let generation = slots.generation;
                        slots.finish(d.id, slot, d.width, d.height, generation, stamp)
                    }
                    None => false,
                };
                match ok {
                    true => stats.uploads += 1,
                    false => stats.refused += 1,
                }
                self.loader.count_upload(ok, one.elapsed().as_nanos() as u64);
            }
        }
        stats.upload_ms = upload_started.elapsed().as_secs_f64() * 1000.0;

        // Instances.
        let instances_started = Instant::now();
        self.instances.clear();
        let scale = self.scale as f32;
        let (ox, oy) = match self.params.mode {
            Mode::Grid => (0.0, self.scroll),
            Mode::Strip => (self.scroll, 0.0),
        };
        let slot = slots.size as f32;
        for p in &self.visible {
            match *p {
                Placed::Header { rect } => self.instances.push(Instance {
                    rect: [
                        ((rect.x - ox) as f32) * scale,
                        ((rect.y - oy) as f32 + 4.0) * scale,
                        (rect.w as f32) * scale,
                        (rect.h as f32 - 8.0) * scale,
                    ],
                    uv: [0.0; 4],
                    color: HEADER,
                    layer: 0,
                    kind: 1,
                    radius: 4.0 * scale,
                    _pad: 0.0,
                }),
                Placed::Tile { index, rect } => {
                    stats.visible += 1;
                    let item = &self.items[index as usize];
                    let resident = slots.map.get(&item.id).copied().filter(|r| r.ready);
                    let aspect = resident.map(|r| r.w as f32 / r.h as f32).unwrap_or(item.aspect);
                    let tile = rect.w as f32;
                    let (w, h) = if aspect >= 1.0 { (tile, tile / aspect) } else { (tile * aspect, tile) };
                    let x = (rect.x - ox) as f32 + (tile - w) / 2.0;
                    let y = (rect.y - oy) as f32 + (tile - h) / 2.0;
                    let mut instance = Instance {
                        rect: [x * scale, y * scale, w * scale, h * scale],
                        uv: [0.0; 4],
                        color: PLACEHOLDER,
                        layer: 0,
                        kind: 1,
                        radius: 3.0 * scale,
                        _pad: 0.0,
                    };
                    match resident {
                        Some(r) => {
                            instance.kind = 0;
                            instance.layer = r.slot;
                            instance.uv = [
                                0.5 / slot,
                                0.5 / slot,
                                (r.w as f32 - 0.5) / slot,
                                (r.h as f32 - 0.5) / slot,
                            ];
                        }
                        None => stats.missing += 1,
                    }
                    self.instances.push(instance);
                }
            }
        }

        stats.instances_ms = instances_started.elapsed().as_secs_f64() * 1000.0;

        // The next wanted list.
        let wants_started = Instant::now();
        self.wants.clear();
        for &(index, priority) in &self.region {
            let id = self.items[index as usize].id;
            if !slots.map.contains_key(&id) {
                self.wants.push(Request { id, slot: slots.size, priority });
            }
        }
        drop(slots);
        stats.wanted = self.wants.len() as u32;
        self.loader.set_wanted(&self.wants);
        stats.wants_ms = wants_started.elapsed().as_secs_f64() * 1000.0;

        stats.prepare_ms = started.elapsed().as_secs_f64() * 1000.0;
        stats
    }

    /// Records the grid into `target`, clearing it first.
    pub fn render(&mut self, encoder: &mut wgpu::CommandEncoder, target: &wgpu::TextureView, size_px: (u32, u32)) {
        let u = Uniforms { size: [size_px.0 as f32, size_px.1 as f32], _pad: [0.0; 2] };
        self.queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&u));
        if self.instances.len() > self.instance_capacity {
            self.instance_capacity = self.instances.len().next_power_of_two();
            self.instance_buffer = make_instance_buffer(&self.device, self.instance_capacity);
        }
        if !self.instances.is_empty() {
            self.queue
                .write_buffer(&self.instance_buffer, 0, bytemuck::cast_slice(&self.instances));
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("grid"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(BACKGROUND), store: wgpu::StoreOp::Store },
            })],
            ..Default::default()
        });
        if !self.instances.is_empty() {
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.set_vertex_buffer(0, self.instance_buffer.slice(..));
            pass.draw(0..4, 0..self.instances.len() as u32);
        }
    }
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
