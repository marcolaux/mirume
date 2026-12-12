//! The M0 stand-in for a photo: the toolkit comparison's 44.8 MP float test
//! image (soft colour fields, fine detail, highlights above SDR white, a
//! shallow ramp that bands on an 8-bit path and a 0–4× ramp that clips
//! without EDR). Animated, it pans and zooms like the spikes' probe, which
//! makes the frame-pacing numbers comparable.

use std::sync::Arc;

use crate::{FrameInfo, GpuContext, Layer};

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniforms {
    view: [f32; 4],
    surface: [f32; 4],
}

pub struct TestPattern {
    pipeline: wgpu::RenderPipeline,
    bind: wgpu::BindGroup,
    uniforms: wgpu::Buffer,
    pub animate: bool,
    /// Held so the texture outlives the bind group.
    _photo: Arc<wgpu::Texture>,
}

impl TestPattern {
    /// The spikes' size: 8192 × 5464 (44.8 MP, 358 MB of `Rgba16Float`).
    pub const SPIKE_SIZE: (u32, u32) = (8192, 5464);

    pub fn new(gpu: &GpuContext, format: wgpu::TextureFormat, size: (u32, u32), animate: bool) -> Self {
        let device = &gpu.device;
        let max = device.limits().max_texture_dimension_2d;
        let (w, h) = (size.0.clamp(1, max), size.1.clamp(1, max));
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("test pattern"),
            source: wgpu::ShaderSource::Wgsl(include_str!("test_pattern.wgsl").into()),
        });
        let photo = Arc::new(device.create_texture(&wgpu::TextureDescriptor {
            label: Some("test pattern"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        }));
        let photo_view = photo.create_view(&Default::default());
        let make = |entry: &str, target: wgpu::TextureFormat| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_fullscreen"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    targets: &[Some(target.into())],
                    compilation_options: Default::default(),
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let generate = make("fs_generate", wgpu::TextureFormat::Rgba16Float);
        let mut enc = device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("generate"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &photo_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&generate);
            pass.draw(0..3, 0..1);
        }
        gpu.queue.submit([enc.finish()]);

        let pipeline = make("fs_view", format);
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test pattern uniforms"),
            size: std::mem::size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::MirrorRepeat,
            address_mode_v: wgpu::AddressMode::MirrorRepeat,
            ..Default::default()
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("test pattern"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uniforms.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&photo_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&sampler) },
            ],
        });
        Self { pipeline, bind, uniforms, animate, _photo: photo }
    }
}

impl Layer for TestPattern {
    fn prepare(&mut self, frame: &FrameInfo<'_>) {
        let t = if self.animate { frame.time.as_secs_f32() } else { 0.0 };
        let zoom = if self.animate { 1.0 + 1.5 * (0.5 + 0.5 * (t * 0.7).sin()) } else { 1.0 };
        let pan = if self.animate { [0.08 * (t * 0.9).sin(), 0.06 * (t * 0.6).cos()] } else { [0.0, 0.0] };
        let u = Uniforms {
            view: [pan[0], pan[1], zoom, t],
            surface: [frame.viewport.w / frame.viewport.h.max(1.0), if frame.extended { 1.0 } else { 0.0 }, 0.0, 0.0],
        };
        frame.gpu.queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&u));
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind, &[]);
        pass.draw(0..3, 0..1);
    }

    fn animating(&self) -> bool {
        self.animate
    }

    fn set_animating(&mut self, on: bool) {
        self.animate = on;
    }
}
