//! `D2Array` 512² texture atlas management, cache invalidation, and bind group helpers.

use crate::cache::{CLASS_PX, Cache, Class, cells_per_page};
use crate::loader::lock;

use super::uniforms::{Uniforms, make_instance_buffer};
use super::{GridRenderer, ViewportState};

impl GridRenderer {
    /// Forgets previously missing thumbnail ids and requests a redraw so
    /// thumbnails newly written into `thumbs.sqlite` appear right away.
    pub fn refresh_thumbnails(&mut self) {
        self.loader.clear_failed();
        self.pending = true;
    }

    /// Marks every cached GPU atlas entry stale and forgets failed thumbnail ids
    /// so structural catalog mutations (Empty Bin, Remove Root, Relink, re-add)
    /// revalidate or drop stale pixels even if SQLite reuses a `file.key`.
    pub fn invalidate_all(&mut self) {
        let ids = {
            let mut cache = lock(&self.cache);
            let ids = cache.pool.all_ids();
            for &id in &ids {
                cache.pool.mark_stale(id);
            }
            ids
        };
        if !ids.is_empty() {
            self.loader.invalidate_ids(&ids);
        }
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
        (
            CLASS_PX[c.class as usize],
            c.pool.page_count() * cells_per_page(c.class),
            c.pool.len(),
            c.bytes(),
        )
    }

    /// Switches the size class; rebuilds the cache only in comparison mode.
    pub(super) fn set_class(&mut self, class: Class) {
        let mut cache = lock(&self.cache);
        if cache.class == class {
            return;
        }
        if self.options.rebuild_on_class_change {
            let generation = cache.pool.generation + 1;
            *cache = Cache::new(&self.device, &self.queue, self.options.budget_mb, class, generation);
            self.bind_group = make_bind_group(
                &self.device,
                &self.pipeline,
                &self.uniforms,
                &self.sampler,
                &cache.texture,
            );
        } else {
            cache.class = class;
        }
        drop(cache);
        self.loader.set_wanted(&[]);
    }

    pub(super) fn ensure_viewport_state(
        &mut self,
        vp_id: u64,
        rect: mirume_gpu::PxRect,
        scroll: f64,
        cache_gen: u64,
        texture: &wgpu::Texture,
    ) -> &mut ViewportState {
        let device = &self.device;
        let pipeline = &self.pipeline;
        let sampler = &self.sampler;
        let vp = self.viewports.entry(vp_id).or_insert_with(|| {
            let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("grid viewport uniforms"),
                size: std::mem::size_of::<Uniforms>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let bind_group = make_bind_group(device, pipeline, &uniforms, sampler, texture);
            let instance_capacity = 1024;
            let instance_buffer = make_instance_buffer(device, instance_capacity);
            ViewportState {
                uniforms,
                bind_group,
                instance_buffer,
                instance_capacity,
                drawn: 0,
                rect,
                last_scroll: scroll,
                direction: 1.0,
                cache_generation: cache_gen,
            }
        });
        if vp.cache_generation != cache_gen {
            vp.bind_group = make_bind_group(device, pipeline, &vp.uniforms, sampler, texture);
            vp.cache_generation = cache_gen;
        }
        vp.rect = rect;
        vp
    }
}

pub(super) fn make_bind_group(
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
