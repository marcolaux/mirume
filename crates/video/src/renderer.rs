//! GPU video renderer: YCbCr (8/10-bit) + PQ/HLG/BT.709/Display P3 +
//! EXIF orientation + display-only 3D LOG LUT onto the `Rgba16Float` Extended
//! sRGB surface or an offscreen scene-linear `Rgba16Float` render target.

use std::collections::HashMap;

use mirume_gpu::wgpu;
use mirume_media::log_color::{CubeLut, DisplayRendering, LogProfile, LogToRec709};

use crate::color::{ColorHookParams, ShaderUniforms};
use crate::upload::{GpuVideoFrame, LogLutTexture};

pub(crate) const WGSL: &str = include_str!("video.wgsl");

/// Default 3D LUT lattice dimension for analytic vendor LOG profiles (64³ matches Swift's 1.1% shoulder accuracy).
pub const DEFAULT_LOG_LUT_SIZE: usize = 64;

/// Default maximum long-edge dimension for live offscreen `Rgba16Float` playback renders.
pub const MAX_LINEAR_RENDER_EDGE: u32 = 3840;

/// Scales `(w, h)` down (never enlarging) so its long edge does not exceed
/// `max_long_edge`, rounding both axes to even integers `>= 2`.
pub fn fit_even_dimensions(w: u32, h: u32, max_long_edge: u32) -> (u32, u32) {
    let wf = f64::from(w.max(1));
    let hf = f64::from(h.max(1));
    let long = wf.max(hf);
    let limit = f64::from(max_long_edge.max(2));
    let scale = if long > limit { limit / long } else { 1.0 };
    let even = |v: f64| -> u32 { ((v / 2.0).round().max(1.0) as u32) * 2 };
    (even(wf * scale), even(hf * scale))
}

/// Renders GPU-resident video frames onto an `Rgba16Float` (or other) target.
pub struct VideoRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::RenderPipeline,
    linear_pipeline: Option<wgpu::RenderPipeline>,
    bind_layout: wgpu::BindGroupLayout,
    uniforms: wgpu::Buffer,
    sampler: wgpu::Sampler,
    dummy_view: wgpu::TextureView,
    _dummy_tex: wgpu::Texture,
    dummy_lut: LogLutTexture,
    lut_cache: HashMap<LogProfile, LogLutTexture>,
    custom_lut: Option<LogLutTexture>,
    linear_target: Option<(wgpu::Texture, u32, u32)>,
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
        let build_pipeline = |format: wgpu::TextureFormat, label: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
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
                    targets: &[Some(format.into())],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let pipeline = build_pipeline(target_format, "mirume-video");
        let linear_pipeline = (target_format != wgpu::TextureFormat::Rgba16Float)
            .then(|| build_pipeline(wgpu::TextureFormat::Rgba16Float, "mirume-video-linear"));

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
            linear_pipeline,
            bind_layout,
            uniforms,
            sampler,
            dummy_view,
            _dummy_tex: dummy_tex,
            dummy_lut,
            lut_cache: HashMap::new(),
            custom_lut: None,
            linear_target: None,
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
        let fit = match explicit_rect {
            Some(rect) => ShaderUniforms::fit_for_rect(rect, (viewport.0 as f32, viewport.1 as f32)),
            None => ShaderUniforms::fit_for_viewport(&frame.color, viewport),
        };
        let device = self.device.clone();
        let queue = self.queue.clone();
        self.prepare_bind_group_with_fit(&device, &queue, frame, hook, fit)
    }

    fn prepare_bind_group_with_fit(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame: &GpuVideoFrame,
        hook: &ColorHookParams,
        fit: [f32; 4],
    ) -> wgpu::BindGroup {
        self.ensure_lut_on(device, queue, hook.log_profile);
        let (lut_view, lut_size) = self.lut_binding(hook.log_profile);
        let uniforms = ShaderUniforms::build(&frame.color, hook, fit, lut_size, self.background);
        queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&uniforms));

        let view_y = frame.tex_y.create_view(&wgpu::TextureViewDescriptor::default());
        let view_u = frame.tex_u.as_ref().map(|t| t.create_view(&wgpu::TextureViewDescriptor::default()));
        let view_v = frame.tex_v.as_ref().map(|t| t.create_view(&wgpu::TextureViewDescriptor::default()));

        device.create_bind_group(&wgpu::BindGroupDescriptor {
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

    /// Renders `frame` (YCbCr -> EXIF-oriented upright -> LOG-LUT / PQ-HLG / Display P3 ->
    /// scene-linear Extended sRGB) into a lazily allocated/resized cached `Rgba16Float`
    /// texture capped at `3840` on the long edge (even dimensions).
    ///
    /// Always forces `tone_map_sdr = false` so HDR headroom survives into `DevelopEngine`.
    pub fn render_to_linear_texture(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame: &GpuVideoFrame,
        hooks: ColorHookParams,
    ) -> &wgpu::Texture {
        self.render_to_linear_texture_capped(device, queue, frame, hooks, MAX_LINEAR_RENDER_EDGE)
    }

    /// Same as [`Self::render_to_linear_texture`], with a caller-specified `max_long_edge`
    /// cap (e.g. `8192` for full-resolution video exports).
    pub fn render_to_linear_texture_capped(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame: &GpuVideoFrame,
        mut hooks: ColorHookParams,
        max_long_edge: u32,
    ) -> &wgpu::Texture {
        hooks.tone_map_sdr = false;
        self.render_to_linear_texture_inner(device, queue, frame, hooks, max_long_edge)
    }

    /// Internal linear offscreen render preserving `hooks.tone_map_sdr` when the
    /// hardware SDR exporter requests PQ/HLG -> SDR Reinhard tone-mapping.
    pub(crate) fn render_to_linear_texture_inner(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame: &GpuVideoFrame,
        hooks: ColorHookParams,
        max_long_edge: u32,
    ) -> &wgpu::Texture {
        let (dw, dh) = frame.display_dimensions();
        let (tw, th) = fit_even_dimensions(dw, dh, max_long_edge);

        let needs_alloc = self
            .linear_target
            .as_ref()
            .is_none_or(|(_, cw, ch)| *cw != tw || *ch != th);
        if needs_alloc {
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("video scene-linear target"),
                size: wgpu::Extent3d { width: tw, height: th, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            self.linear_target = Some((tex, tw, th));
        }

        let bind = self.prepare_bind_group_with_fit(device, queue, frame, &hooks, [1.0, 1.0, 0.0, 0.0]);
        let (target_tex, _, _) = self.linear_target.as_ref().expect("linear target allocated");
        let view = target_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let pipeline = self.linear_pipeline.as_ref().unwrap_or(&self.pipeline);

        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("video linear offscreen"),
        });
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("video linear pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &bind, &[]);
            pass.draw(0..3, 0..1);
        }
        queue.submit([enc.finish()]);
        &self.linear_target.as_ref().expect("linear target allocated").0
    }

    fn ensure_lut_on(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, profile: Option<LogProfile>) {
        let Some(prof) = profile else { return };
        if prof == LogProfile::UserLut || self.lut_cache.contains_key(&prof) {
            return;
        }
        if let Some(conv) = LogToRec709::new(prof, DisplayRendering::default()) {
            let cube = conv.linear_lut_3d(DEFAULT_LOG_LUT_SIZE);
            let tex = LogLutTexture::from_cube_lut(device, queue, &cube);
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
