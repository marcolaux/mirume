//! GPU viewer renderer and [`ViewerLayer`] (`mirume_gpu::Layer`).
//!
//! Keeps a small GPU texture LRU (default 4 textures: current + prefetched
//! neighbours) populated on the render thread from [`PreviewLoader`]'s decoded
//! RAM cache. Switching to a prefetched neighbour swaps bind groups in O(1)
//! with zero disk I/O, zero CPU decode, and zero GPU upload.

use std::collections::HashMap;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};

use crate::loader::{LoaderOptions, LoaderStats, PreviewLoader, PreviewProvider, wanted_window};
use crate::model::{ViewSlot, ViewerItem, ViewerView, image_rect};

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
    /// Maximum preview textures kept resident on the GPU.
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
    /// True when the active item's preview texture is drawn on screen.
    pub ready: bool,
    /// Active image dimensions once loaded.
    pub image_size: Option<(u32, u32)>,
    /// Number of preview textures resident on the GPU.
    pub gpu_cached: usize,
    /// Total textures uploaded so far.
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
    _texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    touch: u64,
}

pub struct ViewerRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::RenderPipeline,
    uniforms: wgpu::Buffer,
    sampler: wgpu::Sampler,
    fallback_bind: wgpu::BindGroup,
    _fallback_tex: wgpu::Texture,

    loader: PreviewLoader,
    options: ViewerOptions,
    gpu_cache: HashMap<i64, GpuEntry>,
    clock: u64,
    items_seen: Option<Arc<Vec<ViewerItem>>>,
    active_id: Option<i64>,
    settled_seen: u64,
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

        Self {
            device: device.clone(),
            queue: queue.clone(),
            pipeline,
            uniforms,
            sampler,
            fallback_bind,
            _fallback_tex: fallback_tex,
            loader,
            options,
            gpu_cache: HashMap::new(),
            clock: 0,
            items_seen: None,
            active_id: None,
            settled_seen: 0,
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

    /// True while the active image is still loading or a freshly decoded
    /// preview settled since the last `prepare`.
    pub fn needs_frame(&self) -> bool {
        self.pending || self.loader.settled_count() != self.settled_seen
    }

    /// Prepares uniforms, kicks off prefetching for the active item and its
    /// neighbours, and uploads newly decoded previews to the GPU cache.
    pub fn prepare(&mut self, view: &ViewerView, viewport_px: (f32, f32)) -> ViewerFrameStats {
        // Snapshot before checking cache so a decode finishing mid-prepare
        // triggers one more frame instead of dropping the final present.
        self.settled_seen = self.loader.settled_count();
        self.clock += 1;
        let vp_w = viewport_px.0.max(1.0);
        let vp_h = viewport_px.1.max(1.0);

        if !self.items_seen.as_ref().is_some_and(|seen| Arc::ptr_eq(seen, &view.items)) {
            self.loader.clear_failed();
            self.items_seen = Some(Arc::clone(&view.items));
        }

        let Some(cur_idx) = view.current.filter(|&i| i < view.items.len()) else {
            self.active_id = None;
            self.pending = false;
            self.loader.set_wanted(&[]);
            self.write_uniforms([0.0; 4], vp_w, vp_h, 0.0);
            self.stats = ViewerFrameStats {
                active_id: None,
                ready: false,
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

        let active_id = view.items[cur_idx].id;
        self.active_id = Some(active_id);

        // Ensure the active item is uploaded to GPU if the loader already decoded it.
        if !self.gpu_cache.contains_key(&active_id)
            && let Some(loaded) = self.loader.get(active_id)
        {
            self.upload_entry(active_id, &loaded.image);
        }

        // Warm at most one ready neighbour per frame into the GPU cache so
        // stepping next/previous is an instant bind-group swap.
        for neighbor in wanted.iter().skip(1) {
            if !self.gpu_cache.contains_key(&neighbor.id)
                && let Some(loaded) = self.loader.get(neighbor.id)
            {
                self.upload_entry(neighbor.id, &loaded.image);
                break;
            }
        }

        let (ready, image_size) = if let Some(entry) = self.gpu_cache.get_mut(&active_id) {
            entry.touch = self.clock;
            let (iw, ih) = (entry.width, entry.height);
            let rect = image_rect(iw as f32, ih as f32, vp_w, vp_h, view.zoom);
            self.write_uniforms(rect, vp_w, vp_h, 2.0);
            (true, Some((iw, ih)))
        } else {
            // Centred 3:2 placeholder while the preview is still decoding (or failed).
            let pw = (vp_w * 0.5).min(vp_h * 0.75);
            let ph = pw * (2.0 / 3.0);
            let rect = [(vp_w - pw) * 0.5, (vp_h - ph) * 0.5, pw, ph];
            self.write_uniforms(rect, vp_w, vp_h, 1.0);
            (false, None)
        };

        self.pending = !ready && !self.loader.is_failed(active_id);
        self.stats = ViewerFrameStats {
            active_id: Some(active_id),
            ready,
            image_size,
            gpu_cached: self.gpu_cache.len(),
            uploads: self.uploads,
        };
        self.stats
    }

    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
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
        let bind_group = make_bind_group(&self.device, &self.pipeline, &self.uniforms, &self.sampler, &tex);
        self.gpu_cache.insert(
            id,
            GpuEntry { width: img.width, height: img.height, _texture: tex, bind_group, touch: self.clock },
        );
        self.uploads += 1;

        let cap = self.options.gpu_cache_slots.max(1);
        while self.gpu_cache.len() > cap {
            let victim = self
                .gpu_cache
                .iter()
                .filter(|&(&k, _)| Some(k) != self.active_id && k != id)
                .min_by_key(|(_, e)| e.touch)
                .map(|(&k, _)| k);
            let Some(k) = victim else { break };
            self.gpu_cache.remove(&k);
        }
    }

    fn write_uniforms(&self, rect: [f32; 4], vp_w: f32, vp_h: f32, mode: f32) {
        let u = Uniforms {
            rect,
            viewport_mode: [vp_w, vp_h, mode, 0.0],
            background: self.options.colors.background,
            placeholder: self.options.colors.placeholder,
        };
        self.queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&u));
    }
}

fn upload_texture(device: &wgpu::Device, queue: &wgpu::Queue, width: u32, height: u32, rgba: &[u8]) -> wgpu::Texture {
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
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(width * 4), rows_per_image: Some(height) },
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
///
/// Draws only when the model publishes a new view or while the active preview
/// is still loading; once settled, [`Layer::animating`] returns `false` so the
/// window presents 0 frames at idle.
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
        let module = naga::front::wgsl::parse_str(src).unwrap_or_else(|e| panic!("{}", e.emit_to_string(src)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all())
            .validate(&module)
            .unwrap_or_else(|e| panic!("{e:?}"));
    }
}
