//! The GPU side: turns a [`View`](crate::View) into one instanced draw, feeds the loader
//! the wanted list, and implements `mirume_gpu::Layer` so a window's render
//! thread can draw the grid under the chrome.

mod atlas;
mod draw;
mod uniforms;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};

use crate::cache::{Cache, Class};
use crate::layout::Placed;
use crate::loader::{Decoder, Loader, LoaderStats, Request, UploadTarget};
use crate::model::ViewSlot;
use crate::source::{SourceError, ThumbnailSource};

use atlas::make_bind_group;
use draw::RingFade;
use uniforms::{Instance, Uniforms, make_instance_buffer};

pub(crate) const WGSL: &str = include_str!("../grid.wgsl");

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
        let instance_buffer = make_instance_buffer(device, instance_capacity);
        let cache = Cache::new(device, queue, options.budget_mb, 1, 0);
        let bind_group = make_bind_group(device, &pipeline, &uniforms, &sampler, &cache.texture);
        let cache = Arc::new(Mutex::new(cache));
        let clock = Arc::new(AtomicU64::new(0));
        let target = UploadTarget {
            queue: queue.clone(),
            cache: cache.clone(),
            clock: clock.clone(),
        };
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

    /// Whether another frame would show something new: thumbnails are still
    /// arriving for what is on screen.
    pub fn needs_frame(&self) -> bool {
        self.pending || self.rings.active || self.loader.settled_count() != self.settled_seen
    }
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
