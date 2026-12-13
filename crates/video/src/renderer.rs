//! GPU video renderer: YCbCr (8/10-bit) + PQ/HLG/BT.709 + display-only 3D LOG
//! LUT onto the `Rgba16Float` Extended sRGB surface.

use std::collections::HashMap;

use mirume_gpu::wgpu;
use mirume_media::log_color::{CubeLut, DisplayRendering, LogProfile, LogToRec709};

use crate::color::{ColorHookParams, ShaderUniforms};
use crate::upload::{GpuVideoFrame, LogLutTexture};

pub(crate) const WGSL: &str = include_str!("video.wgsl");

/// Default 3D LUT lattice dimension for analytic vendor LOG profiles.
pub const DEFAULT_LOG_LUT_SIZE: usize = 33;

/// Renders GPU-resident video frames onto an `Rgba16Float` (or other) target.
pub struct VideoRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::RenderPipeline,
    bind_layout: wgpu::BindGroupLayout,
    uniforms: wgpu::Buffer,
    sampler: wgpu::Sampler,
    dummy_view: wgpu::TextureView,
    _dummy_tex: wgpu::Texture,
    dummy_lut: LogLutTexture,
    lut_cache: HashMap<LogProfile, LogLutTexture>,
    custom_lut: Option<LogLutTexture>,
    #[cfg(target_os = "macos")]
    metal_importer: Option<crate::metal_import::MetalZeroCopyImporter>,
    background: [f32; 4],
}

impl VideoRenderer {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, target_format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("mirume-video"),
            source: wgpu::ShaderSource::Wgsl(WGSL.into()),
        });
        let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("video bind layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D3,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("video pipeline layout"),
            bind_group_layouts: &[Some(&bind_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("mirume-video"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(target_format.into())],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("video uniforms"),
            size: std::mem::size_of::<ShaderUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("video linear sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        let dummy_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("video dummy 1x1"),
            size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rg8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &dummy_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &[128u8, 128u8],
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(2), rows_per_image: Some(1) },
            wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
        );
        let dummy_view = dummy_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let dummy_lut = LogLutTexture::dummy(device, queue);

        #[cfg(target_os = "macos")]
        let metal_importer = crate::metal_import::MetalZeroCopyImporter::new(device).ok();

        Self {
            device: device.clone(),
            queue: queue.clone(),
            pipeline,
            bind_layout,
            uniforms,
            sampler,
            dummy_view,
            _dummy_tex: dummy_tex,
            dummy_lut,
            lut_cache: HashMap::new(),
            custom_lut: None,
            #[cfg(target_os = "macos")]
            metal_importer,
            background: [0.008, 0.008, 0.009, 1.0],
        }
    }

    pub fn set_background(&mut self, bg: [f32; 4]) {
        self.background = bg;
    }

    /// Loads a user-supplied `.cube` 3D LUT for `LogProfile::UserLut`.
    pub fn set_custom_lut(&mut self, lut: Option<&CubeLut>) {
        self.custom_lut = lut.map(|c| LogLutTexture::from_cube_lut(&self.device, &self.queue, c));
    }

    /// Polls `source` for a freshly decoded frame and imports it zero-copy on macOS.
    pub fn poll_source(&mut self, source: &crate::player::VideoFrameSource) -> Option<GpuVideoFrame> {
        #[cfg(target_os = "macos")]
        {
            let importer = self.metal_importer.as_mut()?;
            let (pb, color) = source.mac.poll_frame()?;
            importer.import_pixel_buffer(&self.device, pb, color).ok()
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = source;
            None
        }
    }

    /// Creates a bind group and updates uniforms for drawing `frame` into
    /// `viewport` with aspect-fit (or an explicit pixel `rect`).
    pub fn prepare_bind_group(
        &mut self,
        frame: &GpuVideoFrame,
        hook: &ColorHookParams,
        viewport: (u32, u32),
        explicit_rect: Option<[f32; 4]>,
    ) -> wgpu::BindGroup {
        self.ensure_lut(hook.log_profile);
        let (lut_view, lut_size) = self.lut_binding(hook.log_profile);
        let fit = match explicit_rect {
            Some(rect) => ShaderUniforms::fit_for_rect(rect, (viewport.0 as f32, viewport.1 as f32)),
            None => ShaderUniforms::fit_for_viewport(&frame.color, viewport),
        };
        let uniforms = ShaderUniforms::build(&frame.color, hook, fit, lut_size, self.background);
        self.queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&uniforms));

        let view_y = frame.tex_y.create_view(&wgpu::TextureViewDescriptor::default());
        let view_u = frame.tex_u.as_ref().map(|t| t.create_view(&wgpu::TextureViewDescriptor::default()));
        let view_v = frame.tex_v.as_ref().map(|t| t.create_view(&wgpu::TextureViewDescriptor::default()));

        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("video frame bind"),
            layout: &self.bind_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.uniforms.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&view_y) },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(view_u.as_ref().unwrap_or(&self.dummy_view)),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::TextureView(view_v.as_ref().unwrap_or(&self.dummy_view)),
                },
                wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(lut_view) },
            ],
        })
    }

    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>, bind: &wgpu::BindGroup) {
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, bind, &[]);
        pass.draw(0..3, 0..1);
    }

    fn ensure_lut(&mut self, profile: Option<LogProfile>) {
        let Some(prof) = profile else { return };
        if prof == LogProfile::UserLut || self.lut_cache.contains_key(&prof) {
            return;
        }
        if let Some(conv) = LogToRec709::new(prof, DisplayRendering::default()) {
            let cube = conv.linear_lut_3d(DEFAULT_LOG_LUT_SIZE);
            let tex = LogLutTexture::from_cube_lut(&self.device, &self.queue, &cube);
            self.lut_cache.insert(prof, tex);
        }
    }

    fn lut_binding(&self, profile: Option<LogProfile>) -> (&wgpu::TextureView, u32) {
        let Some(prof) = profile else {
            return (&self.dummy_lut.view, 0);
        };
        if prof == LogProfile::UserLut {
            return match &self.custom_lut {
                Some(custom) => (&custom.view, custom.size),
                None => (&self.dummy_lut.view, 0),
            };
        }
        match self.lut_cache.get(&prof) {
            Some(tex) => (&tex.view, tex.size),
            None => (&self.dummy_lut.view, 0),
        }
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
